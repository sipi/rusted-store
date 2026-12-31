//! Scénarios d'inférence, communs aux deux modes de stockage.
//!
//! Les premiers reprennent, à la lettre, les exemples de *SPARQL 1.1 Entailment
//! Regimes* (sections 1.2, 3.1 à 3.5, 9 et 10).

use rusted_store::{
    Entailment, EntailmentEngine, Error, EvalError, GraphDocument, GraphName, LoadOptions, NamedNode, OnInconsistent,
    Quad, QueryOptions, QueryResults, RdfFormat, Store, StoreOptions, UpdateOptions,
};
use std::sync::atomic::{AtomicBool, Ordering};

mod damaged;
mod saved;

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

/// Moteur d'inférence sous lequel les scénarios sont joués : le moteur incrémental,
/// celui du magasin par défaut, ou celui que nomme la variable d'environnement
/// `RUSTED_ENTAILMENT_ENGINE` — `reference`, pour rejouer tous les scénarios sous le
/// moteur de référence.
fn engine() -> EntailmentEngine {
    match std::env::var("RUSTED_ENTAILMENT_ENGINE") {
        Ok(name) => EntailmentEngine::parse(&name).unwrap_or_else(|| panic!("moteur inconnu : {name}")),
        Err(_) => EntailmentEngine::Incremental,
    }
}

fn store_with(data: &str) -> super::Fresh {
    store_with_options(data, StoreOptions::default())
}

fn store_with_options(data: &str, options: StoreOptions) -> super::Fresh {
    store_under(engine(), data, options)
}

/// Magasin neuf sous un moteur d'inférence donné.
fn store_under(engine: EntailmentEngine, data: &str, options: StoreOptions) -> super::Fresh {
    let store = crate::fresh_with(StoreOptions { entailment_engine: engine, ..options });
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
    // CI-L1 : sans réglage, le plafond est de 1 Gio.
    assert_eq!(StoreOptions::default().entailment_memory, 1 << 30);
    assert_eq!(store_with("").entailment_memory(), (0, 1 << 30));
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
    if engine() == EntailmentEngine::Backward {
        // Le moteur arrière ne garde rien : ce qu'il a prouvé est rendu avec la requête.
        assert!(used < 20_000, "{used}");
    } else {
        assert!(used > 20_000 && used < limit, "{used}");
    }
    // Une modification rend périmés les triplets déduits : ils sont recalculés, non accumulés.
    roomy.update(&format!("{PREFIXES}INSERT DATA {{ ex:s0 ex:p ex:autre }}")).unwrap();
    assert_eq!(count(&roomy, Entailment::Rdfs, "?s rdf:type rdfs:Resource . ?s ex:p ?o"), 401);
    assert!(roomy.entailment_memory().0 < 2 * used);
    // CI-L3 : le graphe lui-même n'est pas recopié. Dix mille triplets entre deux cents
    // termes, sous un plafond qui vaut un seul ordre du graphe — 24 octets par triplet.
    const ONE_ORDER: u64 = 24 * 100 * 100;
    let packed: String = (0..100).flat_map(|s| (0..100).map(move |o| format!("ex:s{s} ex:p ex:o{o} .\n"))).collect();
    let subjects = "?x rdf:type rdfs:Resource . ?x ex:p ex:o0";
    let dense = store_with_options(&packed, StoreOptions { entailment_memory: ONE_ORDER, ..StoreOptions::default() });
    // Le régime D, qui recopie le graphe — littéraux ramenés à leur valeur —, n'y tient pas…
    let outcome = dense.query_with(&format!("{PREFIXES}SELECT ?x WHERE {{ {subjects} }}"), &under(Entailment::D));
    assert!(matches!(outcome, Err(Error::Evaluation(EvalError::EntailmentMemory))), "{outcome:?}");
    // … quand `rdfs` y tient, calcul compris, et n'en garde pas le quart. Le moteur de
    // référence demande davantage pendant son calcul : seul ce qu'il garde est borné ici.
    let dense = if engine() == EntailmentEngine::Incremental { dense } else { store_with(&packed) };
    assert_eq!(count(&dense, Entailment::Rdfs, subjects), 100);
    let kept = dense.entailment_memory().0;
    assert!(kept > 0 && kept < ONE_ORDER / 4, "{kept} octets imputés sous rdfs");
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
    // Sans échéance, le calcul aboutit et sa fermeture est gardée — sauf sous le moteur
    // arrière, qui ne garde rien de ses preuves.
    assert!(ask(&store, Entailment::Rdfs, "ASK { ex:c0 rdfs:subClassOf ex:c40 }"));
    if engine() == EntailmentEngine::Backward {
        assert!(store.entailment_memory().0 < 64_000);
    } else {
        assert!(store.entailment_memory().0 > 100 * kept);
    }
}

