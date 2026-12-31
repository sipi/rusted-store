#!/usr/bin/env python3
"""Le moteur arrière face au moteur incrémental, sur un jeu de type LUBM (voir `bench/lubm.py`).

Le moteur incrémental calcule les triplets déduits une fois, les garde, les tient à jour et les
sauvegarde ; le moteur arrière n'en garde aucun et prouve à la demande ceux qu'un motif demande.
Ce script mesure ce que chacun coûte, là où ils diffèrent :

* une commande `rusted query` sur un magasin fermé : le processus s'ouvre, répond, s'arrête ;
* un serveur : chaque requête, une fois le serveur en régime ;
* une écriture, puis la requête qui la suit ;
* les questions qui demandent tous les triplets déduits ;
* la mémoire.

    python3 bench/backward.py --universities 1 [--storage memory|disk] [--runs 5]
                              [--report fichier.md] [--binary target/release/rusted]

Les réponses des deux moteurs sont comparées : nombre de lignes de chaque requête, et empreinte de
tous les triplets après la suite d'écritures. Bibliothèque standard seulement.
"""

import argparse
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import inference  # noqa: E402
import lubm  # noqa: E402
import maintenance  # noqa: E402

ENGINES = ["incremental", "backward"]
REGIMES = ["rdfs", "rhodf"]
UB, RDF, RDFS = lubm.UB, lubm.RDF, lubm.RDFS

# Questions dont la réponse tient à tous les triplets : sous le moteur arrière, elles font
# calculer la fermeture pour la requête.
WHOLE = [
    ("tous les triplets", "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }"),
    ("tous les types de tous les sujets", f"SELECT (COUNT(*) AS ?n) WHERE {{ ?x <{RDF}type> ?c }}"),
    ("toutes les paires de sous-classes", f"SELECT ?c ?d WHERE {{ ?c <{RDFS}subClassOf> ?d }}"),
    ("toutes les propriétés", f"SELECT ?p WHERE {{ ?p <{RDF}type> <{RDF}Property> }}"),
]
# Questions dont le prédicat est libre, ou qui demandent tous les types d'un sujet : prouvées
# sujet par sujet.
LOOSE = [
    ("tout ce qu'on sait d'un professeur", "SELECT ?p ?o WHERE { <http://www.Department0.University0.edu/FullProfessor0> ?p ?o }"),
    ("tous les types d'un professeur", f"SELECT ?c WHERE {{ <http://www.Department0.University0.edu/FullProfessor0> <{RDF}type> ?c }}"),
    (
        "tout ce qu'on sait des professeurs d'un département",
        f"SELECT ?x ?p ?o WHERE {{ ?x <{UB}worksFor> <http://www.Department0.University0.edu> . ?x ?p ?o }}",
    ),
    ("tous les types de chaque étudiant", f"SELECT (COUNT(*) AS ?n) WHERE {{ ?x <{UB}takesCourse> ?c . ?x <{RDF}type> ?t }}"),
]
# La requête qui suit chaque écriture : une sélective, une qui lit une relation entière.
MEMBERS = lubm.PREFIX + dict((name, text) for name, _, text in lubm.QUERIES)["L5"]
PERSONS = maintenance.PERSONS


def command(binary, store, regime, engine, save, text):
    """Une commande `rusted query` : renvoie (nombre de lignes, durée du processus en secondes)."""
    done, seconds = inference.run(
        [binary, "query", "--location", store, "--entailment", regime, "--entailment-engine", engine,
         "--entailment-save", save, "--entailment-memory", "3G", text]
    )
    if done.returncode != 0:
        raise SystemExit(f"requête impossible sous {engine} : {done.stderr}")
    return max(done.stdout.count("\n") - 1, 0), seconds


def median(values):
    return statistics.median(values)


