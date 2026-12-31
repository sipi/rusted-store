#!/usr/bin/env python3
"""Mesure du coût de l'inférence sur un jeu de type LUBM (voir `bench/lubm.py`).

Pour un nombre d'universités donné : chargement ; calcul de la fermeture sous chaque
régime (triplets déduits, tours, durée, mémoire) ; puis, par requête et par régime,
nombre de réponses et durée médiane une fois la fermeture acquise.

    python3 bench/inference.py --universities 1 [--storage memory|disk] [--runs 7]
                               [--engine incremental|reference]
                               [--report fichier.md] [--binary target/release/rusted]

`--engine reference` mesure la version simple de l'inférence — point fixe naïf, recalculé
après chaque écriture ; sans cette option, c'est le moteur par défaut de l'exécutable.

Bibliothèque standard seulement. Les durées dépendent de la machine : le rapport la décrit.
"""

import argparse
import os
import re
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import lubm  # noqa: E402

REGIMES = ["simple", "rdfs", "rhodf"]
STATS = re.compile(r"inférence (\S+) sur .* : (\d+) triplets déduits, plus (\d+) de la base du régime ; (\d+) tours, ([0-9.]+) s, ([0-9.]+) Mio")
# Moteur arrière : il n'y a pas de fermeture, mais le relevé du graphe.
SURVEY = re.compile(r"inférence (\S+) sur .* : aucun triplet déduit gardé, preuves à la demande ; relevé en ([0-9.]+) s, ([0-9.]+) Mio")


def run(command, **more):
    started = time.perf_counter()
    done = subprocess.run(command, capture_output=True, text=True, **more)
    return done, time.perf_counter() - started


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def resident_memory(pid):
    """Mémoire résidente d'un processus, en octets (Linux) ; 0 si elle est inconnue."""
    try:
        with open(f"/proc/{pid}/status", encoding="ascii") as status:
            for line in status:
                if line.startswith("VmRSS:"):
                    return int(line.split()[1]) * 1024
    except OSError:
        pass
    return 0


def machine():
    cores = os.cpu_count() or 0
    memory = 0
    try:
        with open("/proc/meminfo", encoding="ascii") as info:
            memory = int(info.readline().split()[1]) * 1024
    except OSError:
        pass
    return f"{cores} cœurs, {memory / 2**30:.1f} Gio de mémoire"


def query(port, text, regime, timeout):
    """Exécute une requête ; renvoie (nombre de lignes de résultat, durée en secondes)."""
    parameters = urllib.parse.urlencode({"query": text, "entailment": regime})
    request = urllib.request.Request(f"http://127.0.0.1:{port}/sparql?{parameters}", headers={"Accept": "text/csv"})
    started = time.perf_counter()
    with urllib.request.urlopen(request, timeout=timeout) as response:
        body = response.read()
    elapsed = time.perf_counter() - started
    return max(body.count(b"\n") - 1, 0), elapsed


