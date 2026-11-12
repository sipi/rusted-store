"""Sondes de complétude.

Chaque sonde vérifie une fonctionnalité précise des spécifications sur un jeu de
données minuscule, et porte en elle le résultat attendu : le plus souvent une requête
`ASK` qui doit répondre vrai. Les sondes ne dépendent d'aucun moteur ; elles donnent,
pour chacun, une matrice « fonctionnalité → prise en charge ».

Les résultats attendus viennent de la lecture des spécifications par l'auteur du banc :
une sonde en échec sur un moteur se vérifie d'abord contre la spécification.
"""
import hashlib
import urllib.parse

from . import rdf
from .engines import JSON_RESULTS, NTRIPLES

P = "http://p.example/"
HEADER = ("BASE <http://base.example/dir/>\n"
          "PREFIX : <http://p.example/>\n"
          "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n"
          "PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\n"
          "PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>\n")

TRIG = "application/trig"
TURTLE = "text/turtle"

# Jeu de données commun (RDF 1.1) : quatre personnes, un cycle, une liste, deux graphes nommés.
DATA = """PREFIX : <http://p.example/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
:alice a :Person ; :name "Alice" ; :age 30 ; :knows :bob, :carol ; :mbox "alice@example.org" ;
    :height 1.7e0 ; :born "1990-05-17"^^xsd:date ; :seen "2024-02-29T12:30:45.5Z"^^xsd:dateTime .
:bob a :Person ; :name "Bob"@en ; :age 25 ; :knows :carol ; :score 4.5 .
:carol a :Person ; :name "Carol" ; :age 35 ; :knows :dave ; :likes :dave ; :score 2.5 .
:dave a :Person ; :name "Dave" ; :age 25 ; :seen "2024-03-01T01:00:00-08:00"^^xsd:dateTime .
:eve :name "Ève"@fr , "Eve"@en-GB .
:n1 :next :n2 . :n2 :next :n3 . :n3 :next :n4 . :n4 :next :n2 .
:list :items ( 1 2 3 ) .
:anon :has [ :value 7 ] .
GRAPH :g1 { :x :p 1 ; :q "a" . }
GRAPH :g2 { :y :p 2 . :x :p 3 . }
"""

# Jeu de données RDF 1.2 : annotation, triplet réifié nommé, terme-triplet, direction de base.
DATA12 = """PREFIX : <http://p.example/>
:alice :knows :bob {| :since 2020 |} .
<< :bob :knows :carol ~ :r1 >> :since 2021 .
:carol :says <<( :dave :age 25 )>> .
:eve :thinks <<( :carol :says <<( :dave :age 25 )>> )>> .
:lbl :title "مرحبا"@ar--rtl , "hello"@en--ltr , "plain"@en .
"""


class Probe:
    def __init__(self, category, name, kind, spec, **fields):
        self.category, self.name, self.kind, self.spec = category, name, kind, spec
        self.data = fields.pop("data", (TRIG, DATA))
        self.__dict__.update(fields)


PROBES = []
_category = [""]


def category(name):
    _category[0] = name


def ask(name, query, expect=True, spec="SPARQL 1.1", **more):
    PROBES.append(Probe(_category[0], name, "ask", spec, query=query, expect=expect, **more))


def count(name, pattern, expected, spec="SPARQL 1.1", **more):
    """La requête `SELECT (COUNT(*) AS ?c) WHERE { pattern }` doit compter `expected`."""
    ask(name, "ASK { { SELECT (COUNT(*) AS ?c) WHERE { %s } } FILTER(?c = %d) }" % (pattern, expected),
        spec=spec, **more)


def test(name, expression, spec="SPARQL 1.1", **more):
    """L'expression doit être vraie."""
    ask(name, "ASK { FILTER(%s) }" % expression, spec=spec, **more)


def error(name, expression, spec="SPARQL 1.1", **more):
    """L'expression doit lever une erreur (variable non liée par BIND)."""
    ask(name, "ASK { BIND(%s AS ?x) FILTER(!BOUND(?x)) }" % expression, spec=spec, **more)


def rows(name, query, expected, spec="SPARQL 1.1", **more):
    PROBES.append(Probe(_category[0], name, "rows", spec, query=query, expected=expected, **more))


def graph(name, query, expected, spec="SPARQL 1.1", **more):
    PROBES.append(Probe(_category[0], name, "graph", spec, query=query, expected=expected, **more))


def reject(name, text, update=False, spec="SPARQL 1.1", **more):
    PROBES.append(Probe(_category[0], name, "reject", spec, query=text, update=update, **more))


def update(name, updates, check, fails=False, spec="SPARQL 1.1", **more):
    PROBES.append(Probe(_category[0], name, "update", spec, updates=updates, check=check, fails=fails, **more))


def load(name, content_type, document, check, spec="RDF 1.1", target=None, **more):
    more.setdefault("data", None)
    PROBES.append(Probe(_category[0], name, "load", spec, content_type=content_type, document=document,
                        check=check, target=target, **more))


def http(name, check, spec="Protocole", **more):
    PROBES.append(Probe(_category[0], name, "http", spec, check=check, **more))


V12 = {"spec": "SPARQL 1.2", "data": (TURTLE, DATA12)}

# =========================================================================== requêtes
category("Formes de requête")
rows("SELECT", "SELECT ?n WHERE { :alice :age ?n }", [[30]])
rows("SELECT *", "SELECT * WHERE { :alice :age ?n }", [[30]])
rows("SELECT avec expression (AS)", "SELECT (?n + 1 AS ?m) WHERE { :alice :age ?n }", [[31]])
rows("SELECT : expression réutilisant une projection", "SELECT (?a + 1 AS ?b) (?b * 2 AS ?c) WHERE { :alice :age ?a }",
     [[31, 62]])
rows("SELECT DISTINCT", "SELECT DISTINCT ?a WHERE { ?p :age ?a } ORDER BY ?a", [[25], [30], [35]])
rows("SELECT REDUCED", "SELECT REDUCED ?n WHERE { :alice :age ?n }", [[30]])
ask("ASK (vrai)", "ASK { :alice :knows :bob }")
ask("ASK (faux)", "ASK { :bob :knows :alice }", expect=False)
graph("CONSTRUCT", "CONSTRUCT { ?p :connait ?q } WHERE { ?p :knows ?q FILTER(?p = :alice) }",
      "<{P}alice> <{P}connait> <{P}bob> .\n<{P}alice> <{P}connait> <{P}carol> .\n")
graph("CONSTRUCT WHERE", "CONSTRUCT WHERE { :alice :knows ?q }",
      "<{P}alice> <{P}knows> <{P}bob> .\n<{P}alice> <{P}knows> <{P}carol> .\n")
graph("CONSTRUCT : nœud anonyme du gabarit", "CONSTRUCT { [] :about ?q } WHERE { :alice :knows ?q }",
      "_:a <{P}about> <{P}bob> .\n_:b <{P}about> <{P}carol> .\n")
graph("CONSTRUCT : un triplet produit par plusieurs solutions", "CONSTRUCT { :all :age ?a } WHERE { ?p :age ?a }",
      "<{P}all> <{P}age> \"25\"^^<{X}integer> .\n<{P}all> <{P}age> \"30\"^^<{X}integer> .\n"
      "<{P}all> <{P}age> \"35\"^^<{X}integer> .\n")
PROBES.append(Probe("Formes de requête", "DESCRIBE", "describe", "SPARQL 1.1", query="DESCRIBE :alice",
                    subject=P + "alice"))
count("Sous-requête", "{ SELECT ?p WHERE { ?p a :Person } }", 4)
ask("Sous-requête avec ORDER BY et LIMIT",
    "ASK { { SELECT ?p WHERE { ?p :age ?a } ORDER BY DESC(?a) LIMIT 1 } FILTER(?p = :carol) }")
ask("Sous-requête : seules les variables projetées sont visibles",
    "ASK { { SELECT ?p WHERE { ?p :age ?a FILTER(?a = 35) } } ?p :age ?a2 FILTER(!BOUND(?a)) }")
ask("IRI relatives résolues contre BASE", "ASK { FILTER(<x> = <http://base.example/dir/x> && <../y> = <http://base.example/y>) }")

category("Motifs de graphe")
ask("Jointure de motifs de triplets", "ASK { ?a :knows ?b . ?b :knows ?c . ?c :knows :dave FILTER(?a = :alice) }")
ask("OPTIONAL : variable non liée", "ASK { :dave :name ?n OPTIONAL { :dave :knows ?k } FILTER(!BOUND(?k)) }")
ask("OPTIONAL : variable liée", "ASK { :carol :name ?n OPTIONAL { :carol :knows ?k } FILTER(?k = :dave) }")
count("OPTIONAL : filtre portant sur une variable externe",
      "?p :age ?a OPTIONAL { ?p :knows ?k FILTER(?a > 28) }", 5)
