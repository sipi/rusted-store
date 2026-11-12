#!/usr/bin/env python3
"""Banc comparatif de rusted-store : complétude, justesse, performances.

Lancé par `scripts/benchmark.sh`, qui compile les exécutables et installe le moteur de
référence. Bibliothèque standard de Python uniquement.

Trois volets, chacun facultatif (`--only`) :

- complétude : suites de tests du W3C (rusted-store) et sondes de fonctionnalités,
  passées sur chaque moteur ;
- justesse : mêmes données, mêmes requêtes et mêmes mises à jour sur chaque moteur,
  résultats comparés à ceux du moteur de référence ;
- performances : chargement, ouverture, mémoire, latence par requête, débit,
  écritures, chaque moteur étant mesuré seul.

Le rapport (`rapport.md`) et les mesures brutes (`resultats.json`) sont écrits dans le
dossier de sortie.

Code de sortie : 0 dès que le rapport est écrit, quoi qu'il contienne ; 2 si le banc ne peut
pas démarrer. Avec `--fail-on-differences`, celui du verdict du volet de justesse
(`correctness_verdict`) : 0 sans écart, 1 au premier écart, 2 si rien n'est établi.
"""
import argparse
import collections
import datetime
import json
import os
import re
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)

from benchlib import corpus, datagen, engines, fuzz, perf, probes, rdf, report  # noqa: E402

QUICK = {"triples": 100000, "queries": 500, "updates": 150, "instances": 3, "budget": 0.3, "throughput_seconds": 3,
         "single_updates": 50, "timeout": 30, "check_instances": 3}
FULL = {"triples": 1000000, "queries": 3000, "updates": 600, "instances": 10, "budget": 2.0, "throughput_seconds": 10,
        "single_updates": 300, "timeout": 120, "check_instances": 5}
RDF12_SAMPLE = '<http://e/s> <http://e/p> <<( <http://e/a> <http://e/b> "c"@en--ltr )>> .\n'


def log(message):
    sys.stderr.write(message + "\n")
    sys.stderr.flush()


def fatal(message):
    """Le banc ne peut pas être mené : code de sortie 2, comme pour une option invalide."""
    log(message)
    sys.exit(2)


def arguments():
    parser = argparse.ArgumentParser(description="Banc comparatif : complétude, justesse, performances.")
    parser.add_argument("--quick", action="store_true", help="passe rapide (quelques minutes) : moins de données et de requêtes")
    parser.add_argument("--only", default="completude,justesse,performances",
                        help="volets à exécuter, séparés par des virgules : completude, justesse, performances")
    parser.add_argument("--engines", default="", help="moteurs à comparer (défaut : tous ceux qui sont installés) ; le premier est le moteur étudié")
    parser.add_argument("--reference", default="", help="moteur de référence pour la justesse (défaut : oxigraph s'il est là)")
    parser.add_argument("--engines-file", default="", help="fichier JSON décrivant des moteurs supplémentaires")
    parser.add_argument("--triples", type=int, help="taille du jeu de données des mesures de performance")
    parser.add_argument("--check-triples", type=int, default=3000, help="taille du jeu de données des comparaisons de justesse")
    parser.add_argument("--queries", type=int, help="nombre de requêtes aléatoires")
    parser.add_argument("--updates", type=int, help="nombre de mises à jour aléatoires")
    parser.add_argument("--instances", type=int, help="jeux de paramètres par requête du corpus (performances)")
    parser.add_argument("--budget", type=float, help="secondes de mesure par requête et par moteur")
    parser.add_argument("--clients", type=int, default=4, help="clients simultanés du test de débit (0 : pas de test)")
    parser.add_argument("--timeout", type=int, help="délai par requête, en secondes")
    parser.add_argument("--seed", default="1", help="graine des tirages (données, paramètres, requêtes aléatoires)")
    parser.add_argument("--queries-dir", default=os.path.join(HERE, "queries"), help="dossier des requêtes du corpus")
    parser.add_argument("--no-rdf12", action="store_true", help="ne pas utiliser de données ni de requêtes RDF 1.2")
    parser.add_argument("--no-w3c", action="store_true", help="ne pas exécuter les suites de tests du W3C")
    parser.add_argument("--strict", action="store_true", help="comparer les formes lexicales des littéraux, et non leurs valeurs")
    parser.add_argument("--work", default=os.path.join(ROOT, "target", "banc"), help="dossier de travail (données, magasins, outils)")
    parser.add_argument("--out", default="", help="dossier du rapport (défaut : <travail>/resultats/<date>)")
    parser.add_argument("--render", default="", metavar="RESULTATS.JSON",
                        help="ne rien mesurer : réécrire le rapport à partir de mesures enregistrées")
    parser.add_argument("--fail-on-differences", action="store_true",
                        help="code de sortie 1 si le volet de justesse montre un écart, 2 s'il n'a pas été mené à son terme "
                             "(sans cette option, le code de sortie ne dit rien des résultats)")
    options = parser.parse_args()
    base = QUICK if options.quick else FULL
    for name, value in base.items():
        if getattr(options, name, None) is None:
            setattr(options, name, value)
    options.only = {part.strip().lower().replace("é", "e") for part in options.only.split(",") if part.strip()}
    if options.fail_on_differences and not options.render and "justesse" not in options.only:
        parser.error("--fail-on-differences juge le volet de justesse, absent de --only")
    return options


