//! Tests de bout en bout de l'évaluateur : mise à jour puis requêtes sur un magasin
//! en mémoire.

use rusted_sparql::{
    CollectSink, QueryOptions, QueryResults, UpdateOptions, evaluate_query, evaluate_update, parse_query,
    parse_update,
};
use rusted_storage::Storage;

fn store(update: &str) -> Storage {
    let storage = Storage::new();
    run_update(&storage, update);
    storage
}

fn run_update(storage: &Storage, update: &str) {
    let update = parse_update(update, None).expect("mise à jour valide");
    let mut tx = storage.transaction();
    evaluate_update(&update, &mut tx, &UpdateOptions::default()).expect("mise à jour exécutée");
    tx.commit().expect("validation");
}

fn query(storage: &Storage, text: &str) -> QueryResults {
    let query = parse_query(text, None).unwrap_or_else(|e| panic!("requête invalide : {e}\n{text}"));
    let snapshot = storage.snapshot();
    let mut sink = CollectSink::new();
    evaluate_query(&query, snapshot.dictionary(), snapshot.state(), &QueryOptions::default(), &mut sink)
        .unwrap_or_else(|e| panic!("échec de l'évaluation : {e}\n{text}"));
    sink.into_results().expect("résultats")
}

/// Solutions sous forme de lignes de texte triées (termes en syntaxe N-Triples).
fn rows(storage: &Storage, text: &str) -> Vec<String> {
    let QueryResults::Solutions { rows, .. } = query(storage, text) else { panic!("solutions attendues") };
    let mut lines: Vec<String> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|term| term.as_ref().map_or("-".to_owned(), |t| t.to_string()))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    lines.sort();
    lines
}

/// Solutions dans l'ordre du résultat.
fn ordered(storage: &Storage, text: &str) -> Vec<String> {
    let QueryResults::Solutions { rows, .. } = query(storage, text) else { panic!("solutions attendues") };
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|term| term.as_ref().map_or("-".to_owned(), |t| t.to_string()))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

const PEOPLE: &str = r#"
PREFIX : <http://example.org/>
PREFIX foaf: <http://xmlns.com/foaf/0.1/>
INSERT DATA {
  :alice a foaf:Person ; foaf:name "Alice" ; foaf:age 30 ; foaf:knows :bob, :carol .
  :bob a foaf:Person ; foaf:name "Bob" ; foaf:age 25 ; foaf:knows :carol .
  :carol a foaf:Person ; foaf:name "Carol"@en ; foaf:age 35 .
  :dave a foaf:Person ; foaf:name "Dave" .
  GRAPH :g1 { :alice :likes :pizza . :bob :likes :pasta }
  GRAPH :g2 { :carol :likes :pizza }
}
"#;

const P: &str = "PREFIX : <http://example.org/> PREFIX foaf: <http://xmlns.com/foaf/0.1/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

fn q(storage: &Storage, text: &str) -> Vec<String> {
    rows(storage, &format!("{P}{text}"))
}

#[test]
fn basic_patterns() {
    let s = store(PEOPLE);
    assert_eq!(
        q(&s, "SELECT ?n WHERE { ?p foaf:name ?n ; foaf:age ?a FILTER(?a >= 30) }"),
        ["\"Alice\"", "\"Carol\"@en"]
    );
    assert_eq!(
        q(&s, "SELECT ?p ?a WHERE { ?p a foaf:Person OPTIONAL { ?p foaf:age ?a } FILTER(!bound(?a) || ?a < 30) }"),
        ["<http://example.org/bob> \"25\"^^<http://www.w3.org/2001/XMLSchema#integer>", "<http://example.org/dave> -"]
    );
    assert_eq!(
        q(&s, "SELECT ?x WHERE { { :alice foaf:knows ?x } UNION { :bob foaf:knows ?x } }"),
        ["<http://example.org/bob>", "<http://example.org/carol>", "<http://example.org/carol>"]
    );
    assert_eq!(
        q(&s, "SELECT ?p WHERE { ?p a foaf:Person MINUS { ?p foaf:knows ?x } }"),
        ["<http://example.org/carol>", "<http://example.org/dave>"]
    );
    assert_eq!(
        q(&s, "SELECT ?p WHERE { ?p a foaf:Person FILTER NOT EXISTS { ?x foaf:knows ?p } }"),
        ["<http://example.org/alice>", "<http://example.org/dave>"]
    );
    assert_eq!(
        q(&s, "SELECT ?p (?a * 2 AS ?d) WHERE { ?p foaf:age ?a } ORDER BY DESC(?a) LIMIT 1"),
        ["<http://example.org/carol> \"70\"^^<http://www.w3.org/2001/XMLSchema#integer>"]
    );
}