ask("OPTIONAL : le filtre interne conditionne la jointure",
    "ASK { :bob :age ?a OPTIONAL { :bob :knows ?k FILTER(?a > 28) } FILTER(!BOUND(?k)) }")
count("UNION", "{ ?s :age 25 } UNION { ?s :age 35 }", 3)
count("UNION : les doublons sont conservés", "{ :alice :age ?a } UNION { :alice :age ?a }", 2)
count("MINUS", "?s a :Person MINUS { ?s :knows ?x }", 1)
count("MINUS sans variable commune : rien n'est retiré", "?s a :Person MINUS { ?x :age 25 }", 4)
count("FILTER NOT EXISTS", "?s a :Person FILTER NOT EXISTS { ?s :knows ?x }", 1)
count("FILTER EXISTS", "?s a :Person FILTER EXISTS { ?x :knows ?s }", 3)
ask("BIND", "ASK { :alice :age ?a BIND(?a * 2 AS ?d) FILTER(?d = 60) }")
ask("VALUES dans le motif", "ASK { VALUES ?s { :alice :bob } ?s :age ?a FILTER(?a = 25) }")
count("VALUES à plusieurs variables, avec UNDEF",
      "VALUES (?s ?a) { (:alice 30) (:bob UNDEF) (:carol 99) } ?s :age ?a", 2)
rows("VALUES en fin de requête", "SELECT ?a WHERE { ?s :age ?a } VALUES ?s { :carol }", [[35]])
ask("Portée des filtres : groupe imbriqué", "ASK { :alice :age ?a { FILTER(!BOUND(?a)) } }")
ask("Liste de propriétés d'un nœud anonyme", "ASK { :anon :has [ :value 7 ] }")
ask("Syntaxe des collections", "ASK { :list :items ( 1 2 3 ) }")
ask("Étiquette de nœud anonyme : variable non projetée", "ASK { _:p :knows :dave }")
ask("Littéraux abrégés (entier, décimal, flottant, booléen)",
    "ASK { FILTER(DATATYPE(1) = xsd:integer && DATATYPE(1.0) = xsd:decimal && DATATYPE(1e0) = xsd:double "
    "&& DATATYPE(true) = xsd:boolean && DATATYPE(-1) = xsd:integer) }")
ask("Chaînes longues et échappements", r'''ASK { FILTER("""a"b""" = 'a"b' && "\u00e9\t" = "é	" && STRLEN("\U0001F600") = 1) }''')
ask("Noms préfixés : échappements et pourcent", r"ASK { FILTER(:a\-b = <http://p.example/a-b> && :a%20b = <http://p.example/a%20b>) }")

category("Jeux de données et graphes nommés")
ask("GRAPH <iri>", "ASK { GRAPH :g1 { :x :p 1 } }")
ask("GRAPH ?g", "ASK { { SELECT (COUNT(DISTINCT ?g) AS ?c) WHERE { GRAPH ?g { ?s ?p ?o } } } FILTER(?c = 2) }")
ask("GRAPH ?g lie la variable", "ASK { GRAPH ?g { :y :p 2 } FILTER(?g = :g2) }")
ask("Le graphe par défaut exclut les graphes nommés", "ASK { FILTER NOT EXISTS { :x :p ?o } }")
rows("FROM", "SELECT ?o FROM :g1 WHERE { :x :p ?o }", [[1]])
rows("FROM multiples : fusion des graphes", "SELECT (COUNT(*) AS ?c) FROM :g1 FROM :g2 WHERE { :x :p ?o }", [[2]])
ask("FROM NAMED", "ASK FROM NAMED :g2 WHERE { GRAPH ?g { :y :p 2 } FILTER NOT EXISTS { GRAPH :g1 { ?s ?p ?o } } }")
ask("FROM NAMED seul : graphe par défaut vide", "ASK FROM NAMED :g2 WHERE { FILTER NOT EXISTS { :alice ?p ?o } }")
ask("SERVICE (vers le moteur lui-même)", "ASK { SERVICE <%QUERY%> { <http://p.example/alice> <http://p.example/age> 30 } }")
ask("SERVICE SILENT : point d'accès injoignable", "ASK { SERVICE SILENT <http://127.0.0.1:9/sparql> { ?s ?p ?o } }")

category("Modificateurs de solutions")
rows("ORDER BY (chaînes)", 'SELECT ?n WHERE { ?p :name ?n FILTER(LANG(?n) = "") } ORDER BY ?n',
     [["Alice"], ["Carol"], ["Dave"]])
rows("ORDER BY DESC, clé secondaire", "SELECT ?p WHERE { ?p :age ?a } ORDER BY DESC(?a) ?p",
     [[":carol"], [":alice"], [":bob"], [":dave"]])
rows("ORDER BY sur une expression", "SELECT ?p WHERE { ?p :age ?a } ORDER BY (-?a) ?p",
     [[":carol"], [":alice"], [":bob"], [":dave"]])
rows("LIMIT et OFFSET", "SELECT ?p WHERE { ?p :age ?a } ORDER BY ?a ?p LIMIT 2 OFFSET 1", [[":dave"], [":alice"]])
rows("LIMIT 0", "SELECT ?p WHERE { ?p :age ?a } LIMIT 0", [])
rows("ORDER BY : les non-liés d'abord",
     "SELECT ?p ?k WHERE { VALUES ?p { :carol :dave } OPTIONAL { ?p :knows ?k } } ORDER BY ?k",
     [[":dave", None], [":carol", ":dave"]])
rows("ORDER BY : IRI avant littéraux", 'SELECT ?x WHERE { VALUES ?x { "z" :a } } ORDER BY ?x', [[":a"], ["z"]])
rows("ORDER BY : nombres par valeur", "SELECT ?x WHERE { VALUES ?x { 10 9.5 1e1 2 } } ORDER BY ?x LIMIT 2", [[2], [9.5]])
rows("HAVING", "SELECT ?a WHERE { ?p :age ?a } GROUP BY ?a HAVING (COUNT(*) > 1)", [[25]])

category("Agrégats")
count("COUNT(*)", "?p a :Person", 4)
rows("COUNT(?x) ignore les non-liés", "SELECT (COUNT(?k) AS ?c) WHERE { ?p a :Person OPTIONAL { ?p :score ?k } }", [[2]])
rows("COUNT(DISTINCT ?x)", "SELECT (COUNT(DISTINCT ?a) AS ?c) WHERE { ?p :age ?a }", [[3]])
ask("SUM", "ASK { { SELECT (SUM(?a) AS ?s) WHERE { ?p :age ?a } } FILTER(?s = 115 && DATATYPE(?s) = xsd:integer) }")
ask("AVG", "ASK { { SELECT (AVG(?a) AS ?v) WHERE { ?p :age ?a } } FILTER(?v = 28.75 && DATATYPE(?v) = xsd:decimal) }")
rows("MIN et MAX", "SELECT (MIN(?a) AS ?lo) (MAX(?a) AS ?hi) WHERE { ?p :age ?a }", [[25, 35]])
rows("MIN sur des chaînes", 'SELECT (MIN(?n) AS ?m) WHERE { ?p :name ?n FILTER(LANG(?n) = "") }', [["Alice"]])
ask("MAX sur des types numériques mêlés", "ASK { { SELECT (MAX(?x) AS ?m) WHERE { VALUES ?x { 1 2.5 3e0 } } } FILTER(?m = 3) }")
ask("GROUP_CONCAT avec séparateur",
    'ASK { { SELECT (GROUP_CONCAT(STR(?a); SEPARATOR=",") AS ?g) WHERE { ?p :age ?a } } '
    'FILTER(STRLEN(?g) = 11 && CONTAINS(?g, "30") && CONTAINS(?g, "35") && CONTAINS(?g, ",")) }')
ask("GROUP_CONCAT : séparateur par défaut (espace)",
    'ASK { { SELECT (GROUP_CONCAT(?x) AS ?g) WHERE { VALUES ?x { "a" "b" } } } FILTER(?g = "a b" || ?g = "b a") }')
ask("GROUP_CONCAT(DISTINCT)",
    'ASK { { SELECT (GROUP_CONCAT(DISTINCT STR(?a); SEPARATOR=",") AS ?g) WHERE { ?p :age ?a } } FILTER(STRLEN(?g) = 8) }')
