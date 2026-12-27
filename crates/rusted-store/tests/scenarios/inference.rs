//! Scénarios d'inférence, communs aux deux modes de stockage.
//!
//! Les premiers reprennent, à la lettre, les exemples de *SPARQL 1.1 Entailment
//! Regimes* (sections 1.2, 3.1 à 3.5, 9 et 10).

use rusted_store::{
    Entailment, Error, EvalError, GraphName, LoadOptions, NamedNode, OnInconsistent, QueryOptions, QueryResults,
    RdfFormat, Store, StoreOptions, UpdateOptions,
};
use std::sync::atomic::{AtomicBool, Ordering};

const PREFIXES: &str = "PREFIX ex: <http://example.org/>
PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
";

const TURTLE_PREFIXES: &str = "@prefix ex: <http://example.org/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
";

fn store_with(data: &str) -> super::Fresh {
    store_with_options(data, StoreOptions::default())
}

fn store_with_options(data: &str, options: StoreOptions) -> super::Fresh {
    let store = crate::fresh_with(options);
    load(&store, data, None);
    store
}

fn load(store: &Store, data: &str, graph: Option<&str>) {
    let options = LoadOptions { graph: graph.map(|name| GraphName::NamedNode(NamedNode::new(name).unwrap())), ..LoadOptions::default() };
    store.load_str(&format!("{TURTLE_PREFIXES}{data}"), RdfFormat::Turtle, &options).unwrap();
}

fn under(regime: Entailment) -> QueryOptions {
    QueryOptions { entailment: Some(regime), ..QueryOptions::default() }
}