/// CI-P1 : le calcul des triplets déduits se fait dans le fil de la requête qui les
/// demande, sur l'état qu'elle lit. Pendant qu'il dure, les écritures sont validées et
/// les autres lectures répondent — sans inférence, et sous inférence pour un graphe dont
/// les triplets déduits sont déjà tenus.
#[test]
fn a_computation_holds_up_neither_writers_nor_readers() {
    // Une chaîne de 300 classes : 45 000 triplets de sous-classe à déduire, ce qui prend
    // des centaines de fois le temps des écritures et des lectures faites entre-temps.
    const CLASSES: usize = 300;
    const ROUNDS: usize = 8;
    let chain: String = (0..CLASSES).map(|i| format!("ex:c{i} rdfs:subClassOf ex:c{} .\n", i + 1)).collect();
    let store = store_with(&chain);
    load(&store, "ex:x ex:p ex:y .", Some("http://example.org/petit"));
    let small = "SELECT ?t WHERE { GRAPH ex:petit { ex:p rdf:type ?t } }";
    let warm = rows(&store, Entailment::Rdfs, small);
    assert_eq!(warm, ["rdf:Property", "rdfs:Resource"]);
    let held = store.entailment_memory().0;
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let computing = scope.spawn(|| {
            let found = count(&store, Entailment::Rdfs, "ex:c0 rdfs:subClassOf ?d");
            done.store(true, Ordering::Release);
            found
        });
        // Le calcul a commencé quand sa part du plafond de mémoire grandit.
        while store.entailment_memory().0 < held + (1 << 20) {
            assert!(!done.load(Ordering::Acquire), "calcul terminé avant d'avoir été observé");
            std::thread::yield_now();
        }
        for round in 0..ROUNDS {
            store.update(&format!("{PREFIXES}INSERT DATA {{ ex:w{round} ex:q ex:o . GRAPH ex:petit {{ ex:w{round} ex:q ex:o }} }}")).unwrap();
            assert_eq!(count(&store, Entailment::Simple, "?s ex:q ?o"), round + 1);
            assert_eq!(rows(&store, Entailment::Rdfs, small), warm);
            assert_eq!(count(&store, Entailment::Rdfs, "GRAPH ex:petit { ?s ex:q ?o }"), round + 1);
        }
        // Tout cela a abouti pendant le calcul : il n'a rien retenu.
        assert!(!done.load(Ordering::Acquire), "le calcul a fini avant les écritures et les lectures qu'il ne devait pas retenir");
        // Lui-même répond sur l'état qu'il lisait : c0, sous-classe d'elle-même, des 300
        // autres, et de rdfs:Resource.
        assert_eq!(computing.join().unwrap(), CLASSES + 2);
    });
    assert!(done.load(Ordering::Acquire));
}

/// CI-P2 : des requêtes qui demandent ensemble, sur le même état, des triplets déduits
/// que personne ne tient encore peuvent les calculer chacune de son côté. Elles rendent
/// la même réponse, et le magasin n'en garde qu'un exemplaire : sa mémoire est celle
/// d'un magasin où une seule requête a calculé.
#[test]
fn concurrent_computations_of_the_same_closure_leave_one() {
    const READERS: usize = 4;
    let data: String = (0..150).map(|i| format!("ex:c{i} rdfs:subClassOf ex:c{} .\n", i + 1)).collect();
    let pattern = "?c rdfs:subClassOf ex:c150";
    // Témoin : une seule requête. Les 151 classes de la chaîne, la dernière comprise.
    let alone = store_with(&data);
    assert_eq!(count(&alone, Entailment::Rdfs, pattern), 151);
    let kept = alone.entailment_memory();
    // Ce qui est établi pour le graphe : sa fermeture, ou — sous le moteur arrière — son relevé.
    let established = |store: &Store| store.entailment_activity().computed + store.entailment_proofs().surveyed;
    assert_eq!((alone.entailment_stats().len(), established(&alone)), (1, 1));
    let mut overlapped = false;
    for _attempt in 0..5 {
        let store = store_with(&data);
        let barrier = std::sync::Barrier::new(READERS);
        std::thread::scope(|scope| {
            for _ in 0..READERS {
                scope.spawn(|| {
                    barrier.wait();
                    assert_eq!(count(&store, Entailment::Rdfs, pattern), 151);
                });
            }
        });
        // Un seul exemplaire gardé, quel que soit le nombre de calculs : les autres ont
        // rendu leur part du plafond.
        assert_eq!(store.entailment_stats().len(), 1);
        assert_eq!(store.entailment_memory(), kept);
        let computed = established(&store);
        assert!((1..=READERS as u64).contains(&computed), "{computed} calculs");
        overlapped |= computed > 1;
    }
    // Un relevé se dresse en quelques dizaines de microsecondes : sous le moteur arrière,
    // il n'est pas exigé que deux requêtes s'y soient croisées.
    assert!(overlapped || engine() == EntailmentEngine::Backward, "aucun calcul concurrent en cinq essais : l'essai n'a rien montré");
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

// ---------------------------------------------------------------------------------
// Triplets déduits tenus à jour au fil des écritures
// ---------------------------------------------------------------------------------

/// Tout ce qu'une requête trouve dans le magasin sous un régime — graphe par défaut et
/// graphes nommés, triplets explicites et déduits — ou le refus qu'elle essuie : une
/// ligne N-Quads par triplet, triées.
fn entailed(store: &Store, regime: Entailment) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    store.dump_entailed(&mut out, RdfFormat::NQuads, None, regime).map_err(|error| error.to_string())?;
    let mut lines: Vec<String> = String::from_utf8(out).unwrap().lines().map(str::to_owned).collect();
    lines.sort();
    Ok(lines)
}