ask("SAMPLE", "ASK { { SELECT (SAMPLE(?a) AS ?s) WHERE { ?p :age ?a } } FILTER(?s IN (25, 30, 35)) }")
ask("GROUP BY", "ASK { { SELECT ?a (COUNT(*) AS ?c) WHERE { ?p :age ?a } GROUP BY ?a } FILTER(?a = 25 && ?c = 2) }")
ask("GROUP BY sur une expression (AS)",
    "ASK { { SELECT ?d (COUNT(*) AS ?c) WHERE { ?p :age ?a } GROUP BY (?a > 28 AS ?d) } FILTER(?d = true && ?c = 2) }")
ask("Agrégats sans solution : COUNT et SUM valent 0",
    "ASK { { SELECT (COUNT(*) AS ?c) (SUM(?x) AS ?s) (AVG(?x) AS ?v) WHERE { :nobody :p ?x } } FILTER(?c = 0 && ?s = 0 && ?v = 0) }")
ask("GROUP BY sans solution : aucun groupe",
    "ASK { FILTER NOT EXISTS { { SELECT ?a (COUNT(*) AS ?c) WHERE { :nobody :age ?a } GROUP BY ?a } } }")
ask("Agrégat en erreur : variable non liée",
    "ASK { { SELECT (SUM(?n) AS ?s) (COUNT(*) AS ?c) WHERE { ?p :name ?n } } FILTER(!BOUND(?s) && ?c = 6) }")
ask("Agrégat dans HAVING et ORDER BY",
    "ASK { { SELECT ?a WHERE { ?p :age ?a } GROUP BY ?a HAVING (SUM(?a) > 30) ORDER BY DESC(COUNT(*)) LIMIT 1 } FILTER(?a = 25) }")

category("Chemins de propriétés")
ask("Séquence ( / )", "ASK { :alice :knows/:knows :dave }")
ask("Alternative ( | )", 'ASK { :alice (:mbox|:name) "Alice" }')
ask("Inverse ( ^ )", "ASK { :bob ^:knows :alice }")
ask("Zéro ou plus ( * ) : inclut le nœud de départ", "ASK { :alice :knows* :alice . :alice :knows* :dave }")
ask("Un ou plus ( + )", "ASK { :alice :knows+ :dave FILTER NOT EXISTS { :alice :knows+ :alice } }")
ask("Zéro ou un ( ? )", "ASK { :alice :knows? :alice . :alice :knows? :bob FILTER NOT EXISTS { :alice :knows? :dave } }")
ask("Ensemble de propriétés nié ( ! )", "ASK { :alice !(:knows|:name|rdf:type) 30 }")
ask("Ensemble nié inverse ( !^ )", "ASK { :bob !^:name :alice FILTER NOT EXISTS { :bob !^:knows :alice } }")
count("Cycle : + termine et ne répète pas", ":n1 :next+ ?x", 3)
count("Cycle : * compte le départ", ":n1 :next* ?x", 4)
count("Alternative : les doublons sont conservés", ":carol (:knows|:likes) ?x", 2)
count("Alternative d'un même prédicat ( p|p ) : deux solutions", ":carol (:knows|:knows) ?x", 2)
count("Chemin entre deux variables", "?a :knows+ ?b", 6)
ask("« a » dans un chemin", "ASK { :alice a/^a :dave }")
ask("Groupe de chemin répété", "ASK { :n1 (:next/:next)+ :n3 }")
ask("Chemin dans un graphe nommé", 'ASK { GRAPH :g1 { :x :p|:q "a" } }')
count("Parcours d'une liste RDF", ":list :items/rdf:rest*/rdf:first ?e", 3)
count("* entre deux variables : chaque nœud se joint à lui-même", "?x :next* ?y FILTER(?x = ?y && ?x IN (:n1, :n2, :n3, :n4))", 4)

category("Opérateurs et types")
test("Égalité de termes et de valeurs", '"a" = "a" && "a"@en != "a" && :a = :a && :a != :b && 1 = 1.0 && 1 = 1e0 && 1.0 = 1e0')
test("sameTerm", "sameTerm(1, 1) && !sameTerm(1, 1.0) && sameTerm(:a, :a)")
test("sameTerm distingue les formes lexicales", '!sameTerm(1, 01) && 1 = 01 && !sameTerm("1.0"^^xsd:decimal, "1.00"^^xsd:decimal)')
test("Comparaison de nombres", "1 < 2 && 1.5 < 2 && 2 <= 2.0 && 3e0 > 2.5 && -1 >= -1")
test("Comparaison de chaînes", '"a" < "b" && "abc" > "ab" && "B" < "a" && "a" <= "a"')
test("Comparaison de booléens", "false < true && true >= true && !(true < false)")
test("Comparaison de xsd:dateTime", '"2020-01-01T00:00:00Z"^^xsd:dateTime < "2020-01-02T00:00:00Z"^^xsd:dateTime '
     '&& "2020-01-01T00:00:00+01:00"^^xsd:dateTime < "2020-01-01T00:00:00Z"^^xsd:dateTime')
test("xsd:dateTime : égalité entre fuseaux", '"2020-01-01T02:00:00+02:00"^^xsd:dateTime = "2020-01-01T00:00:00Z"^^xsd:dateTime')
error("Comparaison de types incomparables : erreur", '("a" < 1)')
test("Promotion des types numériques",
     "DATATYPE(1 + 1) = xsd:integer && DATATYPE(1 + 1.0) = xsd:decimal && DATATYPE(1 + 1e0) = xsd:double "
     "&& DATATYPE(1.0 + 1e0) = xsd:double")
test("xsd:float reste xsd:float", 'DATATYPE("1"^^xsd:float + 1) = xsd:float && DATATYPE("1"^^xsd:float + 1e0) = xsd:double')
test("Types dérivés de xsd:integer", '"1"^^xsd:int + 1 = 2 && "5"^^xsd:unsignedByte > 4 && isNumeric("1"^^xsd:long)')
test("Division entière : résultat décimal", "1/2 = 0.5 && DATATYPE(4/2) = xsd:decimal")
test("Opérateurs unaires", "-(2) = -2 && +(2) = 2 && !false")
error("Division par zéro (entiers) : erreur", "1/0")
test("Division par zéro (flottants) : INF", '1e0/0e0 = "INF"^^xsd:double')
test("Erreurs dans || et &&", "(true || (1/0 = 1)) && !(false && (1/0 = 1))")
test("Valeur booléenne effective", '"a" && !"" && 1 && !0 && !"NaN"^^xsd:double && !0.0')
# SPARQL 1.1 donnait « faux » à un littéral numérique ou booléen mal formé ; SPARQL 1.2 en fait
# une erreur (§ 17.2.2, et test W3C `sparql12/expression#not-not`).
error("Valeur booléenne effective d'un littéral mal formé : erreur", '!"abc"^^xsd:integer', spec="SPARQL 1.2")
test("IN et NOT IN", "2 IN (1, 2, 3) && 4 NOT IN (1, 2, 3) && !(2 NOT IN (1, 2)) && 2 IN (1/0, 2)")
test("IF et COALESCE", "IF(true, 1, 2) = 1 && IF(false, 1, 2) = 2 && COALESCE(?unbound, 1/0, 5) = 5")
ask("BOUND", "ASK { :alice :age ?a FILTER(BOUND(?a) && !BOUND(?b)) }")
test("Littéral numérique invalide : pas un nombre", '!isNumeric("abc"^^xsd:integer)')

category("Fonctions sur les termes")
test("isIRI, isURI", 'isIRI(:a) && isURI(:a) && !isIRI("a")')
ask("isBlank", "ASK { :anon :has ?b FILTER(isBlank(?b) && !isBlank(:anon)) }")
test("isLiteral", 'isLiteral("a") && isLiteral(1) && !isLiteral(:a)')
test("isNumeric", 'isNumeric(1) && isNumeric(1.5) && isNumeric(1e0) && !isNumeric("1") && !isNumeric(:a)')
test("STR", 'STR(:a) = "http://p.example/a" && STR(1) = "1" && STR("x"@en) = "x"')
test("LANG", 'LANG("x"@en) = "en" && LANG("x") = "" && LANG(1) = ""')
test("DATATYPE", 'DATATYPE("x") = xsd:string && DATATYPE("x"@en) = rdf:langString && DATATYPE("1"^^:t) = :t')
test("IRI, URI", 'IRI("http://p.example/a") = :a && URI("x") = <http://base.example/dir/x> && IRI(:a) = :a')
ask("BNODE()", "ASK { BIND(BNODE() AS ?a) BIND(BNODE() AS ?b) FILTER(isBlank(?a) && ?a != ?b) }")
ask("BNODE(étiquette) : même nœud dans une solution", 'ASK { BIND(BNODE("x") AS ?a) BIND(BNODE("x") AS ?b) FILTER(?a = ?b) }')
test("STRDT", 'STRDT("42", xsd:integer) = 42 && DATATYPE(STRDT("x", :t)) = :t')
test("STRLANG", 'STRLANG("x", "en") = "x"@en')
test("UUID", 'isIRI(UUID()) && STRSTARTS(STR(UUID()), "urn:uuid:") && STRLEN(STR(UUID())) = 45 && UUID() != UUID()')
test("STRUUID", "isLiteral(STRUUID()) && STRLEN(STRUUID()) = 36")