/// Écriture courte d'un terme : préfixes `ex:`, `rdf:`, `rdfs:`, `xsd:` ; `_:` pour
/// tout nœud anonyme.
fn short(term: &rusted_store::Term) -> String {
    let text = term.to_string();
    if text.starts_with("_:") {
        return "_:".to_owned();
    }
    let mut text = text;
    for (namespace, prefix) in [
        ("http://example.org/", "ex:"),
        ("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "rdf:"),
        ("http://www.w3.org/2000/01/rdf-schema#", "rdfs:"),
        ("http://www.w3.org/2001/XMLSchema#", "xsd:"),
    ] {
        text = text.replace(&format!("<{namespace}"), &format!("<{prefix}"));
    }
    // `<ex:a>` → `ex:a`, y compris dans un terme-triplet ou un type de littéral.
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('>') {
            Some(end) if !after[..end].contains(' ') && !after.starts_with("<(") => {
                out.push_str(&after[..end]);
                rest = &after[end + 1..];
            }
            _ => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Lignes d'un `SELECT`, triées ; chaque ligne joint ses termes par une espace (`-`
/// pour une variable non liée).
fn rows_with(store: &Store, options: &QueryOptions, query: &str) -> Vec<String> {
    match store.query_with(&format!("{PREFIXES}{query}"), options) {
        Ok(QueryResults::Solutions { rows, .. }) => {
            let mut lines: Vec<String> = rows
                .iter()
                .map(|row| row.iter().map(|term| term.as_ref().map_or("-".to_owned(), short)).collect::<Vec<_>>().join(" "))
                .collect();
            lines.sort();
            lines
        }
        other => panic!("solutions attendues pour « {query} », obtenu {other:?}"),
    }
}

fn rows(store: &Store, regime: Entailment, query: &str) -> Vec<String> {
    rows_with(store, &under(regime), query)
}

fn ask(store: &Store, regime: Entailment, query: &str) -> bool {
    match store.query_with(&format!("{PREFIXES}{query}"), &under(regime)) {
        Ok(QueryResults::Boolean(value)) => value,
        other => panic!("booléen attendu pour « {query} », obtenu {other:?}"),
    }
}

fn count(store: &Store, regime: Entailment, pattern: &str) -> usize {
    rows(store, regime, &format!("SELECT * WHERE {{ {pattern} }}")).len()
}

const BOOKS: &str = "ex:book1 rdf:type ex:Publication . ex:book2 rdf:type ex:Article .
ex:Article rdfs:subClassOf ex:Publication . ex:publishes rdfs:range ex:Publication .
ex:MITPress ex:publishes ex:book3 .";

/// § 1.2 : l'exemple d'introduction.
#[test]
fn entailment_regimes_introductory_example() {
    let store = store_with(BOOKS);
    let query = "SELECT ?pub WHERE { ?pub rdf:type ex:Publication }";
    assert_eq!(rows(&store, Entailment::Simple, query), ["ex:book1"]);
    assert_eq!(rows(&store, Entailment::Rdf, query), ["ex:book1"]);
    for regime in [Entailment::Rdfs, Entailment::RhoDf, Entailment::D] {
        assert_eq!(rows(&store, regime, query), ["ex:book1", "ex:book2", "ex:book3"], "{regime}");
    }
    // Sans option, pas d'inférence.
    assert_eq!(rows_with(&store, &QueryOptions::default(), query), ["ex:book1"]);
}

/// § 3.1 : les nœuds anonymes du graphe sont des constantes ; ceux que le calcul
/// introduit ne sont jamais rendus.
#[test]
fn blank_nodes_are_skolem_constants() {
    let store = store_with("ex:a ex:b _:c . _:d ex:e ex:f . ex:b rdfs:subPropertyOf ex:b2 .");
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?x ?y WHERE { ex:a ex:b2 ?x . ?y ex:e ex:f }"), ["_: _:"]);
    assert_eq!(count(&store, Entailment::Simple, "ex:a ex:b2 ?x . ?y ex:e ex:f"), 0);
    // Les deux nœuds anonymes rendus sont distincts : ce sont ceux du graphe.
    assert!(!ask(&store, Entailment::Rdfs, "ASK { ex:a ex:b2 ?x . ?x ex:e ex:f }"));
    // Aucun littéral, aucun terme introduit par le calcul n'est rendu comme rdfs:Literal.
    let literals = store_with("ex:s ex:p \"<a/>\"^^rdf:XMLLiteral , \"texte\" .");
    assert_eq!(count(&literals, Entailment::Rdfs, "?x rdf:type rdfs:Literal"), 0);
    assert_eq!(count(&literals, Entailment::Rdfs, "?x rdf:type xsd:string"), 0);
    // … mais une ressource peut en être un.
    literals.update(&format!("{PREFIXES}INSERT DATA {{ ex:v rdf:type xsd:string }}")).unwrap();
    assert_eq!(rows(&literals, Entailment::Rdfs, "SELECT ?x WHERE { ?x rdf:type rdfs:Literal }"), ["ex:v"]);
}

/// § 3.2 : réponses tirées des triplets axiomatiques ; condition C2.
#[test]
fn answers_from_axiomatic_triples_are_finite() {
    let store = store_with("ex:a ex:b ex:c . ex:d rdf:type rdf:Bag . ex:d rdf:_1 ex:a .");
    let found = rows(&store, Entailment::Rdf, "SELECT ?x WHERE { ?x rdf:type rdf:Property }");
    assert_eq!(
        found,
        ["ex:b", "rdf:_1", "rdf:first", "rdf:object", "rdf:predicate", "rdf:reifies", "rdf:rest", "rdf:subject", "rdf:type", "rdf:value"]
    );
    // rdf:_2, rdf:_3… sont des propriétés aussi, mais n'apparaissent pas dans le graphe.
    assert!(!found.contains(&"rdf:_2".to_owned()));
    // Sous RDFS s'y ajoutent les propriétés du vocabulaire RDFS.
    let rdfs = rows(&store, Entailment::Rdfs, "SELECT ?x WHERE { ?x rdf:type rdf:Property }");
    assert!(found.iter().all(|x| rdfs.contains(x)));
    for expected in ["rdfs:domain", "rdfs:range", "rdfs:subClassOf", "rdfs:subPropertyOf", "rdfs:member", "rdfs:label", "rdfs:comment", "rdfs:seeAlso", "rdfs:isDefinedBy"] {
        assert!(rdfs.contains(&expected.to_owned()), "{expected}");
    }
    assert_eq!(rdfs.len(), found.len() + 9);
}

/// § 3.3 et § 3.4 : requêtes booléennes ; un motif sans variable échappe à C2.
#[test]
fn boolean_queries() {
    let empty = store_with("");
    for regime in [Entailment::Rdf, Entailment::Rdfs, Entailment::D] {
        assert!(ask(&empty, regime, "ASK { ?x rdf:type rdf:Property }"), "{regime}");
        assert!(ask(&empty, regime, "ASK { rdf:type rdf:type rdf:Property }"), "{regime}");
        // rdf:_n n'est pas dans le vocabulaire des réponses, mais le triplet est entraîné.
        assert!(ask(&empty, regime, "ASK { rdf:_1 rdf:type rdf:Property }"), "{regime}");
        assert!(ask(&empty, regime, "ASK { rdf:_4096 rdf:type rdf:Property }"), "{regime}");
        assert!(!ask(&empty, regime, "ASK { rdf:_0 rdf:type rdf:Property }"), "{regime}");
        assert!(!ask(&empty, regime, "ASK { ex:p rdf:type rdf:Property }"), "{regime}");
    }
    for regime in [Entailment::Simple, Entailment::RhoDf] {
        assert!(!ask(&empty, regime, "ASK { ?x rdf:type rdf:Property }"), "{regime}");
        assert!(!ask(&empty, regime, "ASK { rdf:_1 rdf:type rdf:Property }"), "{regime}");
    }
    assert_eq!(count(&empty, Entailment::Rdf, "?x rdf:type rdf:Property"), 8);
    // Toute IRI désigne une ressource, même inconnue du graphe ; une variable, elle,
    // ne prend que des termes du graphe ou du vocabulaire.
    assert!(ask(&empty, Entailment::Rdfs, "ASK { ex:jamaisVu rdf:type rdfs:Resource }"));
    assert!(ask(&empty, Entailment::Rdfs, "ASK { ex:jamaisVu ?p rdfs:Resource }"));
    assert_eq!(rows(&empty, Entailment::Rdfs, "SELECT ?p ?o WHERE { ex:jamaisVu ?p ?o }"), ["rdf:type rdfs:Resource"]);
    assert_eq!(count(&empty, Entailment::Rdfs, "?x rdf:type rdfs:Resource . FILTER(?x = ex:jamaisVu)"), 0);
    assert_eq!(count(&empty, Entailment::Rdfs, "VALUES ?x { ex:jamaisVu } ?x rdf:type rdfs:Resource"), 0);
    assert!(!ask(&empty, Entailment::Rdfs, "ASK { ex:jamaisVu rdf:type rdfs:Class }"));
    assert!(!ask(&empty, Entailment::Rdfs, "ASK { ex:un ex:jamaisVu ex:deux }"));
    assert!(!ask(&empty, Entailment::Rdfs, "ASK { rdf:type rdfs:seeAlso ex:jamaisVu }"));
    assert!(!ask(&empty, Entailment::Rdf, "ASK { ex:jamaisVu rdf:type rdfs:Resource }"));
    // Un rdf:_n jamais vu a tous les triplets d'une propriété d'appartenance.
    assert_eq!(
        rows(&empty, Entailment::Rdfs, "SELECT ?p ?o WHERE { rdf:_7 ?p ?o }"),
        [
            "rdf:type rdf:Property",
            "rdf:type rdfs:ContainerMembershipProperty",
            "rdf:type rdfs:Resource",
            "rdfs:domain rdfs:Resource",
            "rdfs:range rdfs:Resource",
            "rdfs:subPropertyOf rdfs:member",
        ]
    );
    assert!(ask(&empty, Entailment::Rdfs, "ASK { rdf:_7 rdfs:subPropertyOf rdf:_7 }"));
    assert!(!ask(&empty, Entailment::Rdfs, "ASK { rdf:_7 rdfs:subPropertyOf rdf:_8 }"));
    assert_eq!(count(&empty, Entailment::Rdfs, "?x rdfs:subPropertyOf rdfs:member"), 1, "seul rdfs:member lui-même");
}

/// § 3.5 : les agrégats opèrent sur les solutions de l'appariement sous inférence.
#[test]
fn aggregates_count_entailed_solutions() {
    let store = store_with(
        "_:a1 ex:writes ex:book1 . ex:author2 ex:writes ex:book1 . _:a1 ex:writesBook ex:book2 .
         ex:author3 ex:writesBook ex:book2 . _:a4 ex:writesBook ex:book2 . ex:writesBook rdfs:subPropertyOf ex:writes .",
    );
    let query = "SELECT ?publication (COUNT(?author) AS ?numAuthors) WHERE { ?author ex:writes ?publication } GROUP BY ?publication";
    assert_eq!(rows(&store, Entailment::Simple, query), ["ex:book1 \"2\"^^xsd:integer"]);
    assert_eq!(rows(&store, Entailment::Rdf, query), ["ex:book1 \"2\"^^xsd:integer"]);
    assert_eq!(rows(&store, Entailment::Rdfs, query), ["ex:book1 \"2\"^^xsd:integer", "ex:book2 \"3\"^^xsd:integer"]);
    assert_eq!(count(&store, Entailment::Rdfs, "?author ex:writes ?publication"), 5);
}

/// § 9 : l'inférence porte sur le graphe actif, non sur la fusion de tous les graphes.
#[test]
fn each_graph_is_closed_separately() {
    let store = store_with("");
    load(&store, "ex:p rdfs:domain ex:A .", Some("http://example.org/a.rdf"));
    load(&store, "ex:x ex:p ex:y .", Some("http://example.org/b.rdf"));
    assert_eq!(count(&store, Entailment::Rdfs, "GRAPH ?g { ?inst rdf:type ex:A }"), 0);
    assert_eq!(count(&store, Entailment::Rdfs, "?inst rdf:type ex:A"), 0);
    // Plusieurs clauses FROM composent un graphe par défaut : leur fusion est complétée.
    let merged = "SELECT ?inst FROM <http://example.org/a.rdf> FROM <http://example.org/b.rdf> WHERE { ?inst rdf:type ex:A }";
    assert_eq!(rows(&store, Entailment::Rdfs, merged), ["ex:x"]);
    assert_eq!(rows(&store, Entailment::Simple, merged), Vec::<String>::new());
    // Chaque graphe du jeu de données, même sans rapport, entraîne les triplets axiomatiques.
    assert_eq!(
        rows(&store, Entailment::Rdfs, "SELECT ?g WHERE { GRAPH ?g { rdf:type rdf:type rdf:Property } }"),
        ["ex:a.rdf", "ex:b.rdf"]
    );
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?g WHERE { GRAPH ?g { ex:p rdf:type rdf:Property } }"), ["ex:a.rdf", "ex:b.rdf"]);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?g WHERE { GRAPH ?g { ex:x rdf:type rdfs:Resource . ?s ex:p ?o } }"), ["ex:b.rdf"]);
    // Un graphe absent du jeu de données n'entraîne rien.
    assert!(!ask(&store, Entailment::Rdfs, "ASK { GRAPH ex:absent { rdf:type rdf:type rdf:Property } }"));
    // Un graphe vide, lui, existe.
    store.update(&format!("{PREFIXES}CREATE GRAPH ex:vide")).unwrap();
    assert!(ask(&store, Entailment::Rdfs, "ASK { GRAPH ex:vide { rdf:type rdf:type rdf:Property } }"));
    // FROM NAMED : chaque graphe nommé reste complété séparément.
    let named = "SELECT ?g ?inst FROM NAMED <http://example.org/a.rdf> FROM NAMED <http://example.org/b.rdf> WHERE { GRAPH ?g { ?inst rdf:type ex:A } }";
    assert_eq!(rows(&store, Entailment::Rdfs, named), Vec::<String>::new());
    // Un triplet présent dans deux graphes fusionnés, ou à la fois explicite et
    // déductible, n'est rendu qu'une fois.
    load(&store, "ex:x ex:p ex:y . ex:x rdf:type ex:A .", Some("http://example.org/a.rdf"));
    assert_eq!(rows(&store, Entailment::Rdfs, merged), ["ex:x"]);
    let all = "SELECT ?s ?p ?o FROM <http://example.org/a.rdf> FROM <http://example.org/b.rdf> WHERE { ?s ?p ?o }";
    let found = rows(&store, Entailment::Rdfs, all);
    let mut distinct = found.clone();
    distinct.dedup();
    assert_eq!(found, distinct);
    // Une IRI que le magasin connaît — elle sert dans un autre graphe — mais absente du
    // graphe actif y est une ressource comme toute IRI, sans plus : rien de ce que
    // l'autre graphe en dit ne vaut ici, et aucune variable ne la prend pour valeur.
    load(&store, "ex:ailleurs ex:p ex:y ; rdf:type ex:Chose . rdf:_5 rdfs:label \"cinq\" .", Some("http://example.org/b.rdf"));
    let in_a = |pattern: &str| format!("GRAPH <http://example.org/a.rdf> {{ {pattern} }}");
    let in_b = |pattern: &str| format!("GRAPH <http://example.org/b.rdf> {{ {pattern} }}");
    assert!(ask(&store, Entailment::Rdfs, &format!("ASK {{ {} }}", in_a("ex:ailleurs rdf:type rdfs:Resource"))));
    assert_eq!(rows(&store, Entailment::Rdfs, &format!("SELECT ?p ?o WHERE {{ {} }}", in_a("ex:ailleurs ?p ?o"))), ["rdf:type rdfs:Resource"]);
    assert_eq!(count(&store, Entailment::Rdfs, &in_a("?x rdf:type rdfs:Resource . FILTER(?x = ex:ailleurs)")), 0);
    assert_eq!(count(&store, Entailment::Rdfs, &in_b("?x rdf:type rdfs:Resource . FILTER(?x = ex:ailleurs)")), 1);
    assert!(!ask(&store, Entailment::Rdfs, &format!("ASK {{ {} }}", in_a("ex:ailleurs rdf:type ex:Chose"))));
    // De même pour un rdf:_n : présent dans b, il y est rendu ; absent de a, il n'y est
    // que la propriété d'appartenance que tout rdf:_n est.
    let membership = "?x rdf:type rdfs:ContainerMembershipProperty";
    assert_eq!(rows(&store, Entailment::Rdfs, &format!("SELECT ?x WHERE {{ {} }}", in_b(membership))), ["rdf:_5"]);
    assert_eq!(count(&store, Entailment::Rdfs, &in_a(membership)), 0);
    assert!(ask(&store, Entailment::Rdfs, &format!("ASK {{ {} }}", in_a("rdf:_5 rdfs:subPropertyOf rdfs:member"))));
    assert!(!ask(&store, Entailment::Rdfs, &format!("ASK {{ {} }}", in_a("rdf:_5 rdfs:label ?l"))));
    assert!(ask(&store, Entailment::Rdf, &format!("ASK {{ {} }}", in_a("rdf:_5 rdf:type rdf:Property"))));
    assert!(!ask(&store, Entailment::Rdf, &format!("ASK {{ {} }}", in_a("ex:ailleurs rdf:type rdf:Property"))));
    // Une IRI dont le dernier triplet a été supprimé reste au dictionnaire, non au graphe.
    store.update(&format!("{PREFIXES}DELETE WHERE {{ GRAPH <http://example.org/b.rdf> {{ ex:ailleurs ?p ?o }} }}")).unwrap();
    assert_eq!(count(&store, Entailment::Rdfs, &in_b("?x rdf:type rdfs:Resource . FILTER(?x = ex:ailleurs)")), 0);
    assert_eq!(rows(&store, Entailment::Rdfs, &format!("SELECT ?p ?o WHERE {{ {} }}", in_b("ex:ailleurs ?p ?o"))), ["rdf:type rdfs:Resource"]);
}

/// § 10 : les chemins qui se ramènent à des motifs de triplets voient les triplets
/// déduits ; les autres parcourent le graphe tel qu'il est écrit.
#[test]
fn property_paths() {
    let store = store_with(
        "ex:a rdf:type ex:C . ex:C rdfs:subClassOf ex:D . ex:a ex:p1 ex:b . ex:b ex:p2 ex:c . ex:p2 rdfs:subPropertyOf ex:p3 .",
    );
    let query = "SELECT ?type ?c WHERE { ex:a rdf:type ?x . ?x rdfs:subClassOf* ?type . ex:a ex:p1/ex:p3 ?c }";
    // Le résultat donné par la spécification : le motif de triplet rend les types C et D
    // (et rdfs:Resource) ; le chemin, évalué sur le graphe écrit, part de C (C, D) et de
    // D (D) — rdfs:Resource n'est pas un nœud du graphe écrit. D apparaît donc deux fois.
    let found = rows(&store, Entailment::Rdfs, query);
    assert_eq!(found, ["ex:C ex:c", "ex:D ex:c", "ex:D ex:c"]);
    assert_eq!(rows(&store, Entailment::Simple, query), Vec::<String>::new());
    // § 10.1 : un chemin de longueur arbitraire ne voit pas le triplet déduit ex:b ex:p3 ex:c.
    assert_eq!(count(&store, Entailment::Rdfs, "?s (ex:p3+) ?o"), 0);
    assert_eq!(count(&store, Entailment::Rdfs, "?s (ex:p3*) ?o . FILTER(?s != ?o)"), 0);
    assert_eq!(count(&store, Entailment::Rdfs, "ex:b (ex:p3?) ?o"), 1, "le seul chemin de longueur nulle");
    assert_eq!(count(&store, Entailment::Rdfs, "?s (ex:p3|ex:p9) ?o"), 0);
    assert_eq!(count(&store, Entailment::Rdfs, "ex:b !(ex:p2) ?o"), 0);
    // Propriété seule, inverse, séquence : motifs de triplets.
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?s ?o WHERE { ?s ex:p3 ?o }"), ["ex:b ex:c"]);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?s ?o WHERE { ?o ^ex:p3 ?s }"), ["ex:b ex:c"]);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?s ?o WHERE { ?s ex:p1/ex:p3 ?o }"), ["ex:a ex:c"]);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?s ?o WHERE { ?o ^ex:p3/^ex:p1 ?s }"), ["ex:a ex:c"]);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?s ?o WHERE { ?o ^(ex:p1/ex:p3) ?s }"), ["ex:a ex:c"]);
    // Une séquence dont un pas est un chemin de longueur arbitraire : ce pas reste explicite.
    assert_eq!(count(&store, Entailment::Rdfs, "ex:a ex:p1/(ex:p3+) ?o"), 0);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?o WHERE { ex:a ex:p1/(ex:p2+) ?o }"), ["ex:c"]);
    // L'idiome usuel : les types déduits, sans chemin.
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?t WHERE { ex:a rdf:type ?t }"), ["ex:C", "ex:D", "rdfs:Resource"]);
}