# =========================================================================== complétude

def run_w3c(storage="memory"):
    """Exécute les suites du W3C par le harnais du dépôt ; rend les décomptes par famille.
    `storage` : mode de stockage des magasins des tests (« memory » ou « disk »)."""
    data = os.path.join(ROOT, "testsuite-data", "rdf-tests")
    binary = next((path for path in (os.path.join(ROOT, "target", "release", "rusted-testsuite"),
                                     os.path.join(ROOT, "target", "debug", "rusted-testsuite")) if os.path.exists(path)), None)
    if binary is None or not os.path.isdir(data):
        return {"available": False,
                "reason": "harnais non compilé" if binary is None else "suites absentes (scripts/fetch-w3c-tests.sh)"}
    begin = time.time()
    output = subprocess.run([binary, "--storage", storage, "all"], capture_output=True, text=True, cwd=ROOT, timeout=1800)
    suites = []
    for line in output.stdout.splitlines():
        match = re.match(r"^(\S+)\s+(\d+)\s+(\d+)\s+(\d+)\s+[\d.]+\s*%$", line.strip())
        if match and match.group(1) != "TOTAL":
            suites.append({"suite": match.group(1), "passed": int(match.group(2)), "failed": int(match.group(3)),
                           "skipped": int(match.group(4))})
    families = collections.OrderedDict()
    for suite in suites:
        family = "/".join(suite["suite"].split("/")[:2])
        entry = families.setdefault(family, {"family": family, "passed": 0, "failed": 0, "skipped": 0, "suites": 0})
        for key in ("passed", "failed", "skipped"):
            entry[key] += suite[key]
        entry["suites"] += 1
    revision = subprocess.run(["git", "-C", data, "rev-parse", "--short", "HEAD"], capture_output=True, text=True).stdout.strip()
    return {"available": bool(suites), "reason": "" if suites else "sortie du harnais illisible",
            "families": list(families.values()), "suites": suites, "revision": revision,
            "seconds": time.time() - begin, "exit": output.returncode}


def run_probes(specs, work, options):
    results = {}
    for spec in specs:
        log("  sondes : %s" % spec.name)
        server = engines.start(spec, os.path.join(work, "journaux"), None, timeout=options.timeout)
        try:
            results[spec.name] = probes.run(server)
        finally:
            server.stop()
        passed = sum(1 for item in results[spec.name] if item["outcome"] == "ok")
        log("    %d sondes réussies sur %d" % (passed, len(results[spec.name])))
    return results


# =========================================================================== justesse