category("Fonctions sur les chaînes")
test("STRLEN (en caractères)", 'STRLEN("chat") = 4 && STRLEN("é😀") = 2 && STRLEN("") = 0')
test("SUBSTR", 'SUBSTR("foobar", 4) = "bar" && SUBSTR("foobar", 4, 2) = "ba" && SUBSTR("foobar"@en, 1, 3) = "foo"@en')
test("UCASE, LCASE", 'UCASE("foo") = "FOO" && LCASE("BAR"@en) = "bar"@en && UCASE("é") = "É"')
test("STRSTARTS, STRENDS, CONTAINS", 'STRSTARTS("foobar", "foo") && STRENDS("foobar", "bar") && CONTAINS("foobar", "oba") && !CONTAINS("foobar", "x")')
test("STRBEFORE, STRAFTER", 'STRBEFORE("abc", "b") = "a" && STRAFTER("abc", "b") = "c" && STRBEFORE("abc", "x") = "" '
     '&& STRAFTER("abc"@en, "b") = "c"@en && STRAFTER("abc", "") = "abc"')
error("Chaînes de langues incompatibles : erreur", 'CONTAINS("abc"@en, "b"@fr)')
test("ENCODE_FOR_URI", 'ENCODE_FOR_URI("Los Angeles") = "Los%20Angeles" && ENCODE_FOR_URI("é/~") = "%C3%A9%2F~"')
test("CONCAT", 'CONCAT("a", "b") = "ab" && CONCAT("a"@en, "b"@en) = "ab"@en && sameTerm(CONCAT("a"@en, "b"), "ab") && CONCAT() = ""')
test("LANGMATCHES", 'LANGMATCHES("en-GB", "en") && LANGMATCHES("fr", "*") && !LANGMATCHES("", "*") && !LANGMATCHES("en", "en-GB") && LANGMATCHES("EN", "en")')
test("REGEX", r'REGEX("Alice", "^ali", "i") && !REGEX("Alice", "^ali") && REGEX("abc", "a.c") && REGEX("abc", "^(a|x)b+c?[a-c]$")')
test("REGEX : drapeaux s, m, x", r'REGEX("a\nb", "a.b", "s") && !REGEX("a\nb", "a.b") && REGEX("a\nb", "^b$", "m") && REGEX("abc", "a b c", "x")')
test("REGEX : classes \\d, \\w, \\s, \\p{…}", r'REGEX("5", "^\\d$") && REGEX("x_1", "^\\w+$") && REGEX(" ", "^\\s$") && REGEX("é", "^\\p{Ll}$") && !REGEX("é", "^\\p{Lu}$")')
test("REGEX : référence arrière", r'REGEX("abab", "^(ab)\\1$") && !REGEX("abba", "^(ab)\\1$")')
test("REPLACE", 'REPLACE("abcd", "b", "Z") = "aZcd" && REPLACE("abab", "B", "Z", "i") = "aZaZ" && REPLACE("abc", "(a)(b)", "$2$1") = "bac"')

category("Fonctions numériques")
test("ABS", "ABS(-1.5) = 1.5 && ABS(2) = 2 && DATATYPE(ABS(-1)) = xsd:integer")
test("ROUND (demi vers +∞)", "ROUND(2.5) = 3 && ROUND(-2.5) = -2 && ROUND(2.4) = 2 && DATATYPE(ROUND(2.5)) = xsd:decimal")
test("CEIL, FLOOR", "CEIL(2.1) = 3 && FLOOR(2.9) = 2 && CEIL(-2.1) = -2 && FLOOR(-2.1) = -3")
ask("RAND", "ASK { BIND(RAND() AS ?r) FILTER(?r >= 0 && ?r < 1 && DATATYPE(?r) = xsd:double) }")

category("Fonctions sur les dates")
ask("YEAR, MONTH, DAY, HOURS, MINUTES",
    "ASK { :alice :seen ?d FILTER(YEAR(?d) = 2024 && MONTH(?d) = 2 && DAY(?d) = 29 && HOURS(?d) = 12 && MINUTES(?d) = 30) }")
ask("SECONDS (décimal)", "ASK { :alice :seen ?d FILTER(SECONDS(?d) = 45.5 && DATATYPE(SECONDS(?d)) = xsd:decimal) }")
ask("Composantes dans le fuseau du littéral", "ASK { :dave :seen ?d FILTER(HOURS(?d) = 1 && DAY(?d) = 1 && MONTH(?d) = 3) }")
ask("TIMEZONE", 'ASK { :dave :seen ?d . :alice :seen ?e FILTER(STR(TIMEZONE(?d)) = "-PT8H" && STR(TIMEZONE(?e)) = "PT0S" '
    "&& DATATYPE(TIMEZONE(?d)) = xsd:dayTimeDuration) }")
error("TIMEZONE sans fuseau : erreur", 'TIMEZONE("2020-01-01T00:00:00"^^xsd:dateTime)')
ask("TZ", 'ASK { :dave :seen ?d . :alice :seen ?e FILTER(TZ(?d) = "-08:00" && TZ(?e) = "Z" && TZ("2020-01-01T00:00:00"^^xsd:dateTime) = "") }')
ask("NOW (constante pendant la requête)", "ASK { BIND(NOW() AS ?n) FILTER(DATATYPE(?n) = xsd:dateTime && YEAR(?n) >= 2024 && NOW() = ?n) }")

category("Fonctions de hachage")
for _name in ("MD5", "SHA1", "SHA256", "SHA384", "SHA512"):
    test(_name, '%s("abc") = "%s" && %s("é") = "%s"' % (
        _name, hashlib.new(_name.lower(), b"abc").hexdigest(),
        _name, hashlib.new(_name.lower(), "é".encode("utf-8")).hexdigest()))

category("Conversions de types")
test("xsd:integer", 'xsd:integer("42") = 42 && xsd:integer(4.7) = 4 && xsd:integer("-7") = -7 && xsd:integer(true) = 1 && DATATYPE(xsd:integer(2e0)) = xsd:integer')
error("xsd:integer : forme invalide", 'xsd:integer("abc")')
error("xsd:integer : chaîne décimale refusée", 'xsd:integer("4.2")')
test("xsd:decimal", 'xsd:decimal("1.5") = 1.5 && DATATYPE(xsd:decimal(2)) = xsd:decimal && xsd:decimal(2e0) = 2')
error("xsd:decimal : notation exponentielle refusée", 'xsd:decimal("1e3")')
test("xsd:double, xsd:float", 'xsd:double("1e3") = 1000 && DATATYPE(xsd:double(2)) = xsd:double && DATATYPE(xsd:float(1)) = xsd:float && xsd:float("1.5") = 1.5')
test("xsd:boolean", 'xsd:boolean("true") && xsd:boolean(1) && !xsd:boolean("0") && !xsd:boolean(0) && xsd:boolean("false") = false')
test("xsd:string", 'xsd:string(42) = "42" && xsd:string(:a) = "http://p.example/a" && xsd:string(true) = "true"')
test("xsd:dateTime", 'xsd:dateTime("2020-01-01T00:00:00Z") = "2020-01-01T00:00:00Z"^^xsd:dateTime')
error("xsd:dateTime : forme invalide", 'xsd:dateTime("hier")')