/// L'inférence se règle par magasin et par requête ; elle ne modifie pas les données.
#[test]
fn the_regime_is_chosen_per_store_and_per_query() {
    let options = StoreOptions { entailment: Entailment::Rdfs, ..StoreOptions::default() };
    let store = store_with_options(BOOKS, options);
    let query = "SELECT ?pub WHERE { ?pub rdf:type ex:Publication }";
    // Régime du magasin.
    assert_eq!(rows_with(&store, &QueryOptions::default(), query).len(), 3);
    // Régime de la requête.
    assert_eq!(rows(&store, Entailment::Simple, query).len(), 1);
    assert_eq!(rows(&store, Entailment::RhoDf, query).len(), 3);
    // Les données sont intactes : cinq triplets explicites, sous tous les régimes.
    assert_eq!(store.len(), 5);
    let mut out = Vec::new();
    store.dump(&mut out, RdfFormat::NTriples, None).unwrap();
    assert_eq!(String::from_utf8(out).unwrap().lines().count(), 5);
    // L'export sous inférence contient les triplets déduits, bien formés.
    let mut entailed = Vec::new();
    store.dump_entailed(&mut entailed, RdfFormat::NTriples, Some(&GraphName::DefaultGraph), Entailment::Rdfs).unwrap();
    let entailed = String::from_utf8(entailed).unwrap();
    assert!(entailed.contains("<http://example.org/book3> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.org/Publication> ."));
    assert_eq!(entailed.lines().count(), count(&store, Entailment::Rdfs, "?s ?p ?o"));
    assert!(entailed.lines().count() > 100);
    // Rechargé dans un magasin sans inférence, l'export répond comme le magasin sous inférence.
    let reloaded = crate::fresh_with(StoreOptions::default());
    reloaded.load_str(&entailed, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
    assert_eq!(rows(&reloaded, Entailment::Simple, query).len(), 3);
    // Fermer une fermeture n'ajoute rien.
    assert_eq!(count(&reloaded, Entailment::Rdfs, "?s ?p ?o"), reloaded.len());
    let (used, limit) = store.entailment_memory();
    assert!(used > 0 && used < limit);
}

/// Les mises à jour ne touchent que les triplets explicites ; leurs clauses WHERE
/// voient les triplets déduits ; les réponses suivent chaque modification.
#[test]
fn updates_and_entailment() {
    let store = store_with_options(BOOKS, StoreOptions { entailment: Entailment::Rdfs, ..StoreOptions::default() });
    let publications = "SELECT ?pub WHERE { ?pub rdf:type ex:Publication }";
    let default = QueryOptions::default();
    assert_eq!(rows_with(&store, &default, publications).len(), 3);
    // Ajout de données : la réponse suit.
    store.update(&format!("{PREFIXES}INSERT DATA {{ ex:book4 rdf:type ex:Article }}")).unwrap();
    assert_eq!(rows_with(&store, &default, publications).len(), 4);
    // Ajout de schéma.
    store.update(&format!("{PREFIXES}INSERT DATA {{ ex:Publication rdfs:subClassOf ex:Document }}")).unwrap();
    assert_eq!(rows_with(&store, &default, "SELECT ?d WHERE { ?d rdf:type ex:Document }").len(), 4);
    // Retrait de schéma : les déductions qui en dépendaient disparaissent.
    store.update(&format!("{PREFIXES}DELETE DATA {{ ex:Article rdfs:subClassOf ex:Publication }}")).unwrap();
    assert_eq!(rows_with(&store, &default, publications), ["ex:book1", "ex:book3"]);
    // Supprimer un triplet seulement déduit est sans effet.
    store.update(&format!("{PREFIXES}DELETE DATA {{ ex:book3 rdf:type ex:Publication }}")).unwrap();
    assert_eq!(rows_with(&store, &default, publications), ["ex:book1", "ex:book3"]);
    // La clause WHERE voit les triplets déduits : INSERT écrit des conséquences.
    let before = store.len();
    store.update(&format!("{PREFIXES}INSERT {{ ?pub ex:catalogued true }} WHERE {{ ?pub rdf:type ex:Publication }}")).unwrap();
    assert_eq!(store.len(), before + 2);
    assert_eq!(rows(&store, Entailment::Simple, "SELECT ?pub WHERE { ?pub ex:catalogued true }"), ["ex:book1", "ex:book3"]);
    // Sous le régime simple, la même clause ne voit que le triplet écrit.
    let simple = UpdateOptions { entailment: Some(Entailment::Simple), ..UpdateOptions::default() };
    store.update_with(&format!("{PREFIXES}INSERT {{ ?pub ex:seen true }} WHERE {{ ?pub rdf:type ex:Publication }}"), &simple).unwrap();
    assert_eq!(rows(&store, Entailment::Simple, "SELECT ?pub WHERE { ?pub ex:seen true }"), ["ex:book1"]);
    // Matérialiser : INSERT … WHERE écrit explicitement un triplet déduit, qui reste
    // ensuite visible même sans inférence.
    store.update(&format!("{PREFIXES}INSERT {{ ?pub rdf:type ex:Publication }} WHERE {{ ?pub rdf:type ex:Publication }}")).unwrap();
    assert_eq!(rows(&store, Entailment::Simple, publications), ["ex:book1", "ex:book3"]);
    // Supprimer ce triplet explicite le laisse déductible.
    store.update(&format!("{PREFIXES}DELETE DATA {{ ex:book3 rdf:type ex:Publication }}")).unwrap();
    assert_eq!(rows(&store, Entailment::Simple, publications), ["ex:book1"]);
    assert_eq!(rows_with(&store, &default, publications), ["ex:book1", "ex:book3"]);
    // Dans une même requête de mise à jour, chaque opération voit l'effet des précédentes.
    store
        .update(&format!(
            "{PREFIXES}INSERT DATA {{ ex:Report rdfs:subClassOf ex:Publication . ex:r1 rdf:type ex:Report }} ;
             INSERT {{ ?pub ex:late true }} WHERE {{ ?pub rdf:type ex:Publication }}"
        ))
        .unwrap();
    assert_eq!(rows(&store, Entailment::Simple, "SELECT ?pub WHERE { ?pub ex:late true }"), ["ex:book1", "ex:book3", "ex:r1"]);
    // DELETE WHERE : le motif sert de clause WHERE et de gabarit ; seuls les triplets
    // explicites sont retirés.
    store.update(&format!("{PREFIXES}DELETE WHERE {{ ?pub rdf:type ex:Publication }}")).unwrap();
    assert_eq!(rows(&store, Entailment::Simple, publications), Vec::<String>::new());
    assert_eq!(rows_with(&store, &default, publications), ["ex:book3", "ex:r1"]);
    // Vider le magasin vide aussi les déductions.
    store.clear().unwrap();
    assert_eq!(rows_with(&store, &default, publications), Vec::<String>::new());
    assert!(ask(&store, Entailment::Rdfs, "ASK { rdf:type rdf:type rdf:Property }"));
}

/// CONSTRUCT emploie les solutions sous inférence ; DESCRIBE décrit par triplets explicites.
#[test]
fn construct_and_describe() {
    let store = store_with(BOOKS);
    let graph = |regime: Entailment, query: &str| -> Vec<String> {
        match store.query_with(&format!("{PREFIXES}{query}"), &under(regime)).unwrap() {
            QueryResults::Graph(triples) => {
                let mut lines: Vec<String> = triples.iter().map(|t| format!("{} {} {}", short(&t.subject.clone().into()), short(&t.predicate.clone().into()), short(&t.object))).collect();
                lines.sort();
                lines
            }
            other => panic!("graphe attendu, obtenu {other:?}"),
        }
    };
    assert_eq!(
        graph(Entailment::Rdfs, "CONSTRUCT { ?pub ex:is ex:Listed } WHERE { ?pub rdf:type ex:Publication }"),
        ["ex:book1 ex:is ex:Listed", "ex:book2 ex:is ex:Listed", "ex:book3 ex:is ex:Listed"]
    );
    // La clause WHERE de DESCRIBE trouve book3 par inférence ; sa description est faite
    // des triplets écrits : il n'en a aucun comme sujet.
    assert_eq!(graph(Entailment::Rdfs, "DESCRIBE ?pub WHERE { ?pub rdf:type ex:Publication }"), ["ex:book1 rdf:type ex:Publication", "ex:book2 rdf:type ex:Article"]);
    assert_eq!(graph(Entailment::Rdfs, "DESCRIBE ex:MITPress"), ["ex:MITPress ex:publishes ex:book3"]);
}

/// Un graphe incohérent n'est jamais interrogé silencieusement.
#[test]
fn inconsistent_graphs_are_refused() {
    let store = store_with("ex:p rdfs:range rdf:langString . ex:a ex:p \"texte\" . ex:a rdf:type ex:C .");
    let query = format!("{PREFIXES}SELECT ?x WHERE {{ ?x rdf:type ex:C }}");
    let refused = store.query_with(&query, &under(Entailment::Rdfs));
    let Err(Error::Evaluation(EvalError::Inconsistent(message))) = refused else { panic!("{refused:?}") };
    assert!(message.contains("\"texte\"") && message.contains("langString") && message.contains("graphe par défaut"), "{message}");
    // Sans inférence, ou sous un régime sans types de données : pas de contradiction.
    assert_eq!(rows(&store, Entailment::Simple, "SELECT ?x WHERE { ?x rdf:type ex:C }"), ["ex:a"]);
    assert_eq!(rows(&store, Entailment::RhoDf, "SELECT ?x WHERE { ?x rdf:type ex:C }"), ["ex:a"]);
    assert_eq!(rows(&store, Entailment::Rdf, "SELECT ?x WHERE { ?x rdf:type ex:C }"), ["ex:a"]);
    // Sur demande, la requête est évaluée quand même.
    let ignoring = QueryOptions { entailment_inconsistent: Some(OnInconsistent::Ignore), ..under(Entailment::Rdfs) };
    assert_eq!(rows_with(&store, &ignoring, "SELECT ?x WHERE { ?x rdf:type ex:C }"), ["ex:a"]);
    // La vérification se fait aussi sans requête.
    let default_graph = GraphName::DefaultGraph;
    assert!(store.check_consistency(&default_graph, Entailment::Rdfs).unwrap().is_some());
    assert_eq!(store.check_consistency(&default_graph, Entailment::Rdf).unwrap(), None);
    assert_eq!(store.check_consistency(&default_graph, Entailment::RhoDf).unwrap(), None);
    // Une mise à jour dont la clause WHERE lit le graphe incohérent est refusée, sans effet.
    let before = store.len();
    let update = format!("{PREFIXES}INSERT {{ ?x ex:seen true }} WHERE {{ ?x rdf:type ex:C }}");
    let outcome = store.update_with(&update, &UpdateOptions { entailment: Some(Entailment::Rdfs), ..UpdateOptions::default() });
    assert!(matches!(outcome, Err(Error::Evaluation(EvalError::Inconsistent(_)))), "{outcome:?}");
    assert_eq!(store.len(), before);
    // Un autre graphe du même magasin reste interrogeable ; le graphe incohérent, non.
    load(&store, "ex:b rdf:type ex:D . ex:D rdfs:subClassOf ex:E .", Some("http://example.org/sain"));
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?x WHERE { GRAPH ex:sain { ?x rdf:type ex:E } }"), ["ex:b"]);
    let sain = GraphName::NamedNode(NamedNode::new("http://example.org/sain").unwrap());
    assert_eq!(store.check_consistency(&sain, Entailment::Rdfs).unwrap(), None);
    // Réparer le graphe le rend interrogeable.
    store.update(&format!("{PREFIXES}DELETE DATA {{ ex:p rdfs:range rdf:langString }}")).unwrap();
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?x WHERE { ?x rdf:type ex:C }"), ["ex:a"]);
    // Autres contradictions : chaîne mal formée ; ressource dans deux types disjoints.
    let ill_typed = store_with("ex:a ex:p \"nul\\u0000\" .");
    assert!(ill_typed.check_consistency(&default_graph, Entailment::Rdfs).unwrap().is_some());
    assert!(ill_typed.check_consistency(&default_graph, Entailment::Rdf).unwrap().is_some());
    let disjoint = store_with("ex:a rdf:type xsd:string , rdf:langString .");
    let message = disjoint.check_consistency(&default_graph, Entailment::Rdfs).unwrap().unwrap();
    assert!(message.contains("<http://example.org/a>"), "{message}");
    // Le régime D reconnaît les nombres : un entier mal formé est une contradiction.
    let number = store_with("ex:a ex:p \"douze\"^^xsd:integer .");
    assert_eq!(number.check_consistency(&default_graph, Entailment::Rdfs).unwrap(), None);
    assert!(number.check_consistency(&default_graph, Entailment::D).unwrap().is_some());
}

/// Régime D : deux littéraux de même valeur sont un même terme, rendu sous sa forme canonique.
#[test]
fn d_entailment_identifies_values() {
    let store = store_with(
        "ex:a ex:p \"01\"^^xsd:integer . ex:b ex:p \"1.0\"^^xsd:decimal . ex:c ex:p \"+1\"^^xsd:long .
         ex:d ex:p \"1\"^^xsd:double . ex:e ex:p \"1\" . ex:f ex:p \"2.50\"^^xsd:decimal . ex:g ex:p \"true\"^^xsd:boolean , \"1\"^^xsd:boolean .
         ex:q rdfs:range xsd:int . ex:h ex:q ex:i .",
    );
    // Les trois écritures du décimal 1 sont un seul terme, canonique.
    assert_eq!(rows(&store, Entailment::D, "SELECT ?s WHERE { ?s ex:p 1 }"), ["ex:a", "ex:b", "ex:c"]);
    assert_eq!(rows(&store, Entailment::D, "SELECT ?s WHERE { ?s ex:p \"1.00\"^^xsd:decimal }"), ["ex:a", "ex:b", "ex:c"]);
    assert_eq!(rows(&store, Entailment::D, "SELECT ?s WHERE { ?s ex:p \"001\"^^xsd:byte }"), ["ex:a", "ex:b", "ex:c"]);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?s WHERE { ?s ex:p 1 }"), Vec::<String>::new());
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?s WHERE { ?s ex:p \"01\"^^xsd:integer }"), ["ex:a"]);
    // Le double 1 et la chaîne « 1 » sont d'autres valeurs.
    assert_eq!(rows(&store, Entailment::D, "SELECT ?s WHERE { ?s ex:p \"1.0E0\"^^xsd:double }"), ["ex:d"]);
    assert_eq!(rows(&store, Entailment::D, "SELECT ?s WHERE { ?s ex:p \"1\" }"), ["ex:e"]);
    // Les réponses rendent la forme canonique.
    assert_eq!(
        rows(&store, Entailment::D, "SELECT ?s ?o WHERE { ?s ex:p ?o }"),
        [
            "ex:a \"1\"^^xsd:integer",
            "ex:b \"1\"^^xsd:integer",
            "ex:c \"1\"^^xsd:integer",
            "ex:d \"1.0E0\"^^xsd:double",
            "ex:e \"1\"",
            "ex:f \"2.5\"^^xsd:decimal",
            "ex:g \"true\"^^xsd:boolean",
        ]
    );
    // Jointure par la valeur.
    assert_eq!(count(&store, Entailment::D, "ex:a ex:p ?v . ex:c ex:p ?v"), 1);
    assert_eq!(count(&store, Entailment::Rdfs, "ex:a ex:p ?v . ex:c ex:p ?v"), 0);
    // Une ressource rangée dans xsd:int l'est dans les types qui le contiennent.
    assert_eq!(
        rows(&store, Entailment::D, "SELECT ?t WHERE { ex:i rdf:type ?t . FILTER(STRSTARTS(STR(?t), STR(xsd:))) }"),
        ["xsd:decimal", "xsd:int", "xsd:integer", "xsd:long"]
    );
    // Aucun littéral n'est rendu en sujet.
    assert_eq!(count(&store, Entailment::D, "?l rdf:type xsd:integer"), 1, "seule la ressource ex:i");
    // Les données ne sont pas réécrites.
    assert_eq!(rows(&store, Entailment::Simple, "SELECT ?o WHERE { ex:a ex:p ?o }"), ["\"01\"^^xsd:integer"]);
}

