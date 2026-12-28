#!/usr/bin/env python3
"""Mesure de la sauvegarde des triplets déduits, sur un jeu de type LUBM (`bench/lubm.py`).

Dans un magasin durable, les triplets déduits sont sauvegardés dans le dossier du magasin
et relus au redémarrage au lieu d'être recalculés. Le script mesure ce que cela coûte et
ce que cela rapporte, sous chaque régime, en deux volets :

* **commandes** — `rusted query` dans un processus neuf : sans inférence ; premier
  calcul, sauvegarde désactivée puis active ; relecture. Puis `rusted checkpoint`, qui
  doit relire les triplets déduits sauvegardés et les réécrire, avec et sans eux ;
* **serveur** — une suite d'écritures qu'aucune requête sous inférence ne sépare, puis un
  arrêt brutal (SIGKILL) et un redémarrage ; sauvegarde désactivée, puis active. Sont
  relevés : la durée des écritures, le nombre de fois où le fichier des triplets déduits
  a été réécrit, le délai avant que le serveur redémarré réponde, et la durée de sa
  première requête sous inférence.

C'est aussi un contrôle de justesse : après le redémarrage, le serveur qui relit ses
triplets déduits et celui qui les recalcule doivent rendre les mêmes triplets ; le script
le vérifie, et échoue sinon.

    python3 bench/restart.py --universities 1 [--storage memory|disk] [--runs 3]
                             [--writes 20] [--batch 2000] [--pause 1] [--storage-memory 16M]
                             [--report fichier.md] [--binary target/release/rusted]

Bibliothèque standard seulement. Les durées dépendent de la machine : le rapport la décrit.
"""

import argparse
import glob
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import inference  # noqa: E402
import lubm  # noqa: E402
import maintenance  # noqa: E402

REGIMES = ["rdfs", "rhodf"]
UB, RDF, EX = lubm.UB, lubm.RDF, maintenance.EX

# La requête des commandes : elle compte les types, déduits pour la plupart.
TYPES = f"SELECT (COUNT(*) AS ?n) WHERE {{ ?x <{RDF}type> ?c }}"
DERIVED = re.compile(r"inférence \S+ sur .* : (\d+) triplets déduits")
RELOADED = re.compile(r"triplets déduits relus du disque : (\d+), pour (\d+) graphes? complétés?, en ([0-9.]+) s")


def students(first, count):
    """Triplets décrivant `count` étudiants nouveaux, numérotés à partir de `first` : trois par étudiant."""
    department = "<http://www.Department0.University0.edu>"
    return " . ".join(
        f'<{EX}r{i}> <{RDF}type> <{UB}GraduateStudent> . <{EX}r{i}> <{UB}memberOf> {department} . <{EX}r{i}> <{UB}name> "r{i}"'
        for i in range(first, first + count)
    )


def closure_files(store):
    """Fichiers de triplets déduits du magasin : nom → (date de modification, taille)."""
    found = {}
    for path in glob.glob(os.path.join(store, "closure-*.bin")):
        try:
            status = os.stat(path)
        except OSError:  # remplacé à l'instant
            continue
        found[os.path.basename(path)] = (status.st_mtime_ns, status.st_size)
    return found


def command(binary, arguments, what):
    """Exécute une commande `rusted` qui doit réussir ; renvoie (sortie, sortie d'erreur, durée en secondes)."""
    done, seconds = inference.run([binary] + arguments)
    if done.returncode != 0:
        raise SystemExit(f"{what} : {done.stderr.strip()}")
    return done.stdout, done.stderr, seconds