/// Vérifie que deux exports sont les mêmes ; sinon, n'en montre que les écarts.
fn assert_same(actual: &Result<Vec<String>, String>, expected: &Result<Vec<String>, String>, context: &str) {
    match (actual, expected) {
        (Ok(actual), Ok(expected)) => {
            let missing: Vec<&String> = expected.iter().filter(|line| actual.binary_search(line).is_err()).take(5).collect();
            let extra: Vec<&String> = actual.iter().filter(|line| expected.binary_search(line).is_err()).take(5).collect();
            assert!(
                missing.is_empty() && extra.is_empty() && actual.len() == expected.len(),
                "{context} : {} lignes contre {} attendues\nmanquent : {missing:#?}\nen trop : {extra:#?}",
                actual.len(),
                expected.len()
            );
        }
        (actual, expected) => assert_eq!(actual.as_ref().err(), expected.as_ref().err(), "{context}"),
    }
}

fn quad(subject: &str, predicate: &str, object: &str, graph: Option<&str>) -> Quad {
    let node = |name: &str| NamedNode::new(format!("http://example.org/{name}")).unwrap();
    let graph = graph.map_or(GraphName::DefaultGraph, |name| GraphName::NamedNode(node(name)));
    Quad::new(node(subject), node(predicate), node(object), graph)
}

/// Une suite d'écritures, par tous les chemins d'écriture du magasin. Le vocabulaire
/// RDFS qu'elles emploient est au dictionnaire dès la première.
const WRITES: usize = 26;

fn write(store: &Store, step: usize) {
    let rdfs = UpdateOptions { entailment: Some(Entailment::Rdfs), ..UpdateOptions::default() };
    let update = |text: &str| store.update(&format!("{PREFIXES}{text}")).unwrap();
    let update_under_rdfs = |text: &str| store.update_with(&format!("{PREFIXES}{text}"), &rdfs).unwrap();
    let g = NamedNode::new("http://example.org/g").unwrap();
    match step {
        // Chargement : un schéma, des données, et le vocabulaire dans un graphe à part.
        0 => {
            load(
                store,
                "ex:C rdfs:subClassOf ex:D . ex:D rdfs:subClassOf ex:E . ex:p rdfs:domain ex:C ; rdfs:range ex:F .
                 ex:q rdfs:subPropertyOf ex:p . ex:a rdf:type ex:C . ex:b ex:q ex:c . ex:d ex:r \"texte\" .",
                None,
            );
            load(
                store,
                "ex:x rdfs:member ex:y ; rdfs:label \"x\" ; rdf:_1 ex:y ; rdf:_2 ex:y . rdf:type rdf:type rdf:Property .
                 ex:y rdf:type rdfs:Class , rdfs:Resource , rdfs:Datatype , rdfs:ContainerMembershipProperty , rdfs:Literal .
                 ex:z ex:nomme xsd:string , rdf:langString .",
                Some("http://example.org/vocabulaire"),
            );
        }
        1 => update("INSERT DATA { ex:e rdf:type ex:C . ex:f ex:p ex:e }"),
        2 => update("INSERT DATA { GRAPH ex:g { ex:C rdfs:subClassOf ex:G . ex:a rdf:type ex:C . ex:h ex:q ex:i } }"),
        3 => assert!(store.insert(&quad("j", "q", "k", None)).unwrap()),
        4 => assert!(store.remove(&quad("b", "q", "c", None)).unwrap()),
        // Un maillon du schéma saute, puis revient.
        5 => update("DELETE DATA { ex:D rdfs:subClassOf ex:E }"),
        6 => update("INSERT DATA { ex:D rdfs:subClassOf ex:E }"),
        // Des clauses WHERE qui lisent des triplets déduits.
        7 => update_under_rdfs("INSERT { ?x ex:vu true } WHERE { ?x rdf:type ex:E }"),
        // Chaque opération voit ce que les précédentes de la même requête ont écrit.
        8 => update_under_rdfs(
            "INSERT DATA { ex:n rdf:type ex:C . ex:E rdfs:subClassOf ex:H } ;
             INSERT { ?x ex:tard true } WHERE { ?x rdf:type ex:H } ;
             DELETE { ?x ex:vu true } WHERE { ?x ex:tard true . ?x rdf:type ex:F }",
        ),
        9 => update_under_rdfs("DELETE WHERE { ?x ex:tard true }"),
        10 => update_under_rdfs("DELETE { ?x rdf:type ex:C } INSERT { ?x rdf:type ex:D } WHERE { ?x rdf:type ex:C }"),
        // Protocole de graphes : ajout, remplacement, suppression.
        11 => {
            let mut document = "<http://example.org/l> <http://example.org/q> <http://example.org/m> .\n".as_bytes();
            let mut documents = [GraphDocument { reader: &mut document, format: RdfFormat::NTriples, base_iri: None }];
            store.extend_graph(Some(&g), &mut documents).unwrap();
        }
        12 => {
            let mut document = "<http://example.org/o> <http://example.org/q> <http://example.org/m> .\n".as_bytes();
            let mut documents = [GraphDocument { reader: &mut document, format: RdfFormat::NTriples, base_iri: None }];
            store.replace_graph(Some(&g), &mut documents).unwrap();
        }
        13 => assert!(store.drop_graph(Some(&g)).unwrap()),
        // Une mise à jour refusée à sa dernière opération, après avoir raisonné sur ce
        // qu'elle venait d'écrire : rien ne change, ni les triplets ni ce qui s'en déduit.
        14 => {
            let outcome = store.update_with(
                &format!(
                    "{PREFIXES}INSERT DATA {{ ex:refuse rdf:type ex:C . ex:C rdfs:subClassOf ex:I }} ;
                     INSERT {{ ?x ex:vu true }} WHERE {{ ?x rdf:type ex:I }} ;
                     LOAD <file:///absent.ttl>"
                ),
                &rdfs,
            );
            assert!(outcome.is_err());
        }
        // Les axiomes d'un rdf:_n vont et viennent avec lui.
        15 => update("INSERT DATA { ex:s rdf:_1 ex:o . ex:s ex:r <<( ex:t ex:r rdf:_2 )>> }"),
        16 => update("DELETE DATA { ex:s rdf:_1 ex:o }"),
        // Un triplet que le régime affirme de lui-même, énoncé puis retiré.
        17 => update("INSERT DATA { rdf:type rdf:type rdf:Property }"),
        18 => update("DELETE DATA { rdf:type rdf:type rdf:Property . ex:s ex:r <<( ex:t ex:r rdf:_2 )>> }"),
        // Un graphe incohérent sous RDFS — une chaîne rangée parmi les chaînes étiquetées —,
        // puis réparé ; un autre, incohérent dès le régime RDF : un littéral mal formé.
        19 => update("INSERT DATA { ex:r rdfs:range rdf:langString }"),
        20 => update("DELETE DATA { ex:r rdfs:range rdf:langString }"),
        21 => update("INSERT DATA { GRAPH ex:g { ex:d ex:r \"\\uFFFE\" } }"),
        // (Le graphe, vide, est supprimé : un graphe vide qui existe a des triplets déduits,
        // et l'export du magasin, d'où le magasin neuf est chargé, ne le mentionne pas.)
        22 => update("DELETE DATA { GRAPH ex:g { ex:d ex:r \"\\uFFFE\" } } ; DROP GRAPH ex:g"),
        // Vidages.
        23 => update("CLEAR DEFAULT"),
        24 => update("INSERT DATA { ex:C rdfs:subClassOf ex:D . ex:a rdf:type ex:C . GRAPH ex:g { ex:a rdf:type ex:C } }"),
        25 => store.clear().unwrap(),
        _ => unreachable!("écriture {step}"),
    }
}