/// Régime ρdf : les cinq mots, sans axiomes.
#[test]
fn rho_df_regime() {
    let store = store_with(
        "ex:A rdfs:subClassOf ex:B . ex:p rdfs:subPropertyOf ex:q . ex:q rdfs:domain ex:A . ex:q rdfs:range ex:D . ex:x ex:p ex:y .",
    );
    assert_eq!(rows(&store, Entailment::RhoDf, "SELECT ?t WHERE { ex:x rdf:type ?t }"), ["ex:A", "ex:B"]);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?t WHERE { ex:x rdf:type ?t }"), ["ex:A", "ex:B", "rdfs:Resource"]);
    assert_eq!(rows(&store, Entailment::RhoDf, "SELECT ?s WHERE { ?s rdfs:subClassOf ?s }"), ["ex:A", "ex:B", "ex:D"]);
    assert!(!ask(&store, Entailment::RhoDf, "ASK { ex:p rdf:type rdf:Property }"));
    assert!(!ask(&store, Entailment::RhoDf, "ASK { rdf:_1 rdfs:subPropertyOf rdfs:member }"));
    assert!(ask(&store, Entailment::RhoDf, "ASK { rdf:type rdfs:subPropertyOf rdf:type }"));
    // Exactement : le graphe, les 5 triplets de la règle 6c, et les déductions des règles 2 à 7.
    let derived = [
        "ex:A rdfs:subClassOf ex:A", "ex:B rdfs:subClassOf ex:B", "ex:D rdfs:subClassOf ex:D",
        "ex:p rdfs:subPropertyOf ex:p", "ex:q rdfs:subPropertyOf ex:q",
        "ex:x ex:q ex:y", "ex:x rdf:type ex:A", "ex:x rdf:type ex:B", "ex:y rdf:type ex:D",
    ];
    assert_eq!(count(&store, Entailment::RhoDf, "?s ?p ?o"), 5 + 5 + derived.len());
    let all = rows(&store, Entailment::RhoDf, "SELECT ?s ?p ?o WHERE { ?s ?p ?o }");
    for triple in derived {
        assert!(all.contains(&triple.to_owned()), "{triple}");
    }
}

