"""Corpus de requêtes : lecture des fichiers `.rq`, paramètres, exécution et comparaison.

Un fichier `.rq` commence par des commentaires « # clé : valeur » :

    # title: texte libre
    # category: jointures
    # mix: yes        la requête fait partie du mélange « interactif » (mesure de débit)
    # ordered: yes    ORDER BY total : la suite des lignes est comparée, pas seulement leur ensemble
    # rdf12: yes      demande les données RDF 1.2
    # compare: no     résultat non comparable entre moteurs (DESCRIBE)

Les paramètres s'écrivent %person%, %product%… ; ils sont tirés dans le jeu de données
avec une graine fixe : chaque moteur reçoit exactement les mêmes requêtes.
"""
import os
import random
import re

from . import rdf
from .datagen import FIRST, NS, SECTORS, TAGS
from .engines import JSON_RESULTS, NTRIPLES

_PARAMETER = re.compile(r"%([a-z]+[0-9]?)%")
_PROLOGUE = re.compile(r"\s*(?:#[^\n]*\n|(?:PREFIX\s+[^\s:]*:\s*<[^>]*>|BASE\s*<[^>]*>|VERSION\s*(?:\"[^\"]*\"|'[^']*'))\s*)*",
                       re.IGNORECASE)
_FORM = re.compile(r"(SELECT|ASK|CONSTRUCT|DESCRIBE)\b", re.IGNORECASE)


class Query:
    def __init__(self, identifier, text, flags):
        self.id, self.text, self.flags = identifier, text, flags
        self.title = flags.get("title", identifier)
        self.category = flags.get("category", "divers")
        self.parameters = sorted(set(_PARAMETER.findall(text)))

    def flag(self, name):
        return self.flags.get(name, "no").lower() in ("yes", "oui", "true", "1")

    @property
    def comparable(self):
        return self.flags.get("compare", "yes").lower() not in ("no", "non")


def load(directory):
    """Lit les requêtes d'un dossier, dans l'ordre des noms de fichiers."""
    queries = []
    for name in sorted(os.listdir(directory)):
        if not name.endswith(".rq"):
            continue
        with open(os.path.join(directory, name), encoding="utf-8") as stream:
            text = stream.read()
        flags, lines = {}, text.splitlines()
        while lines and lines[0].startswith("#"):
            key, colon, value = lines.pop(0)[1:].partition(":")
            if colon:
                flags[key.strip().lower()] = value.strip()
        queries.append(Query(name[:-3], "\n".join(lines) + "\n", flags))
    return queries


def _draw(name, data, rng):
    kind = name.rstrip("0123456789")
    below = lambda n: int(rng() * n)
    if kind == "person":
        return "<%sperson/%d>" % (NS, below(data["persons"]))
    if kind == "org":
        return "<%sorg/%d>" % (NS, below(data["orgs"]))
    if kind == "product":
        # les produits de petit numéro concentrent offres et avis
        return "<%sproduct/%d>" % (NS, int(data["products"] * rng() ** 2))
    if kind == "category":
        return "<%scategory/%d>" % (NS, int(data["categories"] * rng() ** 1.5))
    if kind == "country":
        return "<%scountry/%s>" % (NS, data["countries"][below(len(data["countries"]))])
    if kind == "graph":
        return "<%sgraph/src%d>" % (NS, below(data["graphs"]))
    if kind == "age":
        return str(18 + below(60))
    if kind == "year":
        return str(2010 + below(15))
    if kind == "rating":
        return str(1 + below(5))
    if kind == "lang":
        return ("en", "fr", "de")[below(3)]
    if kind == "word":
        return FIRST[below(len(FIRST))]
    if kind == "sector":
        return SECTORS[below(len(SECTORS))]
    if kind == "tag":
        return TAGS[below(len(TAGS))]
    raise KeyError("paramètre inconnu : %%%s%%" % name)