def measure(options, log):
    work = tempfile.mkdtemp(prefix="rusted-backward-")
    binary = os.path.abspath(options.binary)
    try:
        data = os.path.join(work, "lubm.nt")
        with open(data, "w", encoding="utf-8") as out:
            triples = lubm.generate(out, options.universities, options.seed)
        store = os.path.join(work, "store")
        done, load_seconds = inference.run([binary, "load", "--location", store, "--storage", options.storage, "--no-sync", data])
        if done.returncode != 0:
            raise SystemExit(f"chargement impossible : {done.stderr}")
        log(f"{triples} triplets chargés en {load_seconds:.1f} s")
        measures = {"triples": triples, "load_seconds": load_seconds}

        # ----- une commande, magasin fermé ---------------------------------------------
        # Trois façons : le moteur incrémental sans fichier (il calcule), avec fichier (il
        # relit), le moteur arrière (il prouve). Sans inférence, pour l'échelle.
        saved = os.path.join(work, "store-saved")
        shutil.copytree(store, saved)
        command(binary, saved, "rdfs", "incremental", "on", "ASK { ?s ?p ?o }")
        files = [name for name in os.listdir(saved) if name.startswith("closure-")]
        measures["file_bytes"] = sum(os.path.getsize(os.path.join(saved, name)) for name in files)
        commands = {}
        for name, _, text in lubm.QUERIES:
            row = {}
            for label, location, regime, engine, save in [
                ("simple", store, "simple", "incremental", "off"),
                ("calcul", store, "rdfs", "incremental", "off"),
                ("relecture", saved, "rdfs", "incremental", "on"),
                ("arrière", store, "rdfs", "backward", "off"),
            ]:
                runs = [command(binary, location, regime, engine, save, lubm.PREFIX + text) for _ in range(options.runs)]
                row[label] = (runs[0][0], median([seconds for _, seconds in runs]))
            if row["calcul"][0] != row["arrière"][0] or row["relecture"][0] != row["arrière"][0]:
                raise SystemExit(f"{name} : les moteurs ne rendent pas le même nombre de lignes : {row}")
            commands[name] = row
            log(f"commande {name} : {row}")
        measures["commands"] = commands

        # ----- un serveur -----------------------------------------------------------------
        # Une troisième fois, sous le moteur arrière et un allocateur à deux arènes : la
        # mémoire qu'une requête rend n'y reste pas retenue fil par fil.
        servers = {}
        for label, engine, arenas in [("incremental", "incremental", None), ("backward", "backward", None), ("arenas", "backward", "2")]:
            if arenas:
                os.environ["MALLOC_ARENA_MAX"] = arenas
            try:
                server = maintenance.Server(binary, store, engine, "3G", save="off")
            finally:
                os.environ.pop("MALLOC_ARENA_MAX", None)
            try:
                idle = inference.resident_memory(server.process.pid)
                results = {}
                for regime in REGIMES:
                    _, first = inference.query(server.port, PERSONS, regime, 3600)
                    results[("première", regime)] = first
                    for name, _, text in lubm.QUERIES:
                        count, _ = inference.query(server.port, lubm.PREFIX + text, regime, 3600)
                        times = [inference.query(server.port, lubm.PREFIX + text, regime, 3600)[1] for _ in range(options.runs)]
                        results[(name, regime)] = (count, median(times))
                steady = inference.resident_memory(server.process.pid)
                for title, text in LOOSE + WHOLE:
                    count, _ = inference.query(server.port, text, "rdfs", 3600)
                    times = [inference.query(server.port, text, "rdfs", 3600)[1] for _ in range(options.runs)]
                    results[(title, "rdfs")] = (count, median(times))
                servers[label] = {"results": results, "idle": idle, "steady": steady, "after": inference.resident_memory(server.process.pid)}
                log(f"serveur {label} : mémoire résidente {idle >> 20}, {steady >> 20}, {servers[label]['after'] >> 20} Mio")
            finally:
                server.close()
        for key, value in servers["incremental"]["results"].items():
            other = servers["backward"]["results"][key]
            if isinstance(value, tuple) and value[0] != other[0]:
                raise SystemExit(f"{key} : {value[0]} lignes sous le moteur incrémental, {other[0]} sous le moteur arrière")
        measures["servers"] = servers

        # ----- écrire, puis interroger ----------------------------------------------------
        cycles = {}
        for engine in ENGINES:
            server = maintenance.Server(binary, store, engine, "3G", save="off")
            try:
                inference.query(server.port, PERSONS, "rdfs", 3600)
                inference.query(server.port, MEMBERS, "rdfs", 3600)
                steps = []
                for label, text, reasoned in maintenance.writes():
                    written = maintenance.update(server.port, text, "rdfs" if reasoned else "simple")
                    _, selective = inference.query(server.port, MEMBERS, "rdfs", 3600)
                    _, relation = inference.query(server.port, PERSONS, "rdfs", 3600)
                    steps.append((label, written, selective, relation))
                cycles[engine] = {"steps": steps, "digest": maintenance.digest(server.port, "rdfs")}
                log(f"écritures sous {engine} : {cycles[engine]['digest']}")
            finally:
                server.close()
        if cycles["incremental"]["digest"] != cycles["backward"]["digest"]:
            raise SystemExit(f"après les écritures, les moteurs ne rendent pas les mêmes triplets : {cycles}")
        measures["cycles"] = cycles
        compared = sum(1 for value in servers["incremental"]["results"].values() if isinstance(value, tuple))
        log(
            f"rdfs, moteur arrière et moteur incrémental : mêmes {cycles['backward']['digest'][0]} triplets après les "
            f"écritures, mêmes nombres de lignes pour {compared} requêtes"
        )
        return measures
    finally:
        shutil.rmtree(work, ignore_errors=True)