/// Termes-triplets : ce sont des propositions ; leur prédicat est une propriété.
#[test]
fn triple_terms_under_rdfs() {
    let store = store_with("ex:alice ex:says <<( ex:bob ex:age 25 )>> . ex:r rdf:reifies ex:claim .");
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?p WHERE { ?p rdf:type rdfs:Proposition }"), ["ex:claim"]);
    assert!(ask(&store, Entailment::Rdfs, "ASK { ex:age rdf:type rdf:Property }"));
    assert!(ask(&store, Entailment::Rdf, "ASK { ex:age rdf:type rdf:Property }"));
    assert!(ask(&store, Entailment::Rdfs, "ASK { ex:bob rdf:type rdfs:Resource }"));
    assert!(!ask(&store, Entailment::Rdfs, "ASK { ex:bob ex:age 25 }"), "un terme-triplet n'est pas affirmé");
    // Les sur-propriétés portent aussi les objets termes-triplets.
    store.update(&format!("{PREFIXES}INSERT DATA {{ ex:says rdfs:subPropertyOf ex:states }}")).unwrap();
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?s ?a WHERE { ?s ex:states <<( ?who ex:age ?a )>> }"), ["ex:alice \"25\"^^xsd:integer"]);
}

/// Le vocabulaire RDFS peut être absent du dictionnaire du magasin : rien n'y est écrit,
/// et les réponses le nomment correctement.
#[test]
fn the_vocabulary_need_not_be_stored() {
    let store = store_with("<http://example.org/a> <http://example.org/p> <http://example.org/b> .");
    let strings_before = store.stats().strings;
    assert_eq!(
        rows(&store, Entailment::Rdfs, "SELECT ?t WHERE { ex:p rdf:type ?t }"),
        ["rdf:Property", "rdfs:Resource"]
    );
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?c WHERE { rdfs:Datatype rdfs:subClassOf ?c }"), ["rdfs:Class", "rdfs:Datatype", "rdfs:Resource"]);
    assert_eq!(count(&store, Entailment::Rdfs, "?s rdfs:subClassOf rdfs:Container"), 4);
    // Le dictionnaire n'a pas grandi : l'inférence n'écrit rien.
    assert_eq!(store.stats().strings, strings_before);
    assert_eq!(store.len(), 1);
    // Une mise à jour refusée laisse au dictionnaire les termes qu'elle a nommés, sans
    // rien changer au magasin : les triplets déduits, calculés quand ce vocabulaire était
    // inconnu, restent valables — et doivent toujours répondre sous ces noms.
    let refused = store.update(&format!(
        "{PREFIXES}INSERT DATA {{ ex:C rdfs:subClassOf rdfs:Container . ex:x rdf:type rdfs:Class }} ;
             INSERT {{ ?s ex:vu true }} WHERE {{ ?s rdf:type rdfs:Class }} ; LOAD <file:///absent.ttl>"
    ));
    assert!(refused.is_err());
    assert_eq!(store.len(), 1);
    assert!(store.stats().strings > strings_before, "la mise à jour refusée a nommé des termes");
    assert_eq!(count(&store, Entailment::Rdfs, "?s rdfs:subClassOf rdfs:Container"), 4);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?c WHERE { rdfs:Datatype rdfs:subClassOf ?c }"), ["rdfs:Class", "rdfs:Datatype", "rdfs:Resource"]);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?t WHERE { ex:p rdf:type ?t }"), ["rdf:Property", "rdfs:Resource"]);
    assert!(ask(&store, Entailment::Rdfs, "ASK { rdfs:Class rdf:type rdfs:Class }"));
    // Quand ce vocabulaire entre pour de bon dans les données, les réponses restent justes.
    store.update(&format!("{PREFIXES}INSERT DATA {{ ex:C rdfs:subClassOf rdfs:Container . ex:x rdf:type ex:C }}")).unwrap();
    assert_eq!(count(&store, Entailment::Rdfs, "?s rdfs:subClassOf rdfs:Container"), 5);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?t WHERE { ex:x rdf:type ?t }"), ["ex:C", "rdfs:Container", "rdfs:Resource"]);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?t WHERE { ex:p rdf:type ?t }"), ["rdf:Property", "rdfs:Resource"]);
}