/// CA-INF-12 : après chaque écriture, quel qu'en soit le chemin, le magasin qui tient
/// ses triplets déduits à jour rend ce que rend celui qui les recalcule de zéro — sous
/// chaque régime, graphe par graphe, refus compris.
#[test]
fn maintained_stores_answer_like_recomputing_stores() {
    // Le régime D, dont les fermetures ne sont pas gardées, est comparé à part : il
    // fausserait le décompte des calculs.
    let regimes = [Entailment::Rdfs, Entailment::RhoDf, Entailment::Rdf];
    let incremental = store_under(EntailmentEngine::Incremental, "", StoreOptions::default());
    let reference = store_under(EntailmentEngine::Reference, "", StoreOptions::default());
    let (d_incremental, d_reference) = (
        store_under(EntailmentEngine::Incremental, "", StoreOptions::default()),
        store_under(EntailmentEngine::Reference, "", StoreOptions::default()),
    );
    let (mut refused, mut derived) = (0, 0);
    for step in 0..WRITES {
        write(&incremental, step);
        write(&reference, step);
        write(&d_incremental, step);
        write(&d_reference, step);
        assert_same(&entailed(&d_incremental, Entailment::D), &entailed(&d_reference, Entailment::D), &format!("écriture {step}, régime d"));
        for regime in regimes {
            let expected = entailed(&reference, regime);
            assert_same(&entailed(&incremental, regime), &expected, &format!("écriture {step}, {regime:?}"));
            // Un magasin neuf, chargé des mêmes triplets, rend la même chose.
            if step % 4 == 3 {
                let loaded = store_under(EntailmentEngine::Reference, "", StoreOptions::default());
                let mut quads = Vec::new();
                reference.dump(&mut quads, RdfFormat::NQuads, None).unwrap();
                loaded.load_str(std::str::from_utf8(&quads).unwrap(), RdfFormat::NQuads, &LoadOptions::default()).unwrap();
                assert_same(&entailed(&loaded, regime), &expected, &format!("écriture {step}, {regime:?}, magasin neuf"));
            }
            match &expected {
                Ok(lines) => derived += lines.len() - reference.len().min(lines.len()),
                Err(_) => refused += 1,
            }
        }
    }
    // Les écritures ont laissé des triplets à déduire, et rendu un graphe incohérent :
    // une fois sous RDFS seul, une fois sous RDF et RDFS.
    assert!(derived > 3000 && refused == 3, "{derived} triplets déduits, {refused} refus");
    // Le magasin de référence a tout recalculé ; l'autre a surtout mis à jour.
    let recomputing = reference.entailment_activity();
    assert_eq!((recomputing.updated, recomputing.abandoned), (0, 0));
    let maintaining = incremental.entailment_activity();
    assert!(maintaining.updated >= 50, "{maintaining:?}");
    assert!(maintaining.computed < recomputing.computed / 3, "{maintaining:?} contre {recomputing:?}");
    println!("moteur incrémental : {maintaining:?} ; moteur de référence : {recomputing:?}");
}

