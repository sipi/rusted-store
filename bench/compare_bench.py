#!/usr/bin/env python3
"""Compare deux exécutables `rusted` sur les mesures de `rusted bench`.

Sert à vérifier qu'un changement ne dégrade pas les performances (objectif CD-11 : le mode
mémoire ne se dégrade pas de plus de 10 % quand le mode disque est ajouté). Les deux
exécutables sont lancés tour à tour, plusieurs fois, sur la même machine.

    python3 bench/compare_bench.py <rusted avant> <rusted après> [--runs 15] [--triples 1000000]
                                   [--threshold 10] [-- options passées à « rusted bench »]

Chaque mesure est résumée par sa médiane et son étendue, de chaque côté. L'écart, lui, est
jugé exécution par exécution : les deux exécutables sont lancés par paires, l'un juste
après l'autre, et chaque paire donne un rapport — temps après / temps avant, un débit
étant ramené à un temps. Le tableau donne la médiane de ces rapports et son intervalle
de confiance à 95 % (statistiques d'ordre : aucune hypothèse sur la forme du bruit).

Le verdict porte sur l'intervalle, non sur la médiane seule : sur une machine bruitée,
une médiane franchit un seuil par hasard. Pour une mesure porteuse d'un objectif (CP-…,
CD-…) :

* dégradée — tout l'intervalle est au-delà du seuil ;
* non départagée — l'intervalle contient le seuil : il faut davantage d'exécutions ;
  c'est aussi le verdict sous six exécutions, où aucun intervalle n'atteint 95 % ;
* tenue — tout l'intervalle est en deçà.

Sous le tableau, l'écart d'ensemble : la moyenne géométrique des rapports de toutes les
mesures de temps, prise paire par paire, avec le même intervalle. Elle est « dans le
bruit » si l'intervalle contient 1. Le bruit propre à chaque mesure s'y compense : elle
départage des écarts de quelques pour cent qu'aucune mesure ne départage seule.

Code de retour : 1 si une mesure porteuse d'un objectif est dégradée ; sinon 2 si l'une
d'elles n'est pas départagée ; sinon 0. L'écart d'ensemble n'y entre pas : à cent
exécutions il établit un écart d'un pour cent, que le seul déplacement du code machine
d'une construction à l'autre suffit à produire.

L'intervalle garde du bruit de la machine, non du placement du code : une boucle courte
va plus ou moins vite selon l'adresse où l'éditeur de liens la range, et cet écart-là
est le même à chaque exécution. Une mesure de temps dégradée est donc à confirmer sur
deux exécutables dont les fonctions sont alignées de la même façon (bench/README.md,
« Placement du code ») ; le rapport le rappelle.

Bibliothèque standard seulement.
"""
import argparse
import math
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


SIZES = ("octets par triplet", "octets par fichier", "Mio")
# Niveau de confiance demandé aux intervalles.
LEVEL = 0.95