/// Les nœuds anonymes de la requête sont des variables ; la multiplicité d'une
/// solution est le nombre de leurs affectations.
#[test]
fn query_blank_nodes_and_multiplicity() {
    let store = store_with("ex:a ex:p ex:b . ex:a ex:p2 ex:c . ex:p rdfs:subPropertyOf ex:q . ex:p2 rdfs:subPropertyOf ex:q .");
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?s WHERE { ?s ex:q [] }"), ["ex:a", "ex:a"]);
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT DISTINCT ?s WHERE { ?s ex:q [] }"), ["ex:a"]);
    assert_eq!(rows(&store, Entailment::Simple, "SELECT ?s WHERE { ?s ex:q [] }"), Vec::<String>::new());
    // Un triplet à la fois explicite et déductible ne compte qu'une fois.
    store.update(&format!("{PREFIXES}INSERT DATA {{ ex:a ex:q ex:b }}")).unwrap();
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?o WHERE { ex:a ex:q ?o }"), ["ex:b", "ex:c"]);
    // OPTIONAL, MINUS, EXISTS, sous-requêtes : le reste de l'algèbre opère sur ces solutions.
    assert_eq!(count(&store, Entailment::Rdfs, "ex:a ex:p ?o OPTIONAL { ex:a ex:q ?o }"), 1);
    assert_eq!(count(&store, Entailment::Rdfs, "?s ?p ?o FILTER NOT EXISTS { ?s rdf:type rdfs:Resource }"), 0);
    assert_eq!(count(&store, Entailment::Rdfs, "{ SELECT ?s WHERE { ?s ex:q ex:c } } ?s ex:q ex:b"), 1);
    assert_eq!(count(&store, Entailment::Rdfs, "?s ex:q ?o MINUS { ?s ex:p ?o }"), 1);
}

