"""Tests du générateur de type LUBM."""

import io
import unittest

import lubm


def generate(universities, seed=0):
    out = io.StringIO()
    count = lubm.generate(out, universities, seed)
    return count, out.getvalue().splitlines()


class LubmTest(unittest.TestCase):
    def test_generation_is_deterministic(self):
        first = generate(1)
        self.assertEqual(first, generate(1))
        self.assertNotEqual(first[1], generate(1, seed=1)[1])

    def test_size_is_about_one_hundred_thousand_triples_per_university(self):
        count, lines = generate(1)
        self.assertEqual(count, len(lines))
        self.assertEqual(len(lines), len(set(lines)), "aucun triplet répété")
        self.assertGreater(count, 60_000)
        self.assertLess(count, 180_000)

    def test_a_larger_dataset_extends_a_smaller_one(self):
        _, one = generate(1)
        _, two = generate(2)
        # Les universités étrangères d'où viennent les diplômes sont tirées dans un
        # ensemble qui ne dépend pas du nombre d'universités générées en deçà de 50.
        self.assertEqual(two[: len(one)], one)
        self.assertGreater(len(two), len(one) + 60_000)

    def test_schema_is_rdfs_only(self):
        _, lines = generate(1)
        schema = [line for line in lines if "rdf-schema#" in line]
        expected = len(lubm.CLASSES) + sum(
            (parent is not None) + (domain is not None) + (target is not None) for _, parent, domain, target in lubm.PROPERTIES
        )
        self.assertEqual(len(schema), expected)
        self.assertTrue(all(any(word in line for word in ("subClassOf", "subPropertyOf", "domain", "range")) for line in schema))
        self.assertFalse(any("owl#" in line.split()[1] for line in lines if "/onto/univ-bench.owl#" not in line.split()[1] and "22-rdf-syntax-ns#type" not in line.split()[1] and "rdf-schema#" not in line.split()[1]))

    def test_data_states_only_the_most_specific_classes(self):
        _, lines = generate(1)
        types = {line.split()[2] for line in lines if line.split()[1].endswith("#type>")}
        general = {f"<{lubm.UB}{name}>" for name in ("Person", "Employee", "Faculty", "Professor", "Student", "Organization", "Work")}
        self.assertFalse(types & general, "les classes générales ne se trouvent que par inférence")
        properties = {line.split()[1] for line in lines}
        self.assertNotIn(f"<{lubm.UB}degreeFrom>", properties)
        self.assertIn(f"<{lubm.UB}doctoralDegreeFrom>", properties)

    def test_queries_name_terms_of_the_dataset(self):
        _, lines = generate(1)
        text = "\n".join(lines)
        self.assertEqual(len(lubm.QUERIES), 12)
        self.assertEqual(len({name for name, _, _ in lubm.QUERIES}), 12)
        for name, _, query in lubm.QUERIES:
            self.assertTrue(query.startswith("SELECT"), name)
            for iri in [part[1:].split(">")[0] for part in query.split(" ") if part.startswith("<http")]:
                self.assertIn(f"<{iri}>", text, f"{name} : {iri}")


if __name__ == "__main__":
    unittest.main()