def commands(options, binary, base, storage, regime, work):
    """Volet « commandes », sur une copie du magasin : chaque mesure dans un processus neuf."""
    store = os.path.join(work, "commandes")
    shutil.rmtree(store, ignore_errors=True)
    shutil.copytree(base, store)
    location = ["--location", store] + storage
    under = location + ["--entailment", regime, "--entailment-memory", options.memory, "--entailment-stats"]

    plain = statistics.median(command(binary, ["query"] + location + [TYPES], "requête sans inférence")[2] for _ in range(options.runs))
    # Point de contrôle sans triplets déduits : le premier fait le travail en retard, les suivants sont mesurés.
    command(binary, ["checkpoint"] + location, "point de contrôle")
    checkpoint_alone = statistics.median(command(binary, ["checkpoint"] + location, "point de contrôle")[2] for _ in range(options.runs))

    answer, stats, computed = command(binary, ["query"] + under + ["--entailment-save", "off", TYPES], "premier calcul")
    if closure_files(store) or "relus du disque" in stats:
        raise SystemExit(f"{regime} : un fichier a été écrit ou relu alors que la sauvegarde est désactivée")
    saved_answer, stats, saved = command(binary, ["query"] + under + [TYPES], "premier calcul, sauvegardé")
    found = DERIVED.search(stats)
    files = closure_files(store)
    if len(files) != 1 or not found or "relus du disque" in stats:
        raise SystemExit(f"{regime} : le premier calcul n'a pas écrit son fichier ({sorted(files)}) : {stats.strip()}")
    reloads = []
    for _ in range(options.runs):
        reloaded_answer, stats, seconds = command(binary, ["query"] + under + [TYPES], "relecture")
        if "relus du disque" not in stats:
            raise SystemExit(f"{regime} : les triplets déduits n'ont pas été relus : {stats.strip()}")
        if reloaded_answer != answer:
            raise SystemExit(f"{regime} : la réponse relue n'est pas la réponse calculée")
        reloads.append(seconds)
    if saved_answer != answer:
        raise SystemExit(f"{regime} : la sauvegarde change la réponse")

    # Point de contrôle avec triplets déduits sauvegardés : ils le traversent.
    checkpoints = []
    for _ in range(options.runs):
        _, stats, seconds = command(binary, ["checkpoint"] + location + ["--entailment-memory", options.memory], "point de contrôle")
        if "1 graphe complété relu, 1 réécrit" not in stats:
            raise SystemExit(f"{regime} : le point de contrôle n'a pas repris les triplets déduits : {stats.strip()}")
        checkpoints.append(seconds)
    after_answer, stats, _ = command(binary, ["query"] + under + [TYPES], "relecture après le point de contrôle")
    if "relus du disque" not in stats or after_answer != answer:
        raise SystemExit(f"{regime} : les triplets déduits n'ont pas traversé le point de contrôle : {stats.strip()}")
    return {
        "derived": int(found.group(1)),
        "file": next(iter(files.values()))[1],
        "plain": plain,
        "computed": computed,
        "saved": saved,
        "reloaded": statistics.median(reloads),
        "checkpoint_alone": checkpoint_alone,
        "checkpoint": statistics.median(checkpoints),
    }


class Server:
    """Un serveur rusted sur le magasin `store`, qu'il ne copie pas : il peut être tué puis relancé."""

    def __init__(self, binary, store, storage, memory, save):
        self.port = inference.free_port()
        started = time.perf_counter()
        self.process = subprocess.Popen(
            [binary, "serve", "--location", store, "--bind", f"127.0.0.1:{self.port}", "--timeout", "0", "--memory-limit", "0",
             "--entailment-memory", memory, "--entailment-save", save, "--no-sync"] + storage,
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
        )
        deadline = time.monotonic() + 600
        while True:
            try:
                inference.query(self.port, "ASK {}", "simple", 5)
                break
            except (urllib.error.URLError, ConnectionError, OSError):
                if time.monotonic() > deadline or self.process.poll() is not None:
                    said = self.kill().strip()[-400:] or "sans un mot"
                    raise SystemExit(f"le serveur ne répond pas : {said}")
                time.sleep(0.002)
        self.ready = time.perf_counter() - started

    def kill(self):
        """Arrêt brutal : rien n'est écrit en partant. Renvoie ce que le serveur a dit."""
        if self.process.poll() is None:
            self.process.kill()
        return self.process.communicate(timeout=60)[1]


