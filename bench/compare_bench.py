#!/usr/bin/env python3
"""Compare deux exécutables `rusted` sur les mesures de `rusted bench`.

Sert à vérifier qu'un changement ne dégrade pas les performances (objectif CD-11 : le mode
mémoire ne se dégrade pas de plus de 10 % quand le mode disque est ajouté). Les deux
exécutables sont lancés tour à tour, plusieurs fois, sur la même machine ; chaque mesure
est résumée par sa médiane, et son étendue est donnée pour juger du bruit.

    python3 bench/compare_bench.py <rusted avant> <rusted après> [--runs 7] [--triples 1000000]
                                   [--threshold 10] [-- options passées à « rusted bench »]

Le code de retour est 1 si une mesure porteuse d'un objectif (CP-…, CD-…) se dégrade de
plus du seuil, médiane contre médiane, 0 sinon.

Bibliothèque standard seulement.
"""
import argparse
import re
import statistics
import subprocess
import sys

UNITS = {"ns": 1.0, "µs": 1e3, "ms": 1e6, "s": 1e9}
NUMBER = r"(\d[\d\u00a0\u202f ]*(?:[.,]\d+)?)"
DURATION = re.compile(NUMBER + r"\s*(ns|µs|ms|s)\b")
RATE = re.compile(NUMBER + r"\s*(triplets/s|personnes/s|clés/s)")
SIZE = re.compile(NUMBER + r"\s*(octets par triplet|octets par fichier|Mio)")


def number(text):
    return float(re.sub(r"[\u00a0\u202f ]", "", text).replace(",", "."))


def quantity(result):
    """(valeur, unité, vrai si « plus grand » veut dire « meilleur ») ; None si illisible."""
    text = result.split("médiane", 1)[1] if "médiane" in result else result
    found = []
    for pattern, kind in ((RATE, "rate"), (DURATION, "duration"), (SIZE, "size")):
        match = pattern.search(text)
        if match:
            found.append((match.start(), kind, match))
    if not found:
        return None
    _, kind, match = min(found, key=lambda item: item[0])
    value = number(match.group(1))
    if kind == "duration":
        return value * UNITS[match.group(2)], "ns", False
    if kind == "rate":
        return value, match.group(2), True
    return value, match.group(2), False


def run(executable, arguments):
    output = subprocess.run([executable, "bench"] + arguments, capture_output=True, text=True)
    if output.returncode != 0:
        sys.exit("%s bench %s : code %d\n%s" % (executable, " ".join(arguments), output.returncode, output.stderr[-800:]))
    rows = []
    for line in output.stdout.splitlines():
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if len(cells) == 4 and cells[0] not in ("Id", "---") and not set(cells[0]) <= {"-"}:
            rows.append((cells[0], cells[1], cells[2]))
    return rows


def show(value, unit):
    if unit == "ns":
        for name, factor in (("s", 1e9), ("ms", 1e6), ("µs", 1e3)):
            if value >= factor:
                return "%.2f %s" % (value / factor, name)
        return "%.0f ns" % value
    if value >= 1000:
        return "{:,.0f}".format(value).replace(",", " ") + " " + unit
    return "%.1f %s" % (value, unit)


def main():
    parser = argparse.ArgumentParser(description="Compare deux exécutables rusted sur « rusted bench ».")
    parser.add_argument("before", help="exécutable de référence (avant le changement)")
    parser.add_argument("after", help="exécutable étudié (après le changement)")
    parser.add_argument("--runs", type=int, default=7, help="exécutions de chaque exécutable (défaut : 7)")
    parser.add_argument("--triples", type=int, default=1000000, help="taille du jeu de données (défaut : 1 000 000)")
    parser.add_argument("--threshold", type=float, default=10.0,
                        help="dégradation tolérée des mesures porteuses d'un objectif, en %% (défaut : 10)")
    # Ce qui suit « -- » est passé tel quel à « rusted bench ».
    own, extra = sys.argv[1:], []
    if "--" in own:
        cut = own.index("--")
        own, extra = own[:cut], own[cut + 1:]
    options = parser.parse_args(own)
    arguments = ["--triples", str(options.triples)] + extra
    samples = {"before": {}, "after": {}}
    order = []
    for index in range(options.runs):
        # Tour à tour, en alternant l'ordre : une dérive de la machine pèse autant sur l'un que sur l'autre.
        pair = ("before", "after") if index % 2 == 0 else ("after", "before")
        for side in pair:
            for identifier, label, result in run(getattr(options, side), arguments):
                parsed = quantity(result)
                if parsed is None:
                    continue
                key = (identifier, label)
                if key not in order:
                    order.append(key)
                samples[side].setdefault(key, []).append(parsed)
        sys.stderr.write("exécution %d/%d\n" % (index + 1, options.runs))
    print("Comparaison de `rusted bench %s`, %d exécutions de chaque exécutable, tour à tour.\n" % (" ".join(arguments), options.runs))
    print("- avant : `%s`\n- après : `%s`\n" % (options.before, options.after))
    print("| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Après / avant | Verdict |")
    print("|---|---|---|---|---|---|")
    worst = 0.0
    failed = False
    for key in order:
        if key not in samples["before"] or key not in samples["after"]:
            continue
        identifier, label = key
        unit, higher = samples["before"][key][0][1], samples["before"][key][0][2]
        before = [value for value, _, _ in samples["before"][key]]
        after = [value for value, _, _ in samples["after"][key]]
        a, b = statistics.median(before), statistics.median(after)
        if a == 0:
            continue
        ratio = b / a
        # Dégradation, en % : positive quand « après » est moins bon.
        loss = (1 / ratio - 1) * 100 if higher else (ratio - 1) * 100
        # Les deux étendues se recouvrent : l'écart des médianes ne dépasse pas le bruit observé.
        overlap = min(before) <= max(after) and min(after) <= max(before)
        if unit in ("octets par triplet", "octets par fichier", "Mio"):
            verdict = "identique" if abs(loss) < 0.5 else "%+.1f %%" % loss
        elif abs(loss) < 3:
            verdict = "égal à 3 % près"
        elif loss < 0:
            verdict = "meilleur de %.0f %%" % -loss
        else:
            verdict = "moins bon de %.0f %%" % loss
            if overlap:
                verdict += " (étendues recouvrantes)"
        if identifier != "—":
            worst = max(worst, loss)
            if loss > options.threshold:
                failed = True
                verdict = "**" + verdict + "**"
        print("| %s | %s | %s (%s – %s) | %s (%s – %s) | %.2f | %s |" % (
            identifier, label, show(a, unit), show(min(before), unit), show(max(before), unit),
            show(b, unit), show(min(after), unit), show(max(after), unit), ratio, verdict))
    print("\nPlus forte dégradation d'une mesure porteuse d'un objectif : %.1f %% (seuil : %.0f %%)." % (max(worst, 0.0), options.threshold))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
