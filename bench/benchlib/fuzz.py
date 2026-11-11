"""Requêtes et mises à jour aléatoires pour la comparaison différentielle.

Le générateur connaît le schéma du jeu synthétique (`datagen`) : il assemble des motifs
connexes — donc sans produit cartésien — puis les enrichit d'OPTIONAL, UNION, MINUS,
EXISTS, BIND, VALUES, sous-requêtes, chemins, filtres typés, agrégats et modificateurs.

Il s'interdit ce que les spécifications laissent libre, pour qu'un écart entre deux
moteurs soit toujours un écart de justesse :

- pas de LIMIT sans ordre total ; tri seulement sur des types dont l'ordre est défini ;
- pas de GROUP_CONCAT ni de SAMPLE (ordre et choix libres), pas de RAND, NOW, UUID ;
- pas de STR sur une valeur calculée (la forme lexicale d'un nombre calculé est libre) ;
- pas d'alternative de chemins pouvant mener deux fois au même nœud.

Chaque requête est tirée d'une graine propre : (graine, numéro) suffit à la retrouver.
"""
import random
import re

from .datagen import CITIES, COUNTRIES, FIRST, LAST, NS, SECTORS, TAGS, decimal_text

PREFIXES = ("PREFIX v: <http://bench.example/v#>\n"
            "PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\n"
            "PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>\n"
            "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n")

SCHEMA = {
    "Person": {"v:name": "string", "v:age": "int", "v:birthDate": "date", "v:country": "Country",
               "v:registered": "datetime", "v:active": "bool", "v:score": "decimal", "v:worksFor": "Organization",
               "v:email": "string", "v:height": "double", "v:motto": "langstring", "v:knows": "Person",
               "v:address": "Address"},
    "Organization": {"v:name": "string", "v:country": "Country", "v:founded": "int", "v:sector": "string",
                     "v:partOf": "Organization"},
    "Category": {"rdfs:label": "langstring", "v:broader": "Category"},
    "Country": {"rdfs:label": "string", "v:region": "string", "v:population": "int"},
    "Product": {"rdfs:label": "langstring", "v:producer": "Organization", "v:price": "decimal",
                "v:released": "datetime", "v:stock": "int", "v:category": "Category", "v:weight": "double",
                "v:tag": "string"},
    "Offer": {"v:product": "Product", "v:vendor": "Organization", "v:price": "decimal", "v:validFrom": "datetime",
              "v:deliveryDays": "int"},
    "Review": {"v:about": "Product", "v:reviewer": "Person", "v:rating": "int", "v:date": "datetime",
               "v:text": "langstring", "v:title": "string"},
    "Address": {"v:city": "string", "v:postalCode": "string", "v:bid": "string"},
    "Source": {"v:name": "string", "v:trust": "decimal"},
}
BACKWARD = {}
for _class, _properties in SCHEMA.items():
    for _property, _range in _properties.items():
        if _range in SCHEMA:
            BACKWARD.setdefault(_range, []).append((_class, _property))
ROOTS = ["Person"] * 4 + ["Product"] * 3 + ["Review"] * 3 + ["Organization"] * 2 + ["Offer"] * 2 + ["Category", "Country"]
CLOSURES = ("v:knows", "v:partOf", "v:broader")
NUMERIC = ("int", "decimal", "double")
RANGES = {"v:age": (18, 90), "v:founded": (1900, 2022), "v:stock": (0, 400), "v:population": (5, 1400),
          "v:rating": (1, 5), "v:deliveryDays": (1, 30), "v:score": (0, 100), "v:price": (1, 2500),
          "v:trust": (0, 1), "v:height": (1, 2), "v:weight": (0, 500)}
FRAGMENTS = {"v:name": FIRST[:12] + LAST[:10] + ["a", "e", "é", "an", "S", "Group", "Labs", " "],
             "v:email": ["user1", "user", "@corp", "@mail", ".example", "9"],
             "v:sector": SECTORS, "v:tag": TAGS, "v:city": CITIES, "v:postalCode": ["1", "0", "42", "99"],
             "v:title": ["Review", "Opinion", "Feedback", "1"], "v:region": ["Europe", "Asia", "Africa", "a"],
             "rdfs:label": ["France", "Category", "Catégorie", "lamp", "red", "1", "a", "United"],
             "v:text": ["Works", "price", "!", "week", "trop", "説明"], "v:motto": ["simple", "more", "loin", "gap"],
             "v:bid": ["addr1", "addr"], "v:name@Source": ["Source 1", "Source"]}
LANGS = ["en", "fr", "de", "es", "ja", "en-GB"]
ORDERABLE = {"int", "decimal", "double", "string", "datetime", "bool"} | {name for name in SCHEMA if name != "Address"}