/// Les écritures courantes — ajouter, retirer des triplets, changer le schéma — mettent
/// les triplets déduits à jour sans jamais les recalculer.
#[test]
fn ordinary_writes_never_recompute() {
    if engine() != EntailmentEngine::Incremental {
        return;
    }
    let store = store_with(
        "ex:C rdfs:subClassOf ex:D . ex:p rdfs:domain ex:C ; rdfs:range ex:E ; rdfs:subPropertyOf ex:q . ex:a rdf:type ex:C .",
    );
    let types = "?x rdf:type ?c . FILTER(STRSTARTS(STR(?c), 'http://example.org/'))";
    assert_eq!(count(&store, Entailment::Rdfs, types), 2);
    assert_eq!(count(&store, Entailment::RhoDf, types), 2);
    let computed = store.entailment_activity().computed;
    assert_eq!(computed, 2, "une fermeture par régime");
    let stats = store.entailment_stats();
    assert!(stats.iter().all(|closure| closure.updates == 0 && closure.current), "{stats:?}");

    // Nombre de couples (terme, classe) après chaque écriture.
    let steps = [
        ("INSERT DATA { ex:b ex:p ex:c }", 5),
        ("INSERT DATA { ex:D rdfs:subClassOf ex:F }", 7),
        ("DELETE DATA { ex:a rdf:type ex:C }", 4),
        ("DELETE DATA { ex:p rdfs:domain ex:C }", 1),
        ("INSERT DATA { ex:p rdfs:domain ex:D . ex:g ex:p ex:h }", 6),
        ("DELETE DATA { ex:b ex:p ex:c . ex:g ex:p ex:h }", 0),
    ];
    for (round, (text, expected)) in steps.into_iter().enumerate() {
        store.update(&format!("{PREFIXES}{text}")).unwrap();
        // Avant la requête, les fermetures gardées datent de l'état précédent. Sauf si
        // l'écriture a tronqué le journal d'un magasin durable — en mode disque, sous les
        // réglages d'essai, presque toujours — : elles ont alors été portées à l'état
        // courant dans la foulée, pour que leurs fichiers le soient (voir `saved`).
        let before = store.entailment_stats();
        let stale = before.iter().all(|closure| !closure.current && closure.updates == round);
        let carried = before.iter().all(|closure| closure.current && closure.updates == round + 1);
        assert!(stale || (carried && super::on_disk()), "{text} : {before:?}");
        assert_eq!(count(&store, Entailment::Rdfs, types), expected, "{text}");
        assert_eq!(count(&store, Entailment::RhoDf, types), expected, "{text}");
        let fresh = store.entailment_stats();
        assert!(fresh.iter().all(|closure| closure.current && closure.updates == round + 1), "{text} : {fresh:?}");
    }
    // Ce que les triplets déduits ont coûté : fermetures calculées, mises à jour,
    // abandonnées. (Dans un magasin durable, le compte des fichiers écrits bouge, lui,
    // dès que le journal du magasin est tronqué : voir `saved`.)
    let effort = || {
        let activity = store.entailment_activity();
        (activity.computed, activity.updated, activity.abandoned)
    };
    let activity = effort();
    assert_eq!(activity, (computed, 12, 0));
    // Une écriture qui ne touche pas le graphe interrogé ne coûte rien : la fermeture
    // vaut telle quelle pour le nouvel état.
    store.update(&format!("{PREFIXES}INSERT DATA {{ GRAPH ex:ailleurs {{ ex:a rdf:type ex:C }} }}")).unwrap();
    assert_eq!(count(&store, Entailment::Rdfs, types), 0);
    assert_eq!(effort(), activity);
    // Pas davantage une transaction qui ne change que la forme du stockage.
    let everything = rows(&store, Entailment::RhoDf, "SELECT * WHERE { ?s ?p ?o }");
    store.optimize().unwrap();
    store.checkpoint().unwrap();
    assert_eq!(count(&store, Entailment::Rdfs, types), 0);
    assert_eq!(rows(&store, Entailment::RhoDf, "SELECT * WHERE { ?s ?p ?o }"), everything);
    assert_eq!(effort(), activity);
    assert!(store.entailment_stats().iter().all(|closure| closure.current));
    // Les clauses WHERE des mises à jour lisent les mêmes fermetures, mises à jour pour
    // l'état de travail de la transaction, sans rien recalculer non plus.
    let rdfs = UpdateOptions { entailment: Some(Entailment::Rdfs), ..UpdateOptions::default() };
    store
        .update_with(
            &format!(
                "{PREFIXES}INSERT DATA {{ ex:i ex:p ex:j }} ;
                 INSERT {{ ?x ex:vu true }} WHERE {{ ?x rdf:type ex:F }} ;
                 INSERT {{ ?x ex:revu true }} WHERE {{ ?x ex:vu true . ?x ex:q ?y }}"
            ),
            &rdfs,
        )
        .unwrap();
    assert_eq!(rows(&store, Entailment::Simple, "SELECT ?x WHERE { ?x ex:revu true }"), ["ex:i"]);
    let after = store.entailment_activity();
    assert_eq!((after.computed, after.abandoned, after.reloaded), (computed, 0, 0), "{after:?}");
    assert!(after.updated > activity.1);
}