class Checker:
    """Compare un moteur au moteur de référence sur le petit jeu de données."""

    def __init__(self, specs, reference, data, work, options, out):
        self.specs, self.reference, self.data, self.options, self.out = specs, reference, data, options, out
        self.base = b""
        for path in data["files"]:
            with open(path, "rb") as stream:
                self.base += stream.read()
        self.servers = collections.OrderedDict()
        for spec in specs:
            self.servers[spec.name] = engines.start(spec, os.path.join(work, "journaux"), None, timeout=options.timeout)
        self.names = {}
        self.readers = {name: rdf.DumpReader() for name in self.servers}
        self.differences = []
        self.restarts = collections.Counter()
        folder = os.path.join(out, "ecarts")
        os.makedirs(folder, exist_ok=True)
        for name in os.listdir(folder):  # écarts d'une exécution précédente dans le même dossier
            if re.match(r"^\d{3}-[a-z0-9-]+\.txt$", name):
                os.remove(os.path.join(folder, name))

    def stop(self):
        for server in self.servers.values():
            server.stop()

    def reset(self, only=None):
        for name, server in self.servers.items():
            if only and name != only:
                continue
            cleared = server.update("DROP ALL")
            sent = server.send_data(self.base, engines.NQUADS)
            if not (cleared.ok and sent.ok):
                raise RuntimeError("%s : rechargement impossible : %s" % (name, (cleared if not cleared.ok else sent).failure()))
            self.names[name] = corpus.blank_node_names(server)

    def revive(self, name, outcome_error):
        """Relance un serveur resté sans réponse ou arrêté ; rend vrai s'il a fallu le faire."""
        server = self.servers[name]
        if server.alive() and not (outcome_error and outcome_error.startswith(("délai dépassé", "connexion"))):
            return False
        log("    %s ne répond plus : relance" % name)
        server.restart()
        self.restarts[name] += 1
        self.reset(only=name)
        return True

    def record(self, phase, identifier, kind, lines, text, other):
        number = len(self.differences) + 1
        plain = phase.lower().translate(str.maketrans("éèêàâîôûç", "eeeaaiouc"))
        path = os.path.join(self.out, "ecarts", "%03d-%s.txt" % (number, re.sub(r"[^a-z0-9]+", "-", plain).strip("-")))
        with open(path, "w", encoding="utf-8") as stream:
            stream.write("# %s — %s\n# premier moteur : %s ; second : %s\n# nature : %s\n" % (phase, identifier, other, self.reference, kind))
            stream.write("".join("# %s\n" % line for line in lines) + "\n" + text.rstrip() + "\n")
        self.differences.append({"phase": phase, "id": identifier, "kind": kind, "engine": other, "lines": lines[:6],
                                 "file": os.path.relpath(path, self.out), "text": text[-1500:]})

    def others(self):
        return [name for name in self.servers if name != self.reference]

    # -- données
    def dumps(self):
        results = {}
        for name, server in self.servers.items():
            response = server.dump()
            results[name] = self.readers[name].read(response.body, self.names[name]) if response.ok else None
        tally = {}
        for other in self.others():
            if results[other] is None or results[self.reference] is None:
                tally[other] = {"status": "export impossible"}
                continue
            difference = rdf.compare_quads(results[other], results[self.reference])
            tally[other] = {"status": "identiques" if difference is None else "différents",
                            "quads": sum(results[other].values())}
            if difference:
                lines = ["%d contre %d quads ; %d propres au premier, %d au second" % (difference["rows"] + difference["only_counts"])]
                lines += ["premier seul : " + rdf.show_quad(quad)[:300] for quad in difference["only_first"][:3]]
                lines += ["second seul : " + rdf.show_quad(quad)[:300] for quad in difference["only_second"][:3]]
                self.record("données", "export complet", "contenu", lines, "(export N-Quads du jeu chargé)", other)
        return tally

    # -- requêtes
    def queries(self, phase, items):
        """`items` : suite de (identifiant, texte, ordonné, comparable). Rend les décomptes par moteur."""
        tally = {other: collections.Counter() for other in self.others()}
        strict = self.options.strict
        for identifier, text, ordered, comparable in items:
            reference = corpus.run(self.servers[self.reference], text, self.names[self.reference], strict)
            self.revive(self.reference, reference.error)
            for other in self.others():
                outcome = corpus.run(self.servers[other], text, self.names[other], strict)
                self.revive(other, outcome.error)
                if not comparable:
                    tally[other]["non comparé"] += 1
                    continue
                difference = corpus.compare(outcome, reference, ordered)
                if difference is None:
                    tally[other]["accord"] += 1
                    tally[other]["non vide"] += outcome.size > 0 and outcome.value is not False
                else:
                    tally[other][difference[0]] += 1
                    self.record(phase, identifier, difference[0], difference[1], text, other)
        return {other: dict(counter) for other, counter in tally.items()}

    # -- mises à jour
    def updates(self, count):
        tally = {other: collections.Counter() for other in self.others()}
        kinds = collections.Counter()
        seed = self.options.seed
        for index in range(count):
            text, kind = fuzz.update(seed, index, self.data, self.data.get("rdf12", False))
            kinds[kind] += 1
            answers = {name: server.update(text) for name, server in self.servers.items()}
            if any(self.revive(name, answer.error) for name, answer in answers.items()):
                self.reset()
                for other in self.others():
                    tally[other]["sans réponse"] += 1
                continue
            states, diverged = {}, False
            for name, server in self.servers.items():
                response = server.dump()
                states[name] = self.readers[name].read(response.body, corpus.blank_node_names(server)) if response.ok else None
            for other in self.others():
                problem = None
                if answers[other].ok != answers[self.reference].ok:
                    problem = ("issue", ["premier : %s" % ("acceptée" if answers[other].ok else answers[other].failure()[:300]),
                                         "second : %s" % ("acceptée" if answers[self.reference].ok else answers[self.reference].failure()[:300])])
                elif states[other] is None or states[self.reference] is None:
                    problem = ("erreur", ["export impossible après la mise à jour"])
                else:
                    difference = rdf.compare_quads(states[other], states[self.reference])
                    if difference:
                        lines = ["%d contre %d quads ; %d propres au premier, %d au second" % (difference["rows"] + difference["only_counts"])]
                        lines += ["premier seul : " + rdf.show_quad(quad)[:300] for quad in difference["only_first"][:3]]
                        lines += ["second seul : " + rdf.show_quad(quad)[:300] for quad in difference["only_second"][:3]]
                        problem = ("contenu", lines)
                if problem is None:
                    tally[other]["accord"] += 1
                    tally[other]["refusées par les deux"] += not answers[other].ok
                else:
                    diverged = True
                    tally[other][problem[0]] += 1
                    self.record("mises à jour aléatoires", "n° %d (%s)" % (index, kind), problem[0], problem[1], text, other)
            if diverged:
                self.reset()
        return {"engines": {other: dict(counter) for other, counter in tally.items()}, "kinds": dict(kinds)}


