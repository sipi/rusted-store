#!/usr/bin/env python3
"""Mesure de la tenue à jour des triplets déduits, sur un jeu de type LUBM (`bench/lubm.py`).

Un serveur reçoit une suite d'écritures ; après chacune, une requête sous inférence
demande les triplets déduits, que le magasin doit avoir remis à jour. La suite est jouée
sous les deux moteurs d'inférence :

* `reference` — les triplets déduits sont recalculés de zéro après chaque écriture ;
* `incremental` — ils sont mis à jour à partir de ce que l'écriture a changé.

Sont relevés, par moteur et par régime : la durée du premier calcul, puis, pour chaque
écriture, sa durée et celle de la requête qui la suit. À la fin de la suite, les deux
serveurs doivent rendre les mêmes triplets : le script le vérifie, et échoue sinon.

    python3 bench/maintenance.py --universities 1 [--storage memory|disk] [--runs 3] [--save on|off]
                                 [--report fichier.md] [--binary target/release/rusted]

Sous le moteur incrémental, le serveur sauvegarde ses triplets déduits dans le dossier du
magasin, comme il le fait par défaut ; `--save off` l'en empêche, pour mesurer la tenue à
jour seule (la sauvegarde elle-même se mesure avec `restart.py`).

Bibliothèque standard seulement. Les durées dépendent de la machine : le rapport la décrit.
"""

import argparse
import hashlib
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import inference  # noqa: E402
import lubm  # noqa: E402

ENGINES = ["reference", "incremental"]
REGIMES = ["rdfs", "rhodf"]
UB, RDF, RDFS = lubm.UB, lubm.RDF, lubm.RDFS
EX = "http://exemple.org/"

# La requête qui suit chaque écriture : elle lit des triplets déduits pour l'essentiel.
PERSONS = f"SELECT (COUNT(*) AS ?n) WHERE {{ ?x <{RDF}type> <{UB}Person> }}"
EVERYTHING = "SELECT ?s ?p ?o WHERE { ?s ?p ?o }"


def students(count):
    """Triplets décrivant `count` étudiants nouveaux : trois par étudiant."""
    department = "<http://www.Department0.University0.edu>"
    return " . ".join(
        f'<{EX}e{i}> <{RDF}type> <{UB}GraduateStudent> . <{EX}e{i}> <{UB}memberOf> {department} . <{EX}e{i}> <{UB}name> "e{i}"'
        for i in range(count)
    )


def writes():
    """La suite d'écritures : (libellé, mise à jour, vrai si sa clause WHERE lit des triplets déduits)."""
    subclass = f"<{UB}GraduateStudent> <{RDFS}subClassOf> <{UB}Student>"
    domain = f"<{UB}memberOf> <{RDFS}domain> <{UB}Person>"
    seen = f"?x <{EX}vu> true"
    chairs = f"?x <{RDF}type> <{UB}Professor> . ?x <{UB}headOf> ?d"
    series = []
    for count in (1, 1000, 10000):
        triples = "3 triplets" if count == 1 else f"{inference.spaced(3 * count)} triplets"
        series.append((f"ajout de {triples} (étudiants nouveaux)", f"INSERT DATA {{ {students(count)} }}", False))
        series.append((f"retrait de ces {triples}", f"DELETE DATA {{ {students(count)} }}", False))
    series += [
        ("retrait d'une sous-classe du schéma", f"DELETE DATA {{ {subclass} }}", False),
        ("ajout de cette sous-classe", f"INSERT DATA {{ {subclass} }}", False),
        ("retrait d'un domaine du schéma", f"DELETE DATA {{ {domain} }}", False),
        ("ajout de ce domaine", f"INSERT DATA {{ {domain} }}", False),
        ("INSERT … WHERE sur des triplets déduits", f"INSERT {{ {seen} }} WHERE {{ {chairs} }}", True),
        ("DELETE … WHERE sur des triplets déduits", f"DELETE {{ {seen} }} WHERE {{ {chairs} }}", True),
    ]
    return series


def update(port, text, regime, timeout=3600):
    """Exécute une mise à jour, clauses WHERE évaluées sous `regime` ; renvoie sa durée en secondes."""
    data = urllib.parse.urlencode({"update": text, "entailment": regime}).encode()
    request = urllib.request.Request(f"http://127.0.0.1:{port}/update", data=data)
    started = time.perf_counter()
    with urllib.request.urlopen(request, timeout=timeout) as response:
        response.read()
    return time.perf_counter() - started