def sustained(options, binary, base, storage, regime, save, work, last):
    """Volet « serveur », une exécution : écritures soutenues, arrêt brutal, redémarrage.

    `last` : c'est la dernière exécution, celle dont les triplets sont comparés.
    """
    store = os.path.join(work, f"serveur-{save}")
    shutil.rmtree(store, ignore_errors=True)
    shutil.copytree(base, store)
    server = Server(binary, store, storage, options.memory, save)
    try:
        _, first = inference.query(server.port, maintenance.PERSONS, regime, 3600)
        # Le fichier des triplets déduits est écrit quand la réponse arrive, mais le système
        # n'a pas fini de le porter sur le disque (`--no-sync`) : la pause évite que les
        # écritures mesurées commencent pendant qu'il le fait.
        if save == "on" and not closure_files(store):
            raise SystemExit(f"{regime} : le premier calcul n'a pas écrit son fichier")
        time.sleep(options.pause)
        seen, rewrites, durations = closure_files(store), 0, []
        for step in range(options.writes):
            text = f"INSERT DATA {{ {students(step * options.batch, options.batch)} }}"
            durations.append(maintenance.update(server.port, text, "simple"))
            now = closure_files(store)
            rewrites += now != seen
            seen = now
    finally:
        # L'arrêt suit la dernière écriture acquittée : aucune requête n'a redemandé les triplets déduits.
        server.kill()
    files = closure_files(store)
    server = Server(binary, store, storage, options.memory, save)
    try:
        _, restart_first = inference.query(server.port, maintenance.PERSONS, regime, 3600)
        digest = maintenance.digest(server.port, regime) if last else None
    finally:
        said = server.kill()
    reloaded = RELOADED.search(said)
    if (save == "on") != bool(reloaded) or (save == "on") != bool(files):
        raise SystemExit(f"{regime}, sauvegarde {save} : fichiers {sorted(files)} ; le serveur redémarré a dit : {said.strip()}")
    return {
        "first": first,
        "writes": durations,
        "rewrites": rewrites,
        "file": max((size for _, size in files.values()), default=0),
        "ready": server.ready,
        "reload": float(reloaded.group(3)) if reloaded else None,
        "reloaded": int(reloaded.group(1)) if reloaded else None,
        "restart_first": restart_first,
        "digest": digest,
    }


def summarize(runs):
    """Résumé des exécutions du volet « serveur » : médianes, et le condensé de la dernière."""
    median = statistics.median
    reloads = [run["reload"] for run in runs if run["reload"] is not None]
    return {
        "total": median(sum(run["writes"]) for run in runs),
        "typical": median(median(run["writes"]) for run in runs),
        "longest": median(max(run["writes"]) for run in runs),
        "rewrites": sorted({run["rewrites"] for run in runs}),
        "file": max(run["file"] for run in runs),
        "ready": median(run["ready"] for run in runs),
        "reload": median(reloads) if reloads else None,
        "restart_first": median(run["restart_first"] for run in runs),
        "digest": runs[-1]["digest"],
    }


def measure(options, log):
    work = tempfile.mkdtemp(prefix="rusted-restart-")
    binary = os.path.abspath(options.binary)
    storage = ["--storage-memory", options.storage_memory] if options.storage == "disk" and options.storage_memory else []
    try:
        data = os.path.join(work, "lubm.nt")
        with open(data, "w", encoding="utf-8") as out:
            triples = lubm.generate(out, options.universities, options.seed)
        base = os.path.join(work, "store")
        _, _, seconds = command(binary, ["load", "--location", base, "--storage", options.storage, "--no-sync"] + storage + [data], "chargement")
        log(f"{triples} triplets chargés en {seconds:.1f} s")
        results = {}
        for regime in REGIMES:
            results[(regime, "commandes")] = commands(options, binary, base, storage, regime, work)
            log(f"{regime}, commandes : {results[(regime, 'commandes')]}")
            for save in ("off", "on"):
                runs = [sustained(options, binary, base, storage, regime, save, work, last == options.runs - 1) for last in range(options.runs)]
                results[(regime, save)] = run = summarize(runs)
                log(
                    f"{regime}, sauvegarde {save} : écritures {run['total']:.2f} s, fichier réécrit {times(run['rewrites'])} ; "
                    f"redémarrage prêt en {run['ready']:.2f} s, première requête sous inférence {run['restart_first']:.3f} s"
                )
            # Justesse : mêmes écritures, mêmes triplets, qu'ils soient relus ou recalculés.
            recomputed, reloaded = (results[(regime, save)]["digest"] for save in ("off", "on"))
            if recomputed != reloaded:
                raise SystemExit(
                    f"{regime} : après le redémarrage, les triplets relus ne sont pas les triplets recalculés "
                    f"({reloaded[0]} lignes contre {recomputed[0]})"
                )
            log(f"{regime} : mêmes {reloaded[0]} triplets après le redémarrage, relus ou recalculés")
        return {"triples": triples, "results": results}
    finally:
        shutil.rmtree(work, ignore_errors=True)