def supports_rdf12(specs, work, options):
    """Vrai si tous les moteurs chargent un terme-triplet et un littéral à direction."""
    for spec in specs:
        server = engines.start(spec, os.path.join(work, "journaux"), None, timeout=options.timeout)
        try:
            if not server.send_data(RDF12_SAMPLE, engines.NTRIPLES, "default").ok:
                log("  %s ne lit pas RDF 1.2 : données et requêtes RDF 1.2 écartées" % spec.name)
                return False
        finally:
            server.stop()
    return True


def run_correctness(specs, reference, work, out, options, rdf12):
    data = datagen.generate(os.path.join(work, "donnees", "justesse"), options.check_triples, seed=options.seed, rdf12=rdf12)
    result = {"data": data, "reference": reference, "rdf12": rdf12, "strict": options.strict}
    checker = Checker(specs, reference, data, work, options, out)
    try:
        checker.reset()
        log("  données : chargement et restitution (%d quads)" % data["quads"])
        result["dump"] = checker.dumps()
        queries = [query for query in corpus.load(options.queries_dir) if rdf12 or not query.flag("rdf12")]
        items = [("%s #%d" % (query.id, number), text, query.flag("ordered"), query.comparable)
                 for query in queries for number, text in enumerate(corpus.instances(query, data, options.check_instances, options.seed))]
        log("  corpus : %d requêtes (%d fichiers)" % (len(items), len(queries)))
        result["corpus"] = checker.queries("corpus", items)
        log("  %d requêtes aléatoires" % options.queries)
        begin = time.time()

        def random_queries():
            for index in range(options.queries):
                text, ordered = fuzz.query(options.seed, index, data, rdf12)
                yield ("n° %d" % index, text, ordered, True)
                if index and index % 1000 == 0:
                    log("    %d requêtes, %.0f s" % (index, time.time() - begin))
        result["random"] = checker.queries("requêtes aléatoires", random_queries())
        log("  %d mises à jour aléatoires" % options.updates)
        checker.reset()
        result["updates"] = checker.updates(options.updates)
        result["restarts"] = dict(checker.restarts)
    finally:
        checker.stop()
    result["differences"] = checker.differences
    for other in checker.others():
        log("    %s contre %s : %d écart(s)" % (other, reference, sum(1 for item in checker.differences if item["engine"] == other)))
    return result