/// Ce que la mise à jour ne sait pas faire, elle le laisse au calcul complet : un
/// graphe vidé d'un bloc, une trop grande part du graphe retirée, du vocabulaire qui
/// entre au dictionnaire, un graphe incohérent.
#[test]
fn writes_that_cannot_be_followed_recompute() {
    if engine() != EntailmentEngine::Incremental {
        return;
    }
    let data: String = (0..6000).map(|i| format!("ex:s{i} ex:p ex:o{} .\n", i % 7)).collect();
    let store = store_with(&format!("{data}ex:p rdfs:range ex:C . ex:x rdf:type ex:C ; ex:r \"texte\" ."));
    let members = "?x rdf:type ex:C";
    assert_eq!(count(&store, Entailment::RhoDf, members), 8);
    let expect = |text: &str, updated: u64, abandoned: u64, answers: usize| {
        let before = store.entailment_activity();
        store.update(&format!("{PREFIXES}{text}")).unwrap();
        assert_eq!(count(&store, Entailment::RhoDf, members), answers, "{text}");
        let after = store.entailment_activity();
        let recomputed = after.computed - before.computed;
        assert_eq!((after.updated - before.updated, after.abandoned - before.abandoned), (updated, abandoned), "{text}");
        assert_eq!(recomputed, 1 - updated, "{text}");
    };
    // Un retrait de quelques triplets : mise à jour.
    expect("DELETE DATA { ex:s0 ex:p ex:o0 . ex:s7 ex:p ex:o0 }", 1, 0, 8);
    // Presque tout le graphe : recalcul.
    expect("DELETE { ?s ex:p ?o } WHERE { ?s ex:p ?o . FILTER(?o != ex:o1) }", 0, 1, 2);
    expect("INSERT DATA { ex:t ex:p ex:o2 }", 1, 0, 3);
    // Le graphe par défaut vidé d'un bloc.
    expect("CLEAR DEFAULT", 0, 1, 0);
    expect("INSERT DATA { ex:p rdfs:range ex:C . ex:u ex:p ex:o3 }", 1, 0, 1);
    // rdfs:subClassOf entre au dictionnaire : sans effet sous ρdf… dont il est un mot.
    expect("INSERT DATA { ex:C rdfs:subClassOf ex:D }", 0, 1, 1);
    expect("INSERT DATA { ex:D rdfs:subClassOf ex:E }", 1, 0, 1);
}

/// La mémoire des triplets déduits reste plafonnée quand ils sont tenus à jour : les
/// fermetures successives d'un graphe partagent leur socle, et ce qui n'est plus lu est
/// rendu.
#[test]
fn maintained_closures_share_memory() {
    if engine() != EntailmentEngine::Incremental {
        return;
    }
    let data: String = (0..3000).map(|i| format!("ex:s{i} ex:p ex:o{i} .\n")).collect();
    let store = store_with(&data);
    let resources = "?s rdf:type rdfs:Resource . ?s ex:p ?o";
    assert_eq!(count(&store, Entailment::Rdfs, resources), 3000);
    let used = store.entailment_memory().0;
    // Cent petites écritures : la mémoire ne grossit que de ce qu'elles ajoutent.
    for round in 0..100 {
        store.update(&format!("{PREFIXES}INSERT DATA {{ ex:n{round} ex:p ex:m{round} }}")).unwrap();
        assert!(ask(&store, Entailment::Rdfs, &format!("ASK {{ ex:n{round} rdf:type rdfs:Resource . ex:m{round} rdf:type rdfs:Resource }}")));
    }
    assert_eq!(count(&store, Entailment::Rdfs, resources), 3100);
    let grown = store.entailment_memory().0;
    assert!(grown < used + used / 4, "{used} octets au départ, {grown} après cent écritures");
    assert_eq!(store.entailment_activity().computed, 1);
    // Assez d'ajouts pour que les couches soient fondues, plus d'une fois, dans un socle
    // neuf : les réponses restent justes, et l'ancien socle est rendu.
    for round in 0..60 {
        let batch: String = (0..150).map(|i| format!("ex:t{round}x{i} ex:p ex:u . ")).collect();
        store.update(&format!("{PREFIXES}INSERT DATA {{ {batch} }}")).unwrap();
        assert!(ask(&store, Entailment::Rdfs, &format!("ASK {{ ex:t{round}x0 rdf:type rdfs:Resource . ex:t{round}x149 rdf:type rdfs:Resource }}")));
    }
    let (triples, final_use) = (3100 + 150 * 60, store.entailment_memory().0);
    assert_eq!(count(&store, Entailment::Rdfs, resources), triples);
    // CI-L1 : 72 octets par triplet déduit — trois ordres de 24 octets —, à un huitième
    // près. Les triplets déduits sont comptés par les réponses : ce que `rdfs` rend de
    // plus que le graphe. Une copie du graphe, fût-ce d'un seul ordre, n'y tiendrait pas
    // (CI-L3).
    let entailed = (count(&store, Entailment::Rdfs, "?s ?p ?o") - triples) as u64;
    assert!(72 * entailed <= final_use && final_use < 72 * entailed * 9 / 8, "{final_use} octets pour {entailed} triplets déduits");
    let activity = store.entailment_activity();
    assert_eq!((activity.computed, activity.updated, activity.abandoned), (1, 160, 0));
}

