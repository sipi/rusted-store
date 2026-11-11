"""Mesures de performance : chargement, ouverture, mémoire, requêtes, débit, mises à jour.

Chaque moteur est mesuré seul sur la machine, dans son mode durable, avec sa
configuration par défaut. Le même client HTTP, les mêmes requêtes et les mêmes
paramètres servent pour tous ; le résultat de chaque requête est condensé en une
empreinte, comparée ensuite entre moteurs : un temps n'a de sens que si les réponses
sont les mêmes.
"""
import hashlib
import multiprocessing
import os
import random
import shutil
import time

from . import corpus, engines
from .datagen import NS

COUNT_ALL = "SELECT (COUNT(*) AS ?n) WHERE { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }"


def median(values):
    ordered = sorted(values)
    if not ordered:
        return None
    middle = len(ordered) // 2
    return ordered[middle] if len(ordered) % 2 else (ordered[middle - 1] + ordered[middle]) / 2.0


def percentile(values, share):
    ordered = sorted(values)
    if not ordered:
        return None
    return ordered[min(len(ordered) - 1, int(round(share * (len(ordered) - 1))))]


def digest(outcome, ordered):
    """Empreinte d'un résultat canonique (ordre des lignes ignoré sauf requête ordonnée)."""
    if outcome.kind == "boolean":
        return "booléen %s" % outcome.value
    if outcome.kind == "rows":
        lines = [repr(row) for row in outcome.value]
        if not ordered:
            lines.sort()
    else:
        lines = sorted("%r x%d" % item for item in outcome.value.items())
    return hashlib.sha1("\n".join(lines).encode("utf-8")).hexdigest()[:16]


def _client(port, path, texts, seconds, seed, results):
    """Un client du test de débit : enchaîne des requêtes tirées au hasard pendant `seconds`."""
    client = engines.Client(port, 120)
    rng = random.Random(seed).random
    headers = {"Content-Type": "application/sparql-query", "Accept": engines.JSON_RESULTS}
    done = failed = 0
    end = time.perf_counter() + seconds
    while time.perf_counter() < end:
        response = client.request("POST", path, texts[int(rng() * len(texts))], headers)
        done += 1
        failed += not response.ok
    client.close()
    results.put((done, failed))


def throughput(server, texts, clients, seconds):
    """Requêtes servies par seconde à `clients` clients simultanés."""
    results = multiprocessing.Queue()
    workers = [multiprocessing.Process(target=_client, args=(server.port, server.spec.query_path, texts, seconds,
                                                              "client-%d" % number, results))
               for number in range(clients)]
    begin = time.perf_counter()
    for worker in workers:
        worker.start()
    totals = [results.get(timeout=seconds + 300) for _ in workers]
    for worker in workers:
        worker.join()
    elapsed = time.perf_counter() - begin
    done, failed = sum(item[0] for item in totals), sum(item[1] for item in totals)
    return {"clients": clients, "seconds": elapsed, "requests": done, "failed": failed, "per_second": done / elapsed}