class _Random:
    def __init__(self, seed):
        self.random = random.Random(seed).random

    def below(self, n):
        return int(self.random() * n)

    def between(self, low, high):
        return low + int(self.random() * (high - low + 1))

    def pick(self, items):
        return items[int(self.random() * len(items))]

    def chance(self, probability):
        return self.random() < probability


class _Draft(_Random):
    """Une requête en cours d'assemblage."""

    def __init__(self, seed, data, rdf12):
        _Random.__init__(self, seed)
        self.data, self.rdf12 = data, rdf12
        self.kinds, self.source = {}, {}
        self.optional, self.computed = set(), set()
        self.core, self.inner, self.extras, self.filters = [], [], [], []
        self.nodes = []
        self.closure_used = False
        self.counter = 0
        self.graph_term = None

    # ---------------------------------------------------------------- termes
    def var(self, kind, source=None):
        self.counter += 1
        name = "?v%d" % self.counter
        self.kinds[name] = kind
        if source:
            self.source[name] = source
        return name

    def entity(self, kind):
        data = self.data
        if kind == "Person":
            return "<%sperson/%d>" % (NS, self.below(data["persons"]))
        if kind == "Organization":
            return "<%sorg/%d>" % (NS, self.below(data["orgs"]))
        if kind == "Product":
            return "<%sproduct/%d>" % (NS, int(data["products"] * self.random() ** 2))
        if kind == "Category":
            return "<%scategory/%d>" % (NS, self.below(data["categories"]))
        if kind == "Country":
            return "<%scountry/%s>" % (NS, self.pick(COUNTRIES)[0])
        if kind == "Offer":
            return "<%soffer/%d>" % (NS, self.below(data["offers"]))
        if kind == "Review":
            return "<%sreview/%d>" % (NS, self.below(data["reviews"]))
        if kind == "Source":
            return "<%sgraph/src%d>" % (NS, self.below(data["graphs"]))
        return None

    def number(self, kind, source=None):
        low, high = RANGES.get(source, (0, 100))
        if kind == "int":
            return str(self.between(low, high))
        value = decimal_text(self.between(low * 100, high * 100))
        return value if "." in value or kind != "decimal" else value + ".0"

    def stamp(self):
        return '"%04d-%02d-%02dT%02d:00:00Z"^^xsd:dateTime' % (self.between(2006, 2024), self.between(1, 12),
                                                               self.between(1, 28), self.below(24))

    def fragment(self, source):
        return self.pick(FRAGMENTS.get(source, ["a", "e", "1", "S"]))

    def quoted(self, text):
        return '"%s"' % text.replace("\\", "\\\\").replace('"', '\\"')

    def literal(self, kind, source=None):
        if kind in NUMERIC:
            return self.number(kind, source)
        if kind == "bool":
            return self.pick(["true", "false"])
        if kind == "string":
            return self.quoted(self.fragment(source))
        if kind == "langstring":
            return '%s@%s' % (self.quoted(self.fragment(source)), self.pick(LANGS))
        if kind == "datetime":
            return self.stamp()
        if kind == "date":
            return '"%04d-%02d-%02d"^^xsd:date' % (self.between(1940, 2007), self.between(1, 12), self.between(1, 28))
        return '"x"'

    # ---------------------------------------------------------------- motif
    def path(self, prop, cls, target):
        """Rend (chemin, nature de l'objet) : le prédicat lui-même ou une variante."""
        draw = self.random()
        if target in SCHEMA:
            if prop in CLOSURES and not self.closure_used and draw < 0.25:
                self.closure_used = True
                return prop + self.pick(["+", "*", "?"]), target
            if draw < 0.37 and target != "Address":
                following = self.pick(sorted(SCHEMA[target]))
                return "%s/%s" % (prop, following), SCHEMA[target][following]
            if draw < 0.41:
                return "!(%s|rdf:type)" % prop, "any"
            if draw < 0.45:
                others = sorted(name for name, kind in SCHEMA[cls].items() if kind in SCHEMA and kind != target)
                if others:
                    return "(%s|%s)" % (prop, self.pick(others)), "iri"
        elif draw < 0.10:
            others = sorted(name for name, kind in SCHEMA[cls].items() if name != prop and kind not in SCHEMA)
            if others:
                other = self.pick(others)
                kind = SCHEMA[cls][other]
                if kind == target:
                    return "(%s|%s)" % (prop, other), target
                if kind in NUMERIC and target in NUMERIC:
                    return "(%s|%s)" % (prop, other), "numeric"
                return "(%s|%s)" % (prop, other), "any"
        return prop, target

    def add(self, cls, text):
        (self.inner if cls == "Review" else self.core).append(text)

    def step(self):
        term, cls = self.nodes[self.below(len(self.nodes))] if self.chance(0.5) else self.nodes[-1]
        backward = BACKWARD.get(cls, [])
        if backward and self.chance(0.25):
            owner, prop = self.pick(backward)
            subject = self.var(owner)
            self.add(owner, "%s %s %s ." % (subject, prop, term))
            self.nodes.append((subject, owner))
            return
        prop = self.pick(sorted(SCHEMA[cls]))
        path, target = self.path(prop, cls, SCHEMA[cls][prop])
        source = prop if path == prop else None
        if term.startswith("?") and (path.startswith("!(") or path.endswith(("*", "?"))):
            # Un ensemble nié admet tout prédicat, un chemin de longueur nulle tout nœud du
            # graphe : la variable sujet n'est plus bornée à sa classe (nœuds anonymes et
            # littéraux compris), et ne se prête plus à un tri.
            self.kinds[term] = "any"
            if not path.startswith("!("):
                target = "any"
        if self.chance(0.15) and path == prop:
            constant = self.entity(target) if target in SCHEMA else self.literal(target, prop)
            if constant:
                self.add(cls, "%s %s %s ." % (term, path, constant))
                return
        obj = self.var(target, source)
        self.add(cls, "%s %s %s ." % (term, path, obj))
        if target in SCHEMA:
            self.nodes.append((obj, target))

    def leaf(self, cls=None):
        """Un triplet neuf attaché à un nœud existant : (classe du sujet, texte, variable objet)."""
        candidates = [node for node in self.nodes if cls is None or node[1] == cls]
        term, owner = self.pick(candidates)
        prop = self.pick(sorted(SCHEMA[owner]))
        obj = self.var(SCHEMA[owner][prop], prop)
        return owner, "%s %s %s ." % (term, prop, obj), obj

    def build(self):
        root = self.pick(ROOTS)
        if self.chance(0.3):
            term = self.entity(root)
        else:
            term = self.var(root)
            if self.chance(0.4):
                self.add(root, "%s rdf:type v:%s ." % (term, root))
        self.nodes.append((term, root))
        for _ in range(self.between(1, 4)):
            self.step()
        if not self.core and not self.inner:
            self.step()
        for _ in range(self.below(4)):
            self.decorate()
        for _ in range(self.below(3)):
            name = self.any_variable()
            if name:
                self.filters.append("FILTER(%s)" % self.condition(name))

    def decorate(self):
        draw = self.random()
        outer = [node for node in self.nodes if node[1] != "Review"]
        if draw < 0.30:
            owner, text, obj = self.leaf()
            condition = " FILTER(%s)" % self.condition(obj) if self.chance(0.3) else ""
            self.add(owner, "OPTIONAL { %s%s }" % (text, condition))
            self.optional.add(obj)
        elif draw < 0.42 and outer:
            term, cls = self.pick(outer)
            literals = sorted(name for name, kind in SCHEMA[cls].items() if kind not in SCHEMA)
            if len(literals) >= 2:
                first = self.pick(literals)
                second = self.pick([name for name in literals if name != first])
                kinds = {SCHEMA[cls][first], SCHEMA[cls][second]}
                kind = kinds.pop() if len(kinds) == 1 else ("numeric" if kinds <= set(NUMERIC) else "any")
                obj = self.var(kind)
                self.extras.append("{ %s %s %s } UNION { %s %s %s }" % (term, first, obj, term, second, obj))
        elif draw < 0.52 and outer:
            term, cls = self.pick(outer)
            if term.startswith("?"):
                prop = self.pick(sorted(SCHEMA[cls]))
                target = SCHEMA[cls][prop]
                constant = self.entity(target) if target in SCHEMA else self.literal(target, prop)
                self.extras.append("MINUS { %s %s %s }" % (term, prop, constant or "?minus"))
        elif draw < 0.66 and outer:
            term, cls = self.pick(outer)
            prop = self.pick(sorted(SCHEMA[cls]))
            inner = self.var(SCHEMA[cls][prop], prop)
            condition = " FILTER(%s)" % self.condition(inner) if self.chance(0.5) else ""
            del self.kinds[inner]
            self.filters.append("FILTER %sEXISTS { %s %s %s%s }" % ("NOT " if self.chance(0.5) else "", term, prop, inner, condition))
        elif draw < 0.80:
            name = self.any_variable()
            if name:
                expression, kind = self.expression(name)
                target = self.var(kind)
                self.computed.add(target)
                self.optional.add(target)
                self.extras.append("BIND(%s AS %s)" % (expression, target))
        elif draw < 0.88 and outer:
            term, cls = self.pick(outer)
            if term.startswith("?") and self.entity(cls):
                values = " ".join(sorted({self.entity(cls) for _ in range(self.between(1, 5))}))
                self.extras.append("VALUES %s { %s }" % (term, values))
        elif draw < 0.95 and outer:
            term, cls = self.pick(outer)
            if term.startswith("?"):
                prop = self.pick(sorted(SCHEMA[cls]))
                counted = self.var("int")
                self.computed.add(counted)
                self.extras.append("{ SELECT %s (COUNT(?z) AS %s) WHERE { %s %s ?z } GROUP BY %s }"
                                   % (term, counted, term, prop, term))
        elif self.rdf12:
            self.rdf12_element()

    def rdf12_element(self):
        persons = [node for node in self.nodes if node[1] == "Person"]
        draw = self.random()
        if persons and draw < 0.6:
            term, _ = self.pick(persons)
            other, value = self.var("Person"), self.var("decimal", "v:trust")
            if self.chance(0.5):
                reifier = self.var("Reifier")
                self.core.append("%s rdf:reifies <<( %s v:knows %s )>> ; v:confidence %s ." % (reifier, term, other, value))
            else:
                self.core.append("<< %s v:knows %s >> v:confidence %s ." % (term, other, value))
            self.nodes.append((other, "Person"))
        elif draw < 0.8:
            who, inner = self.var("Person"), self.var("triple")
            self.core.append("?claim%d v:states <<( %s v:believes %s )>> ." % (self.counter, who, inner))
            self.nodes.append((who, "Person"))
        else:
            products = [node for node in self.nodes if node[1] == "Product"]
            if products:
                label = self.var("langstring", "rdfs:label")
                self.core.append("%s rdfs:label %s ." % (self.pick(products)[0], label))
                self.filters.append("FILTER(%s)" % self.pick(["hasLANGDIR(%s)", 'LANGDIR(%s) = "rtl"', "!hasLANGDIR(%s)",
                                                              'LANGDIR(%s) != "ltr"']) % label)

    # ---------------------------------------------------------------- expressions
    def any_variable(self, kinds=None):
        names = sorted(name for name, kind in self.kinds.items() if kinds is None or kind in kinds)
        return self.pick(names) if names else None

    def condition(self, name):
        """Expression booléenne portant sur une variable, selon sa nature."""
        kind, source = self.kinds.get(name, "any"), self.source.get(name)
        if name in self.optional and self.chance(0.3):
            return self.pick(["BOUND(%s)", "!BOUND(%s)"]) % name
        if self.chance(0.12):
            other = self.any_variable()
            if other and other != name:
                joiner = self.pick(["&&", "||"])
                return "(%s %s %s)" % (self.simple(name, kind, source), joiner,
                                       self.simple(other, self.kinds.get(other, "any"), self.source.get(other)))
        text = self.simple(name, kind, source)
        return "!(%s)" % text if self.chance(0.08) else text

    def simple(self, name, kind, source):
        pick = self.pick
        if kind in NUMERIC or kind == "numeric":
            constant = self.number("int" if kind in ("int", "numeric") else kind, source)
            if name in self.computed:
                constant = str(self.between(0, 5))
            options = ["%s > %s", "%s <= %s", "%s = %s", "%s != %s", "%s + 1 > %s", "%s * 2 < %s", "(%s / 2) > %s",
                       "ABS(%s - %s) < 5", "-%s < -%s", "FLOOR(%s) >= %s", "CEIL(%s) < %s", "ROUND(%s) = %s",
                       "xsd:double(%s) > %s", "xsd:integer(%s) <= %s"]
            draw = self.random()
            if draw < 0.08:
                return "%s IN (%s, %s, %s)" % (name, constant, self.number("int", source), self.number("int", source))
            if draw < 0.14:
                return pick(["isNumeric(%s)", "DATATYPE(%s) = xsd:integer", "DATATYPE(%s) = xsd:decimal",
                             "isLiteral(%s)", 'LANG(%s) = ""']) % name
            if draw < 0.2:
                low = self.number("int", source)
                return "(%s >= %s && %s < %s + 10)" % (name, low, name, low)
            return pick(options) % (name, constant)
        if kind == "bool":
            return pick(["%s", "!%s", "%s = true", "%s != true", "%s = false", "DATATYPE(%s) = xsd:boolean"]) % name
        if kind == "string":
            fragment = self.quoted(self.fragment(source))
            options = ["STRSTARTS(%s, %s)", "STRENDS(%s, %s)", "CONTAINS(%s, %s)", "%s < %s", "%s >= %s", "%s = %s",
                       "%s != %s", "REGEX(%s, %s)", 'REGEX(%s, %s, "i")', "CONTAINS(LCASE(%s), LCASE(%s))",
                       'STRBEFORE(%s, " ") = %s', 'STRAFTER(%s, " ") > %s', "SUBSTR(%s, 1, 2) <= %s",
                       "CONCAT(%s, %s) > %s" % ("%s", "%s", fragment)]
            draw = self.random()
            if draw < 0.2:
                return pick(["STRLEN(%s) > %d", "STRLEN(%s) <= %d", "STRLEN(%s) = %d"]) % (name, self.between(1, 20))
            if draw < 0.3:
                return pick(["UCASE(%s) != %s", "LCASE(%s) = %s", "ENCODE_FOR_URI(%s) = %s"]) % (name, name)
            if draw < 0.36:
                return pick(['SHA1(%s) < "8"', 'MD5(%s) > "8"', 'LANG(%s) = ""', "DATATYPE(%s) = xsd:string",
                             "isLiteral(%s)", "!isNumeric(%s)"]) % name
            return pick(options) % (name, fragment)
        if kind == "langstring":
            fragment, tag = self.quoted(self.fragment(source)), pick(LANGS)
            return pick(['LANG(%s) = "%s"' % (name, tag), 'LANGMATCHES(LANG(%s), "%s")' % (name, tag.split("-")[0]),
                         'LANGMATCHES(LANG(%s), "*")' % name, "CONTAINS(%s, %s)" % (name, fragment),
                         "STRSTARTS(STR(%s), %s)" % (name, fragment), "STRLEN(%s) > %d" % (name, self.between(3, 25)),
                         "%s = %s@%s" % (name, fragment, tag), "UCASE(%s) != %s" % (name, name),
                         "STRLEN(STR(%s)) < %d" % (name, self.between(3, 25)), "DATATYPE(%s) = rdf:langString" % name,
                         'LANG(%s) != "%s"' % (name, tag)])
        if kind == "datetime":
            return pick(["YEAR(%s) = %d" % (name, self.between(2006, 2024)), "YEAR(%s) > %d" % (name, self.between(2006, 2024)),
                         "MONTH(%s) <= %d" % (name, self.between(1, 12)), "DAY(%s) = %d" % (name, self.between(1, 28)),
                         "HOURS(%s) < %d" % (name, self.between(1, 23)), "%s > %s" % (name, self.stamp()),
                         "%s <= %s" % (name, self.stamp()), 'TZ(%s) = "Z"' % name, "MINUTES(%s) < SECONDS(%s)" % (name, name),
                         'STR(%s) > "%d"' % (name, self.between(2006, 2024)), "DATATYPE(%s) = xsd:dateTime" % name])
        if kind == "date":
            return pick(['STR(%s) > "%d"' % (name, self.between(1940, 2007)), "DATATYPE(%s) = xsd:date" % name,
                         'STRSTARTS(STR(%s), "19")' % name, "isLiteral(%s)" % name,
                         'STRENDS(STR(%s), "-%02d")' % (name, self.between(1, 28))])
        if kind in SCHEMA and kind != "Address":
            first, second = self.entity(kind), self.entity(kind)
            return pick(["%s = %s" % (name, first), "%s != %s" % (name, first), "%s IN (%s, %s)" % (name, first, second),
                         "%s NOT IN (%s, %s)" % (name, first, second), "isIRI(%s)" % name, "sameTerm(%s, %s)" % (name, first),
                         'CONTAINS(STR(%s), "%d")' % (name, self.below(10)), "STRLEN(STR(%s)) > %d" % (name, self.between(28, 36)),
                         'STRENDS(STR(%s), "%d")' % (name, self.below(10)), "!isLiteral(%s)" % name,
                         "STR(%s) < STR(%s)" % (name, first)])
        if kind in ("Address", "Reifier"):
            return pick(["isBlank(%s)", "!isIRI(%s)", "!isLiteral(%s)", "isIRI(%s)", "BOUND(%s)"]) % name
        if kind == "triple":
            return pick(["isTRIPLE(%s)", "isIRI(SUBJECT(%s))", "isLiteral(OBJECT(%s))", "!isBlank(%s)",
                         "PREDICATE(%s) = v:price", "OBJECT(%s) > 1000"]) % name
        return pick(["isIRI(%s)", "isLiteral(%s)", "isNumeric(%s)", "BOUND(%s)", "!isBlank(%s)", 'LANG(%s) = "en"',
                     "DATATYPE(%s) = xsd:integer", "DATATYPE(%s) = xsd:string", "isLiteral(%s) && STRLEN(STR(%s)) > 6" % ("%s", name),
                     'isIRI(%s) && CONTAINS(STR(%s), "1")' % ("%s", name)]) % name

    def expression(self, name):
        """Rend (expression, nature du résultat) calculée à partir d'une variable."""
        kind, source, pick = self.kinds.get(name, "any"), self.source.get(name), self.pick
        stored = name not in self.computed
        if kind in NUMERIC or kind == "numeric":
            constant = self.number("int", source)
            choices = [("%s + %s" % (name, constant), kind), ("%s * 2" % name, kind), ("-%s" % name, kind),
                       ("%s / 4" % name, "decimal" if kind in ("int", "decimal") else kind),
                       ("ABS(%s - %s)" % (name, constant), kind), ("FLOOR(%s)" % name, kind), ("CEIL(%s)" % name, kind),
                       ("ROUND(%s)" % name, kind), ("xsd:double(%s)" % name, "double"), ("%s > %s" % (name, constant), "bool"),
                       ('IF(%s > %s, "haut", "bas")' % (name, constant), "string"), ("%s * %s" % (name, name), kind)]
            other = self.any_variable(NUMERIC)
            if other and other != name:
                choices += [("%s + %s" % (name, other), "numeric"), ("%s / %s" % (name, other), "numeric"),
                            ("%s - %s" % (name, other), "numeric")]
            if stored and kind != "numeric":
                choices += [("STR(%s)" % name, "string"), ("xsd:string(%s)" % name, "string")]
            return pick(choices)
        if kind == "string":
            fragment = self.quoted(self.fragment(source))
            return pick([("UCASE(%s)" % name, "string"), ("LCASE(%s)" % name, "string"), ("STRLEN(%s)" % name, "int"),
                         ('CONCAT(%s, "-", %s)' % (name, fragment), "string"), ("SUBSTR(%s, 2, 3)" % name, "string"),
                         ('STRAFTER(%s, " ")' % name, "string"), ('STRBEFORE(%s, " ")' % name, "string"),
                         ("REPLACE(%s, %s, \"_\")" % (name, self.quoted(self.pick(["a", "e", "[0-9]+", "\\s", "^.", "(.)$"]))), "string"),
                         ("ENCODE_FOR_URI(%s)" % name, "string"), ("MD5(%s)" % name, "string"),
                         ("SHA256(%s)" % name, "string"), ('STRLANG(%s, "en")' % name, "langstring"),
                         ("CONTAINS(%s, %s)" % (name, fragment), "bool"), ("STRDT(%s, v:custom)" % name, "any"),
                         ("IRI(CONCAT(\"http://bench.example/x/\", ENCODE_FOR_URI(%s)))" % name, "iri")])
        if kind == "langstring":
            return pick([("LANG(%s)" % name, "string"), ("STR(%s)" % name, "string"), ("UCASE(%s)" % name, "langstring"),
                         ("STRLEN(%s)" % name, "int"), ("SUBSTR(%s, 1, 4)" % name, "langstring"),
                         ('LANGMATCHES(LANG(%s), "en")' % name, "bool"), ("DATATYPE(%s)" % name, "iri")])
        if kind == "datetime":
            return pick([("YEAR(%s)" % name, "int"), ("MONTH(%s)" % name, "int"), ("DAY(%s)" % name, "int"),
                         ("HOURS(%s)" % name, "int"), ("MINUTES(%s)" % name, "int"), ("SECONDS(%s)" % name, "decimal"),
                         ("TZ(%s)" % name, "string"), ("STR(%s)" % name, "string"),
                         ("YEAR(%s) * 100 + MONTH(%s)" % (name, name), "int")])
        if kind == "bool":
            return pick([("!%s" % name, "bool"), ("IF(%s, 1, 0)" % name, "int"), ("STR(%s)" % name, "string")])
        if kind in SCHEMA and kind != "Address":
            return pick([("STR(%s)" % name, "string"), ("STRLEN(STR(%s))" % name, "int"), ("isIRI(%s)" % name, "bool"),
                         ('STRAFTER(STR(%s), "example/")' % name, "string"), ("%s = %s" % (name, self.entity(kind)), "bool")]
                        + ([("TRIPLE(%s, v:seen, true)" % name, "triple")] if self.rdf12 else []))
        if kind == "triple":
            return pick([("SUBJECT(%s)" % name, "iri"), ("PREDICATE(%s)" % name, "iri"), ("OBJECT(%s)" % name, "any"),
                         ("isTRIPLE(%s)" % name, "bool")])
        return pick([("isIRI(%s)" % name, "bool"), ("isLiteral(%s)" % name, "bool"), ("BOUND(%s)" % name, "bool"),
                     ("DATATYPE(%s)" % name, "iri"), ("isBlank(%s)" % name, "bool"),
                     ('COALESCE(LANG(%s), "aucune")' % name, "string")])

    # ---------------------------------------------------------------- rendu
    def group(self):
        parts = list(self.core)
        if self.inner:
            if self.graph_term is None:
                if self.chance(0.3):
                    self.graph_term = self.entity("Source")
                else:
                    self.graph_term = self.var("Source")
                    self.nodes.append((self.graph_term, "Source"))
            parts.append("GRAPH %s { %s }" % (self.graph_term, " ".join(self.inner)))
        return " ".join(parts + self.extras + self.filters)

    def orderable(self, names):
        return all(self.kinds.get(name) in ORDERABLE and name not in self.computed or
                   (name in self.computed and self.kinds.get(name) in ("int", "string", "bool"))
                   for name in names)

    def select(self):
        body = self.group()
        names = sorted(self.kinds)
        if not names:
            return "ASK { %s }" % body
        keep = [name for name in names if self.chance(0.6)] or [self.pick(names)]
        projection = list(keep)
        extra = []
        if self.chance(0.3):
            name = self.pick(names)
            expression, kind = self.expression(name)
            alias = "?e%d" % len(names)
            extra.append("(%s AS %s)" % (expression, alias))
        star = self.chance(0.1) and not extra
        distinct = "DISTINCT " if self.chance(0.3) else ""
        text = "SELECT %s%s WHERE { %s }" % (distinct, "*" if star else " ".join(projection + extra), body)
        ordered = False
        if not star and not extra and self.orderable(keep) and self.chance(0.35):
            keys = " ".join(("DESC(%s)" if self.chance(0.4) else "%s") % name for name in keep)
            text += " ORDER BY %s" % keys
            ordered = True
            if self.chance(0.7):
                text += " LIMIT %d" % self.between(1, 30)
                if self.chance(0.3):
                    text += " OFFSET %d" % self.between(1, 10)
        return text, ordered

    def aggregate(self):
        body = self.group()
        names = sorted(self.kinds)
        keys = []
        if names and self.chance(0.75):
            keys = sorted({self.pick(names) for _ in range(self.between(1, 2))})
        aggregates = []
        for index in range(self.between(1, 3)):
            numeric = self.any_variable(NUMERIC)
            text = self.any_variable({"string"})
            stamp = self.any_variable({"datetime"})
            anything = self.any_variable()
            choices = ["COUNT(*)"]
            if anything:
                choices += ["COUNT(%s)" % anything, "COUNT(DISTINCT %s)" % anything]
            if numeric:
                choices += ["SUM(%s)" % numeric, "AVG(%s)" % numeric, "MIN(%s)" % numeric, "MAX(%s)" % numeric,
                            "SUM(%s * 2)" % numeric, "MAX(%s) - MIN(%s)" % (numeric, numeric), "AVG(DISTINCT %s)" % numeric]
            if text and text not in self.computed:
                choices += ["MIN(%s)" % text, "MAX(%s)" % text, "MAX(STRLEN(%s))" % text]
            if stamp:
                choices += ["MIN(%s)" % stamp, "MAX(%s)" % stamp, "MAX(YEAR(%s))" % stamp]
            aggregates.append("(%s AS ?a%d)" % (self.pick(choices), index))
        text = "SELECT %s WHERE { %s }" % (" ".join(keys + aggregates), body)
        if keys:
            text += " GROUP BY %s" % " ".join(keys)
        if self.chance(0.25):
            text += " HAVING (COUNT(*) %s %d)" % (self.pick([">", ">=", "<", "="]), self.between(1, 4))
        return text, False

    def construct(self):
        body = self.group()
        subjects = sorted(name for name, kind in self.kinds.items() if kind in SCHEMA or kind in ("iri", "Reifier"))
        names = sorted(self.kinds)
        if not subjects or not names:
            return "ASK { %s }" % body, False
        template = []
        for index in range(self.between(1, 3)):
            subject = self.pick(subjects + ["[]"]) if self.chance(0.9) else self.pick(names)
            obj = self.pick(names + ['"c"', "v:Thing", "[ v:note 1 ]"])
            template.append("%s v:f%d %s ." % (subject, index, obj))
        return "CONSTRUCT { %s } WHERE { %s }" % (" ".join(template), body), False