#[test]
fn graphs_and_datasets() {
    let s = store(PEOPLE);
    assert_eq!(
        q(&s, "SELECT ?g ?who WHERE { GRAPH ?g { ?who :likes :pizza } }"),
        ["<http://example.org/g1> <http://example.org/alice>", "<http://example.org/g2> <http://example.org/carol>"]
    );
    assert_eq!(q(&s, "SELECT ?who WHERE { GRAPH :g1 { ?who :likes ?x } }").len(), 2);
    assert_eq!(q(&s, "SELECT ?who WHERE { ?who :likes ?x }").len(), 0);
    assert_eq!(q(&s, "SELECT ?who FROM :g1 FROM :g2 WHERE { ?who :likes ?x }").len(), 3);
    assert_eq!(q(&s, "SELECT ?g FROM NAMED :g2 WHERE { GRAPH ?g { ?who :likes ?x } }"), ["<http://example.org/g2>"]);
    assert_eq!(q(&s, "SELECT ?g WHERE { GRAPH ?g { } }").len(), 2);
}

#[test]
fn aggregates_and_subqueries() {
    let s = store(PEOPLE);
    assert_eq!(
        q(&s, "SELECT (COUNT(*) AS ?c) (SUM(?a) AS ?s) (AVG(?a) AS ?avg) (MIN(?a) AS ?min) (MAX(?a) AS ?max) WHERE { ?p foaf:age ?a }"),
        ["\"3\"^^<http://www.w3.org/2001/XMLSchema#integer> \"90\"^^<http://www.w3.org/2001/XMLSchema#integer> \"30\"^^<http://www.w3.org/2001/XMLSchema#decimal> \"25\"^^<http://www.w3.org/2001/XMLSchema#integer> \"35\"^^<http://www.w3.org/2001/XMLSchema#integer>"]
    );
    assert_eq!(
        q(&s, "SELECT ?p (COUNT(?x) AS ?c) WHERE { ?p a foaf:Person OPTIONAL { ?p foaf:knows ?x } } GROUP BY ?p HAVING (COUNT(?x) > 0)"),
        [
            "<http://example.org/alice> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer>",
            "<http://example.org/bob> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>"
        ]
    );
    assert_eq!(q(&s, "SELECT (COUNT(*) AS ?c) WHERE { ?p :nothing ?x }"), ["\"0\"^^<http://www.w3.org/2001/XMLSchema#integer>"]);
    assert_eq!(q(&s, "SELECT ?p (COUNT(*) AS ?c) WHERE { ?p :nothing ?x } GROUP BY ?p").len(), 0);
    assert_eq!(
        q(&s, "SELECT ?n WHERE { { SELECT ?p WHERE { ?p foaf:age ?a } ORDER BY ?a LIMIT 2 } ?p foaf:name ?n }"),
        ["\"Alice\"", "\"Bob\""]
    );
    assert_eq!(
        q(&s, "SELECT (GROUP_CONCAT(?n; SEPARATOR=\"|\") AS ?all) WHERE { { SELECT ?n WHERE { ?p foaf:name ?n } ORDER BY ?n } }"),
        ["\"Alice|Bob|Carol|Dave\""]
    );
}