# =========================================================================== SPARQL 1.2
category("SPARQL 1.2 : termes-triplets")
ask("Terme-triplet dans un motif", "ASK { :carol :says <<( :dave :age ?a )>> FILTER(?a = 25) }", **V12)
ask("Triplet réifié dans un motif", "ASK { << :alice :knows :bob >> :since 2020 }", **V12)
ask("Triplet réifié à réificateur nommé", "ASK { << :bob :knows :carol ~ :r1 >> :since 2021 . :r1 rdf:reifies <<( :bob :knows :carol )>> }", **V12)
ask("Annotation dans un motif", "ASK { :alice :knows :bob {| :since ?y |} FILTER(?y = 2020) }", **V12)
ask("Annotation avec réificateur ( ~ )", "ASK { :alice :knows ?x ~ ?r {| :since 2020 |} FILTER(isBlank(?r) && ?x = :bob) }", **V12)
ask("Un triplet réifié n'est pas affirmé", "ASK { FILTER NOT EXISTS { :bob :knows :carol } }", **V12)
ask("Termes-triplets imbriqués", "ASK { :eve :thinks <<( ?x :says <<( ?y :age ?z )>> )>> FILTER(?z = 25 && ?x = :carol) }", **V12)
test("TRIPLE()", "TRIPLE(:dave, :age, 25) = <<( :dave :age 25 )>> && isTRIPLE(TRIPLE(:a, :b, :c))", **V12)
ask("SUBJECT, PREDICATE, OBJECT", "ASK { :carol :says ?t FILTER(SUBJECT(?t) = :dave && PREDICATE(?t) = :age && OBJECT(?t) = 25) }", **V12)
ask("isTRIPLE", "ASK { :carol :says ?t FILTER(isTRIPLE(?t) && !isTRIPLE(:carol) && !isIRI(?t) && !isLiteral(?t) && !isBlank(?t)) }", **V12)
ask("Terme-triplet dans VALUES", "ASK { VALUES ?t { <<( :dave :age 25 )>> } :carol :says ?t }", **V12)
ask("Terme-triplet dans BIND", "ASK { BIND(<<( :dave :age 25 )>> AS ?t) :carol :says ?t }", **V12)
graph("CONSTRUCT : triplet réifié dans le gabarit",
      "CONSTRUCT { << ?s :knows ?o ~ :c >> :checked true } WHERE { ?s :knows ?o FILTER(?s = :alice) }",
      "<{P}c> <{R}reifies> <<( <{P}alice> <{P}knows> <{P}bob> )>> .\n<{P}c> <{P}checked> \"true\"^^<{X}boolean> .\n", **V12)
update("INSERT DATA : annotation", "INSERT DATA { :s :p :o {| :src :doc |} }",
       "ASK { :s :p :o . ?r rdf:reifies <<( :s :p :o )>> ; :src :doc }", spec="SPARQL 1.2")
update("DELETE/INSERT : termes-triplets", "DELETE { ?r :since ?y } INSERT { ?r :depuis ?y } WHERE { ?r rdf:reifies <<( ?s :knows ?o )>> ; :since ?y }",
       "ASK { << :alice :knows :bob >> :depuis 2020 FILTER NOT EXISTS { ?r :since ?y } }", **V12)

category("SPARQL 1.2 : direction de base, version")
ask("LANGDIR, hasLANG, hasLANGDIR", 'ASK { :lbl :title ?t FILTER(LANGDIR(?t) = "rtl" && LANG(?t) = "ar" && hasLANGDIR(?t) && hasLANG(?t)) }', **V12)
test("hasLANG, hasLANGDIR sur d'autres littéraux", 'hasLANG("x"@en) && !hasLANG("x") && !hasLANGDIR("x"@en) && LANGDIR("x"@en) = ""', spec="SPARQL 1.2")
test("STRLANGDIR", 'STRLANGDIR("abc", "en", "ltr") = "abc"@en--ltr', spec="SPARQL 1.2")
test("Littéral à direction : type et égalité", 'DATATYPE("x"@en--ltr) = rdf:dirLangString && "x"@en--ltr != "x"@en', spec="SPARQL 1.2")
count("Littéraux à direction dans les données", ':lbl :title ?t FILTER(hasLANGDIR(?t))', 2, **V12)
ask("Directive VERSION", 'VERSION "1.2"\nASK { }', spec="SPARQL 1.2", raw=True)
test("Étiquettes de langue insensibles à la casse", '"a"@en = "a"@EN && LANGMATCHES(LANG("a"@EN-gb), "en-GB")', spec="SPARQL 1.2")

# =========================================================================== mises à jour
category("Mises à jour")
update("INSERT DATA", "INSERT DATA { :z :p 1 }", "ASK { :z :p 1 }")
update("INSERT DATA dans un graphe", "INSERT DATA { GRAPH :g9 { :z :p 1 } }", "ASK { GRAPH :g9 { :z :p 1 } FILTER NOT EXISTS { :z :p 1 } }")
update("DELETE DATA", "DELETE DATA { :alice :age 30 }", "ASK { FILTER NOT EXISTS { :alice :age ?a } }")
update("DELETE / INSERT … WHERE", "DELETE { ?p :age ?a } INSERT { ?p :age ?b } WHERE { ?p :age ?a BIND(?a + 1 AS ?b) }",
       "ASK { :alice :age 31 . :bob :age 26 FILTER NOT EXISTS { ?x :age 25 } }")
update("DELETE WHERE", "DELETE WHERE { :alice :knows ?x }", "ASK { FILTER NOT EXISTS { :alice :knows ?x } :bob :knows :carol }")
update("INSERT … WHERE", "INSERT { ?b :knownBy ?a } WHERE { ?a :knows ?b }", "ASK { :dave :knownBy :carol }")
update("WITH", "WITH :g1 DELETE { :x :p ?o } INSERT { :x :p 10 } WHERE { :x :p ?o }",
       "ASK { GRAPH :g1 { :x :p 10 } FILTER NOT EXISTS { GRAPH :g1 { :x :p 1 } } GRAPH :g2 { :x :p 3 } }")
update("USING", "INSERT { :sum :v ?o } USING :g2 WHERE { :x :p ?o }", "ASK { :sum :v 3 FILTER NOT EXISTS { :sum :v 1 } }")
update("USING NAMED", "INSERT { :seen :g ?g } USING NAMED :g1 WHERE { GRAPH ?g { ?s ?p ?o } }",
       "ASK { :seen :g :g1 FILTER NOT EXISTS { :seen :g :g2 } }")
update("GRAPH dans les gabarits", "DELETE { GRAPH :g1 { ?s ?p ?o } } INSERT { GRAPH :g3 { ?s ?p ?o } } WHERE { GRAPH :g1 { ?s ?p ?o } }",
       'ASK { GRAPH :g3 { :x :p 1 ; :q "a" } FILTER NOT EXISTS { GRAPH :g1 { ?s ?p ?o } } }')
update("Nœud anonyme du gabarit : un par solution", "INSERT { ?p :card [ :owner ?p ] } WHERE { ?p a :Person }",
       "ASK { { SELECT (COUNT(DISTINCT ?c) AS ?n) WHERE { ?p :card ?c . ?c :owner ?p } } FILTER(?n = 4) }")
update("CLEAR DEFAULT", "CLEAR DEFAULT", "ASK { FILTER NOT EXISTS { ?s ?p ?o } GRAPH :g1 { ?a ?b ?c } }")
update("CLEAR GRAPH", "CLEAR GRAPH :g1", "ASK { FILTER NOT EXISTS { GRAPH :g1 { ?s ?p ?o } } GRAPH :g2 { ?a ?b ?c } . :alice ?x ?y }")
update("CLEAR NAMED", "CLEAR NAMED", "ASK { FILTER NOT EXISTS { GRAPH ?g { ?s ?p ?o } } :alice ?x ?y }")
update("CLEAR ALL", "CLEAR ALL", "ASK { FILTER NOT EXISTS { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } } }")
update("DROP GRAPH", "DROP GRAPH :g1", "ASK { FILTER NOT EXISTS { GRAPH :g1 { ?s ?p ?o } } GRAPH :g2 { ?a ?b ?c } }")
update("DROP ALL", "DROP ALL", "ASK { FILTER NOT EXISTS { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } } }")
update("DROP GRAPH d'un graphe absent : erreur", "DROP GRAPH :nope", "ASK { :alice ?p ?o }", fails=True)
update("DROP SILENT GRAPH d'un graphe absent", "DROP SILENT GRAPH :nope", "ASK { :alice ?p ?o }")
update("CREATE GRAPH : le graphe vide existe (facultatif)", "CREATE GRAPH :g9", "ASK { GRAPH :g9 { } }")
update("CREATE GRAPH d'un graphe existant : erreur", "CREATE GRAPH :g1", "ASK { GRAPH :g1 { :x :p 1 } }", fails=True)
update("CREATE SILENT GRAPH d'un graphe existant", "CREATE SILENT GRAPH :g1", "ASK { GRAPH :g1 { :x :p 1 } }")
update("COPY", "COPY :g1 TO :g2", 'ASK { GRAPH :g2 { :x :p 1 ; :q "a" } FILTER NOT EXISTS { GRAPH :g2 { :y :p 2 } } GRAPH :g1 { :x :p 1 } }')
update("MOVE", "MOVE :g1 TO :g2", 'ASK { GRAPH :g2 { :x :p 1 ; :q "a" } FILTER NOT EXISTS { GRAPH :g2 { :y :p 2 } } FILTER NOT EXISTS { GRAPH :g1 { ?s ?p ?o } } }')
update("ADD", "ADD :g1 TO :g2", "ASK { GRAPH :g2 { :x :p 1 . :y :p 2 . :x :p 3 } GRAPH :g1 { :x :p 1 } }")
update("COPY DEFAULT TO <graphe>", "COPY DEFAULT TO :g2", "ASK { GRAPH :g2 { :alice :age 30 } FILTER NOT EXISTS { GRAPH :g2 { :y :p 2 } } :alice :age 30 }")
update("ADD <graphe> TO DEFAULT", "ADD :g1 TO DEFAULT", "ASK { :x :p 1 . :alice :age 30 }")
update("COPY d'un graphe sur lui-même", "COPY :g1 TO :g1", 'ASK { GRAPH :g1 { :x :p 1 ; :q "a" } }')
update("Plusieurs opérations dans une requête", "INSERT DATA { :z :p 1 } ; DELETE DATA { :z :p 1 } ; INSERT DATA { :z :p 2 }",
       "ASK { :z :p 2 FILTER NOT EXISTS { :z :p 1 } }")
