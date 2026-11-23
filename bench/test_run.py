"""Essais du verdict de `--fail-on-differences` (`run.py`) : ce qu'un automate retient du volet
de justesse. Un verdict favorable à tort ferait passer pour vérifié ce qui ne l'a pas été.

    python3 -m unittest discover -s bench
"""
import copy
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import run  # noqa: E402

# Un volet de justesse mené à son terme, sans écart : deux moteurs comparés à la référence.
CLEAN = {
    "reference": "oxigraph",
    "dump": {"rusted-store": {"status": "identiques", "quads": 3242},
             "rusted-store-disque": {"status": "identiques", "quads": 3242}},
    "corpus": {"rusted-store": {"accord": 145, "non vide": 120, "non comparé": 3},
               "rusted-store-disque": {"accord": 145, "non vide": 120, "non comparé": 3}},
    "random": {"rusted-store": {"accord": 500, "non vide": 229}, "rusted-store-disque": {"accord": 500, "non vide": 229}},
    "updates": {"engines": {"rusted-store": {"accord": 150}, "rusted-store-disque": {"accord": 150}},
                "kinds": {"INSERT DATA": 40}},
    "restarts": {},
    "differences": [],
}


def verdict(**changes):
    """Code de sortie pour le volet `CLEAN` dont certaines entrées sont remplacées."""
    section = copy.deepcopy(CLEAN)
    section.update(changes)
    return run.correctness_verdict({"correctness": section})[0]


class Verdict(unittest.TestCase):
    def test_complete_comparison_without_difference(self):
        code, sentence = run.correctness_verdict({"correctness": CLEAN})
        self.assertEqual(code, 0)
        self.assertIn("oxigraph", sentence)
        self.assertIn("rusted-store-disque", sentence)

    def test_any_difference_fails(self):
        difference = {"engine": "rusted-store-disque", "phase": "requêtes aléatoires", "id": "n° 7", "kind": "contenu"}
        code, sentence = run.correctness_verdict({"correctness": dict(CLEAN, differences=[difference])})
        self.assertEqual(code, 1)
        self.assertIn("1 écart", sentence)
        self.assertIn("rusted-store-disque", sentence)

    def test_differences_come_before_incompleteness(self):
        self.assertEqual(verdict(differences=[{"engine": "rusted-store"}], restarts={"oxigraph": 1}), 1)

    def test_missing_or_interrupted_part_establishes_nothing(self):
        self.assertEqual(run.correctness_verdict({})[0], 2)
        self.assertEqual(run.correctness_verdict({"correctness": None})[0], 2)
        code, sentence = run.correctness_verdict({"correctness": {"error": "aucun moteur de référence installé"}})
        self.assertEqual(code, 2)
        self.assertIn("aucun moteur de référence installé", sentence)
        self.assertEqual(run.correctness_verdict({"correctness": {"error": "KeyError : 'oxigraph'", "trace": "…"}})[0], 2)

    def test_restarted_engine_establishes_nothing(self):
        # Ce qu'un moteur relancé a manqué n'a pas été comparé.
        self.assertEqual(verdict(restarts={"oxigraph": 2}), 2)
        self.assertEqual(verdict(restarts={"rusted-store": 1}), 2)

    def test_failed_dump_establishes_nothing(self):
        dump = copy.deepcopy(CLEAN["dump"])
        dump["rusted-store"] = {"status": "export impossible"}
        self.assertEqual(verdict(dump=dump), 2)

    def test_engine_never_compared_establishes_nothing(self):
        # Aucun écart relevé, mais aucun accord non plus : rien n'a été comparé pour ce moteur.
        silent = {"rusted-store": {"accord": 145}, "rusted-store-disque": {"non comparé": 148}}
        self.assertEqual(verdict(corpus=silent, random={"rusted-store": {"accord": 500}, "rusted-store-disque": {}},
                                 updates={"engines": {"rusted-store": {"accord": 150}, "rusted-store-disque": {}}, "kinds": {}}), 2)
        self.assertEqual(verdict(corpus={}, random={}, updates={"engines": {}, "kinds": {}}), 2)

    def test_agreements_of_one_kind_are_enough(self):
        # Passe sans requête ni mise à jour aléatoire (--queries 0 --updates 0) : le corpus suffit.
        self.assertEqual(verdict(random={"rusted-store": {}, "rusted-store-disque": {}},
                                 updates={"engines": {"rusted-store": {}, "rusted-store-disque": {}}, "kinds": {}}), 0)


if __name__ == "__main__":
    unittest.main()