def correctness_verdict(results):
    """Ce que `--fail-on-differences` conclut du volet de justesse : (code de sortie, phrase).

    0 : volet mené à son terme, sans écart. 1 : au moins un écart. 2 : rien n'est établi —
    volet absent ou interrompu, pas de moteur de référence, export impossible, moteur
    relancé en cours de route (ce qu'il a manqué n'a pas été comparé), ou aucune
    comparaison faite."""
    section = results.get("correctness")
    if not isinstance(section, dict):
        return 2, "volet non exécuté"
    if "error" in section:
        return 2, "volet non mené à son terme : %s" % section["error"]
    reference = section.get("reference")
    differences = section.get("differences", [])
    if differences:
        engines_at_odds = sorted({item["engine"] for item in differences})
        return 1, "%d écart(s) avec %s (%s)" % (len(differences), reference, ", ".join(engines_at_odds))
    gaps = ["export impossible pour %s" % name for name, entry in section.get("dump", {}).items()
            if entry.get("status") != "identiques"]
    gaps += ["%s relancé %d fois" % item for item in section.get("restarts", {}).items()]
    tallies = [section.get("corpus", {}), section.get("random", {}), section.get("updates", {}).get("engines", {})]
    compared = sorted({name for tally in tallies for name in tally})
    gaps += ["aucun accord relevé pour %s" % name for name in compared
             if not sum(tally.get(name, {}).get("accord", 0) for tally in tallies)]
    if not compared:
        gaps.append("aucune comparaison faite")
    if gaps:
        return 2, "volet incomplet : " + " ; ".join(gaps)
    return 0, "aucun écart avec %s (%s)" % (reference, ", ".join(compared))


# =========================================================================== performances

def run_performance(specs, work, options, rdf12):
    log("  génération de %d triplets…" % options.triples)
    data = datagen.generate(os.path.join(work, "donnees", "performances"), options.triples, seed=options.seed, rdf12=rdf12)
    queries = corpus.load(options.queries_dir)
    settings = {"timeout": options.timeout, "instances": options.instances, "seed": options.seed, "budget": options.budget,
                "mix_instances": 40, "clients": options.clients, "throughput_seconds": options.throughput_seconds,
                "updates": options.single_updates}
    result = {"data": data, "settings": settings, "engines": collections.OrderedDict(),
              "queries": [{"id": query.id, "title": query.title, "category": query.category, "mix": query.flag("mix"),
                           "comparable": query.comparable} for query in queries if rdf12 or not query.flag("rdf12")]}
    for spec in specs:
        try:
            result["engines"][spec.name] = perf.measure(spec, data, queries, os.path.join(work, "magasins"), settings, log)
        except Exception as error:  # un moteur en échec ne doit pas priver des mesures des autres
            log("  %s : mesures interrompues : %s" % (spec.name, error))
            result["engines"][spec.name] = {"error": str(error)[:600], "queries": {}}
    result["verification"] = verify(specs, work, options, queries, data, result)
    return result