def query(seed, index, data, rdf12=False):
    """Rend (texte, ordonné) pour la requête numéro `index` de la graine `seed`."""
    draft = _Draft("%s/q/%d" % (seed, index), data, rdf12)
    draft.build()
    draw = draft.random()
    if draw < 0.52:
        result = draft.select()
    elif draw < 0.74:
        result = draft.aggregate()
    elif draw < 0.84:
        result = ("ASK { %s }" % draft.group(), False)
    else:
        result = draft.construct()
    if isinstance(result, str):
        result = (result, False)
    return PREFIXES + result[0] + "\n", result[1]


# =========================================================================== mises à jour

_PLAIN_TRIPLE = re.compile(r"^(\?v\d+|<[^>]+>) (v:\w+|rdfs:label|rdf:type) (\?v\d+|<[^>]+>|v:\w+) \.$")
TEMPORARY = ["<%sgraph/tmp%d>" % (NS, number) for number in range(4)]


def update(seed, index, data, rdf12=False):
    """Rend (texte, nature) pour la mise à jour numéro `index` de la graine `seed`."""
    draft = _Draft("%s/u/%d" % (seed, index), data, rdf12)
    pick, chance = draft.pick, draft.chance
    graphs = TEMPORARY + ["<%sgraph/src%d>" % (NS, number) for number in range(data["graphs"])]
    draw = draft.random()

    def subject():
        return pick([draft.entity("Person"), draft.entity("Product"), draft.entity("Organization"),
                     "<%snew/%d>" % (NS, draft.below(40))])

    def triple(blank=True):
        predicate = pick(["v:name", "v:age", "v:knows", "v:note", "v:score", "v:tag", "rdfs:label"])
        value = pick([draft.entity("Person"), draft.literal("int", "v:age"), draft.literal("string", "v:name"),
                      draft.literal("decimal", "v:score"), draft.literal("langstring", "v:motto"), "true",
                      '"%d"^^xsd:integer' % draft.below(50)] + (["[ v:note %d ]" % draft.below(9), "_:n"] if blank else []))
        return "%s %s %s ." % (subject() if not blank or chance(0.9) else "_:n", predicate, value)

    def wrap(text, share=0.35):
        return "GRAPH %s { %s }" % (pick(graphs), text) if chance(share) else text

    if draw < 0.22:
        return PREFIXES + "INSERT DATA { %s }" % " ".join(wrap(triple()) for _ in range(draft.between(1, 4))), "INSERT DATA"
    if draw < 0.30:
        return PREFIXES + "DELETE DATA { %s }" % " ".join(wrap(triple(False)) for _ in range(draft.between(1, 3))), "DELETE DATA"
    if draw < 0.42:
        predicate = pick(["v:name", "v:age", "v:knows", "v:note", "v:score", "v:tag", "v:email", "v:motto"])
        target = pick(["%s %s ?o" % (subject(), predicate), "?s %s %s" % (predicate, draft.literal("int", "v:age")),
                       "%s ?p ?o" % subject(), "?s v:note ?o"])
        return PREFIXES + "DELETE WHERE { %s }" % wrap(target, 0.25), "DELETE WHERE"
    if draw < 0.72:
        draft.build()
        body = draft.group()
        subjects = sorted(name for name, kind in draft.kinds.items() if kind in SCHEMA and kind != "Address")
        names = sorted(draft.kinds)
        if subjects and names:
            inserted = "%s v:u%d %s ." % (pick(subjects), draft.below(3), pick(names + ['"marque"', "[ v:note 2 ]"]))
            plain = [text for text in draft.core if _PLAIN_TRIPLE.match(text)]
            removed = pick(plain) if plain else None
            kind = draft.random()
            prefix = "WITH %s " % pick(graphs) if chance(0.12) and not draft.inner else ""
            if kind < 0.45 or removed is None:
                return PREFIXES + "%sINSERT { %s } WHERE { %s }" % (prefix, wrap(inserted, 0.3) if not prefix else inserted, body), "INSERT WHERE"
            if kind < 0.7:
                return PREFIXES + "%sDELETE { %s } WHERE { %s }" % (prefix, removed, body), "DELETE … WHERE"
            return PREFIXES + "%sDELETE { %s } INSERT { %s } WHERE { %s }" % (prefix, removed, inserted, body), "DELETE/INSERT WHERE"
        return PREFIXES + "INSERT DATA { %s }" % triple(), "INSERT DATA"
    if draw < 0.80:
        predicate, low = pick([("v:age", draft.between(18, 80)), ("v:stock", draft.between(0, 300)), ("v:founded", draft.between(1900, 2010))])
        change = pick(["?o + 1", "?o * 2", "?o - %d" % draft.between(1, 9), "xsd:integer(?o / 2)"])
        return (PREFIXES + "DELETE { ?s %s ?o } INSERT { ?s %s ?n } WHERE { ?s %s ?o FILTER(?o >= %d && ?o < %d) BIND(%s AS ?n) }"
                % (predicate, predicate, predicate, low, low + draft.between(1, 15), change)), "DELETE/INSERT WHERE"
    silent = "SILENT " if chance(0.5) else ""
    first, second = pick(graphs + ["DEFAULT"] * 2), pick(graphs)
    # Un graphe vidé existe-t-il encore ? Les spécifications laissent les moteurs en décider.
    # Les formes sans SILENT ne sont donc tirées qu'après avoir fixé l'existence du graphe ;
    # les refus (graphe absent, graphe déjà là) sont vérifiés par les sondes.
    target = pick(TEMPORARY + graphs[:6])
    if draw < 0.84:
        if chance(0.5):
            return PREFIXES + "CREATE SILENT GRAPH %s" % target, "CREATE"
        return PREFIXES + "DROP SILENT GRAPH %s ;\nCREATE GRAPH %s" % (target, target), "CREATE"
    if draw < 0.88:
        return PREFIXES + "DROP SILENT GRAPH %s" % target, "DROP"
    if draw < 0.91:
        if chance(0.5):
            return PREFIXES + "CLEAR SILENT GRAPH %s" % target, "CLEAR"
        return PREFIXES + "CREATE SILENT GRAPH %s ;\nCLEAR GRAPH %s" % (target, target), "CLEAR"
    operation = pick(["COPY", "MOVE", "ADD", "ADD", "COPY"])
    if first == "DEFAULT" and operation == "MOVE":
        operation = "ADD"
    # La spécification laisse libre l'effet d'une copie depuis un graphe absent : la source est créée d'abord.
    create = "" if first == "DEFAULT" else "CREATE SILENT GRAPH %s ;\n" % first
    return PREFIXES + "%s%s %s%s TO %s" % (create, operation, silent, first, second), operation