update("Requête en échec : rien n'est appliqué (recommandé)", "INSERT DATA { :z :p 1 } ; CREATE GRAPH :g1",
       "ASK { FILTER NOT EXISTS { :z :p 1 } }", fails=True)
update("LOAD … INTO GRAPH (depuis le moteur lui-même)", "LOAD <%STORE%?graph=http%3A%2F%2Fp.example%2Fg1> INTO GRAPH <http://p.example/g9>",
       "ASK { GRAPH :g9 { :x :p 1 } }", raw=True)
update("LOAD SILENT : source injoignable", "LOAD SILENT <http://127.0.0.1:9/absent.ttl>", "ASK { :alice ?p ?o }")

category("Validation des requêtes")
reject("Variable projetée ni groupée ni agrégée", "SELECT ?s (COUNT(*) AS ?c) WHERE { ?s ?p ?o }")
reject("Variable projetée deux fois par AS", "SELECT (1 AS ?x) (2 AS ?x) WHERE { }")
reject("BIND d'une variable déjà liée", "SELECT * WHERE { ?s ?p ?o BIND(1 AS ?s) }")
reject("VALUES : nombre de valeurs incorrect", "SELECT * WHERE { VALUES (?a ?b) { (1) } }")
reject("Préfixe non déclaré", "SELECT * WHERE { ?s nope:p ?o }")
reject("INSERT DATA avec variable", "INSERT DATA { ?s :p 1 }", update=True)
reject("DELETE DATA avec nœud anonyme", "DELETE DATA { _:b :p 1 }", update=True)
reject("DELETE : nœud anonyme dans le gabarit", "DELETE { _:b :p ?o } WHERE { ?s :p ?o }", update=True)
reject("DELETE WHERE avec nœud anonyme", "DELETE WHERE { _:b :p ?o }", update=True)

# =========================================================================== protocoles


def _params(**fields):
    return urllib.parse.urlencode(fields)


def _boolean(response):
    return response.ok and rdf.parse_json_results(response.body) == ("boolean", True)


def _get_query(server, **more):
    path = server.spec.query_path + "?" + _params(**more)
    return server.raw("GET", path, None, {"Accept": JSON_RESULTS})


def _form(server, path, **fields):
    return server.raw("POST", path, _params(**fields), {"Content-Type": "application/x-www-form-urlencoded",
                                                         "Accept": JSON_RESULTS})


ALICE = "ASK { <http://p.example/alice> <http://p.example/age> 30 }"
X_P_1 = "ASK { <http://p.example/x> <http://p.example/p> 1 }"
SELECT_AGE = "SELECT ?n WHERE { <http://p.example/alice> <http://p.example/age> ?n }"
KNOWS = "CONSTRUCT WHERE { <http://p.example/alice> <http://p.example/knows> ?o }"


def _accept(query, media, needle):
    def check(server):
        response = server.query(query, media)
        return (response.ok and response.content_type() == media and needle in response.body,
                "%s, %s" % (response.status, response.content_type() or "sans type"))
    return check


category("SPARQL Protocol")
http("Requête par GET", lambda s: (_boolean(_get_query(s, query=ALICE)), ""))
http("Requête par POST (formulaire)", lambda s: (_boolean(_form(s, s.spec.query_path, query=ALICE)), ""))
http("Requête par POST (formulaire, charset explicite)", lambda s: (_boolean(s.raw(
    "POST", s.spec.query_path, _params(query=ALICE),
    {"Content-Type": "application/x-www-form-urlencoded; charset=UTF-8", "Accept": JSON_RESULTS})), ""))
http("Requête par POST (texte direct)", lambda s: (_boolean(s.query(ALICE)), ""))
http("Caractères non ASCII dans l'URL", lambda s: (_boolean(_get_query(s, query='ASK { FILTER("é" = "\\u00e9") }')), ""))
http("default-graph-uri", lambda s: (_boolean(_get_query(s, **{"query": X_P_1, "default-graph-uri": P + "g1"})), ""))
http("named-graph-uri", lambda s: (_boolean(_get_query(s, **{
    "query": "ASK { GRAPH ?g { ?s ?p 1 } FILTER NOT EXISTS { GRAPH ?h { ?y ?q 2 } } }", "named-graph-uri": P + "g1"})), ""))
http("Requête mal formée : 400", lambda s: (s.query("SELECT * WHERE {").status == 400, ""))
http("Mise à jour par POST (formulaire)", lambda s: (
    _form(s, s.spec.update_path, update="INSERT DATA { <http://p.example/z> <http://p.example/p> 1 }").ok
    and _boolean(s.query("ASK { <http://p.example/z> <http://p.example/p> 1 }")), ""))
http("using-graph-uri", lambda s: (
    _form(s, s.spec.update_path, **{
        "update": "INSERT { <http://p.example/sum> <http://p.example/v> ?o } WHERE { <http://p.example/x> <http://p.example/p> ?o }",
        "using-graph-uri": P + "g2"}).ok
    and _boolean(s.query("ASK { <http://p.example/sum> <http://p.example/v> 3 }")), ""))


def _update_by_get(server):
    path = server.spec.update_path + "?" + _params(update="INSERT DATA { <http://p.example/z> <http://p.example/p> 1 }")
    response = server.raw("GET", path)
    return (response.status >= 400 and not _boolean(server.query("ASK { <http://p.example/z> ?p ?o }")),
            "état %d" % response.status)


http("Mise à jour par GET : refusée", _update_by_get)
http("Mise à jour mal formée : 400", lambda s: (s.update("INSERT DATA {").status == 400, ""))


def _service_description(server):
    response = server.raw("GET", server.spec.query_path, None, {"Accept": "text/turtle"})
    return (response.ok and b"sparql-service-description" in response.body,
            "%s, %s" % (response.status, response.content_type()))


http("Description de service (GET sans paramètre)", _service_description)

category("Formats de résultats")
http("SELECT en JSON", _accept(SELECT_AGE, JSON_RESULTS, b'"bindings"'))
http("SELECT en XML", _accept(SELECT_AGE, "application/sparql-results+xml", b"<sparql"))
http("SELECT en CSV", _accept(SELECT_AGE, "text/csv", b"n\r\n30"))
def _tsv(server):
    response = server.query(SELECT_AGE, "text/tab-separated-values")
    lines = response.body.decode("utf-8", "replace").splitlines()
    integer = ("30", '"30"^^<http://www.w3.org/2001/XMLSchema#integer>', '"30"^^xsd:integer')
    return (response.ok and response.content_type() == "text/tab-separated-values" and lines[:1] == ["?n"]
            and lines[1:2] and lines[1] in integer, "%s, %s" % (response.status, response.content_type()))


http("SELECT en TSV", _tsv)
http("ASK en XML", _accept(ALICE, "application/sparql-results+xml", b"<boolean>true</boolean>"))
http("CONSTRUCT en N-Triples", _accept(KNOWS, NTRIPLES, b"<http://p.example/alice> <http://p.example/knows> <http://p.example/bob> ."))
http("CONSTRUCT en Turtle", _accept(KNOWS, TURTLE, b"knows"))
http("CONSTRUCT en RDF/XML", _accept(KNOWS, "application/rdf+xml", b"rdf:RDF"))
http("CONSTRUCT en JSON-LD", _accept(KNOWS, "application/ld+json", b"http://p.example/bob"))

GRAPH_1 = "http://p.example/g1"
NEW = "http://p.example/new"
ONE_TRIPLE = "<http://p.example/s> <http://p.example/p> <http://p.example/o> .\n"
HAS_S = "ASK { GRAPH <http://p.example/new> { <http://p.example/s> <http://p.example/p> <http://p.example/o> } }"


def _gsp(method, graph, body=None, media=TURTLE, accept=None):
    def send(server):
        headers = {}
        if body is not None:
            headers["Content-Type"] = media
        if accept:
            headers["Accept"] = accept
        return server.raw(method, server.store_path(graph), body, headers)
    return send


