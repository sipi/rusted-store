"""Essais du verdict de `compare_bench.py` : ce qu'il retient de deux séries de mesures.

Un verdict rendu sur la médiane seule franchit un seuil par hasard, sur une machine
bruitée : une comparaison sur quatre l'a fait pendant la mise au point de la sauvegarde
des triplets déduits (docs/inference/mesures/sans-inference-sauvegarde.md). Le verdict
porte donc sur un intervalle de confiance ; ces essais vérifient l'intervalle, puis les
trois issues — dégradée, non départagée, tenue.

    python3 -m unittest discover -s bench
"""
import math
import os
import random
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import compare_bench  # noqa: E402


def coverage(count, rank):
    """Probabilité que la médiane soit entre la `rank`-ième plus petite et la `rank`-ième
    plus grande de `count` valeurs indépendantes : loi binomiale (count, 1/2)."""
    below = sum(math.comb(count, k) for k in range(rank))
    return 1.0 - 2.0 * below / 2 ** count


class MedianInterval(unittest.TestCase):
    def test_ranks_are_those_of_the_binomial_law(self):
        # (nombre de valeurs, rang de la borne) : tables de l'intervalle de la médiane à 95 %.
        for count, rank in ((6, 1), (7, 1), (8, 1), (9, 2), (15, 4), (25, 8), (50, 18), (100, 40)):
            values = list(range(1, count + 1))
            random.Random(count).shuffle(values)
            low, high, reached = compare_bench.median_interval(values)
            self.assertEqual((low, high), (rank, count + 1 - rank), count)
            self.assertAlmostEqual(reached, coverage(count, rank), places=12)
            # Le rang retenu tient le niveau ; le suivant ne le tiendrait pas.
            self.assertGreaterEqual(reached, 0.95)
            self.assertLess(coverage(count, rank + 1), 0.95)

    def test_under_six_values_no_interval_reaches_the_level(self):
        for count in (2, 3, 4, 5):
            low, high, reached = compare_bench.median_interval(list(range(count)))
            self.assertEqual((low, high), (0, count - 1))
            self.assertAlmostEqual(reached, 1.0 - 2.0 / 2 ** count)
            self.assertLess(reached, 0.95)
        self.assertEqual(compare_bench.median_interval([7.0]), (7.0, 7.0, 0.0))
        with self.assertRaises(ValueError):
            compare_bench.median_interval([])

    def test_the_interval_holds_its_level_whatever_the_noise(self):
        # Bruit très dissymétrique : des mesures de temps dont une sur dix est beaucoup
        # plus lente. L'intervalle contient la médiane de cette loi aussi souvent qu'il
        # l'annonce — ni moins, ni plus : il n'est pas plus large qu'il ne faut.
        generator = random.Random(1)
        for count in (7, 15, 25):
            trials, inside = 20000, 0
            reached = compare_bench.median_interval(list(range(count)))[2]
            for _ in range(trials):
                values = [math.exp(generator.gauss(0.0, 0.2)) + (5.0 if generator.random() < 0.1 else 0.0) for _ in range(count)]
                low, high, _ = compare_bench.median_interval(values)
                inside += low <= MEDIAN <= high
            # Trois écarts-types de marge sur la fréquence observée ; le tirage est fixé.
            margin = 3 * math.sqrt(reached * (1 - reached) / trials)
            self.assertAlmostEqual(inside / trials, reached, delta=margin, msg=count)


def median_of_the_noise():
    """Médiane de la loi du bruit de l'essai ci-dessus, par dichotomie sur sa fonction de
    répartition : 0,9 × Φ(ln x / 0,2) + 0,1 × Φ(ln(x − 5) / 0,2)."""
    def phi(z):
        return 0.5 * (1.0 + math.erf(z / math.sqrt(2.0)))

    def cumulative(x):
        late = phi(math.log(x - 5.0) / 0.2) if x > 5.0 else 0.0
        return 0.9 * phi(math.log(x) / 0.2) + 0.1 * late

    low, high = 0.5, 5.0
    for _ in range(80):
        middle = (low + high) / 2
        low, high = (middle, high) if cumulative(middle) < 0.5 else (low, middle)
    return (low + high) / 2


