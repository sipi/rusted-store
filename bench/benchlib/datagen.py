"""Générateur de données synthétiques, déterministe et indépendant des moteurs.

Un petit monde « personnes, organisations, produits, offres, avis » :

- graphe par défaut : personnes (réseau `v:knows`, adresses en nœuds anonymes),
  organisations (hiérarchie `v:partOf`), catégories (hiérarchie `v:broader`), produits,
  offres, pays, et un « zoo » de termes inhabituels ;
- graphes nommés : les avis, répartis par source ;
- fichier séparé, facultatif : énoncés RDF 1.2 (triplets réifiés, termes-triplets
  imbriqués, littéraux à direction de base).

Les formes lexicales des nombres sont celles qu'aucun moteur ne réécrit (pas de zéros
superflus, pas de notation exponentielle) : certains moteurs normalisent les littéraux
qu'ils stockent, et un jeu de comparaison ne doit pas dépendre de ce choix.

La suite pseudo-aléatoire ne repose que sur `Random.random()`, stable d'une version
de Python à l'autre : même graine, même fichier.
"""
import json
import math
import os
import random

NS = "http://bench.example/"
V = NS + "v#"
XSD = "http://www.w3.org/2001/XMLSchema#"
TYPE = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>"
REIFIES = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies>"
LABEL = "<http://www.w3.org/2000/01/rdf-schema#label>"

COUNTRIES = [("FR", "France", "Europe", 68), ("DE", "Germany", "Europe", 84), ("IT", "Italy", "Europe", 59),
             ("ES", "Spain", "Europe", 48), ("PL", "Poland", "Europe", 37), ("SE", "Sweden", "Europe", 10),
             ("GB", "United Kingdom", "Europe", 67), ("US", "United States", "Americas", 335),
             ("CA", "Canada", "Americas", 40), ("MX", "Mexico", "Americas", 128), ("BR", "Brazil", "Americas", 216),
             ("AR", "Argentina", "Americas", 46), ("JP", "Japan", "Asia", 124), ("CN", "China", "Asia", 1411),
             ("IN", "India", "Asia", 1428), ("KR", "South Korea", "Asia", 52), ("VN", "Vietnam", "Asia", 99),
             ("NG", "Nigeria", "Africa", 224), ("EG", "Egypt", "Africa", 113), ("ZA", "South Africa", "Africa", 60),
             ("MA", "Morocco", "Africa", 38), ("AU", "Australia", "Oceania", 27), ("NZ", "New Zealand", "Oceania", 5)]
FIRST = ["Alice", "Bruno", "Chloé", "David", "Émilie", "Farid", "Greta", "Hugo", "Inès", "Jürgen", "Karim", "Léa",
         "Marco", "Nadia", "Oskar", "Paula", "Quentin", "Rosa", "Søren", "Tomás", "Ursula", "Viktor", "Wanda",
         "Xavier", "Yasmine", "Zoé", "Łukasz", "Chiara", "José", "Mei", "Noor", "Olga", "Pedro", "Aiko", "Björn",
         "Céline", "Dmitri", "Elif", "François", "Giulia"]
LAST = ["Martin", "Bernard", "Dubois", "Müller", "Schmidt", "Rossi", "García", "Nowak", "Svensson", "Smith",
        "Johnson", "Tremblay", "Hernández", "Silva", "Fernández", "Tanaka", "Wang", "Patel", "Kim", "Nguyen",
        "Okafor", "Hassan", "Botha", "Benali", "Taylor", "Wilson", "O'Brien", "Le Gall", "Van Damme", "Ibáñez"]
CITIES = ["Toulouse", "Lyon", "Berlin", "München", "Roma", "Madrid", "Kraków", "Göteborg", "Leeds", "Boston",
          "Montréal", "Puebla", "São Paulo", "Córdoba", "Osaka", "Shanghai", "Pune", "Busan", "Hanoi", "Lagos",
          "Cairo", "Durban", "Rabat", "Perth", "Dunedin"]
SECTORS = ["software", "retail", "energy", "health", "logistics", "media", "finance", "education", "food", "aerospace"]
TAGS = ["new", "eco", "premium", "compact", "wireless", "handmade", "refurbished", "limited", "classic", "outdoor",
        "kids", "pro", "budget", "smart", "vintage", "organic", "portable", "heavy-duty", "waterproof", "gift"]
