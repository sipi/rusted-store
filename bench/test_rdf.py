"""Essais de la comparaison de résultats (`benchlib/rdf.py`), cœur de la confiance dans le banc.

    python3 -m unittest discover -s bench
"""
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from benchlib import corpus, datagen, fuzz, rdf  # noqa: E402

X = rdf.XSD


def graph(text, names=None):
    return rdf.canonical_quads(rdf.parse_nquads(text), names)


def same(first, second):
    return rdf.compare_quads(graph(first), graph(second)) is None


class Reading(unittest.TestCase):
    def test_nquads(self):
        quads = rdf.parse_nquads(
            '<http://e/a> <http://e/p> "1"^^<%sinteger> .\n# commentaire\n'
            '_:b1 <http://e/q> "ch\\"a\\nt\\u00e9"@FR-ca--ltr <http://e/g> . # fin\r\n'
            '_:r <http://e/r> <<( <http://e/a> <http://e/p> <<( _:b1 <http://e/p> "x" )>> )>> .\n\n' % X)
        self.assertEqual(len(quads), 3)
        self.assertEqual(quads[0], (("I", "http://e/a"), ("I", "http://e/p"), ("L", "1", X + "integer", None, None), None))
        self.assertEqual(quads[1][2], ("L", 'ch"a\nté', None, "FR-ca", "ltr"))
        self.assertEqual(quads[1][3], ("I", "http://e/g"))
        self.assertEqual(quads[2][2][3], ("T", ("B", "b1"), ("I", "http://e/p"), ("L", "x", None, None, None)))
        self.assertEqual(rdf.nt(quads[2][2]), '<<( <http://e/a> <http://e/p> <<( _:b1 <http://e/p> "x" )>> )>>')

    def test_malformed_lines_are_rejected(self):
        for line in ("<http://e/a> <http://e/p> .", "<http://e/a> <http://e/p> \"x\"", "<http://e/a> <http://e/p> <<( <http://e/a> )>> ."):
            with self.assertRaises(ValueError):
                rdf.parse_nquads(line + "\n")

    def test_json_results(self):
        kind, variables, rows = rdf.parse_json_results(
            '{"head":{"vars":["a","t"]},"results":{"bindings":[{"a":{"type":"literal","value":"x","xml:lang":"en","its:dir":"rtl"},'
            '"t":{"type":"triple","value":{"subject":{"type":"bnode","value":"b"},"predicate":{"type":"uri","value":"http://e/p"},'
            '"object":{"type":"literal","value":"1","datatype":"%sinteger"}}}},{}]}}' % X)
        self.assertEqual((kind, variables, len(rows)), ("solutions", ["a", "t"], 2))
        self.assertEqual(rows[0]["a"], ("L", "x", None, "en", "rtl"))
        self.assertEqual(rows[0]["t"][1], ("B", "b"))
        self.assertEqual(rdf.parse_json_results(b'{"head":{},"boolean":true}'), ("boolean", True))


class Values(unittest.TestCase):
    def literal(self, lexical, datatype):
        return rdf.canonical(("L", lexical, X + datatype, None, None))

    def test_numbers_are_compared_by_value(self):
        self.assertEqual(self.literal("01", "integer"), self.literal("1", "integer"))
        self.assertEqual(self.literal("1.50", "decimal"), self.literal("1.5", "decimal"))
        self.assertEqual(self.literal("3.5E0", "double"), self.literal("3.5", "double"))
        self.assertEqual(self.literal("1", "boolean"), self.literal("true", "boolean"))
        self.assertEqual(self.literal("2020-01-01T02:00:00+02:00", "dateTime"), self.literal("2020-01-01T00:00:00Z", "dateTime"))
        self.assertNotEqual(self.literal("1", "integer"), self.literal("1", "decimal"))
        self.assertNotEqual(self.literal("1", "integer"), self.literal("2", "integer"))
        self.assertNotEqual(self.literal("INF", "double"), self.literal("-INF", "double"))

    def test_strict_mode_compares_lexical_forms(self):
        first = rdf.canonical(("L", "01", X + "integer", None, None), strict=True)
        self.assertNotEqual(first, rdf.canonical(("L", "1", X + "integer", None, None), strict=True))

    def test_other_literals_are_compared_as_written(self):
        self.assertEqual(rdf.canonical(("L", "x", None, "EN", None)), rdf.canonical(("L", "x", None, "en", None)))
        self.assertNotEqual(rdf.canonical(("L", "x", None, "en", None)), rdf.canonical(("L", "x", None, "en", "ltr")))
        self.assertEqual(rdf.canonical(("L", "x", X + "string", None, None)), rdf.canonical(("L", "x", None, None, None)))
        self.assertNotEqual(rdf.canonical(("L", "e\u0301", None, None, None)), rdf.canonical(("L", "\u00e9", None, None, None)))
        self.assertNotEqual(self.literal("abc", "integer"), self.literal("abd", "integer"))

    def rows(self, *values):
        return rdf.canonical_rows([{"x": value} for value in values])

    def test_rows(self):
        third, rounded = ("L", "0.3333333333333333", X + "double", None, None), ("L", "0.33333333333333337", X + "double", None, None)
        self.assertIsNone(rdf.compare_rows(self.rows(third, ("I", "http://e/a")), self.rows(("I", "http://e/a"), rounded)))
        self.assertEqual(rdf.compare_rows(self.rows(third, ("I", "http://e/a")), self.rows(("I", "http://e/a"), rounded), ordered=True)["kind"], "ordre")
        difference = rdf.compare_rows(self.rows(("I", "http://e/a"), ("I", "http://e/a")), self.rows(("I", "http://e/a")))
        self.assertEqual((difference["kind"], difference["only_counts"]), ("contenu", (1, 0)))
        # Arrondi à la limite de deux représentations : apparié à la seconde passe.
        low, high = ("L", "0.1234567890125", X + "double", None, None), ("L", "0.12345678901250001", X + "double", None, None)
        self.assertIsNone(rdf.compare_rows(self.rows(low), self.rows(high)))