MEDIAN = median_of_the_noise()


class CostRatios(unittest.TestCase):
    def test_a_duration_is_a_cost(self):
        self.assertEqual(compare_bench.cost_ratios([10.0, 20.0], [11.0, 30.0], False), [1.1, 1.5])

    def test_a_rate_is_turned_into_a_time(self):
        # Un débit divisé par deux : un temps doublé.
        self.assertEqual(compare_bench.cost_ratios([100.0, 80.0], [50.0, 80.0], True), [2.0, 1.0])

    def test_unpaired_or_null_series_give_no_ratio(self):
        self.assertIsNone(compare_bench.cost_ratios([1.0, 2.0], [1.0], False))
        self.assertIsNone(compare_bench.cost_ratios([], [], False))
        self.assertIsNone(compare_bench.cost_ratios([1.0, 0.0], [1.0, 1.0], False))


def series(ratios, unit="ns", higher=False, base=1000.0):
    """Deux séries de mesures dont les paires ont les rapports de coût `ratios`."""
    before = [(base, unit, higher) for _ in ratios]
    after = [((base / ratio if higher else base * ratio), unit, higher) for ratio in ratios]
    return before, after


def compare(rows, threshold=10.0):
    """Tableau et code de retour pour des mesures `(identifiant, rapports de coût)`."""
    samples, order = {"before": {}, "after": {}}, []
    for index, row in enumerate(rows):
        identifier, ratios = row[0], row[1]
        key = (identifier, "mesure %d" % index)
        order.append(key)
        samples["before"][key], samples["after"][key] = series(ratios, *row[2:])
    return compare_bench.report(samples, order, threshold)


STEADY = [0.99, 1.01, 1.0, 0.98, 1.02, 1.0, 1.01]
WORSE = [1.21, 1.25, 1.19, 1.3, 1.22, 1.24, 1.2]
# La médiane franchit le seuil de 10 % ; les exécutions, elles, vont de −8 à +30 %.
NOISY = [0.92, 0.97, 1.05, 1.12, 1.15, 1.22, 1.3]