def verify(specs, work, options, queries, data, result):
    """Compare les empreintes des résultats entre moteurs ; en cas d'écart, rejoue la requête
    sur les deux moteurs et compare les résultats eux-mêmes (arrondis admis)."""
    measured = [spec for spec in specs if "error" not in result["engines"][spec.name]]
    if len(measured) < 2:
        return {"checked": 0, "suspects": [], "confirmed": []}
    first = measured[0].name
    suspects, checked = [], 0
    for query in queries:
        if not query.comparable or query.id not in result["engines"][first]["queries"]:
            continue
        reference = [item.get("digest") for item in result["engines"][first]["queries"][query.id]["instances"]]
        for spec in measured[1:]:
            entry = result["engines"][spec.name]["queries"].get(query.id)
            if entry is None:
                continue
            for number, (a, b) in enumerate(zip(reference, [item.get("digest") for item in entry["instances"]])):
                checked += 1
                if a != b:
                    suspects.append((query, number, spec.name))
    confirmed = []
    if suspects:
        log("  %d résultat(s) d'empreintes différentes : vérification…" % len(suspects))
        servers = {}
        try:
            for name in {first} | {name for _, _, name in suspects}:
                spec = next(spec for spec in specs if spec.name == name)
                if spec.durable:
                    servers[name] = engines.start(spec, os.path.join(work, "journaux"),
                                                  os.path.join(work, "magasins", "magasin-%s" % name), timeout=options.timeout)
                else:
                    servers[name] = engines.start(spec, os.path.join(work, "journaux"), None, timeout=options.timeout)
                    for path in data["files"]:
                        with open(path, "rb") as stream:
                            servers[name].send_data(stream.read(), engines.NQUADS)
            names = {name: corpus.blank_node_names(server) for name, server in servers.items()}
            for query, number, name in suspects:
                text = corpus.instances(query, data, options.instances, options.seed)[number]
                difference = corpus.compare(corpus.run(servers[name], text, names[name]),
                                            corpus.run(servers[first], text, names[first]), query.flag("ordered"))
                if difference is not None:
                    confirmed.append({"query": query.id, "instance": number, "engine": name, "kind": difference[0],
                                      "lines": difference[1][:5]})
        finally:
            for server in servers.values():
                server.stop()
    return {"checked": checked, "suspects": [(query.id, number, name) for query, number, name in suspects],
            "confirmed": confirmed}


# =========================================================================== pilote