def _put_new(server):
    response = _gsp("PUT", NEW, ONE_TRIPLE)(server)
    return (response.ok and _boolean(server.query(HAS_S)), "état %d" % response.status)


def _put_replaces(server):
    response = _gsp("PUT", GRAPH_1, ONE_TRIPLE)(server)
    kept = _boolean(server.query("ASK { GRAPH <http://p.example/g1> { <http://p.example/x> ?p ?o } }"))
    return (response.ok and not kept, "état %d" % response.status)


def _post_merges(server):
    response = _gsp("POST", GRAPH_1, ONE_TRIPLE)(server)
    both = _boolean(server.query(
        "ASK { GRAPH <http://p.example/g1> { <http://p.example/x> ?p 1 . <http://p.example/s> ?q ?o } }"))
    return (response.ok and both, "état %d" % response.status)


def _delete(server):
    response = _gsp("DELETE", GRAPH_1)(server)
    after = _gsp("GET", GRAPH_1, accept=NTRIPLES)(server)
    return (response.ok and after.status == 404, "DELETE %d, puis GET %d" % (response.status, after.status))


def _get_graph(media, needle):
    def check(server):
        response = _gsp("GET", GRAPH_1, accept=media)(server)
        return (response.ok and response.content_type() == media and needle in response.body,
                "%s, %s" % (response.status, response.content_type() or "sans type"))
    return check


def _head(server):
    present, absent = _gsp("HEAD", GRAPH_1)(server), _gsp("HEAD", P + "nope")(server)
    return (present.status == 200 and not present.body and absent.status == 404,
            "présent %d, absent %d" % (present.status, absent.status))


def _default_graph(server):
    added = _gsp("POST", "default", ONE_TRIPLE)(server)
    read = _gsp("GET", "default", accept=NTRIPLES)(server)
    return (added.ok and read.ok and b"<http://p.example/s>" in read.body and b"<http://p.example/alice>" in read.body
            and b"<http://p.example/x>" not in read.body, "POST %d, GET %d" % (added.status, read.status))


def _bad_body(server):
    response = _gsp("PUT", GRAPH_1, "<http://p.example/s> <http://p.example/p> .\n")(server)
    kept = _boolean(server.query(X_P_1.replace("ASK {", "ASK { GRAPH <http://p.example/g1> {") + " }"))
    return (response.status == 400 and kept, "état %d" % response.status)


def _dataset(media, needle):
    def check(server):
        response = server.raw("GET", server.store_path(), None, {"Accept": media})
        return (response.ok and needle in response.body, "%s, %s" % (response.status, response.content_type()))
    return check


category("Graph Store Protocol")
http("PUT : création d'un graphe", _put_new, spec="GSP")
http("PUT : remplacement du contenu", _put_replaces, spec="GSP")
http("POST : fusion dans le graphe", _post_merges, spec="GSP")
http("DELETE, puis 404", _delete, spec="GSP")
http("GET d'un graphe absent : 404", lambda s: (_gsp("GET", P + "nope", accept=NTRIPLES)(s).status == 404, ""), spec="GSP")
http("HEAD", _head, spec="GSP")
http("Graphe par défaut (?default)", _default_graph, spec="GSP")
http("Corps mal formé : 400, graphe inchangé", _bad_body, spec="GSP")
http("GET en Turtle", _get_graph(TURTLE, b"p.example"), spec="GSP")
http("GET en N-Triples", _get_graph(NTRIPLES, b"<http://p.example/x> <http://p.example/p>"), spec="GSP")
http("GET en RDF/XML", _get_graph("application/rdf+xml", b"rdf:RDF"), spec="GSP")
http("GET en JSON-LD", _get_graph("application/ld+json", b"http://p.example/x"), spec="GSP")
http("Jeu de données entier en N-Quads", _dataset("application/n-quads", b"<http://p.example/g1> ."), spec="extension")
http("Jeu de données entier en TriG", _dataset(TRIG, b"p.example"), spec="extension")

# =========================================================================== syntaxes RDF
S_P_O = "ASK { <http://p.example/s> <http://p.example/p> ?o }"

category("Syntaxes RDF en lecture")
load("N-Triples", NTRIPLES, '<http://p.example/s> <http://p.example/p> "a\\u00e9\\n"@fr .\n_:b <http://p.example/p> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .\n',
     'ASK { <http://p.example/s> <http://p.example/p> "aé\\n"@fr . ?b <http://p.example/p> 1 FILTER(isBlank(?b)) }')
load("N-Quads", "application/n-quads", "<http://p.example/s> <http://p.example/p> <http://p.example/o> <http://p.example/g> .\n",
     "ASK { GRAPH <http://p.example/g> { <http://p.example/s> <http://p.example/p> <http://p.example/o> } }", target="dataset")
load("Turtle", TURTLE, """@prefix : <http://p.example/> . @base <http://base.example/> .
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
:s :p <rel> , 1 , 1.5 , 1e0 , true , "x"@en , '''long
texte''' , ( 1 2 ) , [ :q "b" ] ; a :T . # commentaire
:s\\-1 :p%41 "\\u00e9" .
""", """ASK { <http://p.example/s> <http://p.example/p> <http://base.example/rel> , 1 , 1.5 , 1e0 , true , "x"@en , "long\\ntexte" ;
  a <http://p.example/T> ; <http://p.example/p> ?l , ?b . ?l rdf:first 1 ; rdf:rest/rdf:first 2 . ?b <http://p.example/q> "b" .
  <http://p.example/s-1> <http://p.example/p%41> "é" }""")
load("TriG", TRIG, "PREFIX : <http://p.example/>\n:s :p :o .\n:g { :s :p :o2 }\nGRAPH :h { :s :p :o3 }\n",
     "ASK { <http://p.example/s> <http://p.example/p> <http://p.example/o> GRAPH <http://p.example/g> { ?s ?p <http://p.example/o2> } "
     "GRAPH <http://p.example/h> { ?a ?b <http://p.example/o3> } }", target="dataset")
load("RDF/XML", "application/rdf+xml", """<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:p="http://p.example/" xml:base="http://base.example/">
  <p:T rdf:about="http://p.example/s" p:attr="v">
    <p:p rdf:resource="rel"/>
    <p:p xml:lang="en">x</p:p>
    <p:p rdf:datatype="http://www.w3.org/2001/XMLSchema#integer">1</p:p>
    <p:p rdf:parseType="Resource"><p:q>b</p:q></p:p>
    <p:p rdf:parseType="Collection"><rdf:Description rdf:about="http://p.example/e1"/></p:p>
    <p:p rdf:nodeID="n1"/>
  </p:T>
  <rdf:Description rdf:nodeID="n1"><p:q>c</p:q></rdf:Description>
</rdf:RDF>
""", """ASK { <http://p.example/s> a <http://p.example/T> ; <http://p.example/attr> "v" ; <http://p.example/p> <http://base.example/rel> , "x"@en , 1 , ?b , ?l , ?n .
  ?b <http://p.example/q> "b" . ?l rdf:first <http://p.example/e1> ; rdf:rest rdf:nil . ?n <http://p.example/q> "c" }""")
load("JSON-LD", "application/ld+json", '{"@id": "http://p.example/s", "http://p.example/p": [{"@value": "x", "@language": "en"}, {"@id": "http://p.example/o"}]}',
     'ASK { <http://p.example/s> <http://p.example/p> "x"@en , <http://p.example/o> }', spec="JSON-LD")
# Notation3 n'est pas une syntaxe de RDF 1.1 : c'est une « Team Submission » du W3C, dont Turtle est un sous-ensemble.
load("N3 (sous-ensemble RDF)", "text/n3", "@prefix : <http://p.example/> .\n:s :p :o .\n", S_P_O,
     spec="soumission W3C")

load("Formes lexicales conservées (\"01\"^^xsd:integer)", NTRIPLES,
     '<http://p.example/s> <http://p.example/p> "01"^^<http://www.w3.org/2001/XMLSchema#integer> .\n'
     '<http://p.example/s> <http://p.example/p> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .\n',
     'ASK { { SELECT (COUNT(*) AS ?c) WHERE { <http://p.example/s> <http://p.example/p> ?o } } FILTER(?c = 2) '
     '<http://p.example/s> <http://p.example/p> ?x FILTER(STR(?x) = "01") }')

load("Types dérivés conservés (\"7\"^^xsd:int)", NTRIPLES,
     '<http://p.example/s> <http://p.example/p> "7"^^<http://www.w3.org/2001/XMLSchema#int> .\n',
     "ASK { <http://p.example/s> <http://p.example/p> ?o FILTER(DATATYPE(?o) = xsd:int && ?o = 7) }")

