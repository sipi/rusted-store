"""Termes RDF, lecture des sorties des moteurs et comparaison des résultats.

Rien ici ne dépend d'un moteur : les résultats sont lus dans les formats standard
(résultats SPARQL en JSON, N-Triples et N-Quads 1.2) puis ramenés à une forme
canonique avant comparaison.

Un terme est un n-uplet :
    ("I", iri) ; ("B", étiquette) ; ("L", forme lexicale, type, langue, direction) ;
    ("T", sujet, prédicat, objet) pour un terme-triplet.
"""
import hashlib
import json
import math
import re
from collections import Counter, defaultdict
from datetime import datetime, timezone
from decimal import Decimal, InvalidOperation, localcontext

XSD = "http://www.w3.org/2001/XMLSchema#"
RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#"

INTEGER_TYPES = frozenset(XSD + name for name in (
    "integer", "long", "int", "short", "byte", "nonNegativeInteger", "positiveInteger",
    "nonPositiveInteger", "negativeInteger", "unsignedLong", "unsignedInt", "unsignedShort",
    "unsignedByte"))

# --------------------------------------------------------------------------- lecture

_TOKEN = re.compile(
    r'[ \t]*(?:(?P<open><<\()|(?P<close>\)>>)'
    r'|(?P<iri><(?:[^<>\\]|\\u[0-9A-Fa-f]{4}|\\U[0-9A-Fa-f]{8})*>)'
    r'|(?P<bnode>_:[^\s<>"()]*[^\s<>"().])'
    r'|(?P<lit>"(?:[^"\\]|\\.)*")(?P<suffix>@[A-Za-z]+(?:-[A-Za-z0-9]+)*(?:--[a-z]+)?|\^\^<[^<>]*>)?'
    r'|(?P<dot>\.)|(?P<comment>\#.*))')
_ESCAPE = re.compile(r'\\(?:([tbnrf"\'\\])|u([0-9A-Fa-f]{4})|U([0-9A-Fa-f]{8}))')
_ESCAPED = {"t": "\t", "b": "\b", "n": "\n", "r": "\r", "f": "\f", '"': '"', "'": "'", "\\": "\\"}


def _unescape(text):
    if "\\" not in text:
        return text
    return _ESCAPE.sub(
        lambda m: _ESCAPED[m.group(1)] if m.group(1) else chr(int(m.group(2) or m.group(3), 16)), text)


def _parse_line(line, number):
    position, current, stack, done = 0, [], [], False
    while True:
        match = _TOKEN.match(line, position)
        if match is None:
            if line[position:].strip():
                raise ValueError("ligne %d : texte inattendu : %r" % (number, line[position:position + 60]))
            break
        position = match.end()
        if match.group("open") is not None:
            stack.append(current)
            current = []
        elif match.group("close") is not None:
            if len(current) != 3 or not stack:
                raise ValueError("ligne %d : terme-triplet mal formé" % number)
            term = ("T",) + tuple(current)
            current = stack.pop()
            current.append(term)
        elif match.group("iri") is not None:
            current.append(("I", _unescape(match.group("iri")[1:-1])))
        elif match.group("bnode") is not None:
            current.append(("B", match.group("bnode")[2:]))
        elif match.group("lit") is not None:
            lexical, suffix = _unescape(match.group("lit")[1:-1]), match.group("suffix")
            if suffix is None:
                current.append(("L", lexical, None, None, None))
            elif suffix[0] == "@":
                language, _, direction = suffix[1:].partition("--")
                current.append(("L", lexical, None, language, direction or None))
            else:
                current.append(("L", lexical, _unescape(suffix[3:-1]), None, None))
        elif match.group("dot") is not None:
            done = True
        else:
            break
    if not current and not done:
        return None
    if stack or not done or len(current) not in (3, 4):
        raise ValueError("ligne %d : quad incomplet : %r" % (number, line[:80]))
    return tuple(current) if len(current) == 4 else tuple(current) + (None,)


def parse_nquads(text):
    """Lit un document N-Triples ou N-Quads (1.2) ; rend des quads (s, p, o, graphe ou None)."""
    if isinstance(text, bytes):
        text = text.decode("utf-8")
    quads = []
    for number, line in enumerate(text.split("\n"), 1):
        quad = _parse_line(line.rstrip("\r"), number)
        if quad is not None:
            quads.append(quad)
    return quads