ADJECTIVES = {"en": ["red", "quiet", "fast", "tiny", "robust", "bright", "smooth", "solid"],
              "fr": ["rouge", "discret", "rapide", "minuscule", "robuste", "lumineux", "lisse", "solide"],
              "de": ["rot", "leise", "schnell", "winzig", "robust", "hell", "glatt", "fest"]}
NOUNS = {"en": ["lamp", "bike", "kettle", "drone", "desk", "speaker", "tent", "watch", "camera", "printer"],
         "fr": ["lampe", "vélo", "bouilloire", "drone", "bureau", "enceinte", "tente", "montre", "caméra", "imprimante"],
         "de": ["Lampe", "Fahrrad", "Wasserkocher", "Drohne", "Schreibtisch", "Lautsprecher", "Zelt", "Uhr", "Kamera",
                "Drucker"]}
OPINIONS = {"en": ["Works as described.", "Not worth the price.", "Excellent build quality!", "Stopped working after a week.",
                   "Good value, \"highly\" recommended.", "Arrived late\nbut intact."],
            "fr": ["Conforme à la description.", "Trop cher pour ce que c'est.", "Très bonne finition !",
                   "En panne au bout d'une semaine.", "Bon rapport qualité-prix.", "Livré en retard\nmais intact."],
            "de": ["Wie beschrieben.", "Den Preis nicht wert.", "Hervorragende Verarbeitung!", "Nach einer Woche defekt."],
            "es": ["Funciona como se describe.", "Demasiado caro.", "¡Excelente calidad!"],
            "ja": ["説明どおりです。", "値段に見合いません。"]}
MOTTOS = {"en": ["Keep it simple", "Measure twice", "Less is more"], "fr": ["Toujours plus loin", "Rien ne sert de courir"],
          "de": ["Ordnung muss sein", "Übung macht den Meister"], "es": ["Poco a poco"], "en-GB": ["Mind the gap"]}

# Zoo : termes inhabituels, chacun porté par un sujet dédié.
ZOO_STRINGS = ["", " ", 'a"b', "back\\slash", "line1\nline2", "tab\there", "\u00e9", "e\u0301", "\U0001F600", "中文",
               "مرحبا", "x" * 2000, "<tag>&amp;</tag>", "'single'", "NULL", "true", "42"]
ZOO_LANG = [("colour", "en-GB"), ("color", "en-US"), ("couleur", "fr-CA"), ("色", "zh-Hans"), ("Farbe", "de")]
ZOO_TYPED = [("0", "integer"), ("-1", "integer"), ("1000000000000", "integer"),
             ("0.000000001", "decimal"), ("-123456789.123456789", "decimal"), ("0.1", "double"), ("INF", "double"),
             ("-INF", "double"), ("2.5", "float"), ("true", "boolean"), ("false", "boolean"), ("2020-02-29", "date"),
             ("2020-02-29T23:59:59+05:30", "dateTime"), ("1999-12-31T16:00:00-08:00", "dateTime"), ("2020", "gYear"),
             ("P1DT2H", "duration"), ("abc", None)]
ZOO_IRIS = [NS + "zoo/a%20b", NS + "zoo/\u00e9t\u00e9", NS + "zoo/x?y=1&z=2#frag", "urn:isbn:0451450523",
            "mailto:someone@bench.example", NS + "zoo/UPPER/lower", "http://BENCH.example/Case"]


def _escape(text):
    return text.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\r", "\\r")


def decimal_text(cents):
    """Forme décimale sans zéro superflu d'un nombre de centièmes : 1250 → « 12.5 », 1200 → « 12 »."""
    sign, cents = ("-", -cents) if cents < 0 else ("", cents)
    whole, fraction = divmod(cents, 100)
    if fraction == 0:
        return "%s%d" % (sign, whole)
    return ("%s%d.%02d" % (sign, whole, fraction)).rstrip("0")


