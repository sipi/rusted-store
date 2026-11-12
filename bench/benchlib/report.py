"""Rapport du banc, en Markdown."""
import collections
import math


def number(value, digits=0):
    """Nombre à la française : espace des milliers, virgule décimale."""
    if value is None:
        return "—"
    return ("{:,.%df}" % digits).format(value).replace(",", " ").replace(".", ",")


def milliseconds(seconds):
    if seconds is None:
        return "—"
    value = seconds * 1000
    return number(value, 2 if value < 10 else (1 if value < 100 else 0))


def megabytes(size):
    return "—" if size is None else number(size / 1048576.0, 1 if size < 100 * 1048576 else 0)


def duration(seconds):
    if seconds is None:
        return "—"
    if seconds < 1:
        return "%s ms" % number(seconds * 1000, 0)
    if seconds < 120:
        return "%s s" % number(seconds, 1)
    return "%d min %02d s" % (seconds // 60, seconds % 60)


def ratio(value):
    if value is None:
        return "—"
    if 0 < value < 0.1:  # deux chiffres significatifs
        return number(value, min(6, 1 - int(math.floor(math.log10(value)))))
    return number(value, 2 if value < 10 else 1)


def geometric_mean(values):
    values = [value for value in values if value and value > 0]
    if not values:
        return None
    return math.exp(sum(math.log(value) for value in values) / len(values))


def table(header, rows, align=None):
    align = align or ["---"] * len(header)
    lines = ["| " + " | ".join(header) + " |", "|" + "|".join(align) + "|"]
    lines += ["| " + " | ".join(str(cell).replace("|", "\\|").replace("\n", " ") for cell in row) + " |" for row in rows]
    return "\n".join(lines) + "\n"


def failed(section):
    return isinstance(section, dict) and "error" in section and len(section) <= 2


SYMBOLS = {"ok": "✓", "faux": "✗ résultat inattendu", "refus": "✗ refusé", "erreur": "✗ erreur"}


def render(results):
    meta = results["meta"]
    names = list(meta["engines"])
    subject, reference = meta["subject"], meta.get("reference") or ""
    out = []
    add = out.append
    add("# Banc comparatif : complétude, justesse, performances\n")
    add("> Produit par `scripts/benchmark.sh` le %s (mode %s, graine %s) en %s.\n" % (
        meta["date"], meta["mode"], meta["seed"], duration(meta.get("seconds"))))
    machine = meta["machine"]
    add(table(["", ""], [
        ["Machine", "%s, %s cœur(s), %s de mémoire, %s" % (machine.get("processeur", "processeur inconnu"), machine.get("cœurs", "?"),
                                                          machine.get("mémoire", "?"), machine.get("système", "?"))],
        ["Moteur étudié", "**%s** — %s" % (subject, meta["engines"][subject]["version"])],
    ] + [["Moteur comparé", "**%s** — %s%s" % (
        name, meta["engines"][name]["version"],
        " (variante de %s : mesurée, ni sondée ni comparée)" % meta["engines"][name]["variant_of"]
        if meta["engines"][name].get("variant_of") else "")] for name in names if name != subject]
      + [["Configuration", " ; ".join("%s : %s" % (name, meta["engines"][name]["notes"]) for name in names if meta["engines"][name]["notes"])],
         ["RDF 1.2", "données et requêtes RDF 1.2 incluses" if meta.get("rdf12") else "données et requêtes RDF 1.2 écartées"]]))

    summary = []
    sections = []
    if "w3c" in results or "probes" in results:
        sections.append(_completeness(results, names, summary))
    if "correctness" in results:
        sections.append(_correctness(results["correctness"], names, subject, reference, summary))
    if "performance" in results:
        sections.append(_performance(results["performance"], names, subject, summary))
    add("## Synthèse\n")
    if summary:
        add(table([""] + names, summary))
    add("Chaque chiffre est détaillé dans la section correspondante ; la dernière section dit ce qu'il établit et ce qu'il n'établit pas.\n")
    out.extend(sections)
    add(_reading(meta))
    return "\n".join(out)


# --------------------------------------------------------------------------- complétude

def _completeness(results, names, summary):
    out = ["## 1. Complétude\n"]
    w3c = results.get("w3c")
    if w3c is not None:
        out.append("### 1.1 Suites de tests du W3C\n")
        if failed(w3c) or not w3c.get("available"):
            out.append("Non exécutées : %s.\n" % (w3c.get("error") or w3c.get("reason")))
        else:
            passed = sum(item["passed"] for item in w3c["families"])
            wrong = sum(item["failed"] for item in w3c["families"])
            skipped = sum(item["skipped"] for item in w3c["families"])
            out.append("Exécutées par le harnais du dépôt (`rusted-testsuite`) sur rusted-store seulement, à la révision `%s` "
                       "de `w3c/rdf-tests`. Les tests ignorés portent sur l'inférence, hors du périmètre du projet "
                       "(détail et tolérances du harnais : `docs/conformite.md`).\n" % w3c.get("revision", "?"))
            disk = results.get("w3c_disk")
            if disk is not None and not failed(disk) and disk.get("available"):
                totals = [sum(item[key] for item in disk["families"]) for key in ("passed", "failed", "skipped")]
                same = totals == [passed, wrong, skipped]
                out.append("Les mêmes suites, les magasins des tests étant en mode disque (`rusted-testsuite --storage disk` : "
                           "chaque magasin est créé dans des fichiers, fermé puis rouvert avant d'être interrogé ou comparé) : "
                           "**%d réussis, %d échecs, %d ignorés** — %s.\n" % (
                               totals[0], totals[1], totals[2],
                               "le même décompte" if same else "**un décompte différent** de celui du mode mémoire"))
            labels = {"rdf/rdf11": "RDF 1.1 — syntaxes", "rdf/rdf12": "RDF 1.2 — syntaxes", "sparql/sparql10": "SPARQL 1.0",
                      "sparql/sparql11": "SPARQL 1.1 — requêtes, mises à jour, formats, protocoles", "sparql/sparql12": "SPARQL 1.2"}
            rows = [[labels.get(item["family"], item["family"]), item["suites"], item["passed"], item["failed"], item["skipped"]]
                    for item in w3c["families"]]
            rows.append(["**Total**", sum(item["suites"] for item in w3c["families"]), "**%d**" % passed, "**%d**" % wrong, "**%d**" % skipped])
            out.append(table(["Famille", "Suites", "Réussis", "Échecs", "Ignorés"], rows, ["---", "---:", "---:", "---:", "---:"]))
            failing = [item for item in w3c["suites"] if item["failed"]]
            if failing:
                out.append("Suites comptant des échecs : " + ", ".join("`%s` (%d)" % (item["suite"], item["failed"]) for item in failing) + ".\n")
            cells = {name: "non exécutées par ce banc" for name in names}
            cells["rusted-store"] = "%s réussis sur %s exécutés, %s ignorés" % (number(passed), number(passed + wrong), number(skipped))
            disk = results.get("w3c_disk")
            if "rusted-store-disque" in cells and disk is not None and not failed(disk) and disk.get("available"):
                totals = [sum(item[key] for item in disk["families"]) for key in ("passed", "failed", "skipped")]
                cells["rusted-store-disque"] = "%s réussis sur %s exécutés, %s ignorés" % (
                    number(totals[0]), number(totals[0] + totals[1]), number(totals[2]))
            summary.append(["Suites de tests du W3C"] + [cells[name] for name in names])
    probes = results.get("probes")
    if probes is not None:
        out.append("### 1.2 Sondes de fonctionnalités\n")
        if failed(probes):
            out.append("Non exécutées : %s.\n" % probes["error"])
            return "\n".join(out)
        measured = [name for name in names if name in probes]
        total = len(probes[measured[0]])
        out.append("%d sondes, passées sur chaque moteur par HTTP. Chacune vérifie une fonctionnalité sur un jeu de données "
                   "minuscule et porte son résultat attendu (`bench/benchlib/probes.py`).\n" % total)
        categories = collections.OrderedDict()
        for index, item in enumerate(probes[measured[0]]):
            categories.setdefault(item["category"], []).append(index)
        rows = []
        for category, indexes in categories.items():
            rows.append([category, len(indexes)] + [sum(1 for index in indexes if probes[name][index]["outcome"] == "ok") for name in measured])
        rows.append(["**Total**", "**%d**" % total] + ["**%d**" % sum(1 for item in probes[name] if item["outcome"] == "ok") for name in measured])
        out.append(table(["Catégorie", "Sondes"] + measured, rows, ["---", "---:"] + ["---:"] * len(measured)))
        summary.append(["Sondes de fonctionnalités réussies"] + [
            "%d sur %d" % (sum(1 for item in probes[name] if item["outcome"] == "ok"), total) if name in probes else "—" for name in names])
        rows = []
        for index, item in enumerate(probes[measured[0]]):
            outcomes = [probes[name][index] for name in measured]
            if all(outcome["outcome"] == "ok" for outcome in outcomes):
                continue
            rows.append([item["category"], item["name"], item["spec"]] + [SYMBOLS[outcome["outcome"]] for outcome in outcomes])
        if rows:
            out.append("Sondes non réussies par au moins un moteur :\n")
            out.append(table(["Catégorie", "Sonde", "Spécification"] + measured, rows))
        else:
            out.append("Toutes les sondes réussissent sur tous les moteurs.\n")
    return "\n".join(out)


# --------------------------------------------------------------------------- justesse

def _tally(counter, keys=("accord", "contenu", "ordre", "forme", "erreur", "erreurs", "issue", "sans réponse")):
    total = sum(counter.get(key, 0) for key in keys)
    return total, counter.get("accord", 0)


def _correctness(section, names, subject, reference, summary):
    out = ["## 2. Justesse\n"]
    if failed(section):
        out.append("Volet non exécuté : %s.\n" % section["error"])
        return "\n".join(out)
    data = section["data"]
    others = [name for name in names if name != reference and name in section.get("dump", {})]
    out.append("Chaque moteur reçoit les mêmes données (%s quads, graine %s%s), les mêmes requêtes et les mêmes mises à jour ; "
               "ses résultats sont comparés à ceux de **%s**. Les résultats sont ramenés à une forme canonique : "
               "ordre des lignes ignoré (sauf requête à ordre total), nœuds anonymes appariés, %s.\n" % (
                   number(data["quads"]), data["seed"], ", énoncés RDF 1.2 compris" if section.get("rdf12") else "",
                   reference, "formes lexicales comparées telles quelles" if section.get("strict")
                   else "nombres, booléens et dates comparés par valeur"))
    rows = []
    cells = {name: [] for name in names}
    for other in others:
        dump = section.get("dump", {}).get(other, {})
        rows.append(["Données chargées puis exportées", other, "1", "1" if dump.get("status") == "identiques" else "0",
                     dump.get("status", "—")])
        for label, key in (("Requêtes du corpus", "corpus"), ("Requêtes aléatoires", "random")):
            counter = section.get(key, {}).get(other, {})
            total, agreed = _tally(counter)
            detail = ", ".join("%d × %s" % (count, kind) for kind, count in sorted(counter.items())
                               if kind not in ("accord", "non vide", "non comparé") and count)
            extra = "%s à résultat non vide" % number(counter.get("non vide", 0))
            if counter.get("non comparé"):
                extra += ", %d non comparées" % counter["non comparé"]
            rows.append([label, other, number(total), number(agreed), (detail + " ; " if detail else "") + extra])
            cells[other].append("%s : %s accords sur %s" % (label.lower(), number(agreed), number(total)))
        counter = section.get("updates", {}).get("engines", {}).get(other, {})
        total, agreed = _tally(counter)
        detail = ", ".join("%d × %s" % (count, kind) for kind, count in sorted(counter.items())
                           if kind not in ("accord", "refusées par les deux") and count)
        rows.append(["Mises à jour aléatoires", other, number(total), number(agreed),
                     (detail + " ; " if detail else "") + "%d refusées par les deux moteurs" % counter.get("refusées par les deux", 0)])
        cells[other].append("mises à jour aléatoires : %s accords sur %s" % (number(agreed), number(total)))
    out.append(table(["Épreuve", "Moteur", "Cas", "Accords avec %s" % reference, "Détail"], rows, ["---", "---", "---:", "---:", "---"]))
    summary.append(["Justesse, face à %s" % reference] + [
        "<br>".join(cells[name]) if cells[name] else ("(référence)" if name == reference else "—") for name in names])
    kinds = section.get("updates", {}).get("kinds", {})
    if kinds:
        out.append("Mises à jour tirées : " + ", ".join("%s (%d)" % item for item in sorted(kinds.items(), key=lambda item: -item[1])) + ".\n")
    if section.get("restarts"):
        out.append("Serveurs relancés après une requête restée sans réponse : " +
                   ", ".join("%s (%d fois)" % item for item in section["restarts"].items()) + ".\n")
    differences = section.get("differences", [])
    out.append("### Écarts\n")
    if not differences:
        out.append("Aucun écart.\n")
    else:
        out.append("%d écart(s). Un écart n'est pas un verdict : il désigne une requête où les moteurs divergent, à confronter à la "
                   "spécification. Le texte complet de chaque cas est dans le dossier `ecarts/`.\n" % len(differences))
        rows = [[item["phase"], item["id"], item["engine"], item["kind"], "<br>".join(line[:160] for line in item["lines"][:3]), "`%s`" % item["file"]]
                for item in differences[:40]]
        out.append(table(["Épreuve", "Cas", "Moteur", "Nature", "Constat", "Fichier"], rows))
        if len(differences) > 40:
            out.append("… et %d autres, dans `ecarts/`.\n" % (len(differences) - 40))
    return "\n".join(out)


# --------------------------------------------------------------------------- performances

def _performance(section, names, subject, summary):
    out = ["## 3. Performances\n"]
    if failed(section):
        out.append("Volet non exécuté : %s.\n" % section["error"])
        return "\n".join(out)
    data, settings = section["data"], section["settings"]
    measured = [name for name in names if name in section["engines"] and "error" not in section["engines"][name]]
    for name in names:
        if name in section["engines"] and "error" in section["engines"][name]:
            out.append("**%s : mesures interrompues** — %s\n" % (name, section["engines"][name]["error"]))
    if not measured:
        return "\n".join(out)
    engines = section["engines"]
    out.append("Jeu de données : %s quads (%s Mo de N-Quads) — %s personnes, %s produits, %s offres, %s avis répartis dans %d "
               "graphes nommés. Chaque moteur est mesuré seul, par le même client HTTP sur la même machine ; son mode de stockage "
               "figure en tête de rapport et dans le premier tableau.\n" % (
                   number(data["quads"]), number(data["bytes"] / 1e6, 0), number(data["persons"]), number(data["products"]),
                   number(data["offers"]), number(data["reviews"]), data["graphs"]))
    out.append("### 3.1 Chargement, ouverture, empreinte\n")
    rows = [
        ["Mode de chargement"] + [engines[name].get("load_mode", "—") for name in measured],
        ["Chargement"] + ["%s (%s quads/s)" % (duration(engines[name]["load_seconds"]), number(engines[name]["load_rate"])) for name in measured],
        ["Mémoire résidente au plus haut pendant le chargement (Mio)"] + [megabytes(engines[name]["load_peak"]) for name in measured],
        ["Taille sur disque après chargement (Mio)"] + [megabytes(engines[name]["disk"]) for name in measured],
        ["Ouverture du serveur sur les données chargées (jusqu'à la première réponse)"] + [duration(engines[name]["startup"]) for name in measured],
        ["Mémoire résidente après ouverture (Mio)"] + [megabytes(engines[name]["memory_start"]) for name in measured],
        ["Mémoire résidente en fin de mesures (Mio)"] + [megabytes(engines[name]["memory_end"]) for name in measured],
        ["Mémoire résidente au plus haut du serveur (Mio)"] + [megabytes(engines[name].get("memory_peak")) for name in measured],
        ["Quads comptés après chargement"] + [number(engines[name].get("quads")) for name in measured],
    ]
    out.append(table([""] + measured, rows, ["---"] + ["---:"] * len(measured)))
    summary.append(["Chargement de %s quads" % number(data["quads"])] + [
        "%s (%s quads/s)" % (duration(engines[name]["load_seconds"]), number(engines[name]["load_rate"])) if name in measured else "—" for name in names])
    summary.append(["Ouverture du serveur sur les données chargées"] + [duration(engines[name]["startup"]) if name in measured else "—" for name in names])
    summary.append(["Mémoire résidente en fin de mesures"] + ["%s Mio" % megabytes(engines[name]["memory_end"]) if name in measured else "—" for name in names])

    out.append("### 3.2 Requêtes\n")
    out.append("Latence médiane d'une requête, vue du client, résultats lus en entier (JSON pour `SELECT` et `ASK`, N-Triples pour "
               "`CONSTRUCT`). Chaque requête à paramètres est jouée avec %d jeux de paramètres, les mêmes pour tous les moteurs, "
               "pendant au moins %s s par moteur.\n" % (settings["instances"], number(settings["budget"], 1)))
    verification = section.get("verification", {})
    confirmed = {(item["query"], item["engine"]) for item in verification.get("confirmed", [])}
    others = [name for name in measured if name != subject] if subject in measured else measured[1:]
    base = subject if subject in measured else measured[0]
    latency_cells = {}
    header = ["Requête", "Lignes"] + ["%s (ms)" % name for name in measured] + ["%s / %s" % (base, other) for other in others] + ["Mêmes résultats"]
    rows, ratios = [], collections.defaultdict(lambda: collections.defaultdict(list))
    category = None
    for query in section["queries"]:
        entries = {name: engines[name]["queries"].get(query["id"]) for name in measured}
        if any(entry is None for entry in entries.values()):
            continue
        if query["category"] != category:
            category = query["category"]
            rows.append(["**%s**" % category] + [""] * (len(header) - 1))
        cells = ["`%s`<br>%s" % (query["id"], query["title"]), number(entries[base]["size"])]
        for name in measured:
            entry = entries[name]
            if entry.get("median") is None:
                cells.append("échec")
            else:
                cells.append(milliseconds(entry["median"]) + (" (%d échecs)" % entry["errors"] if entry["errors"] else ""))
        for other in others:
            if entries[base].get("median") and entries[other].get("median"):
                value = entries[base]["median"] / entries[other]["median"]
                ratios[other][category].append(value)
                cells.append(ratio(value))
            else:
                cells.append("—")
        if not query["comparable"]:
            cells.append("non comparé")
        elif any(entry["errors"] for entry in entries.values()):
            cells.append("—")
        elif any((query["id"], name) in confirmed for name in measured):
            cells.append("**non**")
        else:
            cells.append("oui")
        rows.append(cells)
    out.append(table(header, rows, ["---", "---:"] + ["---:"] * (len(measured) + len(others)) + ["---"]))
    if verification:
        out.append("Résultats comparés entre moteurs : %s ; différents : %d.%s\n" % (
            number(verification.get("checked", 0)), len(verification.get("confirmed", [])),
            " Écarts d'arrondi levés par comparaison directe : %d." % (len(verification["suspects"]) - len(verification["confirmed"]))
            if verification.get("suspects") else ""))
        for item in verification.get("confirmed", []):
            out.append("- `%s` (jeu de paramètres n° %d, %s) : %s — %s" % (item["query"], item["instance"], item["engine"], item["kind"],
                                                                           " ; ".join(item["lines"][:2])))
        if verification.get("confirmed"):
            out.append("")
    for other in others:
        rows = []
        everything = []
        for name, values in ratios[other].items():
            everything.extend(values)
            rows.append([name, len(values), ratio(geometric_mean(values)), ratio(min(values)), ratio(max(values)),
                         sum(1 for value in values if value < 1)])
        rows.append(["**Ensemble**", "**%d**" % len(everything), "**%s**" % ratio(geometric_mean(everything)),
                     ratio(min(everything)) if everything else "—", ratio(max(everything)) if everything else "—",
                     sum(1 for value in everything if value < 1)])
        out.append("Rapport des latences **%s / %s** par catégorie (inférieur à 1 : %s est plus rapide) :\n" % (base, other, base))
        out.append(table(["Catégorie", "Requêtes", "Moyenne géométrique", "Plus petit", "Plus grand", "Requêtes où %s est plus rapide" % base],
                         rows, ["---", "---:", "---:", "---:", "---:", "---:"]))
        latency_cells[other] = "%s fois celle de %s en moyenne géométrique ; %s plus rapide sur %d requêtes sur %d" % (
            ratio(1.0 / geometric_mean(everything)) if everything else "—", base, base,
            sum(1 for value in everything if value < 1), len(everything))
    if others:
        summary.append(["Latence des requêtes"] + [
            "référence de la comparaison" if name == base else latency_cells.get(name, "—") for name in names])

    if any("throughput" in engines[name] for name in measured):
        out.append("### 3.3 Débit\n")
        out.append("Requêtes « interactives » du corpus (marquées `mix`), tirées au hasard et enchaînées sans pause pendant %d s.\n" % settings["throughput_seconds"])
        rows = []
        for index in range(2):
            runs = [engines[name].get("throughput", [None, None])[index] for name in measured]
            clients = next((run["clients"] for run in runs if run), "?")
            rows.append(["%s client(s) : requêtes par seconde" % clients] + [
                "—" if run is None else number(run["per_second"]) + (" (%d échecs)" % run["failed"] if run["failed"] else "") for run in runs])
        out.append(table([""] + measured, rows, ["---"] + ["---:"] * len(measured)))
        summary.append(["Débit à %s clients (requêtes/s)" % settings["clients"]] + [
            number(engines[name]["throughput"][1]["per_second"]) if name in measured and "throughput" in engines[name] else "—" for name in names])
    if any("updates" in engines[name] for name in measured):
        out.append("### 3.4 Écritures\n")
        rows = [
            ["`INSERT DATA` d'un triplet : latence médiane (ms)"] + [milliseconds(engines[name].get("updates", {}).get("single_median")) for name in measured],
            ["`INSERT DATA` d'un triplet : 95ᵉ centile (ms)"] + [milliseconds(engines[name].get("updates", {}).get("single_p95")) for name in measured],
            ["`INSERT DATA` de 10 000 triplets (ms)"] + [milliseconds(engines[name].get("updates", {}).get("batch_insert")) for name in measured],
            ["`DELETE WHERE` de ces triplets (ms)"] + [milliseconds(engines[name].get("updates", {}).get("batch_delete")) for name in measured],
        ]
        out.append(table([""] + measured, rows, ["---"] + ["---:"] * len(measured)))
        summary.append(["`INSERT DATA` d'un triplet (médiane)"] + [
            "%s ms" % milliseconds(engines[name]["updates"]["single_median"]) if name in measured and "updates" in engines[name] else "—" for name in names])
    return "\n".join(out)


# --------------------------------------------------------------------------- lecture

def _reading(meta):
    return """## 4. Lecture et limites

**Complétude.** Les suites du W3C sont la mesure de référence, mais seul rusted-store y est soumis par ce banc. Les sondes
donnent la même grille à tous les moteurs ; leurs résultats attendus viennent de la lecture des spécifications par l'auteur du
banc : une sonde en échec se vérifie d'abord contre la spécification. Un échec n'est pas toujours un défaut de conformité :
les sondes de formats (lire ou écrire RDF/XML, JSON-LD, N3, exporter le jeu de données) mesurent une couverture qu'aucune
spécification n'impose, et quelques autres portent sur des points recommandés ou facultatifs, ce que dit leur intitulé.

**Justesse.** Un accord entre deux moteurs n'est pas une preuve : ils peuvent se tromper de la même façon. Un écart désigne une
requête à examiner, pas un coupable. La comparaison porte sur les valeurs, non sur les formes lexicales des nombres calculés,
que les spécifications laissent libres. Les requêtes aléatoires évitent ce qui est laissé au choix des moteurs : `LIMIT` sans
ordre total, `GROUP_CONCAT`, `SAMPLE`, fonctions non déterministes, `DESCRIBE`. Le jeu de données n'utilise que des formes
lexicales qu'aucun moteur ne réécrit ; les sondes « formes lexicales conservées » et « types dérivés conservés » montrent ce
que fait chaque moteur des autres.

**Performances.** Les temps sont ceux d'un client sur la même machine que le serveur : ils comprennent l'aller-retour HTTP et
le travail du client (de l'ordre du dixième de milliseconde par requête), qui dominent les requêtes les plus courtes et
bornent le débit mesuré sur une petite machine. Les moteurs sont dans leur configuration par défaut et n'ont pas la même
architecture — voir la ligne « Configuration » en tête de rapport : une empreinte mémoire et une durée d'ouverture ne se
comparent qu'en gardant cela en tête. Le banc ne vérifie pas ce que chaque moteur garantit quand une écriture est acquittée :
les latences d'écriture ne sont comparables qu'à garanties égales. Les données sont synthétiques ; les durées varient d'une
exécution à l'autre.

**Rejouer.** `scripts/benchmark.sh` avec la même graine redonne les mêmes données, les mêmes paramètres et les mêmes requêtes
aléatoires. Mesures brutes : `resultats.json`, à côté de ce rapport.
"""