class Verdict(unittest.TestCase):
    def test_steady_measures_pass(self):
        lines, code = compare([("CP-01", STEADY), ("—", STEADY)])
        self.assertEqual(code, 0)
        self.assertIn("égal à 3 % près", lines[2])
        self.assertIn("dégradées de plus de 10 % : 0 ; non départagées à ce seuil : 0", lines[-1])

    def test_an_established_loss_fails(self):
        lines, code = compare([("CP-01", STEADY), ("CD-04", WORSE)])
        self.assertEqual(code, 1)
        self.assertIn("**moins bon de 22 %** (de +19.0 à +30.0 %)", lines[3])
        self.assertIn("1.220 (1.190 – 1.300)", lines[3])

    def test_an_established_loss_is_to_be_checked_against_code_placement(self):
        # Une mesure de temps dégradée : le rapport dit comment écarter le placement du code.
        lines, code = compare([("CD-04", WORSE)])
        self.assertEqual(code, 1)
        self.assertIn("-C llvm-args=-align-all-functions=6", lines[-1])
        # Ni une mesure tenue, ni une mesure sans objectif n'appellent ce rappel ; ni une taille,
        # même dégradée : elle ne doit rien à la vitesse du code.
        size = ("CP-07", [1.25] * 3, "octets par triplet", False, 72.0)
        for rows, expected in (([("CP-01", STEADY)], 0), ([("—", WORSE)], 0), ([size], 1)):
            lines, code = compare(rows)
            self.assertEqual(code, expected, rows)
            self.assertFalse(any("align-all-functions" in line for line in lines), rows)

    def test_a_median_past_the_threshold_is_not_a_verdict(self):
        # L'ancien verdict, médiane contre médiane, aurait rendu 1.
        lines, code = compare([("CD-04", NOISY)])
        self.assertEqual(code, 2)
        self.assertIn("non départagé au seuil (de -8.0 à +30.0 %)", lines[2])
        self.assertIn("Reprendre avec davantage d'exécutions", lines[-1])
        # Les mêmes rapports, vus assez de fois pour que l'intervalle se resserre.
        steady_past = [1.12 + 0.001 * (index % 7) for index in range(25)]
        self.assertEqual(compare([("CD-04", steady_past)])[1], 1)

    def test_a_loss_under_the_threshold_passes_and_is_reported(self):
        lines, code = compare([("CD-08", [1.02, 1.03, 1.025, 1.04, 1.03, 1.02, 1.035])])
        self.assertEqual(code, 0)
        self.assertIn("moins bon de 3.0 % (de +2.0 à +4.0 %)", lines[2])

    def test_a_gain_passes(self):
        lines, code = compare([("CD-07", [0.9, 0.92, 0.91, 0.89, 0.93, 0.9, 0.91])])
        self.assertEqual(code, 0)
        self.assertIn("meilleur de 9.0 %", lines[2])

    def test_a_degraded_measure_wins_over_an_undecided_one(self):
        self.assertEqual(compare([("CD-04", NOISY), ("CP-02", WORSE)])[1], 1)

    def test_measures_without_objective_never_fail(self):
        lines, code = compare([("—", WORSE), ("—", NOISY)])
        self.assertEqual(code, 0)
        self.assertIn("moins bon de 22.0 %", lines[2])
        self.assertIn("pas d'écart établi", lines[3])
        self.assertIn("Mesures porteuses d'un objectif : 0", lines[-1])

    def test_a_rate_that_drops_is_a_loss(self):
        # Un débit qui baisse de 20 % : un temps qui monte de 25 %.
        lines, code = compare([("CP-04", [1.25] * 7, "triplets/s", True, 20000000.0)])
        self.assertEqual(code, 1)
        self.assertIn("20 000 000 triplets/s", lines[2])
        self.assertIn("16 000 000 triplets/s", lines[2])
        self.assertIn("1.250 (1.250 – 1.250)", lines[2])

    def test_sizes_are_compared_without_interval(self):
        lines, code = compare([("CP-07", [1.0] * 3, "octets par triplet", False, 72.0)])
        self.assertEqual(code, 0)
        self.assertIn("identique", lines[2])
        lines, code = compare([("CP-07", [1.25] * 3, "octets par triplet", False, 72.0)])
        self.assertEqual(code, 1)
        self.assertIn("**+25.0 %**", lines[2])

    def test_too_few_runs_decide_nothing(self):
        # Cinq paires : aucun intervalle n'atteint 95 %. Toutes au-delà du seuil, ou
        # toutes égales : rien n'est établi, dans aucun sens.
        for ratios in ([1.2, 1.25, 1.3, 1.22, 1.27], [1.0] * 5):
            lines, code = compare([("CD-04", ratios)])
            self.assertEqual(code, 2, ratios)
            self.assertIn("non départagé : moins de six exécutions", lines[2])
        # Six : le verdict tombe.
        self.assertEqual(compare([("CD-04", [1.2, 1.25, 1.3, 1.22, 1.27, 1.21])])[1], 1)
        self.assertEqual(compare([("CD-04", [1.0] * 6)])[1], 0)
        # Une mesure sans objectif n'a pas de verdict à rendre : elle est décrite.
        self.assertEqual(compare([("—", [1.2, 1.25, 1.3])])[1], 0)

    def test_unpaired_runs_are_undecided(self):
        key = ("CP-01", "mesure")
        samples = {"before": {key: [(1000.0, "ns", False)] * 3}, "after": {key: [(1000.0, "ns", False)] * 2}}
        lines, code = compare_bench.report(samples, [key], 10.0)
        self.assertEqual(code, 2)
        self.assertIn("exécutions non appariées", lines[2])