class Generator:
    def __init__(self, triples, seed=1):
        self.random = random.Random(seed).random
        units = triples / 1000.0
        self.persons = max(20, int(31 * units))
        self.orgs = max(6, self.persons // 25)
        self.products = max(15, int(16 * units))
        self.categories = max(8, self.products // 30)
        self.offers = max(10, int(22 * units))
        self.reviews = max(20, int(38 * units))
        self.graphs = 12
        self.lines = 0
        self.blank_nodes = 0

    # -- tirages
    def below(self, n):
        return int(self.random() * n)

    def between(self, low, high):
        return low + int(self.random() * (high - low + 1))

    def pick(self, items):
        return items[int(self.random() * len(items))]

    def chance(self, probability):
        return self.random() < probability

    def skewed(self, n, power=2.5):
        """Indice sous `n`, les petits indices étant beaucoup plus fréquents."""
        return int(n * self.random() ** power)

    def stamp(self, first_year=2010, last_year=2024):
        return "%04d-%02d-%02dT%02d:%02d:%02dZ" % (self.between(first_year, last_year), self.between(1, 12),
                                                   self.between(1, 28), self.below(24), self.below(60), self.below(60))

    # -- écriture
    @staticmethod
    def iri(path):
        return "<%s%s>" % (NS, path)

    @staticmethod
    def prop(name):
        return "<%s%s>" % (V, name)

    @staticmethod
    def text(value):
        return '"%s"' % _escape(value)

    @staticmethod
    def lang(value, tag):
        return '"%s"@%s' % (_escape(value), tag)

    @staticmethod
    def typed(lexical, datatype):
        return '"%s"^^<%s%s>' % (_escape(lexical), XSD, datatype)

    def emit(self, out, subject, predicate, obj, graph=None):
        if graph is None:
            out.write("%s %s %s .\n" % (subject, predicate, obj))
        else:
            out.write("%s %s %s %s .\n" % (subject, predicate, obj, graph))
        self.lines += 1

    # -- contenu
    def write(self, out):
        emit, iri, prop, text, typed = self.emit, self.iri, self.prop, self.text, self.typed
        for code, name, region, population in COUNTRIES:
            country = iri("country/" + code)
            emit(out, country, TYPE, prop("Country"))
            emit(out, country, LABEL, text(name))
            emit(out, country, prop("region"), text(region))
            emit(out, country, prop("population"), typed(str(population), "integer"))
        for index in range(self.orgs):
            org = iri("org/%d" % index)
            emit(out, org, TYPE, prop("Organization"))
            emit(out, org, prop("name"), text("%s %s %d" % (self.pick(LAST), self.pick(["Group", "Labs", "SA", "GmbH", "Ltd"]), index)))
            emit(out, org, prop("country"), iri("country/" + COUNTRIES[self.skewed(len(COUNTRIES), 1.5)][0]))
            emit(out, org, prop("founded"), typed(str(self.between(1900, 2022)), "integer"))
            emit(out, org, prop("sector"), text(self.pick(SECTORS)))
            if index >= 3 and self.chance(0.85):
                emit(out, org, prop("partOf"), iri("org/%d" % self.below(index)))
        for index in range(self.categories):
            category = iri("category/%d" % index)
            emit(out, category, TYPE, prop("Category"))
            emit(out, category, LABEL, self.lang("Category %d" % index, "en"))
            emit(out, category, LABEL, self.lang("Catégorie %d" % index, "fr"))
            if index >= 2:
                emit(out, category, prop("broader"), iri("category/%d" % self.below(index)))
        for index in range(self.graphs):
            source = iri("graph/src%d" % index)
            emit(out, source, TYPE, prop("Source"))
            emit(out, source, prop("name"), text("Source %d" % index))
            emit(out, source, prop("trust"), typed(decimal_text(self.between(10, 100)), "decimal"))
        self._persons(out)
        self._products(out)
        self._offers(out)
        self._reviews(out)
        self._zoo(out)

    def _persons(self, out):
        emit, iri, prop, text, typed = self.emit, self.iri, self.prop, self.text, self.typed
        for index in range(self.persons):
            person = iri("person/%d" % index)
            age = self.between(18, 90)
            emit(out, person, TYPE, prop("Person"))
            emit(out, person, prop("name"), text("%s %s" % (self.pick(FIRST), self.pick(LAST))))
            emit(out, person, prop("age"), typed(str(age), "integer"))
            emit(out, person, prop("birthDate"), typed("%04d-%02d-%02d" % (2025 - age, self.between(1, 12), self.between(1, 28)), "date"))
            emit(out, person, prop("country"), iri("country/" + COUNTRIES[self.skewed(len(COUNTRIES), 1.7)][0]))
            emit(out, person, prop("registered"), typed(self.stamp(), "dateTime"))
            emit(out, person, prop("active"), typed("true" if self.chance(0.8) else "false", "boolean"))
            emit(out, person, prop("score"), typed(decimal_text(self.between(0, 10000)), "decimal"))
            if self.chance(0.9):
                emit(out, person, prop("worksFor"), iri("org/%d" % self.skewed(self.orgs, 1.8)))
            if self.chance(0.8):
                emit(out, person, prop("email"), text("user%d@%s.example" % (index, self.pick(["mail", "post", "corp"]))))
            if self.chance(0.5):
                emit(out, person, prop("height"), typed(decimal_text(self.between(150, 200)), "double"))
            if self.chance(0.25):
                tag = self.pick(list(MOTTOS))
                emit(out, person, prop("motto"), self.lang(self.pick(MOTTOS[tag]), tag))
            friends = set()
            for _ in range(min(12, int(-3.0 * _log(1.0 - self.random())))):
                if self.chance(0.7):
                    friend = index + self.between(-50, 50)
                else:
                    friend = self.skewed(self.persons)
                if 0 <= friend < self.persons and friend != index:
                    friends.add(friend)
            for friend in sorted(friends):
                emit(out, person, prop("knows"), iri("person/%d" % friend))
            if self.chance(0.3):
                node = "_:addr%d" % index
                self.blank_nodes += 1
                emit(out, person, prop("address"), node)
                emit(out, node, prop("city"), text(self.pick(CITIES)))
                emit(out, node, prop("postalCode"), text("%05d" % self.below(100000)))
                emit(out, node, prop("bid"), text("addr%d" % index))

    def _products(self, out):
        emit, iri, prop, text, typed = self.emit, self.iri, self.prop, self.text, self.typed
        for index in range(self.products):
            product = iri("product/%d" % index)
            adjective, noun = self.below(len(ADJECTIVES["en"])), self.below(len(NOUNS["en"]))
            emit(out, product, TYPE, prop("Product"))
            emit(out, product, LABEL, self.lang("%s %s %d" % (ADJECTIVES["en"][adjective], NOUNS["en"][noun], index), "en"))
            if self.chance(0.7):
                emit(out, product, LABEL, self.lang("%s %s %d" % (NOUNS["fr"][noun], ADJECTIVES["fr"][adjective], index), "fr"))
            if self.chance(0.4):
                emit(out, product, LABEL, self.lang("%s %s %d" % (ADJECTIVES["de"][adjective], NOUNS["de"][noun], index), "de"))
            emit(out, product, prop("producer"), iri("org/%d" % self.skewed(self.orgs, 1.5)))
            emit(out, product, prop("price"), typed(decimal_text(self.between(99, 250000)), "decimal"))
            emit(out, product, prop("released"), typed(self.stamp(2005, 2024), "dateTime"))
            emit(out, product, prop("stock"), typed(str(self.skewed(5000, 3.0)), "integer"))
            first = self.skewed(self.categories, 1.6)
            emit(out, product, prop("category"), iri("category/%d" % first))
            if self.chance(0.3):
                second = self.below(self.categories)
                if second != first:
                    emit(out, product, prop("category"), iri("category/%d" % second))
            if self.chance(0.8):
                emit(out, product, prop("weight"), typed(decimal_text(self.between(5, 5000) * 10), "double"))
            for tag in sorted({self.pick(TAGS) for _ in range(self.below(4))}):
                emit(out, product, prop("tag"), text(tag))

    def _offers(self, out):
        emit, iri, prop, typed = self.emit, self.iri, self.prop, self.typed
        for index in range(self.offers):
            offer = iri("offer/%d" % index)
            emit(out, offer, TYPE, prop("Offer"))
            emit(out, offer, prop("product"), iri("product/%d" % self.skewed(self.products, 2.0)))
            emit(out, offer, prop("vendor"), iri("org/%d" % self.skewed(self.orgs, 1.3)))
            emit(out, offer, prop("price"), typed(decimal_text(self.between(99, 250000)), "decimal"))
            emit(out, offer, prop("validFrom"), typed(self.stamp(2018, 2024), "dateTime"))
            emit(out, offer, prop("deliveryDays"), typed(str(self.between(1, 30)), "integer"))

    def _reviews(self, out):
        emit, iri, prop, text, typed = self.emit, self.iri, self.prop, self.text, self.typed
        for index in range(self.reviews):
            review, graph = iri("review/%d" % index), iri("graph/src%d" % self.skewed(self.graphs, 1.4))
            emit(out, review, TYPE, prop("Review"), graph)
            emit(out, review, prop("about"), iri("product/%d" % self.skewed(self.products, 2.2)), graph)
            emit(out, review, prop("reviewer"), iri("person/%d" % self.skewed(self.persons, 1.5)), graph)
            emit(out, review, prop("rating"), typed(str(self.between(1, 5)), "integer"), graph)
            emit(out, review, prop("date"), typed(self.stamp(2015, 2024), "dateTime"), graph)
            if self.chance(0.7):
                tag = self.pick(list(OPINIONS))
                emit(out, review, prop("text"), self.lang(self.pick(OPINIONS[tag]), tag), graph)
            if self.chance(0.5):
                emit(out, review, prop("title"), text("%s %d" % (self.pick(["Review", "Opinion", "Feedback"]), index)), graph)

    def _zoo(self, out):
        emit, iri, prop, text = self.emit, self.iri, self.prop, self.text
        number = 0
        for value in ZOO_STRINGS:
            emit(out, iri("zoo/%d" % number), prop("value"), text(value))
            number += 1
        for value, tag in ZOO_LANG:
            emit(out, iri("zoo/%d" % number), prop("value"), self.lang(value, tag))
            number += 1
        for lexical, datatype in ZOO_TYPED:
            term = self.typed(lexical, datatype) if datatype else '"%s"^^<%scustom>' % (lexical, V)
            emit(out, iri("zoo/%d" % number), prop("value"), term)
            number += 1
        for value in ZOO_IRIS:
            emit(out, iri("zoo/%d" % number), prop("value"), "<%s>" % value)
            emit(out, "<%s>" % value, prop("zooOf"), iri("zoo/%d" % number))
            number += 1
        self.zoo = number

    def write_rdf12(self, out):
        """Énoncés RDF 1.2 portant sur le même monde ; tirages indépendants du fichier principal."""
        emit, iri, prop, typed = self.emit, self.iri, self.prop, self.typed
        statements = max(10, self.persons // 4)
        for index in range(statements):
            a, b = self.below(self.persons), self.below(self.persons)
            term = "<<( %s %s %s )>>" % (iri("person/%d" % a), prop("knows"), iri("person/%d" % b))
            if index % 5 == 4:
                reifier = "_:stmt%d" % index
                self.blank_nodes += 1
                emit(out, reifier, prop("bid"), self.text("stmt%d" % index))
            else:
                reifier = iri("stmt/%d" % index)
            emit(out, reifier, REIFIES, term)
            emit(out, reifier, prop("since"), typed("%04d-%02d-%02d" % (self.between(1995, 2024), self.between(1, 12), self.between(1, 28)), "date"))
            emit(out, reifier, prop("confidence"), typed(decimal_text(self.between(1, 100)), "decimal"))
        for index in range(max(5, self.products // 10)):
            product = iri("product/%d" % self.below(self.products))
            emit(out, product, LABEL, '"منتج %d"@ar--rtl' % index)
            emit(out, product, LABEL, '"product %d"@en--ltr' % index)
            inner = "<<( %s %s %s )>>" % (product, prop("price"), typed(decimal_text(self.between(99, 250000)), "decimal"))
            emit(out, iri("claim/%d" % index), prop("states"),
                 "<<( %s %s %s )>>" % (iri("person/%d" % self.below(self.persons)), prop("believes"), inner))
        self.statements = statements


def _log(value):
    return math.log(value) if value > 0 else -50.0


def generate(directory, triples, seed=1, rdf12=True):
    """Écrit `data.nq` (et `data-rdf12.nq`) dans `directory` ; rend la description du jeu."""
    os.makedirs(directory, exist_ok=True)
    generator = Generator(triples, seed)
    main = os.path.join(directory, "data.nq")
    with open(main, "w", encoding="utf-8") as out:
        generator.write(out)
    description = {
        "namespace": NS, "vocabulary": V, "seed": seed, "requested": triples, "files": [main],
        "quads": generator.lines, "persons": generator.persons, "orgs": generator.orgs,
        "products": generator.products, "categories": generator.categories, "offers": generator.offers,
        "reviews": generator.reviews, "graphs": generator.graphs, "zoo": generator.zoo,
        "countries": [code for code, _, _, _ in COUNTRIES], "rdf12": False,
    }
    if rdf12:
        extra = os.path.join(directory, "data-rdf12.nq")
        before = generator.lines
        with open(extra, "w", encoding="utf-8") as out:
            generator.write_rdf12(out)
        description.update(rdf12=True, rdf12_quads=generator.lines - before, statements=generator.statements)
        description["files"].append(extra)
        description["quads"] = generator.lines
    description["blank_nodes"] = generator.blank_nodes
    description["bytes"] = sum(os.path.getsize(path) for path in description["files"])
    with open(os.path.join(directory, "data.json"), "w", encoding="utf-8") as out:
        json.dump(description, out, indent=1, ensure_ascii=False)
    return description