/// Des lecteurs interrogent pendant qu'un écrivain modifie le graphe : chaque réponse
/// est celle d'un état que le magasin a eu, jamais un mélange.
#[test]
fn readers_see_whole_states_while_closures_are_maintained() {
    let store = store_with("ex:C rdfs:subClassOf ex:D . ex:p rdfs:domain ex:C . ex:a0 rdf:type ex:C ; ex:n 0 .");
    // Chaque transaction ajoute un membre et retire le précédent : il y en a toujours
    // exactement un, et son numéro est celui de l'état.
    let query = "SELECT ?x ?n WHERE { ?x rdf:type ex:D ; ex:n ?n }";
    assert_eq!(rows(&store, Entailment::Rdfs, query), ["ex:a0 \"0\"^^xsd:integer"]);
    let done = AtomicBool::new(false);
    let rounds = if crate::MODE == rusted_store::StorageMode::Memory { 300 } else { 60 };
    std::thread::scope(|scope| {
        for _ in 0..3 {
            let (store, done) = (&*store, &done);
            scope.spawn(move || {
                let mut last = 0;
                let mut finished = false;
                while !finished {
                    finished = done.load(Ordering::Acquire);
                    for regime in [Entailment::Rdfs, Entailment::RhoDf] {
                        let answers = rows(store, regime, query);
                        assert_eq!(answers.len(), 1, "{regime:?} : {answers:?}");
                        let (member, number) = answers[0].split_once(' ').unwrap();
                        let number: usize = number.trim_start_matches('"').split('"').next().unwrap().parse().unwrap();
                        assert_eq!(member, format!("ex:a{number}"));
                        // Le magasin n'est jamais vu revenir en arrière par un même lecteur.
                        assert!(number >= last, "{number} après {last}");
                        last = number;
                    }
                }
                assert_eq!(last, rounds);
            });
        }
        let (store, done) = (&*store, &done);
        scope.spawn(move || {
            struct Done<'a>(&'a AtomicBool);
            impl Drop for Done<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Release);
                }
            }
            let _done = Done(done);
            for round in 1..=rounds {
                let previous = round - 1;
                // Tantôt par le type, tantôt par le domaine de ex:p.
                let membership = if round % 2 == 0 { format!("ex:a{round} rdf:type ex:C") } else { format!("ex:a{round} ex:p ex:o") };
                store
                    .update(&format!(
                        "{PREFIXES}DELETE {{ ex:a{previous} ?p ?o }} WHERE {{ ex:a{previous} ?p ?o }} ;
                         INSERT DATA {{ {membership} . ex:a{round} ex:n {round} }}"
                    ))
                    .unwrap();
            }
        });
    });
    if engine() == EntailmentEngine::Incremental {
        let activity = store.entailment_activity();
        assert!(activity.updated > 0 && activity.abandoned == 0, "{activity:?}");
    }
}