def milliseconds(seconds):
    value = seconds * 1000
    return f"{value:.0f} ms" if value >= 100 else f"{value:.1f} ms" if value >= 10 else f"{value:.2f} ms"


def report(options, measures):
    spaced = inference.spaced
    lines = [
        f"## {options.universities} université(s), mode {options.storage}",
        "",
        f"Machine : {inference.machine()}. {spaced(measures['triples'])} triplets explicites, chargés en "
        f"{measures['load_seconds']:.1f} s. Durées médianes sur {options.runs} exécutions.",
        "",
        "### Une commande, magasin fermé",
        "",
        "Durée du processus `rusted query`, sous `rdfs` : ouverture du magasin, réponse, arrêt. Le moteur incrémental",
        "calcule les triplets déduits (« calcul », `--entailment-save off`) ou les relit du fichier qu'une commande",
        f"précédente a écrit (« relecture » ; ce fichier pèse {measures['file_bytes'] / 2**20:.1f} Mio) ; le moteur arrière les prouve.",
        "",
        "| Requête | | Réponses | Sans inférence | Incrémental, calcul | Incrémental, relecture | Arrière |",
        "|---|---|---:|---:|---:|---:|---:|",
    ]
    for name, title, _ in lubm.QUERIES:
        row = measures["commands"][name]
        cells = " | ".join(milliseconds(row[label][1]) for label in ("simple", "calcul", "relecture", "arrière"))
        lines.append(f"| {name} | {title} | {spaced(row['arrière'][0])} | {cells} |")
    servers = measures["servers"]
    lines += [
        "",
        "### Un serveur",
        "",
        "Durée de chaque requête, le serveur en régime : sous le moteur incrémental, la fermeture est acquise.",
        "",
        "| Requête | | Réponses | Incrémental, rdfs | Arrière, rdfs | Rapport | Incrémental, rhodf | Arrière, rhodf | Rapport |",
        "|---|---|---:|---:|---:|---:|---:|---:|---:|",
    ]

    def pair(key_name, regime):
        kept = servers["incremental"]["results"][(key_name, regime)]
        proved = servers["backward"]["results"][(key_name, regime)]
        return f"{milliseconds(kept[1])} | {milliseconds(proved[1])} | {proved[1] / kept[1]:.1f}"

    for name, title, _ in lubm.QUERIES:
        count = servers["backward"]["results"][(name, "rdfs")][0]
        lines.append(f"| {name} | {title} | {spaced(count)} | {pair(name, 'rdfs')} | {pair(name, 'rhodf')} |")
    first = {engine: servers[engine]["results"][("première", "rdfs")] for engine in ENGINES}
    lines += [
        "",
        f"Première requête sous `rdfs` (toutes les personnes) : {first['incremental']:.2f} s sous le moteur incrémental, qui",
        f"calcule la fermeture ; {first['backward']:.2f} s sous le moteur arrière.",
        "",
        "### Sujet par sujet, et toute la fermeture",
        "",
        "| Question | Réponses | Incrémental | Arrière | Rapport |",
        "|---|---:|---:|---:|---:|",
    ]
    for title, _ in LOOSE + WHOLE:
        count = servers["backward"]["results"][(title, "rdfs")][0]
        lines.append(f"| {title} | {spaced(count)} | {pair(title, 'rdfs')} |")
    lines += [
        "",
        "### Mémoire résidente du serveur",
        "",
        "Le moteur arrière ne garde rien, mais l'allocateur de la glibc retient, fil par fil, la mémoire que les",
        "requêtes ont rendue ; la troisième colonne est le même serveur lancé avec `MALLOC_ARENA_MAX=2`.",
        "",
        "| | Incrémental | Arrière | Arrière, deux arènes |",
        "|---|---:|---:|---:|",
        "| à l'ouverture | " + " | ".join(f"{servers[label]['idle'] >> 20} Mio" for label in ("incremental", "backward", "arenas")) + " |",
        "| après les requêtes LUBM, sous `rdfs` puis `rhodf` | "
        + " | ".join(f"{servers[label]['steady'] >> 20} Mio" for label in ("incremental", "backward", "arenas")) + " |",
        "| après les questions qui demandent la fermeture | "
        + " | ".join(f"{servers[label]['after'] >> 20} Mio" for label in ("incremental", "backward", "arenas")) + " |",
        "",
        "### Écrire, puis interroger",
        "",
        "Durée de l'écriture, puis de deux requêtes sous `rdfs` : une sélective — les personnes membres d'un",
        "département (L5) — et une qui lit une relation entière — le nombre de personnes.",
        "",
        "| Écriture | Écriture, incr. | Écriture, arrière | L5, incr. | L5, arrière | Personnes, incr. | Personnes, arrière |",
        "|---|---:|---:|---:|---:|---:|---:|",
    ]
    cycles = measures["cycles"]
    for kept, proved in zip(cycles["incremental"]["steps"], cycles["backward"]["steps"]):
        cells = " | ".join(milliseconds(value) for value in (kept[1], proved[1], kept[2], proved[2], kept[3], proved[3]))
        lines.append(f"| {kept[0]} | {cells} |")
    count, _ = cycles["backward"]["digest"]
    lines += [
        "",
        f"Après ces écritures, les deux moteurs rendent les mêmes {spaced(count)} triplets sous `rdfs` (même empreinte).",
    ]
    return "\n".join(lines) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description="Le moteur arrière face au moteur incrémental, sur un jeu de type LUBM.")
    parser.add_argument("--universities", type=int, default=1)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--storage", choices=["memory", "disk"], default="memory")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--binary", default="target/release/rusted")
    parser.add_argument("--report", help="fichier Markdown à compléter (par défaut : la sortie standard)")
    options = parser.parse_args(argv)
    measures = measure(options, lambda message: print(message, file=sys.stderr, flush=True))
    text = report(options, measures)
    if options.report:
        with open(options.report, "a", encoding="utf-8") as out:
            out.write(text + "\n")
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