def median_interval(values, level=LEVEL):
    """Intervalle de confiance de la médiane, par statistiques d'ordre.

    Rend (borne basse, borne haute, niveau atteint). L'intervalle va de la k-ième plus
    petite valeur à la k-ième plus grande, pour le plus grand k qui garde le niveau
    demandé : la médiane de la loi dont viennent les valeurs — quelle que soit cette loi
    — s'y trouve avec une probabilité d'au moins `niveau atteint`. Sous six valeurs,
    aucun intervalle n'atteint 95 % : il va alors de la plus petite à la plus grande, et
    le niveau rendu dit ce qu'il vaut.
    """
    ordered = sorted(values)
    count = len(ordered)
    if count == 0:
        raise ValueError("aucune valeur")
    # P(moins de k valeurs sous la médiane) pour k = 1, 2, … : loi binomiale (count, 1/2).
    rank, below, reached = 1, 0.0, None
    for k in range(1, count // 2 + 1):
        below += math.comb(count, k - 1) / 2.0 ** count
        coverage = 1.0 - 2.0 * below
        if k > 1 and coverage < level:
            break
        rank, reached = k, coverage
    if reached is None:
        # Une seule valeur : elle ne dit rien de la médiane.
        reached = 0.0
    return ordered[rank - 1], ordered[count - rank], reached


def cost_ratios(before, after, higher):
    """Rapport de coût de chaque paire d'exécutions : temps après / temps avant.

    `higher` : vrai si la mesure est un débit — plus grand veut dire meilleur ; son
    rapport est alors renversé. Rend None si les deux séries ne se répondent pas une à
    une, ou si une valeur est nulle.
    """
    if len(before) != len(after) or not before or any(value <= 0 for value in before + after):
        return None
    if higher:
        return [a / b for a, b in zip(before, after)]
    return [b / a for a, b in zip(before, after)]


def overall(series):
    """Écart d'ensemble : moyenne géométrique, paire par paire, des rapports de coût.

    `series` : les rapports de coût de chaque mesure de temps, une liste par mesure.
    Rend (moyennes géométriques, une par paire ; nombre de mesures retenues) — ne sont
    retenues que les mesures relevées à chaque paire. None s'il n'en reste aucune.
    """
    pairs = max((len(ratios) for ratios in series), default=0)
    kept = [ratios for ratios in series if len(ratios) == pairs]
    if pairs == 0:
        return None
    means = [math.exp(sum(math.log(ratios[index]) for ratios in kept) / len(kept)) for index in range(pairs)]
    return means, len(kept)


def judge_overall(means):
    """Verdict de l'écart d'ensemble : (médiane, borne basse, borne haute, texte)."""
    middle = statistics.median(means)
    low, high, reached = median_interval(means)
    if reached < LEVEL:
        verdict = "non départagé : moins de six exécutions"
    elif low > 1.0:
        verdict = "**hors du bruit : plus lent de %.1f %%**" % percent(middle)
    elif high < 1.0:
        verdict = "hors du bruit : plus rapide de %.1f %%" % -percent(middle)
    else:
        verdict = "dans le bruit"
    return middle, low, high, verdict


def percent(ratio):
    """Dégradation, en % : positive quand « après » est moins bon."""
    return (ratio - 1.0) * 100.0


def judge(ratios, threshold, bearing):
    """Verdict d'une mesure d'après les rapports de coût de ses paires d'exécutions.

    Rend (texte, état) ; l'état est « dégradée », « non départagée » ou « tenue », et ne
    vaut que pour une mesure porteuse d'un objectif (`bearing`).
    """
    middle = percent(statistics.median(ratios))
    low, high, reached = median_interval(ratios)
    low, high = percent(low), percent(high)
    span = "de %+.1f à %+.1f %%" % (low, high)
    if bearing and reached < LEVEL:
        # Trop peu de paires pour un intervalle à 95 % : rien n'est établi, dans aucun sens.
        return "non départagé : moins de six exécutions (%s)" % span, "non départagée"
    if bearing and low > threshold:
        return "**moins bon de %.0f %%** (%s)" % (middle, span), "dégradée"
    if bearing and high > threshold:
        return "non départagé au seuil (%s)" % span, "non départagée"
    if low > 0:
        return "moins bon de %.1f %% (%s)" % (middle, span), "tenue"
    if high < 0:
        return "meilleur de %.1f %% (%s)" % (-middle, span), "tenue"
    if -3 < low and high < 3:
        return "égal à 3 % près", "tenue"
    return "pas d'écart établi (%s)" % span, "tenue"


def report(samples, order, threshold):
    """Tableau de la comparaison et code de retour.

    `samples[côté][clé]` : liste de (valeur, unité, vrai si plus grand veut dire
    meilleur), dans l'ordre des exécutions ; `order` : les clés (identifiant, libellé)
    dans l'ordre du banc.
    """
    lines = [
        "| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Coût après / avant (intervalle à 95 %) | Verdict |",
        "|---|---|---|---|---|---|",
    ]
    counts = {"dégradée": 0, "non départagée": 0, "tenue": 0}
    timed = []
    # Mesures de temps dégradées : celles que le placement du code peut expliquer.
    slower = 0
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
        bearing = identifier != "—"
        if unit in SIZES:
            # Une taille ne dépend pas de la machine : pas d'intervalle.
            loss = percent(b / a)
            cell, verdict, state = "%.2f" % (b / a), ("identique" if abs(loss) < 0.5 else "%+.1f %%" % loss), "tenue"
            if bearing and loss > threshold:
                verdict, state = "**" + verdict + "**", "dégradée"
        else:
            ratios = cost_ratios(before, after, higher)
            if ratios is None:
                cell, verdict, state = "—", "non départagé : exécutions non appariées", "non départagée"
            else:
                timed.append(ratios)
                low, high, _ = median_interval(ratios)
                cell = "%.3f (%.3f – %.3f)" % (statistics.median(ratios), low, high)
                verdict, state = judge(ratios, threshold, bearing)
                if bearing and state == "dégradée":
                    slower += 1
        if bearing:
            counts[state] += 1
        lines.append("| %s | %s | %s (%s – %s) | %s (%s – %s) | %s | %s |" % (
            identifier, label, show(a, unit), show(min(before), unit), show(max(before), unit),
            show(b, unit), show(min(after), unit), show(max(after), unit), cell, verdict))
    lines.append("")
    together = overall(timed)
    if together is not None:
        means, kept = together
        lines.append("Écart d'ensemble — moyenne géométrique des rapports de coût des mesures de temps (%d), paire par paire : "
                     "%.3f (%.3f – %.3f), %s." % ((kept,) + judge_overall(means)))
        lines.append("")
    lines.append("Mesures porteuses d'un objectif : %d ; dégradées de plus de %.0f %% : %d ; non départagées à ce seuil : %d."
                 % (sum(counts.values()), threshold, counts["dégradée"], counts["non départagée"]))
    if counts["non départagée"]:
        lines.append("")
        lines.append("Non départagée : ces exécutions ne disent ni que la mesure franchit le seuil, ni qu'elle le tient — "
                     "l'intervalle de confiance le contient, ou elles sont trop peu. Reprendre avec davantage d'exécutions (`--runs`).")
    if slower:
        lines.append("")
        lines.append("Dégradée : l'écart est établi pour ces deux exécutables, non pour le code dont ils sont faits. Une boucle courte "
                     "va plus ou moins vite selon l'adresse où l'éditeur de liens range son code machine, et une modification sans "
                     "rapport la déplace. Avant de conclure, reprendre la comparaison sur deux exécutables construits avec "
                     "`RUSTFLAGS=\"-C llvm-args=-align-all-functions=6\"` (bench/README.md, « Placement du code »).")
    code = 1 if counts["dégradée"] else 2 if counts["non départagée"] else 0
    return lines, code


def main():
    parser = argparse.ArgumentParser(description="Compare deux exécutables rusted sur « rusted bench ».")
    parser.add_argument("before", help="exécutable de référence (avant le changement)")
    parser.add_argument("after", help="exécutable étudié (après le changement)")
    parser.add_argument("--runs", type=int, default=15,
                        help="exécutions de chaque exécutable (défaut : 15 ; sous 6, aucun verdict)")
    parser.add_argument("--triples", type=int, default=1000000, help="taille du jeu de données (défaut : 1 000 000)")
    parser.add_argument("--threshold", type=float, default=10.0,
                        help="dégradation tolérée des mesures porteuses d'un objectif, en %% (défaut : 10)")
    # Ce qui suit « -- » est passé tel quel à « rusted bench ».
    own, extra = sys.argv[1:], []
    if "--" in own:
        cut = own.index("--")
        own, extra = own[:cut], own[cut + 1:]
    options = parser.parse_args(own)
    if options.runs < 1:
        parser.error("--runs : au moins une exécution")
    arguments = ["--triples", str(options.triples)] + extra
    samples = {"before": {}, "after": {}}
    order = []
    for index in range(options.runs):
        # Par paires, en alternant l'ordre : une dérive de la machine pèse autant sur l'un que sur l'autre.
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
    print("Comparaison de `rusted bench %s`, %d exécutions de chaque exécutable, par paires.\n" % (" ".join(arguments), options.runs))
    print("- avant : `%s`\n- après : `%s`\n" % (options.before, options.after))
    reached = median_interval(list(range(options.runs)))[2]
    print("Coût après / avant : temps après sur temps avant, paire par paire (un débit est ramené à un temps) ; "
          "médiane de ces rapports, et son intervalle de confiance par statistiques d'ordre — niveau atteint avec "
          "%d paires : %s %%.\n" % (options.runs, ("%.1f" % (100 * reached)).replace(".", ",")))
    if reached < LEVEL:
        print("Moins de six paires : aucun intervalle n'atteint 95 %, et aucune mesure porteuse d'un objectif n'est départagée.\n")
    lines, code = report(samples, order, options.threshold)
    print("\n".join(lines))
    sys.exit(code)


if __name__ == "__main__":
    main()