/// La mémoire des triplets déduits est plafonnée : au-delà, la requête échoue, et le
/// magasin reste utilisable.
#[test]
fn the_memory_of_entailed_triples_is_capped() {
    let data: String = (0..400).map(|i| format!("ex:s{i} ex:p ex:o{i} .\n")).collect();
    let options = StoreOptions { entailment_memory: 20_000, ..StoreOptions::default() };
    let store = store_with_options(&data, options);
    let query = format!("{PREFIXES}SELECT ?s WHERE {{ ?s rdf:type rdfs:Resource }}");
    let outcome = store.query_with(&query, &under(Entailment::Rdfs));
    assert!(matches!(outcome, Err(Error::Evaluation(EvalError::EntailmentMemory))), "{outcome:?}");
    // Rien n'est retenu après l'échec, et le magasin répond toujours.
    assert!(store.entailment_memory().0 < 20_000);
    assert_eq!(count(&store, Entailment::Simple, "?s ex:p ?o"), 400);
    // ρdf, qui n'a pas d'axiomes, déduit bien moins : un triplet, la réflexivité de ex:p,
    // plus les cinq de la règle 6c.
    assert_eq!(count(&store, Entailment::RhoDf, "?s ?p ?o"), 400 + 6);
    // Sous un plafond suffisant, la même requête aboutit.
    let roomy = store_with(&data);
    assert_eq!(count(&roomy, Entailment::Rdfs, "?s rdf:type rdfs:Resource . ?s ex:p ?o"), 400);
    let (used, limit) = roomy.entailment_memory();
    assert!(used > 20_000 && used < limit, "{used}");
    // Une modification rend périmés les triplets déduits : ils sont recalculés, non accumulés.
    roomy.update(&format!("{PREFIXES}INSERT DATA {{ ex:s0 ex:p ex:autre }}")).unwrap();
    assert_eq!(count(&roomy, Entailment::Rdfs, "?s rdf:type rdfs:Resource . ?s ex:p ?o"), 401);
    assert!(roomy.entailment_memory().0 < 2 * used);
}

/// L'échéance d'une requête vaut aussi pour le calcul des triplets déduits.
#[test]
fn the_deadline_covers_the_computation() {
    // Une chaîne de 400 classes : 80 000 triplets de sous-classe à déduire.
    let data: String = (0..400).map(|i| format!("ex:c{i} rdfs:subClassOf ex:c{} .\n", i + 1)).collect();
    let store = store_with(&data);
    let options = QueryOptions { timeout: Some(std::time::Duration::from_millis(5)), ..under(Entailment::Rdfs) };
    let outcome = store.query_with(&format!("{PREFIXES}ASK {{ ex:c0 rdfs:subClassOf ex:c400 }}"), &options);
    assert!(matches!(outcome, Err(Error::Evaluation(EvalError::Timeout))), "{outcome:?}");
    // Rien n'est gardé d'un calcul interrompu, hormis la base du régime — la fermeture
    // du graphe vide, quelques centaines de triplets.
    let kept = store.entailment_memory().0;
    assert!(kept < 64_000, "{kept}");
    // Sans échéance, le calcul aboutit et sa fermeture est gardée.
    assert!(ask(&store, Entailment::Rdfs, "ASK { ex:c0 rdfs:subClassOf ex:c40 }"));
    assert!(store.entailment_memory().0 > 100 * kept);
}