def _json_term(value):
    kind = value["type"]
    if kind == "uri":
        return ("I", value["value"])
    if kind == "bnode":
        return ("B", value["value"])
    if kind in ("literal", "typed-literal"):
        return ("L", value["value"], value.get("datatype"), value.get("xml:lang"), value.get("its:dir"))
    if kind == "triple":
        inner = value["value"]
        return ("T", _json_term(inner["subject"]), _json_term(inner["predicate"]), _json_term(inner["object"]))
    raise ValueError("type de terme inconnu dans les résultats JSON : %r" % kind)


def parse_json_results(data):
    """Lit des résultats SPARQL en JSON : ("boolean", bool) ou ("solutions", variables, lignes)."""
    document = json.loads(data.decode("utf-8") if isinstance(data, bytes) else data)
    if "boolean" in document:
        return ("boolean", bool(document["boolean"]))
    variables = list(document.get("head", {}).get("vars", []))
    rows = [{name: _json_term(value) for name, value in binding.items()}
            for binding in document["results"]["bindings"]]
    return ("solutions", variables, rows)


# --------------------------------------------------------------------------- écriture

def _escape(text):
    return (text.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\r", "\\r"))


def nt(term):
    """Écrit un terme dans la syntaxe N-Triples 1.2."""
    kind = term[0]
    if kind == "I":
        return "<%s>" % term[1]
    if kind == "B":
        return "_:%s" % term[1]
    if kind == "T":
        return "<<( %s %s %s )>>" % (nt(term[1]), nt(term[2]), nt(term[3]))
    _, lexical, datatype, language, direction = term
    if language:
        return '"%s"@%s%s' % (_escape(lexical), language, "--" + direction if direction else "")
    if datatype and datatype != XSD + "string":
        return '"%s"^^<%s>' % (_escape(lexical), datatype)
    return '"%s"' % _escape(lexical)


# --------------------------------------------------------------------------- forme canonique

def _round_significant(value, digits):
    if value == 0 or math.isinf(value):
        return value + 0.0
    return float("%.*g" % (digits, value))


def _canonical_number(lexical, datatype):
    """Valeur d'un littéral numérique, booléen ou temporel ; None si la forme est invalide."""
    name = datatype[len(XSD):]
    try:
        if datatype in INTEGER_TYPES:
            return int(lexical)
        if name == "decimal":
            with localcontext() as context:
                context.prec = 80
                value = Decimal(lexical)
                if not value.is_finite():
                    return None
                return format(value.quantize(Decimal("1e-12")).normalize() + 0, "f")
        if name in ("double", "float"):
            if lexical in ("INF", "+INF"):
                return "INF"
            if lexical in ("-INF", "NaN"):
                return lexical
            return _round_significant(float(lexical), 12 if name == "double" else 6)
        if name == "boolean":
            return {"true": True, "1": True, "false": False, "0": False}[lexical]
        if name == "dateTime":
            stamp = datetime.fromisoformat(lexical.replace("Z", "+00:00"))
            if stamp.tzinfo is None:
                return "local " + stamp.isoformat()
            return stamp.astimezone(timezone.utc).isoformat()
    except (ValueError, KeyError, InvalidOperation, OverflowError):
        return None
    return None


def canonical(term, bnodes=None, fresh=None, strict=False):
    """Forme canonique d'un terme pour la comparaison.

    Les littéraux numériques, booléens et `xsd:dateTime` sont comparés par valeur (les
    moteurs ne s'accordent pas sur la forme lexicale des valeurs calculées, et certains
    normalisent celle des valeurs stockées) ; `strict` compare les formes lexicales.
    Un nœud anonyme connu de `bnodes` prend son nom stable ; un autre est numéroté dans
    `fresh` selon son ordre d'apparition, ou réduit à « ? ».
    """
    kind = term[0]
    if kind == "I":
        return term
    if kind == "B":
        if bnodes is not None and term[1] in bnodes:
            return ("B", bnodes[term[1]])
        if fresh is not None:
            return ("B", "?%d" % fresh.setdefault(term[1], len(fresh)))
        return ("B", "?")
    if kind == "T":
        return ("T",) + tuple(canonical(part, bnodes, fresh, strict) for part in term[1:])
    _, lexical, datatype, language, direction = term
    if language:
        return ("L", lexical, "", language.lower(), direction or "")
    if datatype is None or datatype == XSD + "string":
        return ("L", lexical, "", "", "")
    if not strict and datatype.startswith(XSD):
        value = _canonical_number(lexical, datatype)
        if value is not None:
            return ("N", datatype, value)
    return ("L", lexical, datatype, "", "")


def _close(a, b):
    """Égalité de deux formes canoniques, aux arrondis près pour les nombres."""
    if a == b:
        return True
    if not isinstance(a, tuple) or not isinstance(b, tuple) or len(a) != len(b) or a[0] != b[0]:
        return False
    if a[0] == "N":
        if a[1] != b[1]:
            return False
        try:
            x, y = float(a[2]), float(b[2])
        except (TypeError, ValueError):
            return False
        tolerance = 1e-5 if a[1].endswith("float") else 1e-9
        return math.isclose(x, y, rel_tol=tolerance, abs_tol=1e-11)
    if a[0] == "T":
        return all(_close(x, y) for x, y in zip(a[1:], b[1:]))
    return False


def _rows_close(a, b):
    return len(a) == len(b) and all(x[0] == y[0] and _close(x[1], y[1]) for x, y in zip(a, b))


def canonical_rows(rows, bnodes=None, strict=False):
    """Lignes de solutions sous forme canonique : n-uplets triés de (variable, terme)."""
    result = []
    for row in rows:
        fresh = {}
        result.append(tuple((name, canonical(row[name], bnodes, fresh, strict)) for name in sorted(row)))
    return result


def _sort_key(item):
    return repr(item)


def compare_rows(a, b, ordered=False):
    """Compare deux listes de lignes canoniques. Rend None si elles concordent, sinon un
    dictionnaire décrivant l'écart (`kind` : « contenu » ou « ordre »)."""
    if a == b:
        return None
    if len(a) == len(b) and ordered and all(_rows_close(x, y) for x, y in zip(a, b)):
        return None
    count_a, count_b = Counter(a), Counter(b)
    only_a = list((count_a - count_b).elements())
    only_b = list((count_b - count_a).elements())
    # Seconde passe : apparier les lignes restantes aux arrondis près.
    if only_a and len(only_a) == len(only_b) and len(only_a) <= 5000:
        remaining = sorted(only_b, key=_sort_key)
        unmatched = []
        for row in sorted(only_a, key=_sort_key):
            for index, candidate in enumerate(remaining):
                if _rows_close(row, candidate):
                    del remaining[index]
                    break
            else:
                unmatched.append(row)
        only_a, only_b = unmatched, remaining
    if only_a or only_b:
        return {"kind": "contenu", "rows": (len(a), len(b)),
                "only_first": sorted(only_a, key=_sort_key)[:5], "only_second": sorted(only_b, key=_sort_key)[:5],
                "only_counts": (len(only_a), len(only_b))}
    if ordered:
        return {"kind": "ordre", "rows": (len(a), len(b))}
    return None


# --------------------------------------------------------------------------- graphes

def _bnode_labels(term, found):
    if term is None:
        return
    if term[0] == "B":
        found.add(term[1])
    elif term[0] == "T":
        for part in term[1:]:
            _bnode_labels(part, found)


def _recolor(term, colors, marked=None):
    """Remplace chaque nœud anonyme par sa couleur ; `marked`, par « * »."""
    if term is None:
        return None
    if term[0] == "B":
        return ("B", "*" if term[1] == marked else colors.get(term[1], term[1]))
    if term[0] == "T":
        return ("T",) + tuple(_recolor(part, colors, marked) for part in term[1:])
    return term


def canonical_quads(quads, bnodes=None, strict=False):
    """Multiensemble canonique de quads, à une bijection près des nœuds anonymes.

    Les nœuds anonymes qui ne sont pas nommés par `bnodes` reçoivent une couleur tirée de
    leur voisinage (raffinement itéré). Deux graphes isomorphes donnent toujours le même
    multiensemble ; deux graphes différents ne peuvent être confondus que si des nœuds
    anonymes y sont indiscernables par leur voisinage.
    """
    ground, open_rows, labels = [], [], set()
    # Un document peut répéter un quad : c'est le même quad (mêmes termes, mêmes étiquettes).
    for quad in dict.fromkeys(quads):
        row = tuple(None if term is None else _keep_bnodes(term, bnodes, strict) for term in quad)
        found = set()
        for term in row:
            _bnode_labels(term, found)
        found = {label for label in found if not label.startswith("=")}
        if found:
            open_rows.append((row, found))
            labels |= found
        else:
            ground.append(row)
    result = Counter(ground)
    if open_rows:
        colors = {label: "" for label in labels}
        classes = 1
        for _ in range(40):
            signatures = defaultdict(list)
            for row, found in open_rows:
                for label in found:
                    signatures[label].append(repr(tuple(_recolor(term, colors, label) for term in row)))
            colors = {label: hashlib.md5("\n".join(sorted(signatures[label])).encode("utf-8")).hexdigest()[:16]
                      for label in labels}
            distinct = len(set(colors.values()))
            if distinct == classes:
                break
            classes = distinct
        result.update(tuple(_recolor(term, colors) for term in row) for row, _ in open_rows)
    return result


class DumpReader:
    """Lit les exports successifs d'un même moteur. La forme canonique de chaque ligne
    est gardée en mémoire : d'un export au suivant, la plupart des lignes sont inchangées."""

    def __init__(self):
        self.lines = {}

    def read(self, text, bnodes=None):
        """Rend le multiensemble canonique des quads d'un export N-Quads."""
        if isinstance(text, bytes):
            text = text.decode("utf-8")
        ground, pending, cache = [], [], self.lines
        for number, line in enumerate(text.split("\n"), 1):
            known = cache.get(line)
            if known is None:
                quad = _parse_line(line.rstrip("\r"), number)
                if quad is None:
                    known = ()
                elif "_:" in line:
                    known = (quad, None)
                else:
                    known = (None, tuple(None if term is None else canonical(term) for term in quad))
                cache[line] = known
            if not known:
                continue
            if known[0] is None:
                ground.append(known[1])
            else:
                pending.append(known[0])
        result = Counter(dict.fromkeys(ground, 1))
        if pending:
            result.update(canonical_quads(pending, bnodes))
        return result


def _keep_bnodes(term, bnodes, strict):
    """Forme canonique qui garde l'étiquette des nœuds anonymes non nommés (pour le raffinement)."""
    if term[0] == "B":
        if bnodes is not None and term[1] in bnodes:
            return ("B", "=" + bnodes[term[1]])
        return term
    if term[0] == "T":
        return ("T",) + tuple(_keep_bnodes(part, bnodes, strict) for part in term[1:])
    return canonical(term, None, None, strict)


def compare_quads(a, b):
    """Compare deux multiensembles canoniques de quads ; None s'ils concordent."""
    if a == b:
        return None
    only_a, only_b = list((a - b).elements()), list((b - a).elements())
    if only_a and len(only_a) == len(only_b) and len(only_a) <= 5000:
        remaining, unmatched = sorted(only_b, key=_sort_key), []
        for quad in sorted(only_a, key=_sort_key):
            for index, candidate in enumerate(remaining):
                if all(x == y or (x is not None and y is not None and _close(x, y)) for x, y in zip(quad, candidate)):
                    del remaining[index]
                    break
            else:
                unmatched.append(quad)
        only_a, only_b = unmatched, remaining
    if not only_a and not only_b:
        return None
    return {"kind": "contenu", "rows": (sum(a.values()), sum(b.values())),
            "only_first": sorted(only_a, key=_sort_key)[:5], "only_second": sorted(only_b, key=_sort_key)[:5],
            "only_counts": (len(only_a), len(only_b))}


def show(term):
    """Rend lisible un terme canonique."""
    if term is None:
        return "—"
    kind = term[0]
    if kind == "I":
        return "<%s>" % term[1]
    if kind == "B":
        return "_:%s" % term[1]
    if kind == "N":
        return "%s^^xsd:%s" % (term[2], term[1][len(XSD):])
    if kind == "T":
        return "<<( %s )>>" % " ".join(show(part) for part in term[1:])
    text = '"%s"' % _escape(term[1] if len(term[1]) <= 80 else term[1][:77] + "...")
    if term[3]:
        return text + "@" + term[3] + ("--" + term[4] if term[4] else "")
    return text + ("^^<%s>" % term[2] if term[2] else "")


def show_row(row):
    """Rend lisible une ligne canonique de solutions."""
    return "{ " + ", ".join("?%s = %s" % (name, show(term)) for name, term in row) + " }"


def show_quad(quad):
    """Rend lisible un quad canonique."""
    return " ".join(show(term) for term in quad[:3]) + ("" if quad[3] is None else " " + show(quad[3]))