def main():
    options = arguments()
    if options.render:
        with open(options.render, encoding="utf-8") as stream:
            results = json.load(stream, object_pairs_hook=collections.OrderedDict)
        path = os.path.join(os.path.dirname(os.path.abspath(options.render)), "rapport.md")
        with open(path, "w", encoding="utf-8") as stream:
            stream.write(report.render(results))
        print(path)
        conclude(options, results)
        return
    begin = time.time()
    work = os.path.abspath(options.work)
    stamp = datetime.datetime.now().strftime("%Y-%m-%d-%H%M%S")
    out = os.path.abspath(options.out or os.path.join(work, "resultats", stamp))
    os.makedirs(out, exist_ok=True)
    known = engines.builtin_specs(ROOT, os.path.join(work, "outils"))
    if options.engines_file:
        known.update(engines.load_specs(options.engines_file))
    wanted = [name.strip() for name in options.engines.split(",") if name.strip()] or list(known)
    specs = []
    for name in wanted:
        if name not in known:
            fatal("moteur inconnu : %s (connus : %s)" % (name, ", ".join(known)))
        if known[name].available():
            specs.append(known[name])
        else:
            log("moteur absent, ignoré : %s (%s)" % (name, (known[name].serve or known[name].serve_memory)[0]))
    if not specs:
        fatal("aucun moteur disponible : lancez scripts/benchmark.sh, qui compile rusted-store et installe la référence")
    plain = [spec.name for spec in specs if not spec.variant_of]
    if options.reference and "justesse" in options.only and options.reference not in plain:
        # Sans cela, la comparaison se ferait sans le moteur demandé, ou pas du tout.
        fatal("moteur de référence indisponible : %s (moteurs à comparer disponibles : %s)" % (options.reference, ", ".join(plain)))
    reference = options.reference or ("oxigraph" if "oxigraph" in plain[1:] else (plain[1] if len(plain) > 1 else ""))
    compared = [spec for spec in specs if not spec.variant_of]
    results = {"meta": {"date": datetime.datetime.now().strftime("%Y-%m-%d %H:%M"), "machine": engines.machine(),
                        "mode": "rapide" if options.quick else "complet", "seed": options.seed,
                        "engines": collections.OrderedDict((spec.name, {"version": spec.version(), "notes": spec.notes,
                                                                         "variant_of": spec.variant_of})
                                                           for spec in specs),
                        "subject": specs[0].name, "reference": reference, "python": sys.version.split()[0],
                        "options": {key: value for key, value in vars(options).items() if key != "only"}}}
    log("Moteurs : %s" % ", ".join("%s (%s)" % (name, meta["version"]) for name, meta in results["meta"]["engines"].items()))

    def volet(name, action):
        try:
            return action()
        except Exception as error:  # un volet en échec n'empêche pas d'écrire le rapport des autres
            import traceback
            log("Volet « %s » interrompu : %s" % (name, error))
            return {"error": "%s : %s" % (error.__class__.__name__, error), "trace": traceback.format_exc()[-1500:]}

    rdf12 = False if options.no_rdf12 else volet("RDF 1.2", lambda: supports_rdf12(compared, work, options)) is True
    results["meta"]["rdf12"] = rdf12
    if "completude" in options.only:
        log("Complétude")
        if not options.no_w3c:
            log("  suites de tests du W3C (rusted-store)")
            results["w3c"] = volet("suites W3C", run_w3c)
            if any(spec.name == "rusted-store-disque" for spec in specs):
                log("  suites de tests du W3C (rusted-store en mode disque)")
                results["w3c_disk"] = volet("suites W3C en mode disque", lambda: run_w3c("disk"))
        results["probes"] = volet("sondes", lambda: run_probes(compared, work, options))
    if "justesse" in options.only:
        if reference and len(compared) > 1:
            log("Justesse (référence : %s)" % reference)
            results["correctness"] = volet("justesse", lambda: run_correctness(compared, reference, work, out, options, rdf12))
        else:
            log("Justesse : aucun moteur de référence, volet ignoré")
            results["correctness"] = {"error": "aucun moteur de référence installé"}
    if "performances" in options.only:
        log("Performances (%d triplets)" % options.triples)
        results["performance"] = volet("performances", lambda: run_performance(specs, work, options, rdf12))
    results["meta"]["seconds"] = time.time() - begin
    with open(os.path.join(out, "resultats.json"), "w", encoding="utf-8") as stream:
        json.dump(results, stream, indent=1, ensure_ascii=False, default=str)
    path = os.path.join(out, "rapport.md")
    with open(path, "w", encoding="utf-8") as stream:
        stream.write(report.render(results))
    log("Rapport : %s" % path)
    print(path)
    conclude(options, results)


def conclude(options, results):
    """Avec `--fail-on-differences`, termine sur le verdict du volet de justesse."""
    if not options.fail_on_differences:
        return
    code, sentence = correctness_verdict(results)
    log("Justesse : %s" % sentence)
    sys.exit(code)


if __name__ == "__main__":
    main()