#[test]
fn paths() {
    let s = store(PEOPLE);
    assert_eq!(
        q(&s, "SELECT ?x WHERE { :alice foaf:knows+ ?x }"),
        ["<http://example.org/bob>", "<http://example.org/carol>"]
    );
    assert_eq!(
        q(&s, "SELECT ?x WHERE { :alice foaf:knows* ?x }"),
        ["<http://example.org/alice>", "<http://example.org/bob>", "<http://example.org/carol>"]
    );
    assert_eq!(q(&s, "SELECT ?x WHERE { ?x foaf:knows/foaf:knows :carol }"), ["<http://example.org/alice>"]);
    assert_eq!(
        q(&s, "SELECT ?x WHERE { :carol ^foaf:knows ?x }"),
        ["<http://example.org/alice>", "<http://example.org/bob>"]
    );
    assert_eq!(q(&s, "SELECT ?x WHERE { :dave foaf:knows? ?x }"), ["<http://example.org/dave>"]);
    assert_eq!(q(&s, "SELECT ?x WHERE { :alice !(foaf:knows|a|foaf:name) ?x }").len(), 1);
    assert_eq!(q(&s, "SELECT ?x ?y WHERE { ?x foaf:knows+ ?y }").len(), 3);
    assert_eq!(query(&s, &format!("{P}ASK {{ :alice (foaf:knows|:likes)+ :carol }}")), QueryResults::Boolean(true));
    assert_eq!(query(&s, &format!("{P}ASK {{ :carol foaf:knows+ :alice }}")), QueryResults::Boolean(false));
    assert_eq!(q(&s, "SELECT ?x WHERE { ?x foaf:knows* :carol }").len(), 3);
    assert_eq!(q(&s, "SELECT ?x ?y WHERE { ?x (foaf:knows/foaf:knows)? ?y FILTER(?x != ?y) }"), ["<http://example.org/alice> <http://example.org/carol>"]);
}

