#!/usr/bin/env python3
"""Mesure de la mémoire résidente de rusted-store en mode disque, sous un petit budget.

Vérifie le critère « mémoire bornée » du mode disque (docs/disque/01, § D1.4 ; objectifs
CD-01 à CD-03 de docs/disque/03) : pour un jeu de données dont les fichiers pèsent au
moins dix fois le budget mémoire du stockage, la mémoire résidente reste sous la borne
annoncée, au repos, en chargement et sous requêtes.

    borne au repos et en chargement :  1,25 × budget + 32 Mio
    borne sous requêtes :              la même + plafond par requête × requêtes simultanées

« Au repos » s'entend après l'ouverture et après des requêtes traitées une à la fois. Après
des requêtes simultanées, l'allocateur du système peut garder, dans une réserve par fil,
une part de la mémoire de travail qu'elles ont employée : la mémoire résidente est alors
comparée à la borne sous requêtes, et sa position par rapport à la borne au repos est
donnée en remarque.

Déroulement, chaque étape dans un processus neuf :

 1. un jeu de données synthétique est engendré (générateur du banc comparatif : graphe
    par défaut, graphes nommés, nœuds anonymes) ;
 2. `rusted load --storage disk --storage-memory <budget>` le charge ; le plus haut de sa
    mémoire résidente est relevé (VmHWM) ;
 3. `rusted serve` ouvre le magasin : mémoire résidente au repos (VmRSS) ;
 4. une série de requêtes ponctuelles, une requête à la fois, puis le corpus du banc en
    entier : mémoire résidente après chaque série, et son plus haut ;
 5. le mélange de requêtes du banc, à plusieurs clients simultanés : plus haut ;
 6. un export complet (parcours de tous les index) ; des mises à jour ;
 7. le même serveur sur un magasin vide donne la part fixe du processus.

    python3 bench/disk_memory.py [--budget 16M] [--triples N] [--memory-limit 32M]
                                 [--clients 4] [--threads N] [--seconds 20] [--out rapport.md]

Code de retour : 0 si toutes les bornes sont tenues, 1 sinon, 2 si la condition
« fichiers ≥ 10 × budget » n'est pas remplie (la mesure ne prouve alors rien).

Linux seulement (lecture de /proc). Bibliothèque standard seulement.
"""
import argparse
import os
import random
import shutil
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)

from benchlib import corpus, datagen, engines, perf  # noqa: E402

MIB = 1 << 20


def size(text):
    """« 16M », « 1G », « 4096 » → octets."""
    factors = {"K": 1 << 10, "M": 1 << 20, "G": 1 << 30}
    text = text.strip().upper()
    if text and text[-1] in factors:
        return int(text[:-1]) * factors[text[-1]]
    return int(text)


def mib(value):
    return "—" if value is None else "%.1f Mio" % (value / MIB)


def log(message):
    sys.stderr.write(message + "\n")
    sys.stderr.flush()


def spec_for(rusted, budget, memory_limit, threads):
    bind = "127.0.0.1:{port}"
    common = ["--storage", "disk", "--storage-memory", str(budget)]
    return engines.EngineSpec(
        "rusted-store-disque",
        serve=[rusted, "serve", "--location", "{dir}"] + common
        + ["--bind", bind, "--timeout", "{timeout}", "--memory-limit", str(memory_limit), "--threads", str(threads)],
        load=[rusted, "load", "--location", "{dir}"] + common + ["{file}"],
        version=[rusted, "--version"])


def point_queries(data, count, seed):
    """Requêtes ponctuelles : la fiche d'une personne, d'un produit, les avis d'un produit."""
    rng = random.Random(seed)
    v, ns = data["vocabulary"], data["namespace"]
    texts = []
    for index in range(count):
        kind = index % 3
        if kind == 0:
            texts.append("SELECT * WHERE { <%sperson/%d> ?p ?o }" % (ns, rng.randrange(data["persons"])))
        elif kind == 1:
            texts.append("SELECT * WHERE { <%sproduct/%d> ?p ?o }" % (ns, rng.randrange(data["products"])))
        else:
            texts.append("SELECT ?r ?g WHERE { GRAPH ?g { ?r <%sabout> <%sproduct/%d> } }"
                         % (v, ns, rng.randrange(data["products"])))
    return texts