def digest(port, regime, timeout=3600):
    """Empreinte de tous les triplets que le serveur rend sous `regime` : leur nombre, et la
    somme des empreintes de chacun — elle ne dépend pas de l'ordre des lignes."""
    parameters = urllib.parse.urlencode({"query": EVERYTHING, "entailment": regime})
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/sparql?{parameters}", headers={"Accept": "text/tab-separated-values"}
    )
    count, total = 0, 0
    with urllib.request.urlopen(request, timeout=timeout) as response:
        response.readline()  # en-tête
        for line in response:
            count += 1
            total = (total + int.from_bytes(hashlib.blake2b(line, digest_size=8).digest(), "big")) % (1 << 64)
    return count, total


class Server:
    """Un serveur rusted sur une copie du magasin, sous un moteur d'inférence."""

    def __init__(self, binary, source, engine, memory, save="on"):
        self.directory = tempfile.mkdtemp(prefix="rusted-maintenance-")
        self.store = os.path.join(self.directory, "store")
        shutil.copytree(source, self.store)
        self.port = inference.free_port()
        self.process = subprocess.Popen(
            [binary, "serve", "--location", self.store, "--bind", f"127.0.0.1:{self.port}", "--timeout", "0",
             "--memory-limit", "0", "--entailment-memory", memory, "--entailment-engine", engine,
             "--entailment-save", save, "--no-sync"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        deadline = time.time() + 120
        while True:
            try:
                inference.query(self.port, "ASK {}", "simple", 5)
                break
            except (urllib.error.URLError, ConnectionError, OSError):
                if time.time() > deadline or self.process.poll() is not None:
                    self.close()
                    raise SystemExit("le serveur ne répond pas")
                time.sleep(0.2)

    def close(self):
        if self.process.poll() is None:
            self.process.terminate()
            self.process.wait(timeout=30)
        shutil.rmtree(self.directory, ignore_errors=True)


def series(binary, source, engine, regime, memory, save="on"):
    """Joue la suite d'écritures sous un moteur et un régime. Renvoie la durée de la première
    requête, puis, par écriture, (durée de l'écriture, durée de la requête suivante), la durée
    de la requête sans écriture, l'empreinte finale et la mémoire résidente du serveur."""
    server = Server(binary, source, engine, memory, save)
    try:
        _, first = inference.query(server.port, PERSONS, regime, 3600)
        steady = statistics.median(inference.query(server.port, PERSONS, regime, 3600)[1] for _ in range(5))
        steps = []
        for _, text, reasoned in writes():
            written = update(server.port, text, regime if reasoned else "simple")
            _, read = inference.query(server.port, PERSONS, regime, 3600)
            steps.append((written, read))
        return {
            "first": first,
            "steady": steady,
            "steps": steps,
            "digest": digest(server.port, regime),
            "memory": inference.resident_memory(server.process.pid),
        }
    finally:
        server.close()


def measure(options, log):
    work = tempfile.mkdtemp(prefix="rusted-maintenance-")
    binary = os.path.abspath(options.binary)
    try:
        data = os.path.join(work, "lubm.nt")
        with open(data, "w", encoding="utf-8") as out:
            triples = lubm.generate(out, options.universities, options.seed)
        store = os.path.join(work, "store")
        done, seconds = inference.run([binary, "load", "--location", store, "--storage", options.storage, "--no-sync", data])
        if done.returncode != 0:
            raise SystemExit(f"chargement impossible : {done.stderr}")
        log(f"{triples} triplets chargés en {seconds:.1f} s")
        results = {}
        for regime in REGIMES:
            for engine in ENGINES:
                runs = [series(binary, store, engine, regime, options.memory, options.save) for _ in range(options.runs)]
                digests = {run["digest"] for run in runs}
                if len(digests) != 1:
                    raise SystemExit(f"{engine}, {regime} : les exécutions ne rendent pas les mêmes triplets")
                results[(regime, engine)] = {
                    "first": statistics.median(run["first"] for run in runs),
                    "steady": statistics.median(run["steady"] for run in runs),
                    "steps": [
                        tuple(statistics.median(run["steps"][index][part] for run in runs) for part in (0, 1))
                        for index in range(len(writes()))
                    ],
                    "digest": digests.pop(),
                    "memory": statistics.median(run["memory"] for run in runs),
                }
                log(f"{regime}, {engine} : première requête {results[(regime, engine)]['first']:.2f} s")
            # Justesse : mêmes écritures, mêmes triplets, quel que soit le moteur.
            reference, incremental = (results[(regime, engine)]["digest"] for engine in ENGINES)
            if reference != incremental:
                raise SystemExit(
                    f"{regime} : les deux moteurs ne rendent pas les mêmes triplets après les écritures "
                    f"({reference[0]} lignes contre {incremental[0]})"
                )
            log(f"{regime} : mêmes {reference[0]} triplets sous les deux moteurs")
        return {"triples": triples, "results": results}
    finally:
        shutil.rmtree(work, ignore_errors=True)


def duration(seconds):
    """Durée écrite à trois chiffres significatifs au plus : en secondes ou en millisecondes."""
    if seconds >= 1:
        return f"{seconds:.2f} s"
    milliseconds = seconds * 1000
    return f"{milliseconds:.0f} ms" if milliseconds >= 100 else f"{milliseconds:.1f} ms"


def report(options, measures):
    results = measures["results"]
    lines = [
        f"## {options.universities} université(s), mode {options.storage}",
        "",
        f"Machine : {inference.machine()}. {inference.spaced(measures['triples'])} triplets explicites. "
        f"Durées médianes sur {options.runs} exécution(s) de la suite, chacune sur une copie neuve du magasin."
        + ("" if options.save == "on" else " Triplets déduits non sauvegardés (`--entailment-save off`)."),
        "",
        "### Premier calcul, et requête sans écriture",
        "",
        "| Régime | Triplets rendus | Premier calcul : référence | Premier calcul : incrémental | Requête, triplets déduits à jour |"
        " Mémoire du serveur : référence | incrémental |",
        "|---|---:|---:|---:|---:|---:|---:|",
    ]
    for regime in REGIMES:
        reference, incremental = (results[(regime, engine)] for engine in ENGINES)
        lines.append(
            f"| {regime} | {inference.spaced(incremental['digest'][0])} | {duration(reference['first'])} | "
            f"{duration(incremental['first'])} | {duration(incremental['steady'])} | "
            f"{reference['memory'] / 2**20:.0f} Mio | {incremental['memory'] / 2**20:.0f} Mio |"
        )
    lines += [
        "",
        "« Triplets rendus » : explicites et déduits, à la fin de la suite d'écritures — le même ensemble sous les",
        "deux moteurs, vérifié triplet pour triplet. La mémoire résidente est relevée à la fin de la suite.",
        "",
        "### Requête qui suit une écriture",
        "",
        "Durée de la première requête sous inférence après chaque écriture : c'est elle qui remet les triplets",
        "déduits à jour. Entre parenthèses, la durée de l'écriture elle-même quand sa clause `WHERE` lit des",
        "triplets déduits.",
        "",
        "| Écriture | rdfs : référence | rdfs : incrémental | rhodf : référence | rhodf : incrémental |",
        "|---|---:|---:|---:|---:|",
    ]
    for index, (label, _, reasoned) in enumerate(writes()):
        cells = []
        for regime in REGIMES:
            for engine in ENGINES:
                written, read = results[(regime, engine)]["steps"][index]
                cells.append(f"{duration(read)} ({duration(written)})" if reasoned else duration(read))
        lines.append(f"| {label} | " + " | ".join(cells) + " |")
    return "\n".join(lines) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description="Tenue à jour des triplets déduits sur un jeu de type LUBM.")
    parser.add_argument("--universities", type=int, default=1)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--storage", choices=["memory", "disk"], default="memory")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--memory", default="3G", help="plafond de la mémoire des triplets déduits")
    parser.add_argument(
        "--save", choices=["on", "off"], default="on",
        help="sauvegarde des triplets déduits dans le dossier du magasin (par défaut : on, comme l'exécutable)",
    )
    parser.add_argument("--binary", default="target/release/rusted")
    parser.add_argument("--report", help="fichier Markdown à compléter (par défaut : la sortie standard)")
    options = parser.parse_args(argv)
    measures = measure(options, lambda message: print(message, file=sys.stderr, flush=True))
    text = report(options, measures)
    if options.report:
        with open(options.report, "a", encoding="utf-8") as out:
            out.write(text + "\n")
    else:
        print(text)


if __name__ == "__main__":
    main()