def mebibytes(size):
    return f"{size / 2**20:.1f} Mio"


def times(counts):
    """« 1 fois », « 5 à 7 fois » : nombres de réécritures relevés d'une exécution à l'autre."""
    return f"{counts[0]} fois" if len(counts) == 1 else f"{counts[0]} à {counts[-1]} fois"


def report(options, measures):
    duration, spaced = maintenance.duration, inference.spaced
    results = measures["results"]
    setting = f", budget du stockage {options.storage_memory}" if options.storage == "disk" and options.storage_memory else ""
    lines = [
        f"## {options.universities} université(s), mode {options.storage}{setting}",
        "",
        f"Machine : {inference.machine()}. {spaced(measures['triples'])} triplets explicites.",
        "",
        "### Commandes : calcul, sauvegarde, relecture",
        "",
        f"Chaque mesure est la durée d'un processus `rusted` entier, ouverture du magasin comprise ; médianes sur "
        f"{options.runs} exécution(s), sauf les deux premiers calculs, faits une fois.",
        "",
        "| Régime | Triplets déduits | Fichier | Requête sans inférence | Premier calcul, sans sauvegarde | Premier calcul, sauvegardé |"
        " Requête suivante : relecture | Point de contrôle, sans triplets déduits | avec |",
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for regime in REGIMES:
        row = results[(regime, "commandes")]
        lines.append(
            f"| {regime} | {spaced(row['derived'])} | {mebibytes(row['file'])} | {duration(row['plain'])} | {duration(row['computed'])} | "
            f"{duration(row['saved'])} | {duration(row['reloaded'])} | {duration(row['checkpoint_alone'])} | {duration(row['checkpoint'])} |"
        )
    lines += [
        "",
        "### Serveur : écritures soutenues, arrêt brutal, redémarrage",
        "",
        f"{options.writes} écritures de {spaced(3 * options.batch)} triplets, sans requête sous inférence entre elles ; le serveur est "
        "tué (SIGKILL) dès la dernière acquittée, puis relancé. « Prêt en » : du lancement à la première réponse. "
        f"Médianes sur {options.runs} exécution(s).",
        "",
        "| Régime | Sauvegarde | Écritures : total | médiane | la plus longue | Fichier réécrit | À l'arrêt, fichier de |"
        " Redémarrage : prêt en | dont relecture | Première requête sous inférence |",
        "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for regime in REGIMES:
        for save, label in (("off", "désactivée"), ("on", "active")):
            row = results[(regime, save)]
            lines.append(
                f"| {regime} | {label} | {duration(row['total'])} | {duration(row['typical'])} | "
                f"{duration(row['longest'])} | {times(row['rewrites'])} | {mebibytes(row['file']) if row['file'] else '—'} | "
                f"{duration(row['ready'])} | {duration(row['reload']) if row['reload'] is not None else '—'} | {duration(row['restart_first'])} |"
            )
    lines.append("")
    for regime in REGIMES:
        count = results[(regime, "on")]["digest"][0]
        lines.append(
            f"Sous `{regime}`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés "
            f"rendent les mêmes {spaced(count)} triplets, explicites et déduits."
        )
    return "\n".join(lines) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description="Sauvegarde et relecture des triplets déduits sur un jeu de type LUBM.")
    parser.add_argument("--universities", type=int, default=1)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--storage", choices=["memory", "disk"], default="memory")
    parser.add_argument("--storage-memory", default="", help="mode disk : budget mémoire du stockage (par défaut : celui de l'exécutable)")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--writes", type=int, default=20, help="nombre d'écritures de la suite")
    parser.add_argument("--batch", type=int, default=2000, help="étudiants ajoutés par écriture (trois triplets chacun)")
    parser.add_argument("--pause", type=float, default=1.0, help="secondes d'attente entre le premier calcul et les écritures")
    parser.add_argument("--memory", default="3G", help="plafond de la mémoire des triplets déduits")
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