/// EF-INF-ARR-01, -02, -04, -07 : le moteur arrière ne garde aucun triplet déduit. Ses
/// réponses sont celles de la référence, motif par motif ; d'un graphe il ne tient qu'un
/// relevé ; une écriture ne lui coûte rien ; et la fermeture entière n'est calculée que
/// pour la requête dont un motif la demande toute, puis rendue.
#[test]
fn the_backward_engine_keeps_no_entailed_triple() {
    const DATA: &str = "ex:Etudiant rdfs:subClassOf ex:Personne . ex:suit rdfs:domain ex:Etudiant ; rdfs:range ex:Cours .
        ex:encadre rdfs:subPropertyOf ex:connait . ex:ada a ex:Etudiant . ex:bob ex:suit ex:algebre . ex:eve ex:encadre ex:ada .";
    let store = store_under(EntailmentEngine::Backward, DATA, StoreOptions::default());
    let reference = store_under(EntailmentEngine::Reference, DATA, StoreOptions::default());
    let selective = [
        "SELECT ?x WHERE { ?x rdf:type ex:Personne }",
        "SELECT ?c WHERE { ex:bob rdf:type ?c }",
        "SELECT ?x ?y WHERE { ?x ex:connait ?y }",
        "SELECT ?x ?c WHERE { ?x ex:suit ?c . ?c rdf:type ex:Cours . ?x rdf:type ex:Personne }",
        "SELECT ?c WHERE { ?c rdfs:subClassOf ex:Personne }",
        "SELECT ?p ?o WHERE { ex:jamaisVu ?p ?o }",
    ];
    let alike = |queries: &[&str], context: &str| {
        for regime in [Entailment::Rdfs, Entailment::RhoDf, Entailment::Rdf] {
            for query in queries {
                assert_eq!(rows(&store, regime, query), rows(&reference, regime, query), "{context}, {regime:?} : {query}");
            }
        }
    };
    alike(&selective, "au départ");
    assert_eq!(rows(&store, Entailment::Rdfs, selective[0]), ["ex:ada", "ex:bob"]);
    // Aucun de ces motifs ne demande la fermeture : rien n'a été calculé, et il ne reste
    // des trois régimes qu'un relevé chacun — sans triplet déduit — et leurs bases.
    let proofs = store.entailment_proofs();
    assert_eq!((proofs.surveyed, proofs.escalated), (3, 0), "{proofs:?}");
    assert!(proofs.proved > 10, "{proofs:?}");
    assert_eq!(store.entailment_activity(), rusted_store::EntailmentActivity::default());
    let stats = store.entailment_stats();
    assert_eq!(stats.len(), 3);
    assert!(stats.iter().all(|survey| survey.proved && survey.current && survey.derived == 0 && survey.rounds == 0), "{stats:?}");
    let kept = store.entailment_memory().0;
    assert!(kept > 0 && kept < 64_000, "{kept} octets imputés");

    // Tous les triplets : il y faut la fermeture. Elle est calculée pour la requête…
    let everything = ["SELECT ?s ?p ?o WHERE { ?s ?p ?o }", "SELECT ?x WHERE { ?x rdf:type rdfs:Resource }"];
    for (rank, query) in everything.iter().enumerate() {
        assert_eq!(rows(&store, Entailment::Rdfs, query), rows(&reference, Entailment::Rdfs, query), "{query}");
        assert_eq!(store.entailment_proofs().escalated, rank as u64 + 1);
    }
    // … et rendue avec elle : la mémoire est celle d'avant, et rien n'a été recompté.
    assert_eq!(store.entailment_memory().0, kept);
    assert_eq!(store.entailment_proofs().surveyed, 3);
    assert_eq!(store.entailment_activity(), rusted_store::EntailmentActivity::default());

    // Une écriture : rien à tenir à jour. Les réponses suivent, données comme schéma,
    // ajouts comme retraits ; chaque état interrogé a son relevé.
    for (rank, change) in [
        "INSERT DATA { ex:zoe ex:suit ex:logique }",
        "INSERT DATA { ex:Personne rdfs:subClassOf ex:Agent . ex:connait rdfs:domain ex:Personne }",
        "DELETE DATA { ex:suit rdfs:domain ex:Etudiant }",
        "DELETE DATA { ex:ada a ex:Etudiant }",
        "INSERT { ?x a ex:Inscrit } WHERE { ?x ex:suit ?c }",
    ]
    .iter()
    .enumerate()
    {
        for store in [&*store, &*reference] {
            store.update_with(&format!("{PREFIXES}{change}"), &rusted_store::UpdateOptions { entailment: Some(Entailment::Rdfs), ..Default::default() }).unwrap();
        }
        alike(&selective, change);
        alike(&["SELECT ?x WHERE { ?x rdf:type ex:Agent }", "SELECT ?x WHERE { ?x rdf:type ex:Inscrit }"], change);
        assert_eq!(store.entailment_proofs().surveyed, 3 * (rank as u64 + 2), "{change}");
    }
    assert_eq!(rows(&store, Entailment::Rdfs, "SELECT ?x WHERE { ?x rdf:type ex:Inscrit }"), ["ex:bob", "ex:zoe"]);
    assert_eq!(store.entailment_activity(), rusted_store::EntailmentActivity::default());
    assert!(store.entailment_memory().0 < 64_000);

    // Un graphe incohérent est refusé, par la même contradiction que sous la référence.
    for store in [&*store, &*reference] {
        store.update(&format!("{PREFIXES}INSERT DATA {{ ex:nom rdfs:range rdf:langString . ex:ada ex:nom \"Ada\" }}")).unwrap();
    }
    let refusal = |store: &Store| match store.query_with(&format!("{PREFIXES}{}", selective[0]), &under(Entailment::Rdfs)) {
        Err(Error::Evaluation(EvalError::Inconsistent(message))) => message,
        other => panic!("refus attendu, obtenu {other:?}"),
    };
    assert_eq!(refusal(&store), refusal(&reference));
    assert!(refusal(&store).contains("\"Ada\""), "{}", refusal(&store));
    // ρdf ne connaît pas les types de données : il répond.
    assert_eq!(rows(&store, Entailment::RhoDf, selective[0]), rows(&reference, Entailment::RhoDf, selective[0]));
}