def main():
    parser = argparse.ArgumentParser(description="Mémoire résidente de rusted-store en mode disque, sous un petit budget.")
    parser.add_argument("--budget", default="16M", help="budget mémoire du stockage (défaut : 16M, le minimum)")
    parser.add_argument("--triples", type=int, default=0,
                        help="taille du jeu de données (défaut : de quoi dépasser 12 fois le budget en fichiers)")
    parser.add_argument("--memory-limit", default="32M", help="plafond de mémoire par requête du serveur (défaut : 32M)")
    parser.add_argument("--clients", type=int, default=4, help="clients simultanés de la phase de charge (défaut : 4)")
    parser.add_argument("--threads", type=int, default=0,
                        help="fils d'exécution du serveur (défaut : autant que de clients, 2 au moins)")
    parser.add_argument("--seconds", type=int, default=20, help="durée de la phase de charge, en secondes (défaut : 20)")
    parser.add_argument("--points", type=int, default=3000, help="nombre de requêtes ponctuelles (défaut : 3000)")
    parser.add_argument("--updates", type=int, default=300, help="nombre de mises à jour (défaut : 300)")
    parser.add_argument("--timeout", type=int, default=120, help="délai par requête, en secondes (défaut : 120)")
    parser.add_argument("--seed", default="1", help="graine des tirages")
    parser.add_argument("--rusted", default=os.path.join(ROOT, "target", "release", "rusted"), help="exécutable mesuré")
    parser.add_argument("--work", default=os.path.join(ROOT, "target", "banc-memoire"), help="dossier de travail")
    parser.add_argument("--queries-dir", default=os.path.join(HERE, "queries"), help="dossier des requêtes du corpus")
    parser.add_argument("--keep", action="store_true", help="conserver les données et le magasin après la mesure")
    parser.add_argument("--out", default="", help="écrire aussi le rapport dans ce fichier")
    options = parser.parse_args()
    if not os.path.exists("/proc/self/status"):
        sys.exit("mesure impossible : ce système n'a pas de /proc")
    if not os.path.exists(options.rusted):
        sys.exit("exécutable absent : %s (cargo build --release)" % options.rusted)
    budget, memory_limit = size(options.budget), size(options.memory_limit)
    # Le jeu du banc occupe de l'ordre de 110 octets par quad dans les fichiers (trois index
    # pour le graphe par défaut, six pour les graphes nommés, le dictionnaire) : de quoi
    # dépasser douze fois le budget.
    triples = options.triples or max(200000, int(12 * budget / 100 / 100000 + 1) * 100000)
    bound = budget + budget // 4 + 32 * MIB
    work = os.path.abspath(options.work)
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    location = os.path.join(work, "magasin")
    threads = options.threads or max(2, options.clients)
    simultaneous = max(1, min(threads, options.clients))
    busy = bound + memory_limit * simultaneous
    spec = spec_for(options.rusted, budget, memory_limit, threads)
    rows, failures = [], []

    def against_rest(value):
        """Remarque : position d'une mesure par rapport à la borne au repos."""
        if value is None:
            return ""
        return "borne au repos (%s) %s" % (mib(bound), "tenue aussi" if value <= bound else "dépassée de %s" % mib(value - bound))

    def row(phase, what, value, limit=None, note=""):
        verdict = ""
        if limit is not None and value is not None:
            verdict = "tenue" if value <= limit else "**dépassée**"
            if value > limit:
                failures.append("%s — %s" % (phase, what))
        rows.append((phase, what, mib(value), mib(limit) if limit is not None else "", verdict, note))
        log("  %-34s %-58s %12s %s" % (phase, what, mib(value), verdict))

    log("Budget mémoire du stockage : %s ; borne : %s ; plafond par requête : %s" % (mib(budget), mib(bound), mib(memory_limit)))
    log("Génération de %d triplets…" % triples)
    data = datagen.generate(os.path.join(work, "donnees"), triples, seed=int(options.seed), rdf12=False)

    log("Chargement…")
    seconds, peak = engines.bulk_load(spec, location, data["files"])
    files = engines.directory_size(location)
    ratio = files / budget
    row("Chargement (`rusted load`)", "plus haut de la mémoire résidente", peak, bound,
        "%d quads en %.1f s (%d quads/s)" % (data["quads"], seconds, data["quads"] / seconds))

    log("Serveur…")
    server = engines.start(spec, work, location, timeout=options.timeout)
    try:
        time.sleep(0.5)
        resident, _ = server.memory()
        row("Serveur au repos", "mémoire résidente après l'ouverture", resident, bound,
            "ouverture en %.0f ms" % (server.startup_seconds * 1000))

        failed = 0
        begin = time.perf_counter()
        for text in point_queries(data, options.points, int(options.seed)):
            failed += 0 if server.query(text).ok else 1
        elapsed = time.perf_counter() - begin
        resident, highest = server.memory()
        row("Requêtes ponctuelles", "mémoire résidente après %d requêtes, une à la fois" % options.points, resident, bound,
            "%.2f ms par requête%s" % (elapsed * 1000 / max(1, options.points), " ; %d en échec" % failed if failed else ""))
        row("Requêtes ponctuelles", "plus haut de la mémoire résidente", highest, bound + memory_limit)

        queries = [query for query in corpus.load(options.queries_dir) if not query.flag("rdf12")]
        done = refused = 0
        mix = []
        for query in queries:
            for text in corpus.instances(query, data, 3, int(options.seed)):
                answer = server.query(text, engines.JSON_RESULTS if corpus.query_form(text) in ("select", "ask")
                                      else engines.NTRIPLES)
                done += 1
                refused += 0 if answer.ok else 1
            if query.flag("mix"):
                mix.extend(corpus.instances(query, data, 40, int(options.seed)))
        resident, highest = server.memory()
        row("Corpus du banc", "mémoire résidente après %d requêtes de %d formes, une à la fois" % (done, len(queries)),
            resident, bound, "%d refusée(s) par le plafond par requête ou le délai" % refused if refused else "")
        row("Corpus du banc", "plus haut de la mémoire résidente", highest, bound + memory_limit)

        if options.clients and mix:
            load = perf.throughput(server, mix, options.clients, options.seconds)
            resident, highest = server.memory()
            row("Charge : %d clients simultanés" % options.clients,
                "plus haut de la mémoire résidente pendant %d s" % options.seconds, highest, busy,
                "%d requêtes, %.0f par seconde%s" % (load["requests"], load["per_second"],
                                                     " ; %d en échec" % load["failed"] if load["failed"] else ""))
            row("Charge : %d clients simultanés" % options.clients, "mémoire résidente ensuite", resident, busy,
                against_rest(resident))

        begin = time.perf_counter()
        dump = server.dump()
        elapsed = time.perf_counter() - begin
        resident, highest = server.memory()
        row("Export complet (`GET /store`)", "plus haut de la mémoire résidente", highest, busy,
            "%.0f Mio de N-Quads en %.1f s" % (len(dump.body) / MIB, elapsed) if dump.ok else "échec : " + dump.failure())

        if options.updates:
            failed = 0
            for index in range(options.updates):
                text = ("INSERT DATA { <%smesure/%d> <%snote> %d . GRAPH <%sgraphe/mesure> { <%smesure/%d> <%snote> %d } }"
                        % (data["namespace"], index, data["vocabulary"], index, data["namespace"], data["namespace"], index,
                           data["vocabulary"], index))
                failed += 0 if server.update(text).ok else 1
            resident, highest = server.memory()
            row("Écritures", "mémoire résidente après %d mises à jour" % options.updates, resident, busy,
                ("%d en échec ; " % failed if failed else "") + against_rest(resident))
        resident, highest = server.memory()
        row("Fin des mesures", "plus haut de la mémoire résidente du serveur, toutes phases", highest, busy,
            against_rest(highest))
    finally:
        server.stop()

    # Part fixe : le même serveur, le même budget, un magasin vide.
    empty = engines.start(spec, work, os.path.join(work, "vide"), timeout=options.timeout)
    try:
        time.sleep(0.5)
        fixed, _ = empty.memory()
        for _ in range(200):
            empty.query("ASK {}")
        after, _ = empty.memory()
    finally:
        empty.stop()
    row("Part fixe", "serveur sur un magasin vide, au repos", fixed)
    row("Part fixe", "le même après 200 requêtes vides", after)

    out = []
    out.append("# Mémoire résidente en mode disque : budget de %s\n" % mib(budget))
    out.append("> Produit par `bench/disk_memory.py` le %s.\n" % time.strftime("%Y-%m-%d %H:%M"))
    machine = engines.machine()
    out.append("- Machine : %s, %s cœur(s), %s de mémoire, %s." % (machine.get("processeur", "processeur inconnu"),
                                                                    machine.get("cœurs", "?"), machine.get("mémoire", "?"),
                                                                    machine.get("système", "?")))
    out.append("- Exécutable : `%s`." % spec.version())
    out.append("- Jeu de données : %d quads (%s de N-Quads), dont des graphes nommés et des nœuds anonymes." % (
        data["quads"], mib(data["bytes"])))
    out.append("- Fichiers du magasin après chargement : %s, soit **%.1f fois le budget**%s." % (
        mib(files), ratio, "" if ratio >= 10 else " — **moins de dix fois : la mesure ne vérifie pas le critère**"))
    out.append("- Réglages : `--storage-memory %d` (%s), `--memory-limit %d` (%s), `--threads %d` ; %d clients simultanés." % (
        budget, mib(budget), memory_limit, mib(memory_limit), threads, options.clients))
    out.append("- Borne au repos et en chargement : 1,25 × budget + 32 Mio = **%s**. Sous requêtes simultanées, et après "
               "elles, s'y ajoute le plafond par requête (%s) pour chacune des %d requêtes simultanées : **%s**.\n" % (
                   mib(bound), mib(memory_limit), simultaneous, mib(busy)))
    out.append("| Phase | Mesure | Valeur | Borne | Verdict | Remarque |")
    out.append("|---|---|---|---|---|---|")
    for phase, what, value, limit, verdict, note in rows:
        out.append("| %s | %s | %s | %s | %s | %s |" % (phase, what, value, limit, verdict, note))
    out.append("")
    if ratio < 10:
        out.append("**Condition non remplie** : les fichiers pèsent moins de dix fois le budget. Relancer avec plus de "
                   "triplets (`--triples`).")
    elif failures:
        out.append("**Borne dépassée** : %s." % " ; ".join(failures))
    else:
        out.append("**Toutes les bornes sont tenues**, pour des fichiers pesant %.1f fois le budget." % ratio)
    report = "\n".join(out) + "\n"
    sys.stdout.write(report)
    if options.out:
        with open(options.out, "w", encoding="utf-8") as stream:
            stream.write(report)
    if not options.keep:
        shutil.rmtree(work, ignore_errors=True)
    sys.exit(2 if ratio < 10 else (1 if failures else 0))


if __name__ == "__main__":
    main()