def instances(query, data, count, seed=1):
    """Rend `count` textes de la requête, paramètres tirés (un seul s'il n'y en a pas)."""
    if not query.parameters:
        return [query.text]
    texts = []
    for index in range(count):
        rng = random.Random("%s/%s/%d" % (seed, query.id, index)).random
        values = {name: _draw(name, data, rng) for name in query.parameters}
        texts.append(_PARAMETER.sub(lambda match: values[match.group(1)], query.text))
    return texts


def query_form(text):
    match = _FORM.match(text, _PROLOGUE.match(text).end())
    return match.group(1).lower() if match else "select"


class Outcome:
    """Résultat d'une requête sur un moteur : `error`, ou `kind` et `value` canoniques."""
    __slots__ = ("error", "kind", "value", "variables", "size", "seconds", "bytes")

    def __init__(self, error=None, kind=None, value=None, variables=None, size=0, seconds=0.0, length=0):
        self.error, self.kind, self.value, self.variables = error, kind, value, variables
        self.size, self.seconds, self.bytes = size, seconds, length


def run(server, text, bnodes=None, strict=False):
    """Exécute une requête et rend son résultat sous forme canonique."""
    form = query_form(text)
    response = server.query(text, JSON_RESULTS if form in ("select", "ask") else NTRIPLES)
    if not response.ok:
        return Outcome(error=response.failure(), seconds=response.seconds)
    try:
        if form in ("select", "ask"):
            parsed = rdf.parse_json_results(response.body)
            if parsed[0] == "boolean":
                return Outcome(kind="boolean", value=parsed[1], size=1, seconds=response.seconds, length=len(response.body))
            rows = rdf.canonical_rows(parsed[2], bnodes, strict)
            return Outcome(kind="rows", value=rows, variables=sorted(parsed[1]), size=len(rows),
                           seconds=response.seconds, length=len(response.body))
        quads = rdf.parse_nquads(response.body)
        return Outcome(kind="graph", value=rdf.canonical_quads(quads, bnodes, strict), size=len(quads),
                       seconds=response.seconds, length=len(response.body))
    except (ValueError, KeyError) as error:
        return Outcome(error="réponse illisible : %s" % error, seconds=response.seconds)


def compare(first, second, ordered=False):
    """Compare deux résultats. Rend None s'ils concordent, sinon (nature, lignes de détail).

    Natures : « erreurs » (les deux moteurs échouent), « erreur » (un seul),
    « contenu », « ordre », « forme ».
    """
    if first.error and second.error:
        return ("erreurs", ["premier : " + first.error[:300], "second : " + second.error[:300]])
    if first.error or second.error:
        failing, text = ("premier", first.error) if first.error else ("second", second.error)
        return ("erreur", ["%s moteur : %s" % (failing, text[:400])])
    if first.kind != second.kind:
        return ("forme", ["%s contre %s" % (first.kind, second.kind)])
    if first.kind == "boolean":
        return None if first.value == second.value else ("contenu", ["%s contre %s" % (first.value, second.value)])
    if first.kind == "rows":
        if first.variables != second.variables:
            return ("forme", ["variables : %s contre %s" % (first.variables, second.variables)])
        difference = rdf.compare_rows(first.value, second.value, ordered)
        render = rdf.show_row
    else:
        difference = rdf.compare_quads(first.value, second.value)
        render = rdf.show_quad
    if difference is None:
        return None
    lines = ["%d contre %d résultats" % difference["rows"]]
    if difference["kind"] == "contenu":
        lines[0] += " ; %d propres au premier, %d propres au second" % difference["only_counts"]
        lines += ["premier seul : " + render(item)[:400] for item in difference["only_first"][:3]]
        lines += ["second seul : " + render(item)[:400] for item in difference["only_second"][:3]]
    return (difference["kind"], lines)


def blank_node_names(server):
    """Noms stables des nœuds anonymes du jeu de données (propriété `v:bid`), par étiquette."""
    response = server.query("SELECT ?b ?id WHERE { ?b <%sv#bid> ?id }" % NS)
    if not response.ok:
        return {}
    return {row["b"][1]: row["id"][1] for row in rdf.parse_json_results(response.body)[2]
            if row["b"][0] == "B"}