class Graphs(unittest.TestCase):
    A = '_:x <http://e/p> _:y .\n_:y <http://e/p> "1" .\n_:z <http://e/q> "2" .\n<http://e/a> <http://e/p> "3" .\n'

    def test_isomorphism(self):
        self.assertTrue(same(self.A, '_:k <http://e/q> "2" .\n<http://e/a> <http://e/p> "3" .\n_:m <http://e/p> "1" .\n_:n <http://e/p> _:m .\n'))
        self.assertFalse(same(self.A, '_:k <http://e/q> "2" .\n<http://e/a> <http://e/p> "3" .\n_:m <http://e/p> "1" .\n_:n <http://e/p> _:k .\n'))

    def test_repeated_lines_are_one_quad(self):
        self.assertTrue(same(self.A, self.A + '_:x <http://e/p> _:y .\n'))
        self.assertFalse(same('_:a <http://e/p> "1" .\n_:b <http://e/p> "1" .\n', '_:c <http://e/p> "1" .\n'))

    def test_chains_and_triple_terms(self):
        chain = "".join('_:a%d <http://e/n> _:a%d .\n' % (i, i + 1) for i in range(30)) + '_:a30 <http://e/v> "fin" .\n'
        other = "".join('_:z%d <http://e/n> _:z%d .\n' % (40 - i, 39 - i) for i in range(30)) + '_:z10 <http://e/v> "fin" .\n'
        broken = other.replace('_:z10 <http://e/v>', '_:z11 <http://e/v>')
        self.assertTrue(same(chain, other))
        self.assertFalse(same(chain, broken))
        self.assertTrue(same('_:r <http://e/r> <<( _:s <http://e/p> "x" )>> .\n_:s <http://e/q> "1" .\n',
                             '_:u <http://e/q> "1" .\n_:v <http://e/r> <<( _:u <http://e/p> "x" )>> .\n'))
        self.assertFalse(same('_:r <http://e/r> <<( _:s <http://e/p> "x" )>> .\n_:s <http://e/q> "1" .\n',
                              '_:u <http://e/q> "1" .\n_:v <http://e/r> <<( _:v <http://e/p> "x" )>> .\n'))

    def test_named_blank_nodes(self):
        b = '_:k <http://e/q> "2" .\n<http://e/a> <http://e/p> "3" .\n_:m <http://e/p> "1" .\n_:n <http://e/p> _:m .\n'
        self.assertIsNone(rdf.compare_quads(graph(self.A, {"x": "X", "y": "Y", "z": "Z"}), graph(b, {"n": "X", "m": "Y", "k": "Z"})))
        self.assertIsNotNone(rdf.compare_quads(graph(self.A, {"x": "X", "y": "Y", "z": "Z"}), graph(b, {"n": "Y", "m": "X", "k": "Z"})))

    def test_dump_reader_agrees_with_direct_reading(self):
        reader = rdf.DumpReader()
        for text in (self.A, self.A + '<http://e/a> <http://e/p> "01"^^<%sinteger> <http://e/g> .\n' % X, self.A):
            self.assertEqual(reader.read(text), graph(text))


class Generators(unittest.TestCase):
    DATA = {"persons": 93, "orgs": 6, "products": 48, "categories": 8, "offers": 66, "reviews": 114, "graphs": 12,
            "countries": ["FR", "DE"], "rdf12": True}

    def test_same_seed_same_queries(self):
        for index in range(50):
            self.assertEqual(fuzz.query("1", index, self.DATA, True), fuzz.query("1", index, self.DATA, True))
            self.assertEqual(fuzz.update("1", index, self.DATA, True), fuzz.update("1", index, self.DATA, True))
        self.assertNotEqual([fuzz.query("1", index, self.DATA)[0] for index in range(20)],
                            [fuzz.query("2", index, self.DATA)[0] for index in range(20)])

    def test_random_queries_have_a_recognised_form(self):
        forms = {corpus.query_form(fuzz.query("1", index, self.DATA, True)[0]) for index in range(300)}
        self.assertEqual(forms, {"select", "ask", "construct"})

    def test_data_is_deterministic(self):
        import tempfile
        with tempfile.TemporaryDirectory() as first, tempfile.TemporaryDirectory() as second:
            a, b = datagen.generate(first, 2000, seed="1"), datagen.generate(second, 2000, seed="1")
            self.assertEqual(a["quads"], b["quads"])
            for left, right in zip(a["files"], b["files"]):
                with open(left, "rb") as x, open(right, "rb") as y:
                    self.assertEqual(x.read(), y.read())
            quads = []
            for path in a["files"]:
                with open(path, encoding="utf-8") as stream:
                    quads.extend(rdf.parse_nquads(stream.read()))
            self.assertEqual(len(quads), a["quads"])
            self.assertEqual(len(set(quads)), len(quads), "le générateur ne doit pas écrire deux fois le même quad")

    def test_corpus_parameters(self):
        queries = corpus.load(os.path.join(os.path.dirname(os.path.abspath(__file__)), "queries"))
        self.assertGreaterEqual(len(queries), 60)
        for query in queries:
            for text in corpus.instances(query, self.DATA, 2, "1"):
                self.assertNotIn("%", text.replace("%20", ""), query.id)
                self.assertIn(corpus.query_form(text), ("select", "ask", "construct", "describe"))


if __name__ == "__main__":
    unittest.main()