category("Syntaxes RDF 1.2 en lecture")
load("N-Triples 1.2 : terme-triplet, direction", NTRIPLES,
     '<http://p.example/s> <http://p.example/p> <<( <http://p.example/a> <http://p.example/b> "c" )>> .\n<http://p.example/s> <http://p.example/t> "x"@en--ltr .\n',
     'ASK { <http://p.example/s> <http://p.example/p> <<( <http://p.example/a> <http://p.example/b> "c" )>> ; <http://p.example/t> "x"@en--ltr }', spec="RDF 1.2")
load("Turtle 1.2 : annotations, triplets réifiés, VERSION", TURTLE, 'VERSION "1.2"\n' + DATA12,
     "ASK { << <http://p.example/alice> <http://p.example/knows> <http://p.example/bob> >> <http://p.example/since> 2020 . "
     "<http://p.example/r1> rdf:reifies <<( <http://p.example/bob> <http://p.example/knows> <http://p.example/carol> )>> }", spec="RDF 1.2")
load("TriG 1.2", TRIG, "PREFIX : <http://p.example/>\n:g { :s :p :o {| :q 1 |} . :s :says <<( :a :b :c )>> }\n",
     "ASK { GRAPH <http://p.example/g> { << <http://p.example/s> <http://p.example/p> <http://p.example/o> >> <http://p.example/q> 1 . "
     "?s <http://p.example/says> <<( <http://p.example/a> <http://p.example/b> <http://p.example/c> )>> } }", spec="RDF 1.2", target="dataset")
load("N-Quads 1.2", "application/n-quads",
     "<http://p.example/s> <http://p.example/p> <<( <http://p.example/a> <http://p.example/b> <http://p.example/c> )>> <http://p.example/g> .\n",
     "ASK { GRAPH <http://p.example/g> { ?s ?p <<( <http://p.example/a> <http://p.example/b> <http://p.example/c> )>> } }", spec="RDF 1.2", target="dataset")
load("RDF/XML 1.2 : parseType=\"Triple\"", "application/rdf+xml", """<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:p="http://p.example/" rdf:version="1.2">
  <rdf:Description rdf:about="http://p.example/carol">
    <p:says rdf:parseType="Triple">
      <rdf:Description rdf:about="http://p.example/dave"><p:knows rdf:resource="http://p.example/eve"/></rdf:Description>
    </p:says>
  </rdf:Description>
</rdf:RDF>
""", "ASK { <http://p.example/carol> <http://p.example/says> <<( <http://p.example/dave> <http://p.example/knows> <http://p.example/eve> )>> }", spec="RDF 1.2")
load("RDF/XML 1.2 : direction de base (its:dir)", "application/rdf+xml", """<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:p="http://p.example/"
         xmlns:its="http://www.w3.org/2005/11/its" its:version="2.0" rdf:version="1.2">
  <rdf:Description rdf:about="http://p.example/s"><p:p xml:lang="en" its:dir="ltr">x</p:p></rdf:Description>
</rdf:RDF>
""", 'ASK { <http://p.example/s> <http://p.example/p> "x"@en--ltr }', spec="RDF 1.2")


# =========================================================================== exécution

def _value(expected):
    if expected is None:
        return None
    if isinstance(expected, bool):
        return ("N", rdf.XSD + "boolean", expected)
    if isinstance(expected, int):
        return ("N", rdf.XSD + "integer", expected)
    if isinstance(expected, float):
        return rdf.canonical(("L", repr(expected), rdf.XSD + "decimal", None, None))
    if expected.startswith(":"):
        return ("I", P + expected[1:])
    return ("L", expected, "", "", "")


def _substitute(text, server):
    return text.replace("%QUERY%", server.url(server.spec.query_path)).replace("%STORE%", server.url(server.spec.store_path))


def _query(server, probe, text, accept=JSON_RESULTS):
    if not getattr(probe, "raw", False):
        text = HEADER + text
    return server.query(_substitute(text, server), accept)


def _run(server, probe):
    """Rend (issue, détail) ; issue : « ok », « faux », « refus » ou « erreur »."""
    reset = server.update("DROP ALL")
    if not reset.ok:
        return "erreur", "DROP ALL : " + reset.failure()
    if probe.data is not None:
        media, document = probe.data
        sent = server.send_data(document, media, None if media == TRIG else "default")
        if not sent.ok:
            return "refus", "données refusées : " + sent.failure()
    kind = probe.kind
    if kind == "ask":
        response = _query(server, probe, probe.query)
        if not response.ok:
            return "refus", response.failure()
        value = rdf.parse_json_results(response.body)
        if value == ("boolean", probe.expect):
            return "ok", ""
        return "faux", "réponse : %s" % (value[1] if value[0] == "boolean" else "des solutions")
    if kind == "rows":
        response = _query(server, probe, probe.query)
        if not response.ok:
            return "refus", response.failure()
        _, variables, found = rdf.parse_json_results(response.body)
        got = [[None if name not in row else rdf.canonical(row[name]) for name in variables] for row in found]
        want = [[_value(cell) for cell in row] for row in probe.expected]
        if got == want:
            return "ok", ""
        return "faux", "obtenu : %s" % "; ".join(" ".join(rdf.show(cell) if cell else "—" for cell in row) for row in got[:6])
    if kind == "graph":
        response = _query(server, probe, probe.query, NTRIPLES)
        if not response.ok:
            return "refus", response.failure()
        expected = probe.expected.replace("{P}", P).replace("{X}", rdf.XSD).replace("{R}", rdf.RDF)
        difference = rdf.compare_quads(rdf.canonical_quads(rdf.parse_nquads(response.body)),
                                       rdf.canonical_quads(rdf.parse_nquads(expected)))
        if difference is None:
            return "ok", ""
        return "faux", "%d triplets obtenus, %d attendus" % difference["rows"]
    if kind == "describe":
        response = _query(server, probe, probe.query, NTRIPLES)
        if not response.ok:
            return "refus", response.failure()
        triples = rdf.parse_nquads(response.body)
        if any(triple[0] == ("I", probe.subject) for triple in triples):
            return "ok", ""
        return "faux", "aucun triplet sur la ressource décrite"
    if kind == "reject":
        text = _substitute(HEADER + probe.query, server)
        response = server.update(text) if probe.update else server.query(text)
        if response.error:
            return "erreur", response.failure()
        if 400 <= response.status < 500:
            return "ok", ""
        return "faux", "acceptée (état %d)" % response.status
    if kind == "update":
        text = probe.updates if getattr(probe, "raw", False) else HEADER + probe.updates
        response = server.update(_substitute(text, server))
        if response.error:
            return "erreur", response.failure()
        if probe.fails and response.ok:
            return "faux", "la mise à jour aurait dû échouer"
        if not probe.fails and not response.ok:
            return "refus", response.failure()
        verdict = server.query(HEADER + probe.check)
        if not verdict.ok:
            return "refus", "vérification : " + verdict.failure()
        if rdf.parse_json_results(verdict.body) == ("boolean", True):
            return "ok", ""
        return "faux", "état du magasin inattendu après la mise à jour"
    if kind == "load":
        graph = None if probe.target == "dataset" else "default"
        sent = server.send_data(probe.document, probe.content_type, graph)
        if not sent.ok:
            return "refus", sent.failure()
        verdict = server.query(HEADER + probe.check)
        if not verdict.ok:
            return "refus", "vérification : " + verdict.failure()
        if rdf.parse_json_results(verdict.body) == ("boolean", True):
            return "ok", ""
        return "faux", "contenu lu différent de l'attendu"
    if kind == "http":
        passed, detail = probe.check(server)
        if passed:
            return "ok", ""
        # 406 et 415 : le moteur dit ne pas connaître le format demandé ou envoyé.
        return ("refus" if detail.startswith(("406", "415")) else "faux"), detail
    raise ValueError(kind)


def run(server, log=None):
    """Passe toutes les sondes sur un serveur ; rend une liste de dictionnaires."""
    results = []
    for probe in PROBES:
        try:
            outcome, detail = _run(server, probe)
        except Exception as error:  # une sonde ne doit pas interrompre le banc
            outcome, detail = "erreur", "%s : %s" % (error.__class__.__name__, error)
        if not server.alive():
            detail = (detail + " ; le serveur s'est arrêté").strip(" ;")
        results.append({"category": probe.category, "name": probe.name, "spec": probe.spec,
                        "outcome": outcome, "detail": " ".join(detail.split())[:300]})
        if log and outcome != "ok":
            log("    %s — %s : %s (%s)" % (probe.category, probe.name, outcome, results[-1]["detail"][:140]))
    server.update("DROP ALL")
    return results