def measure(spec, data, queries, workdir, options, log):
    """Mesure un moteur sur le jeu de données `data` ; rend un dictionnaire de résultats."""
    result = {"queries": {}, "durable": spec.durable}
    location = os.path.join(workdir, "magasin-%s" % spec.name)
    shutil.rmtree(location, ignore_errors=True)
    if spec.durable:
        log("  %s : chargement en masse…" % spec.name)
        seconds, peak = engines.bulk_load(spec, location, data["files"])
        result.update(load_seconds=seconds, load_peak=peak, load_rate=data["quads"] / seconds,
                      disk=engines.directory_size(location), load_mode="commande de chargement")
        log("  %s : chargé en %.1f s ; ouverture…" % (spec.name, seconds))
        server = engines.start(spec, workdir, location, timeout=options["timeout"])
        result["startup"] = server.startup_seconds
    else:
        # Moteur sans stockage : les fichiers sont envoyés au serveur par HTTP.
        log("  %s : chargement par HTTP…" % spec.name)
        server = engines.start(spec, workdir, None, timeout=options["timeout"])
        seconds = 0.0
        for path in data["files"]:
            with open(path, "rb") as stream:
                sent = server.send_data(stream.read(), engines.NQUADS)
            if not sent.ok:
                server.stop()
                raise RuntimeError("%s : chargement refusé : %s" % (spec.name, sent.failure()))
            seconds += sent.seconds
        result.update(load_seconds=seconds, load_peak=None, load_rate=data["quads"] / seconds, disk=None,
                      startup=None, load_mode="envoi par HTTP")
        log("  %s : chargé en %.1f s" % (spec.name, seconds))
    try:
        result["memory_start"] = server.memory()[0]
        counted = corpus.run(server, COUNT_ALL)
        result["quads"] = counted.value[0][0][1][2] if counted.kind == "rows" and counted.value else None
        names = corpus.blank_node_names(server)
        mix = []
        for query in queries:
            if query.flag("rdf12") and not data.get("rdf12"):
                continue
            texts = corpus.instances(query, data, options["instances"], options["seed"])
            entry = {"instances": [], "latencies": [], "errors": 0, "size": 0, "bytes": 0, "median": None}
            result["queries"][query.id] = entry
            first_pass = 0.0
            for text in texts:
                outcome = corpus.run(server, text, names)
                first_pass += outcome.seconds
                if outcome.error:
                    entry["errors"] += 1
                    entry["instances"].append({"error": outcome.error[:300]})
                    if _recover(server, spec, data, outcome.error, log):
                        result["restarts"] = result.get("restarts", 0) + 1
                    continue
                entry["instances"].append({"digest": digest(outcome, query.flag("ordered")), "size": outcome.size,
                                           "first": outcome.seconds})
                entry["size"] += outcome.size
                entry["bytes"] += outcome.bytes
            if entry["errors"] == len(texts):
                log("    %-38s en échec : %s" % (query.id, entry["instances"][0]["error"][:90]))
                del entry["latencies"]
                continue
            accept = engines.JSON_RESULTS if corpus.query_form(texts[0]) in ("select", "ask") else engines.NTRIPLES
            usable = [text for text, instance in zip(texts, entry["instances"]) if "error" not in instance]
            minimum = 3 if first_pass < 5 * len(texts) else 1
            passes, begin = 0, time.perf_counter()
            while passes < minimum or (time.perf_counter() - begin < options["budget"] and passes < 200):
                for text in usable:
                    response = server.query(text, accept)
                    if response.ok:
                        entry["latencies"].append(response.seconds)
                    else:
                        entry["errors"] += 1
                        if _recover(server, spec, data, response.error, log):
                            result["restarts"] = result.get("restarts", 0) + 1
                passes += 1
            latencies = entry.pop("latencies")
            entry.update(median=median(latencies), p95=percentile(latencies, 0.95), runs=len(latencies),
                         fastest=min(latencies) if latencies else None, slowest=max(latencies) if latencies else None)
            entry["size"] = entry["size"] / max(1, len(usable))
            if query.flag("mix") and not entry["errors"]:
                mix.extend(corpus.instances(query, data, options["mix_instances"], options["seed"]))
            if entry["median"] is not None:
                log("    %-38s %9.2f ms  (%d mesures)" % (query.id, entry["median"] * 1000, entry["runs"]))
        if options["clients"] and mix:
            log("  %s : débit à %d clients pendant %d s…" % (spec.name, options["clients"], options["throughput_seconds"]))
            result["throughput"] = [throughput(server, mix, 1, options["throughput_seconds"]),
                                    throughput(server, mix, options["clients"], options["throughput_seconds"])]
        if options["updates"]:
            result["updates"] = _updates(server, options["updates"])
        resident, highest = server.memory()
        result.update(memory_end=resident, memory_peak=highest)
    finally:
        server.stop()
    result["disk_end"] = engines.directory_size(location) if spec.durable else None
    return result


def _recover(server, spec, data, error, log):
    """Relance un serveur resté sans réponse (délai dépassé côté client) ou arrêté, pour que la
    requête fautive ne pèse pas sur les suivantes. Rend vrai s'il a fallu le faire."""
    if server.alive() and not (error and error.startswith(("délai dépassé", "connexion"))):
        return False
    log("    %s ne répond plus : relance" % spec.name)
    server.restart()
    if not spec.durable:
        for path in data["files"]:
            with open(path, "rb") as stream:
                server.send_data(stream.read(), engines.NQUADS)
    return True


def _updates(server, count):
    """Latence d'écritures unitaires, puis d'un lot, puis de sa suppression."""
    single = []
    for index in range(count):
        response = server.update("INSERT DATA { <%sperf/s%d> <%sv#perfNote> %d }" % (NS, index, NS, index))
        if response.ok:
            single.append(response.seconds)
    batch = "INSERT DATA {\n%s}" % "".join("<%sperf/b%d> <%sv#perfNote> %d .\n" % (NS, index, NS, index)
                                            for index in range(10000))
    inserted = server.update(batch)
    removed = server.update("DELETE WHERE { ?s <%sv#perfNote> ?o }" % NS)
    return {"single_median": median(single), "single_p95": percentile(single, 0.95), "single_count": len(single),
            "batch_insert": inserted.seconds if inserted.ok else None,
            "batch_delete": removed.seconds if removed.ok else None}