class Overall(unittest.TestCase):
    def test_the_geometric_mean_is_taken_pair_by_pair(self):
        means, kept = compare_bench.overall([[2.0, 1.0, 4.0], [0.5, 1.0, 1.0]])
        self.assertEqual(kept, 2)
        for got, expected in zip(means, [1.0, 1.0, 2.0]):
            self.assertAlmostEqual(got, expected, places=12)
        self.assertIsNone(compare_bench.overall([]))
        # Une mesure qui manque à une paire n'entre pas dans la moyenne.
        means, kept = compare_bench.overall([[4.0, 4.0, 4.0], [1.0, 1.0]])
        self.assertEqual((means, kept), ([4.0, 4.0, 4.0], 1))

    def test_noise_that_cancels_out_is_noise(self):
        # Deux mesures que rien ne départage seules, bruitées en sens contraires.
        lines, code = compare([("CD-04", NOISY), ("—", [1.0 / ratio for ratio in NOISY])])
        self.assertEqual(code, 2)
        self.assertIn("Écart d'ensemble — moyenne géométrique des rapports de coût des mesures de temps (2)", lines[5])
        self.assertIn("1.000 (1.000 – 1.000), dans le bruit.", lines[5])

    def test_a_shift_of_every_measure_is_established_and_does_not_fail(self):
        # Chaque mesure à 2 ou 3 % près, sous le seuil : l'ensemble est plus lent, et le dit.
        slower = [("CP-01", [1.02, 1.03, 1.025, 1.04, 1.03, 1.02, 1.035]), ("—", [1.03, 1.02, 1.035, 1.02, 1.03, 1.04, 1.025])]
        lines, code = compare(slower)
        self.assertEqual(code, 0)
        self.assertIn("**hors du bruit : plus lent de 3.0 %**", lines[5])
        faster = [(identifier, [1.0 / ratio for ratio in ratios]) for identifier, ratios in slower]
        self.assertIn("hors du bruit : plus rapide de 2.9 %", compare(faster)[0][5])
        self.assertIn("dans le bruit", compare([("CP-01", STEADY), ("—", STEADY)])[0][5])

    def test_sizes_stay_out_and_few_pairs_decide_nothing(self):
        lines, _ = compare([("CP-07", [1.25] * 7, "octets par triplet", False, 72.0), ("—", [1.2] * 7)])
        self.assertIn("mesures de temps (1)", lines[5])
        self.assertIn("1.200 (1.200 – 1.200)", lines[5])
        lines, _ = compare([("—", [1.2] * 5)])
        self.assertIn("non départagé : moins de six exécutions", lines[4])
        # Sans mesure de temps, pas de ligne d'ensemble.
        lines, _ = compare([("CP-07", [1.0] * 7, "octets par triplet", False, 72.0)])
        self.assertFalse(any("ensemble" in line for line in lines))


class Quantity(unittest.TestCase):
    def test_results_of_rusted_bench_are_read(self):
        read = compare_bench.quantity
        self.assertEqual(read("2 193 832 triplets/s (2 Mio en 9.1 ms)"), (2193832.0, "triplets/s", True))
        self.assertEqual(read("72.0 octets par triplet"), (72.0, "octets par triplet", False))
        self.assertEqual(read("37 ns"), (37.0, "ns", False))
        self.assertEqual(read("moyenne 10.7 µs, médiane 9.9 µs, 99ᵉ centile 27.7 µs"), (9900.0, "ns", False))
        self.assertEqual(read("87.9 µs (22 762 451 personnes/s)"), (87900.0, "ns", False))
        self.assertEqual(read("4.6 ms (1.81 s pour 10 millions de triplets)"), (4600000.0, "ns", False))
        self.assertIsNone(read("sans objet"))


if __name__ == "__main__":
    unittest.main()