/// Un écrivain fait entrer le vocabulaire RDFS, terme après terme, dans un graphe que
/// les lecteurs n'interrogent pas. Ni l'état qu'ils lisent ni les triplets déduits des
/// graphes qu'ils interrogent n'en dépendent : leurs réponses ne doivent pas changer,
/// à quelque moment que le vocabulaire entre au dictionnaire — avant, pendant ou après
/// le calcul des triplets déduits, d'un graphe à l'autre d'une même requête.
#[test]
fn concurrent_writers_do_not_disturb_entailed_answers() {
    const GRAPH_A: &str = "ex:x ex:p ex:y . ex:x rdf:type ex:C . ex:C ex:p ex:D .";
    const GRAPH_B: &str = "ex:x ex:q ex:z . ex:z rdf:type ex:C . ex:C ex:p ex:D .";
    const VOCABULARY: [&str; 16] = [
        "rdf:Property", "rdfs:Resource", "rdfs:Class", "rdfs:subClassOf", "rdfs:subPropertyOf", "rdfs:domain",
        "rdfs:range", "rdfs:Literal", "rdfs:Datatype", "rdfs:member", "rdfs:ContainerMembershipProperty",
        "rdfs:label", "rdfs:comment", "rdfs:seeAlso", "rdfs:isDefinedBy", "rdf:langString",
    ];
    let queries = [
        "SELECT ?p WHERE { GRAPH ex:a { ?p rdf:type rdf:Property } GRAPH ex:b { ?p rdf:type rdf:Property } }",
        "SELECT ?p ?q WHERE { GRAPH ex:a { ?p rdfs:subPropertyOf ?q } GRAPH ex:b { ?p rdfs:subPropertyOf ?q } }",
        "SELECT ?c ?d WHERE { GRAPH ex:a { ?c rdfs:subClassOf ?d } GRAPH ex:b { ?c rdfs:subClassOf ?d } }",
        "SELECT DISTINCT ?p WHERE { { GRAPH ex:a { ?p rdfs:domain ?c } } UNION { GRAPH ex:b { ?p rdfs:range ?c } } }",
        "SELECT ?g ?t WHERE { VALUES ?g { ex:a ex:b } GRAPH ?g { rdfs:member rdf:type ?t } }",
    ];
    let regimes = [Entailment::Rdfs, Entailment::RhoDf, Entailment::Rdf, Entailment::D];
    let populate = |store: &Store| {
        load(store, GRAPH_A, Some("http://example.org/a"));
        load(store, GRAPH_B, Some("http://example.org/b"));
    };
    // Référence : un magasin que personne ne modifie.
    let quiet = store_with("");
    populate(&quiet);
    let expected: Vec<Vec<Vec<String>>> =
        regimes.iter().map(|&regime| queries.iter().map(|query| rows(&quiet, regime, query)).collect()).collect();
    // Chaque régime a des réponses à perdre, et `rdfs` en a à toutes les requêtes.
    assert!(expected.iter().all(|answers| answers.iter().any(|rows| !rows.is_empty())));
    assert!(expected[0].iter().all(|rows| !rows.is_empty()));

    let rounds = if crate::MODE == rusted_store::StorageMode::Memory { 40 } else { 8 };
    for round in 0..rounds {
        let regime = regimes[round % regimes.len()];
        let expected = &expected[round % regimes.len()];
        let store = store_with("");
        populate(&store);
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for reader in 0..3 {
                let (store, done, queries) = (&*store, &done, &queries);
                scope.spawn(move || {
                    let mut passes = 0;
                    // Encore un passage après la dernière écriture.
                    let mut last = false;
                    while !last {
                        last = done.load(Ordering::Acquire);
                        // Chaque lecteur commence par une autre requête.
                        for index in 0..queries.len() {
                            let index = (index + reader) % queries.len();
                            let answers = rows(store, regime, queries[index]);
                            assert_eq!(answers, expected[index], "{regime:?}, tour {round}, passage {passes} : {}", queries[index]);
                        }
                        passes += 1;
                    }
                });
            }
            let (store, done) = (&*store, &done);
            scope.spawn(move || {
                // Les lecteurs se terminent même si une écriture échoue.
                struct Done<'a>(&'a AtomicBool);
                impl Drop for Done<'_> {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::Release);
                    }
                }
                let _done = Done(done);
                for (index, term) in VOCABULARY.iter().enumerate() {
                    // Tantôt la transaction est validée, tantôt elle est refusée après
                    // avoir nommé le terme.
                    let refused = (index + round) % 3 == 0;
                    let tail = if refused { " ; INSERT { ?s ex:vu true } WHERE { ?s ex:absent ?o } ; LOAD <file:///absent.ttl>" } else { "" };
                    let outcome = store.update(&format!("{PREFIXES}INSERT DATA {{ GRAPH ex:autre {{ ex:s{index} ex:nomme {term} }} }}{tail}"));
                    assert_eq!(outcome.is_err(), refused, "{outcome:?}");
                    std::thread::yield_now();
                }
            });
        });
    }
}

/// Une requête de mise à jour peut écrire du vocabulaire RDFS que le magasin ignorait,
/// puis raisonner avec ce vocabulaire dans ses opérations suivantes : le résultat est
/// celui des mêmes opérations envoyées une à une, et les réponses qui suivent sont celles
/// d'un magasin où ces triplets auraient été chargés d'emblée.
#[test]
fn an_update_reasons_with_the_vocabulary_it_has_just_written() {
    const DATA: &str = "ex:a ex:p ex:b . ex:b ex:q \"x\" .";
    let operations = [
        // Écrit en sujet les classes du vocabulaire : elles entrent au dictionnaire.
        "INSERT { ?c ex:classe true } WHERE { ?c rdf:type rdfs:Class }",
        // Raisonne avec elles, maintenant qu'elles sont dans les données.
        "INSERT { ?c ex:sous ?d } WHERE { ?c rdfs:subClassOf ?d . ?c ex:classe true }",
        "INSERT { ?p ex:domaine ?c } WHERE { ?p rdfs:domain ?c . ?c ex:classe true }",
        "DELETE { ?c ex:classe true } WHERE { ?c rdfs:subClassOf rdfs:Literal }",
        "INSERT { ?p rdfs:subPropertyOf ex:r } WHERE { ?p ex:domaine rdfs:Resource }",
    ];
    let everything = "SELECT ?s ?p ?o WHERE { ?s ?p ?o }";
    for regime in [Entailment::Rdfs, Entailment::RhoDf, Entailment::Rdf, Entailment::D] {
        let options = UpdateOptions { entailment: Some(regime), ..UpdateOptions::default() };
        // Une à une.
        let stepwise = store_with(DATA);
        for operation in operations {
            stepwise.update_with(&format!("{PREFIXES}{operation}"), &options).unwrap();
        }
        // En une seule requête.
        let together = store_with(DATA);
        together.update_with(&format!("{PREFIXES}{}", operations.join(" ;\n")), &options).unwrap();
        let written = rows(&stepwise, Entailment::Simple, everything);
        assert_eq!(rows(&together, Entailment::Simple, everything), written, "{regime:?}");
        if regime == Entailment::Rdfs {
            // Les opérations ont raisonné avec le vocabulaire qu'elles venaient d'écrire.
            assert!(ask(&stepwise, Entailment::Simple, "ASK { rdfs:Class ex:classe true . rdfs:Datatype ex:sous rdfs:Class }"));
            assert!(ask(&stepwise, Entailment::Simple, "ASK { rdfs:range ex:domaine rdf:Property . rdfs:label ex:domaine rdfs:Resource ; rdfs:subPropertyOf ex:r }"));
            assert!(!ask(&stepwise, Entailment::Simple, "ASK { rdfs:Literal ex:classe true }"));
        }
        // Mêmes triplets, chargés d'emblée dans un magasin neuf.
        let loaded = store_with("");
        let mut triples = Vec::new();
        stepwise.dump(&mut triples, RdfFormat::NTriples, None).unwrap();
        loaded.load_str(std::str::from_utf8(&triples).unwrap(), RdfFormat::NTriples, &LoadOptions::default()).unwrap();
        assert_eq!(rows(&loaded, Entailment::Simple, everything), written, "{regime:?}");
        let entailed = rows(&loaded, regime, everything);
        assert!(entailed.len() > written.len(), "{regime:?}");
        assert_eq!(rows(&stepwise, regime, everything), entailed, "{regime:?}, une à une");
        assert_eq!(rows(&together, regime, everything), entailed, "{regime:?}, en une requête");
        // La même requête, refusée à sa dernière opération : rien ne change, ni dans les
        // données ni dans les réponses, bien qu'elle ait nommé tout ce vocabulaire.
        let refused = store_with(DATA);
        let untouched = store_with(DATA);
        let before = rows(&refused, regime, everything);
        let outcome = refused.update_with(&format!("{PREFIXES}{} ;\nLOAD <file:///absent.ttl>", operations.join(" ;\n")), &options);
        assert!(outcome.is_err(), "{regime:?}");
        assert_eq!(rows(&refused, Entailment::Simple, everything), rows(&untouched, Entailment::Simple, everything), "{regime:?}");
        assert_eq!(rows(&refused, regime, everything), before, "{regime:?}");
        assert_eq!(rows(&refused, regime, everything), rows(&untouched, regime, everything), "{regime:?}");
    }
}