def measure(options, log):
    work = tempfile.mkdtemp(prefix="rusted-inference-")
    binary = os.path.abspath(options.binary)
    try:
        data = os.path.join(work, "lubm.nt")
        with open(data, "w", encoding="utf-8") as out:
            triples = lubm.generate(out, options.universities, options.seed)
        log(f"{triples} triplets générés ({os.path.getsize(data) / 2**20:.1f} Mio)")
        store = os.path.join(work, "store")
        done, load_seconds = run([binary, "load", "--location", store, "--storage", options.storage, "--no-sync", data])
        if done.returncode != 0:
            raise SystemExit(f"chargement impossible : {done.stderr}")
        log(f"chargé en {load_seconds:.1f} s")

        # Calcul de la fermeture, à froid, dans un processus par régime. Les triplets
        # déduits ne sont pas sauvegardés : c'est leur calcul qui est mesuré ici, non leur
        # relecture (voir `restart.py`).
        engine = ["--entailment-save", "off"] + (["--entailment-engine", options.engine] if options.engine else [])
        closures = {}
        for regime in REGIMES[1:]:
            done, seconds = run(
                [binary, "query", "--location", store, "--entailment", regime, "--entailment-memory", options.memory,
                 "--entailment-stats"] + engine + ["ASK { ?s ?p ?o }"]
            )
            found = STATS.search(done.stderr)
            survey = SURVEY.search(done.stderr)
            if done.returncode == 0 and survey and not found:
                closures[regime] = {
                    "derived": 0, "base": 0, "rounds": 0, "seconds": float(survey.group(2)),
                    "mebibytes": float(survey.group(3)), "process_seconds": seconds,
                }
                log(f"relevé {regime} : {closures[regime]}")
                continue
            if done.returncode != 0 or not found:
                raise SystemExit(f"fermeture {regime} impossible : {done.stderr}")
            closures[regime] = {
                "derived": int(found.group(2)),
                "base": int(found.group(3)),
                "rounds": int(found.group(4)),
                "seconds": float(found.group(5)),
                "mebibytes": float(found.group(6)),
                "process_seconds": seconds,
            }
            log(f"fermeture {regime} : {closures[regime]}")

        # Requêtes, par un serveur qui garde les fermetures.
        port = free_port()
        server = subprocess.Popen(
            [binary, "serve", "--location", store, "--bind", f"127.0.0.1:{port}", "--timeout", "0", "--memory-limit", "0",
             "--entailment-memory", options.memory, "--read-only"] + engine,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            deadline = time.time() + 120
            while True:
                try:
                    query(port, "ASK {}", "simple", 5)
                    break
                except (urllib.error.URLError, ConnectionError, OSError):
                    if time.time() > deadline or server.poll() is not None:
                        raise SystemExit("le serveur ne répond pas")
                    time.sleep(0.2)
            memory = {"simple": resident_memory(server.pid)}
            results = {}
            for regime in REGIMES:
                # La première requête sous un régime calcule la fermeture.
                _, first = query(port, "ASK { ?s ?p ?o }", regime, 3600)
                for name, _, text in lubm.QUERIES:
                    count, _ = query(port, lubm.PREFIX + text, regime, 3600)
                    times = [query(port, lubm.PREFIX + text, regime, 3600)[1] for _ in range(options.runs)]
                    results[(name, regime)] = (count, statistics.median(times))
                memory[regime] = resident_memory(server.pid)
                log(f"{regime} : première requête {first:.2f} s, mémoire résidente {memory[regime] / 2**20:.0f} Mio")
        finally:
            server.terminate()
            server.wait(timeout=30)
        return {"triples": triples, "load_seconds": load_seconds, "closures": closures, "results": results, "memory": memory}
    finally:
        shutil.rmtree(work, ignore_errors=True)


def spaced(number):
    """Entier écrit avec une espace entre les milliers."""
    return f"{number:,}".replace(",", " ")


def report(options, measures):
    lines = [
        f"## {options.universities} université(s), mode {options.storage}",
        "",
        f"Machine : {machine()}. {spaced(measures['triples'])} triplets explicites, chargés en "
        f"{measures['load_seconds']:.1f} s. Durées médianes sur {options.runs} exécutions."
        + (f" Moteur d'inférence : {options.engine}." if options.engine else ""),
        "",
        "### Calcul des triplets déduits",
        "",
        "| Régime | Triplets déduits | Tours | Durée du calcul | Mémoire des déduits | Mémoire résidente du serveur |",
        "|---|---:|---:|---:|---:|---:|",
        f"| simple | — | — | — | — | {measures['memory']['simple'] / 2**20:.0f} Mio |",
    ]
    for regime in REGIMES[1:]:
        closure = measures["closures"][regime]
        lines.append(
            f"| {regime} | {spaced(closure['derived'])} | {closure['rounds']} | {closure['seconds']:.2f} s | "
            f"{closure['mebibytes']:.1f} Mio | {measures['memory'][regime] / 2**20:.0f} Mio |"
        )
    lines += [
        "",
        "La mémoire résidente est relevée après les requêtes du régime ; les régimes se suivent dans le même",
        "processus, qui garde les fermetures des précédents.",
        "",
        "### Requêtes, fermeture acquise",
        "",
        "| Requête | | Réponses simple | Réponses rdfs | Réponses rhodf | Durée simple | Durée rdfs | Durée rhodf |",
        "|---|---|---:|---:|---:|---:|---:|---:|",
    ]
    for name, title, _ in lubm.QUERIES:
        cells = [measures["results"][(name, regime)] for regime in REGIMES]
        counts = " | ".join(spaced(count) for count, _ in cells)
        times = " | ".join(f"{seconds * 1000:.2f} ms" for _, seconds in cells)
        lines.append(f"| {name} | {title} | {counts} | {times} |")
    return "\n".join(lines) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description="Coût de l'inférence sur un jeu de type LUBM.")
    parser.add_argument("--universities", type=int, default=1)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--storage", choices=["memory", "disk"], default="memory")
    parser.add_argument("--runs", type=int, default=7)
    parser.add_argument("--memory", default="3G", help="plafond de la mémoire des triplets déduits")
    parser.add_argument("--engine", choices=["incremental", "reference", "backward"], help="moteur d'inférence (par défaut : celui de l'exécutable)")
    parser.add_argument("--binary", default="target/release/rusted")
    parser.add_argument("--report", help="fichier Markdown à écrire (par défaut : la sortie standard)")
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