#[test]
fn functions() {
    let s = store(PEOPLE);
    let one = |text: &str| -> String {
        let result = q(&s, &format!("SELECT ({text} AS ?r) WHERE {{}}"));
        assert_eq!(result.len(), 1, "{text}");
        result[0].clone()
    };
    assert_eq!(one("CONCAT(\"a\", \"b\"@en)"), "\"ab\"");
    assert_eq!(one("CONCAT(\"a\"@en, \"b\"@en)"), "\"ab\"@en");
    assert_eq!(one("UCASE(\"abc\"@en)"), "\"ABC\"@en");
    assert_eq!(one("STRLEN(\"héllo\")"), "\"5\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    assert_eq!(one("SUBSTR(\"foobar\", 4, 2)"), "\"ba\"");
    assert_eq!(one("STRBEFORE(\"abc\", \"b\")"), "\"a\"");
    assert_eq!(one("STRAFTER(\"abc\"@en, \"b\")"), "\"c\"@en");
    assert_eq!(one("REPLACE(\"abcd\", \"b(c)\", \"[$1]\")"), "\"a[c]d\"");
    assert_eq!(one("REGEX(\"Alice\", \"^ali\", \"i\")"), "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>");
    assert_eq!(one("1 + 2 * 3"), "\"7\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    assert_eq!(one("7 / 2"), "\"3.5\"^^<http://www.w3.org/2001/XMLSchema#decimal>");
    assert_eq!(one("1.5e0 + 1"), "\"2.5E0\"^^<http://www.w3.org/2001/XMLSchema#double>");
    assert_eq!(one("ROUND(2.5)"), "\"3\"^^<http://www.w3.org/2001/XMLSchema#decimal>");
    assert_eq!(one("ABS(-3)"), "\"3\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    assert_eq!(one("IF(1 < 2, \"yes\", \"no\")"), "\"yes\"");
    assert_eq!(one("COALESCE(?unbound, 1/0, \"z\")"), "\"z\"");
    assert_eq!(one("xsd:integer(\"42\")"), "\"42\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    assert_eq!(one("xsd:double(\"1\")"), "\"1.0E0\"^^<http://www.w3.org/2001/XMLSchema#double>");
    assert_eq!(one("STR(xsd:boolean(1))"), "\"true\"");
    assert_eq!(one("DATATYPE(\"x\"@en)"), "<http://www.w3.org/1999/02/22-rdf-syntax-ns#langString>");
    assert_eq!(one("LANG(\"x\"@EN)"), "\"en\"");
    assert_eq!(one("LANGMATCHES(LANG(\"x\"@en-GB), \"en\")"), "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>");
    assert_eq!(one("YEAR(\"2024-02-29T12:30:45.5Z\"^^xsd:dateTime)"), "\"2024\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    assert_eq!(one("SECONDS(\"2024-02-29T12:30:45.5Z\"^^xsd:dateTime)"), "\"45.5\"^^<http://www.w3.org/2001/XMLSchema#decimal>");
    assert_eq!(one("TZ(\"2024-02-29T12:30:45-08:00\"^^xsd:dateTime)"), "\"-08:00\"");
    assert_eq!(one("MD5(\"abc\")"), "\"900150983cd24fb0d6963f7d28e17f72\"");
    assert_eq!(one("ENCODE_FOR_URI(\"a b\")"), "\"a%20b\"");
    assert_eq!(one("STRDT(\"1\", xsd:integer) + 1"), "\"2\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    assert_eq!(one("STRLANGDIR(\"abc\", \"ar\", \"rtl\")"), "\"abc\"@ar--rtl");
    assert_eq!(one("isTRIPLE(TRIPLE(:s, :p, 1))"), "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>");
    assert_eq!(one("OBJECT(<<( :s :p 1 )>>)"), "\"1\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    assert_eq!(one("2 IN (1, 2, 3)"), "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>");
    assert_eq!(one("sameTerm(1, 1.0)"), "\"false\"^^<http://www.w3.org/2001/XMLSchema#boolean>");
    assert_eq!(one("1 = 1.0"), "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>");
    assert!(one("STRUUID()").len() == 38);
    assert!(one("NOW()").contains("dateTime"));
    assert_eq!(q(&s, "SELECT ?r WHERE { BIND(1/0 AS ?r) }"), ["-"]);
}

#[test]
fn ordering_and_slices() {
    let s = store(PEOPLE);
    let o = |text: &str| ordered(&s, &format!("{P}{text}"));
    assert_eq!(
        o("SELECT ?n WHERE { ?p foaf:name ?n } ORDER BY DESC(?n)"),
        ["\"Dave\"", "\"Carol\"@en", "\"Bob\"", "\"Alice\""]
    );
    assert_eq!(o("SELECT ?n WHERE { ?p foaf:name ?n } ORDER BY ?n OFFSET 1 LIMIT 2"), ["\"Bob\"", "\"Carol\"@en"]);
    assert_eq!(
        o("SELECT ?p WHERE { ?p a foaf:Person OPTIONAL { ?p foaf:age ?a } } ORDER BY ?a ?p"),
        ["<http://example.org/dave>", "<http://example.org/bob>", "<http://example.org/alice>", "<http://example.org/carol>"]
    );
    assert_eq!(o("SELECT DISTINCT ?x WHERE { ?p foaf:knows ?x } ORDER BY ?x").len(), 2);
    assert_eq!(o("SELECT ?x WHERE { ?p foaf:knows ?x } LIMIT 0").len(), 0);
}

#[test]
fn construct_describe_ask() {
    let s = store(PEOPLE);
    let QueryResults::Graph(triples) =
        query(&s, &format!("{P}CONSTRUCT {{ ?x :knownBy ?p . ?x :via [ :who ?p ] }} WHERE {{ ?p foaf:knows ?x }}"))
    else {
        panic!()
    };
    assert_eq!(triples.len(), 9);
    let QueryResults::Graph(triples) = query(&s, &format!("{P}DESCRIBE :bob")) else { panic!() };
    assert_eq!(triples.len(), 4);
    assert_eq!(query(&s, &format!("{P}ASK {{ :alice foaf:knows :carol }}")), QueryResults::Boolean(true));
    assert_eq!(query(&s, &format!("{P}ASK {{ :carol foaf:knows ?x }}")), QueryResults::Boolean(false));
}

#[test]
fn updates() {
    let s = store(PEOPLE);
    run_update(&s, &format!("{P}DELETE {{ ?p foaf:age ?a }} INSERT {{ ?p foaf:age ?b }} WHERE {{ ?p foaf:age ?a BIND(?a + 1 AS ?b) }}"));
    assert_eq!(
        q(&s, "SELECT ?a WHERE { ?p foaf:age ?a }"),
        [
            "\"26\"^^<http://www.w3.org/2001/XMLSchema#integer>",
            "\"31\"^^<http://www.w3.org/2001/XMLSchema#integer>",
            "\"36\"^^<http://www.w3.org/2001/XMLSchema#integer>"
        ]
    );
    run_update(&s, &format!("{P}WITH :g1 DELETE {{ ?s :likes ?o }} INSERT {{ ?s :loves ?o }} WHERE {{ ?s :likes ?o }}"));
    assert_eq!(q(&s, "SELECT ?s WHERE { GRAPH :g1 { ?s :loves ?o } }").len(), 2);
    assert_eq!(q(&s, "SELECT ?s WHERE { GRAPH :g1 { ?s :likes ?o } }").len(), 0);
    run_update(&s, &format!("{P}COPY :g1 TO :g3 ; MOVE :g2 TO :g4 ; ADD :g3 TO DEFAULT"));
    assert_eq!(
        q(&s, "SELECT DISTINCT ?g WHERE { GRAPH ?g { ?s ?p ?o } }"),
        ["<http://example.org/g1>", "<http://example.org/g3>", "<http://example.org/g4>"]
    );
    assert_eq!(q(&s, "SELECT ?s WHERE { ?s :loves ?o }").len(), 2);
    run_update(&s, &format!("{P}DELETE DATA {{ :dave foaf:name \"Dave\" }} ; DELETE WHERE {{ :dave ?p ?o }}"));
    assert_eq!(q(&s, "SELECT ?p WHERE { :dave ?p ?o }").len(), 0);
    run_update(&s, &format!("{P}INSERT {{ GRAPH :g5 {{ ?s :label ?l . _:b :about ?s }} }} WHERE {{ ?s foaf:name ?n BIND(CONCAT(\"Name: \", STR(?n)) AS ?l) }}"));
    assert_eq!(q(&s, "SELECT ?l WHERE { GRAPH :g5 { ?s :label ?l } }").len(), 3);
    assert_eq!(q(&s, "SELECT DISTINCT ?b WHERE { GRAPH :g5 { ?b :about ?s } }").len(), 3);
    run_update(&s, &format!("{P}DROP GRAPH :g5 ; CLEAR DEFAULT ; CREATE GRAPH :g6"));
    assert_eq!(q(&s, "SELECT * WHERE { ?s ?p ?o }").len(), 0);
    assert_eq!(q(&s, "SELECT ?g WHERE { GRAPH ?g {} }").len(), 4);
    // Erreurs : graphe absent ou déjà présent.
    for failing in ["DROP GRAPH :nope", "CREATE GRAPH :g6", "CLEAR GRAPH :nope", "COPY :nope TO :g1", "LOAD <http://example.org/doc>"] {
        let update = parse_update(&format!("{P}{failing}"), None).unwrap();
        let mut tx = s.transaction();
        assert!(evaluate_update(&update, &mut tx, &UpdateOptions::default()).is_err(), "{failing}");
    }
    run_update(&s, &format!("{P}DROP SILENT GRAPH :nope ; CREATE SILENT GRAPH :g6 ; LOAD SILENT <http://example.org/doc> ; DROP ALL"));
    assert_eq!(q(&s, "SELECT ?g WHERE { GRAPH ?g {} }").len(), 0);
}

#[test]
fn triple_terms_and_values() {
    let s = store("PREFIX : <http://example.org/> INSERT DATA { :s :p :o . << :s :p :o >> :certainty 0.9 . :r rdf:reifies <<( :a :b :c )>> ; :source :web . }".replace("rdf:", "<http://www.w3.org/1999/02/22-rdf-syntax-ns#").replace("reifies ", "reifies> ").as_str());
    assert_eq!(q(&s, "SELECT ?c WHERE { << :s :p :o >> :certainty ?c }"), ["\"0.9\"^^<http://www.w3.org/2001/XMLSchema#decimal>"]);
    assert_eq!(
        q(&s, "SELECT ?x ?src WHERE { ?r <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( ?x :b :c )>> ; :source ?src }"),
        ["<http://example.org/a> <http://example.org/web>"]
    );
    assert_eq!(
        q(&s, "SELECT ?x ?y WHERE { VALUES (?x ?y) { (1 2) (UNDEF 3) } FILTER(?y > 2) }"),
        ["- \"3\"^^<http://www.w3.org/2001/XMLSchema#integer>"]
    );
    assert_eq!(q(&s, "SELECT ?t WHERE { ?r ?p ?t FILTER(isTRIPLE(?t)) }").len(), 2);
}

/// Cas révélés par les suites W3C, conservés ici pour qu'ils restent couverts sans
/// elles.
#[test]
fn regressions_found_by_the_w3c_suites() {
    let storage = store(PEOPLE);

    // Le filtre d'un groupe imbriqué dans OPTIONAL reste dans ce groupe, où les
    // variables du motif extérieur ne sont pas liées : il n'est pas la condition de
    // la jointure gauche.
    let nested = format!(
        "{P} SELECT ?n ?a WHERE {{ ?p foaf:name ?n OPTIONAL {{ {{ ?p foaf:age ?a FILTER(BOUND(?n)) }} }} }}"
    );
    assert_eq!(q(&storage, &nested), ["\"Alice\" -", "\"Bob\" -", "\"Carol\"@en -", "\"Dave\" -"]);
    let direct =
        format!("{P} SELECT ?n ?a WHERE {{ ?p foaf:name ?n OPTIONAL {{ ?p foaf:age ?a FILTER(BOUND(?n)) }} }}");
    assert_eq!(
        q(&storage, &direct),
        [
            "\"Alice\" \"30\"^^<http://www.w3.org/2001/XMLSchema#integer>",
            "\"Bob\" \"25\"^^<http://www.w3.org/2001/XMLSchema#integer>",
            "\"Carol\"@en \"35\"^^<http://www.w3.org/2001/XMLSchema#integer>",
            "\"Dave\" -"
        ]
    );

    // Conversions : la valeur, pas la forme lexicale.
    let casts = format!(
        "{P} SELECT (xsd:boolean(\"1\"^^xsd:boolean) AS ?b) (xsd:boolean(\"0\") AS ?b0) (xsd:string(\"0.0\"^^xsd:decimal) AS ?d) \
         (xsd:string(1e0) AS ?e) (xsd:string(1.5e10) AS ?big) (xsd:string(\"01\"^^xsd:integer) AS ?i) \
         (xsd:string(true) AS ?t) (STR(\"0.0\"^^xsd:decimal) AS ?lexical) (xsd:string(:alice) AS ?iri) WHERE {{}}"
    );
    assert_eq!(
        q(&storage, &casts),
        ["\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> \"false\"^^<http://www.w3.org/2001/XMLSchema#boolean> \
          \"0\" \"1\" \"1.5E10\" \"1\" \"true\" \"0.0\" \"http://example.org/alice\""]
    );

    // Chemin de longueur nulle : un terme écrit dans la requête est toujours relié à
    // lui-même ; une variable, même déjà liée, seulement si elle désigne un nœud du
    // graphe.
    assert_eq!(q(&storage, &format!("{P} SELECT ?v WHERE {{ VALUES ?v {{ :absent }} ?v foaf:knows? ?v }}")), [] as [&str; 0]);
    assert_eq!(q(&storage, &format!("{P} SELECT ?v WHERE {{ VALUES ?v {{ :absent }} ?v foaf:knows* ?w }}")), [] as [&str; 0]);
    assert_eq!(q(&storage, &format!("{P} SELECT ?v WHERE {{ VALUES ?v {{ :dave 30 }} ?v foaf:knows* ?v }}")), [
        "\"30\"^^<http://www.w3.org/2001/XMLSchema#integer>",
        "<http://example.org/dave>"
    ]);
    assert_eq!(q(&storage, &format!("{P} SELECT ?w WHERE {{ :absent foaf:knows? ?w }}")), ["<http://example.org/absent>"]);
    assert_eq!(q(&storage, &format!("{P} SELECT ?w WHERE {{ :absent foaf:knows* ?w }}")), ["<http://example.org/absent>"]);
    assert_eq!(q(&storage, &format!("{P} SELECT ?w WHERE {{ ?w ^foaf:knows* :absent }}")), ["<http://example.org/absent>"]);
    assert_eq!(query(&storage, &format!("{P} ASK {{ :absent foaf:knows* :absent }}")), QueryResults::Boolean(true));
    assert_eq!(query(&storage, &format!("{P} ASK {{ :absent foaf:knows+ :absent }}")), QueryResults::Boolean(false));
    // Dans un graphe nommé, c'est l'appartenance à ce graphe qui compte.
    assert_eq!(
        q(&storage, &format!("{P} SELECT ?g WHERE {{ VALUES ?v {{ :pizza }} GRAPH ?g {{ ?v :likes* ?v }} }}")),
        ["<http://example.org/g1>", "<http://example.org/g2>"]
    );
    assert_eq!(
        q(&storage, &format!("{P} SELECT ?g WHERE {{ VALUES ?v {{ :pasta }} GRAPH ?g {{ ?v :likes? ?v }} }}")),
        ["<http://example.org/g1>"]
    );

    // SERVICE désigné par une variable : sans gestionnaire, l'appel échoue, sauf SILENT.
    let silent = format!("{P} SELECT ?s WHERE {{ VALUES ?s {{ :service }} SERVICE SILENT ?s {{ ?a ?b ?c }} }}");
    assert_eq!(q(&storage, &silent), ["<http://example.org/service>"]);
}

/// Le tri compare les nombres par une approximation calculée une fois par ligne ;
/// l'ordre doit rester celui de la comparaison exacte, types mêlés compris.
#[test]
fn ordering_of_mixed_numbers() {
    let storage = store(
        r#"PREFIX : <http://example.org/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        INSERT DATA {
          :a :v 3 . :b :v 2.5 . :c :v 2.5e0 . :d :v "10"^^xsd:byte . :e :v -1 . :f :v "x" . :g :v :iri .
          :h :v 9007199254740993 . :i :v 9007199254740992 . :j :v "NaN"^^xsd:double . :k :v "INF"^^xsd:double .
          :l :v 3.0 . :m :v true . :n :v "2024-01-01"^^xsd:date . :o :other 1
        }"#,
    );
    let ascending = ordered(&storage, &format!("{P} SELECT ?s WHERE {{ ?s :v|:other ?x OPTIONAL {{ ?s :v ?v }} }} ORDER BY ?v ?s"));
    let names: Vec<&str> = ascending.iter().map(|row| row.rsplit('/').next().unwrap().trim_end_matches('>')).collect();
    // Non lié, IRI, puis littéraux : les nombres dans l'ordre de leurs valeurs, deux
    // entiers voisins au-delà de la précision des flottants compris.
    let numbers: Vec<&str> = names.iter().copied().filter(|n| "abcdehikl".contains(n)).collect();
    assert_eq!(numbers, ["e", "b", "c", "a", "l", "d", "i", "h", "k"], "{names:?}");
    assert_eq!(&names[..2], ["o", "g"], "{names:?}");
    let descending = ordered(&storage, &format!("{P} SELECT ?s WHERE {{ ?s :v ?v FILTER(isNumeric(?v) && ?v = ?v) }} ORDER BY DESC(?v) DESC(?s)"));
    let names: Vec<&str> = descending.iter().map(|row| row.rsplit('/').next().unwrap().trim_end_matches('>')).collect();
    assert_eq!(names, ["k", "h", "i", "d", "l", "a", "c", "b", "e"]);
    // Tranche initiale : même ordre que le tri complet.
    let top = ordered(&storage, &format!("{P} SELECT ?s WHERE {{ ?s :v ?v FILTER(isNumeric(?v) && ?v = ?v) }} ORDER BY DESC(?v) DESC(?s) LIMIT 4 OFFSET 1"));
    assert_eq!(top, descending[1..5]);
}
