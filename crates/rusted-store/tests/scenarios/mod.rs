//! Scénarios de bout en bout sur l'API publique, communs aux deux modes de stockage.
//!
//! Ce module est compilé deux fois : par `tests/store.rs` (mode mémoire) et par
//! `tests/store_on_disk.rs` (mode disque). Chacun fournit le mode essayé
//! (`crate::MODE`), la fabrique des magasins neufs (`crate::fresh_with`) et
//! l'ouverture d'un magasin durable (`crate::open`).

use rusted_store::{
    Error, EvalError, GraphName, Literal, LoadOptions, NamedNode, Quad, QueryOptions, QueryResults, RdfFormat,
    ResultSink, ResultsFormat, StorageError, StorageMode, Store, StoreOptions, Subject, Term,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

mod inference;
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Répertoire temporaire supprimé en fin de test.
pub(crate) struct TempDir(pub(crate) PathBuf);

impl TempDir {
    pub(crate) fn new(label: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("rusted-store-{label}-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Magasin neuf d'un scénario. En mode disque, son répertoire disparaît avec lui, et
/// la fin du scénario vérifie qu'aucune lecture de fichier n'a échoué.
pub(crate) struct Fresh {
    store: Store,
    _directory: Option<TempDir>,
}

impl Fresh {
    pub(crate) fn new(store: Store, directory: Option<TempDir>) -> Self {
        Self { store, _directory: directory }
    }
}

impl std::ops::Deref for Fresh {
    type Target = Store;

    fn deref(&self) -> &Store {
        &self.store
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.store.health().expect("une lecture de fichier a échoué pendant le scénario");
        }
    }
}

/// Magasin neuf, dans le mode essayé.
fn fresh() -> Fresh {
    crate::fresh_with(StoreOptions::default())
}

fn on_disk() -> bool {
    crate::MODE == StorageMode::Disk
}

fn iri(name: &str) -> NamedNode {
    NamedNode::new(format!("http://example.org/{name}")).unwrap()
}

fn quad(s: &str, p: &str, o: Term, graph: Option<&str>) -> Quad {
    Quad {
        subject: Subject::NamedNode(iri(s)),
        predicate: iri(p),
        object: o,
        graph_name: graph.map_or(GraphName::DefaultGraph, |g| GraphName::NamedNode(iri(g))),
    }
}

/// Lignes d'un `SELECT`, chaque terme en syntaxe N-Triples (vide si non lié).
fn select(store: &Store, query: &str) -> Vec<Vec<String>> {
    match store.query(query).unwrap() {
        QueryResults::Solutions { rows, .. } => rows
            .into_iter()
            .map(|row| row.into_iter().map(|term| term.map_or(String::new(), |t| t.to_string())).collect())
            .collect(),
        other => panic!("solutions attendues, obtenu {other:?}"),
    }
}

fn ask(store: &Store, query: &str) -> bool {
    match store.query(query).unwrap() {
        QueryResults::Boolean(value) => value,
        other => panic!("booléen attendu, obtenu {other:?}"),
    }
}

/// Contenu complet, en N-Quads triés.
fn content(store: &Store) -> Vec<String> {
    let mut out = Vec::new();
    store.dump(&mut out, RdfFormat::NQuads, None).unwrap();
    let mut lines: Vec<String> = String::from_utf8(out).unwrap().lines().map(str::to_owned).collect();
    lines.sort();
    lines
}

const PREFIX: &str = "PREFIX : <http://example.org/> ";

const SAMPLE: &str = r#"
@prefix : <http://example.org/> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
:alice :name "Alice"@fr ; :age 30 ; :knows :bob , :carol .
:bob :name "Bob" ; :age 25 ; :knows :carol .
:carol :name "Carol"@en--ltr ; :height "1.70"^^xsd:decimal .
:alice :says <<( :bob :age 25 )>> .
<< :bob :knows :carol ~ :r1 >> :since 2020 .
"#;

#[test]
fn load_query_update() {
    let store = fresh();
    assert!(store.is_empty());
    let report = store.load_str(SAMPLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
    assert_eq!((report.read, report.added), (12, 12));
    assert_eq!(store.len(), 12);
    // Recharger le même document n'ajoute rien (aucun nœud anonyme ici).
    assert_eq!(store.load_str(SAMPLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap().added, 0);

    assert_eq!(
        select(&store, &format!("{PREFIX} SELECT ?n WHERE {{ ?p :age ?a ; :name ?n }} ORDER BY ?a")),
        [["\"Bob\""], ["\"Alice\"@fr"]]
    );
    assert_eq!(
        select(&store, &format!("{PREFIX} SELECT (COUNT(*) AS ?c) (SUM(?a) AS ?s) WHERE {{ ?p :age ?a }}")),
        [["\"2\"^^<http://www.w3.org/2001/XMLSchema#integer>", "\"55\"^^<http://www.w3.org/2001/XMLSchema#integer>"]]
    );
    // RDF 1.2 : termes-triplets, réificateurs, direction de base.
    assert_eq!(
        select(&store, &format!("{PREFIX} SELECT ?who ?v WHERE {{ ?who :says <<( :bob :age ?v )>> }}")),
        [["<http://example.org/alice>", "\"25\"^^<http://www.w3.org/2001/XMLSchema#integer>"]]
    );
    assert_eq!(
        select(&store, &format!("{PREFIX} SELECT ?r ?y WHERE {{ << :bob :knows :carol ~ ?r >> :since ?y }}")),
        [["<http://example.org/r1>", "\"2020\"^^<http://www.w3.org/2001/XMLSchema#integer>"]]
    );
    assert_eq!(
        select(&store, &format!("{PREFIX} SELECT (LANGDIR(?n) AS ?d) WHERE {{ :carol :name ?n }}")),
        [["\"ltr\""]]
    );
    assert!(ask(&store, &format!("{PREFIX} ASK {{ :alice :knows+ :carol }}")));
    assert!(!ask(&store, &format!("{PREFIX} ASK {{ :carol :knows ?x }}")));

    store
        .update(&format!(
            "{PREFIX} DELETE {{ ?p :age ?a }} INSERT {{ GRAPH :ages {{ ?p :age ?b }} }} WHERE {{ ?p :age ?a BIND(?a + 1 AS ?b) }}"
        ))
        .unwrap();
    assert!(!ask(&store, &format!("{PREFIX} ASK {{ ?p :age ?a }}")));
    assert_eq!(
        select(&store, &format!("{PREFIX} SELECT ?a WHERE {{ GRAPH :ages {{ ?p :age ?a }} }} ORDER BY ?a")),
        [
            ["\"26\"^^<http://www.w3.org/2001/XMLSchema#integer>"],
            ["\"31\"^^<http://www.w3.org/2001/XMLSchema#integer>"]
        ]
    );
    assert_eq!(store.named_graphs(), [GraphName::NamedNode(iri("ages"))]);

    match store.query(&format!("{PREFIX} CONSTRUCT {{ ?b :knownBy ?a }} WHERE {{ ?a :knows ?b }}")).unwrap() {
        QueryResults::Graph(triples) => assert_eq!(triples.len(), 3),
        other => panic!("graphe attendu, obtenu {other:?}"),
    }
}

#[test]
fn elementary_access() {
    let store = fresh();
    let a = quad("s", "p", Term::NamedNode(iri("o")), None);
    let b = quad("s", "p", Term::Literal(Literal::new_simple("texte")), Some("g"));
    let c = quad("s2", "q", Term::Literal(Literal::new_lang("mot", "FR").unwrap()), Some("g"));
    assert!(store.insert(&a).unwrap());
    assert!(!store.insert(&a).unwrap(), "un quad présent n'est pas ajouté deux fois");
    assert_eq!(store.extend([&a, &b, &c]).unwrap(), 2);
    assert_eq!(store.len(), 3);
    assert!(store.contains(&a) && store.contains(&b) && store.contains(&c));
    assert!(!store.contains(&quad("s", "p", Term::NamedNode(iri("o")), Some("g"))));
    assert!(!store.contains(&quad("inconnu", "p", Term::NamedNode(iri("o")), None)));

    let s = Subject::NamedNode(iri("s"));
    let g = GraphName::NamedNode(iri("g"));
    assert_eq!(store.quads_matching(None, None, None, None).len(), 3);
    assert_eq!(store.quads_matching(Some(&s), None, None, None).len(), 2);
    assert_eq!(store.quads_matching(Some(&s), None, None, Some(&GraphName::DefaultGraph)), [a.clone()]);
    assert_eq!(store.quads_matching(None, Some(&iri("q")), None, Some(&g)), [c.clone()]);
    assert_eq!(store.quads_matching(None, None, Some(&Term::Literal(Literal::new_simple("texte"))), None), [b.clone()]);
    assert!(store.quads_matching(None, Some(&iri("absent")), None, None).is_empty());
    assert!(store.quads_matching(None, None, None, Some(&GraphName::NamedNode(iri("absent")))).is_empty());

    assert!(store.remove(&b).unwrap());
    assert!(!store.remove(&b).unwrap());
    assert!(!store.remove(&quad("jamais", "vu", Term::NamedNode(iri("o")), None)).unwrap());
    assert_eq!(store.len(), 2);
    let stats = store.stats();
    assert_eq!((stats.default_graph_triples, stats.named_graph_quads, stats.named_graphs), (1, 1, 1));
    assert_eq!(stats.persistent, on_disk(), "un magasin sans répertoire n'est durable qu'en mode disque");
    assert_eq!(stats.storage, crate::MODE);
    assert_eq!(stats.disk.is_some(), on_disk());
    assert!(stats.index_bytes > 0);
    store.clear().unwrap();
    assert!(store.is_empty() && store.named_graphs().is_empty());
}

#[test]
fn line_formats_fast_and_general_paths() {
    let store = fresh();
    let document = concat!(
        "# commentaire\n",
        "<http://example.org/a> <http://example.org/p> <http://example.org/b> .\r\n",
        "<http://example.org/a> <http://example.org/p> \"simple\" .\n",
        "<http://example.org/a> <http://example.org/p> \"chat\"@fr .\n",
        "<http://example.org/a> <http://example.org/p> \"cat\"@EN-gb .\n",
        "<http://example.org/a> <http://example.org/p> \"12\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        "<http://example.org/a> <http://example.org/p> \"saut\\nde ligne \\u00E9\" .\n",
        "_:x <http://example.org/p> _:y .\n",
        "\n",
        "<http://example.org/a> <http://example.org/q> <<( _:x <http://example.org/p> \"z\"@ar--rtl )>> .\n",
        "<http://example.org/a>\t<http://example.org/p>\t\"tab\"  .  # fin\n",
        "_:y <http://example.org/p> \"dernier, sans fin de ligne\" ."
    );
    let report = store.load_str(document, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
    assert_eq!((report.read, report.added), (10, 10));
    let p = "<http://example.org/p>";
    assert!(ask(&store, &format!("ASK {{ <http://example.org/a> {p} \"cat\"@en-gb, \"chat\"@fr, 12, \"saut\\nde ligne é\", \"tab\" }}")));
    // Les deux lignes en `_:x` et `_:y`, lues par des chemins différents, partagent
    // leurs nœuds anonymes.
    assert!(ask(&store, &format!("ASK {{ ?x {p} ?y . ?y {p} \"dernier, sans fin de ligne\" . ?a <http://example.org/q> <<( ?x {p} \"z\"@ar--rtl )>> }}")));
    // Un second chargement du même document crée d'autres nœuds anonymes.
    let report = store.load_str(document, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
    assert_eq!((report.read, report.added), (10, 3));
    assert_eq!(select(&store, &format!("SELECT (COUNT(DISTINCT ?x) AS ?c) WHERE {{ ?x {p} ?y FILTER isBlank(?x) FILTER isBlank(?y) }}")), [[
        "\"2\"^^<http://www.w3.org/2001/XMLSchema#integer>"
    ]]);

    // N-Quads, avec graphe de destination pour les triplets sans graphe.
    let quads = concat!(
        "<http://example.org/s> <http://example.org/p> \"dans g1\" <http://example.org/g1> .\n",
        "<http://example.org/s> <http://example.org/p> \"sans graphe\" .\n",
        "<http://example.org/s> <http://example.org/p> \"\\u00E9chapp\\u00E9\" <http://example.org/g1> .\n",
    );
    let store = fresh();
    let options = LoadOptions { graph: Some(GraphName::NamedNode(iri("cible"))), ..LoadOptions::default() };
    store.load_str(quads, RdfFormat::NQuads, &options).unwrap();
    assert_eq!(
        content(&store),
        [
            "<http://example.org/s> <http://example.org/p> \"dans g1\" <http://example.org/g1> .",
            "<http://example.org/s> <http://example.org/p> \"sans graphe\" <http://example.org/cible> .",
            "<http://example.org/s> <http://example.org/p> \"échappé\" <http://example.org/g1> .",
        ]
    );
    // Un quad dans un document N-Triples est une erreur.
    assert!(matches!(store.load_str(quads, RdfFormat::NTriples, &LoadOptions::default()), Err(Error::Syntax(_))));
}

#[test]
fn invalid_documents_change_nothing() {
    let store = fresh();
    store.load_str(SAMPLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
    let before = content(&store);
    // L'erreur est à la dernière ligne : tout ce qui précède a déjà été lu.
    let mut lines: String = (0..10_000).map(|i| format!("<http://example.org/s{i}> <http://example.org/p> \"{i}\" .\n")).collect();
    lines.push_str("<http://example.org/s> <http://example.org/p> \"non terminé .\n");
    match store.load_str(&lines, RdfFormat::NTriples, &LoadOptions::default()) {
        Err(Error::Syntax(e)) => assert_eq!(e.line, 10_001, "{e}"),
        other => panic!("erreur de syntaxe attendue, obtenu {other:?}"),
    }
    assert_eq!(content(&store), before);
    for (document, format) in [
        ("@prefix : <http://example.org/> . :a :b :c . :a :b", RdfFormat::Turtle),
        ("<http://example.org/a> <http://example.org/b> <http://example.org/c> <http://example.org/g> . oups", RdfFormat::NQuads),
        ("@prefix : <http://example.org/> . :g { :a :b :c ", RdfFormat::TriG),
        ("<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description>", RdfFormat::RdfXml),
    ] {
        assert!(matches!(store.load_str(document, format, &LoadOptions::default()), Err(Error::Syntax(_))), "{format:?}");
        assert_eq!(content(&store), before, "{format:?}");
    }
    // Octets hors UTF-8.
    let bytes: &[u8] = b"<http://example.org/a> <http://example.org/b> \"\xFF\" .\n";
    assert!(matches!(store.load_read(bytes, RdfFormat::NTriples, &LoadOptions::default()), Err(Error::Syntax(_))));
    assert!(matches!(store.load_read(bytes, RdfFormat::Turtle, &LoadOptions::default()), Err(Error::Syntax(_))));
    assert_eq!(content(&store), before);
}

#[test]
fn dump_round_trips() {
    let store = fresh();
    store.load_str(SAMPLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
    store
        .update(&format!(
            "{PREFIX} INSERT DATA {{ GRAPH :g1 {{ :x :p \"a\\\"b\\\\c\\nd\" , 1.5e0 , true , \"x\"^^:dt }} GRAPH :g2 {{ :x :p <<( :x :p <<( :y :q \"z\"@fr )>> )>> }} }}"
        ))
        .unwrap();
    let expected = content(&store);
    assert_eq!(expected.len(), 17);
    // Formats à graphes nommés : le jeu de données entier.
    for format in [RdfFormat::NQuads, RdfFormat::TriG] {
        let mut out = Vec::new();
        store.dump(&mut out, format, None).unwrap();
        let copy = fresh();
        copy.load_read(out.as_slice(), format, &LoadOptions::default()).unwrap();
        assert_eq!(content(&copy), expected, "{format:?}\n{}", String::from_utf8_lossy(&out));
    }
    // Formats de graphe : un graphe à la fois.
    for format in [RdfFormat::NTriples, RdfFormat::Turtle] {
        let copy = fresh();
        for graph in [GraphName::DefaultGraph, GraphName::NamedNode(iri("g1")), GraphName::NamedNode(iri("g2"))] {
            let mut out = Vec::new();
            store.dump(&mut out, format, Some(&graph)).unwrap();
            let options = LoadOptions { graph: Some(graph), ..LoadOptions::default() };
            copy.load_read(out.as_slice(), format, &options).unwrap();
        }
        assert_eq!(content(&copy), expected, "{format:?}");
        // Sans graphe désigné : le seul graphe par défaut.
        let mut out = Vec::new();
        store.dump(&mut out, format, None).unwrap();
        let copy = fresh();
        copy.load_read(out.as_slice(), format, &LoadOptions::default()).unwrap();
        assert_eq!(copy.len(), 12, "{format:?}");
    }
    // Un graphe inconnu est vide ; RDF/XML ne s'écrit pas.
    let mut out = Vec::new();
    store.dump(&mut out, RdfFormat::NTriples, Some(&GraphName::NamedNode(iri("absent")))).unwrap();
    assert!(out.is_empty());
    assert!(matches!(store.dump(&mut out, RdfFormat::RdfXml, None), Err(Error::UnsupportedFormat(_))));
    assert!(out.is_empty());
}

#[test]
fn blank_nodes_survive_a_round_trip() {
    let store = fresh();
    store
        .load_str(
            "@prefix : <http://example.org/> . :a :p [ :q 1 ; :r ( 1 2 ) ] . _:b :p _:b . [] :p :a .",
            RdfFormat::Turtle,
            &LoadOptions::default(),
        )
        .unwrap();
    let shape = |store: &Store| {
        select(
            store,
            &format!("{PREFIX} SELECT (COUNT(*) AS ?n) (COUNT(DISTINCT ?s) AS ?subjects) WHERE {{ ?s ?p ?o FILTER isBlank(?s) }}"),
        )
    };
    let mut out = Vec::new();
    store.dump(&mut out, RdfFormat::Turtle, None).unwrap();
    let copy = fresh();
    copy.load_read(out.as_slice(), RdfFormat::Turtle, &LoadOptions::default()).unwrap();
    assert_eq!(copy.len(), store.len());
    assert_eq!(shape(&copy), shape(&store));
    assert!(ask(&copy, &format!("{PREFIX} ASK {{ :a :p [ :q 1 ; :r ( 1 2 ) ] . ?b :p ?b . [] :p :a }}")));
}

#[test]
fn results_are_written_in_standard_formats() {
    let store = fresh();
    store.load_str(SAMPLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
    let query = format!("{PREFIX} SELECT ?n WHERE {{ :alice :name ?n }}");
    let options = QueryOptions::default();
    let text = |format| String::from_utf8(store.query_to_results(&query, &options, format, Vec::new()).unwrap()).unwrap();
    assert_eq!(text(ResultsFormat::Csv), "n\r\nAlice\r\n");
    assert_eq!(text(ResultsFormat::Tsv), "?n\n\"Alice\"@fr\n");
    assert!(text(ResultsFormat::Json).contains("\"xml:lang\":\"fr\""));
    assert!(text(ResultsFormat::Xml).contains("<literal xml:lang=\"fr\">Alice</literal>"));
    let mut out = Vec::new();
    store
        .query_to_graph(&format!("{PREFIX} CONSTRUCT WHERE {{ :bob :age ?a }}"), &options, RdfFormat::NTriples, &mut out)
        .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "<http://example.org/bob> <http://example.org/age> \"25\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
    );
    // Un SELECT ne s'écrit pas dans un format de graphe, ni l'inverse.
    assert!(store.query_to_graph(&query, &options, RdfFormat::Turtle, Vec::new()).is_err());
    assert!(store.query_to_results("CONSTRUCT WHERE { ?s ?p ?o }", &options, ResultsFormat::Json, Vec::new()).is_err());
    assert!(matches!(
        store.query_to_graph("CONSTRUCT WHERE { ?s ?p ?o }", &options, RdfFormat::RdfXml, Vec::new()),
        Err(Error::UnsupportedFormat(_))
    ));
}

#[test]
fn errors_are_typed() {
    let store = fresh();
    assert!(matches!(store.query("SELECT * WHERE { ?s ?p }"), Err(Error::Syntax(_))));
    assert!(matches!(store.update("INSERT DATA { ?s <http://example.org/p> 1 }"), Err(Error::Syntax(_))));
    assert!(matches!(
        store.query("SELECT (<http://example.org/inconnue>(1) AS ?x) WHERE {}"),
        Err(Error::Evaluation(EvalError::Unsupported(_)))
    ));
    assert!(matches!(store.load_path("/chemin/absent.ttl", &LoadOptions::default()), Err(Error::Io(_))));
    assert!(matches!(store.load_path("/chemin/sans-extension", &LoadOptions::default()), Err(Error::UnsupportedFormat(_))));
}

#[test]
fn updates_are_atomic() {
    let store = fresh();
    store.update(&format!("{PREFIX} INSERT DATA {{ :a :p 1 }}")).unwrap();
    let before = content(&store);
    // La seconde opération échoue : la première ne doit pas subsister.
    let result = store.update(&format!("{PREFIX} INSERT DATA {{ :a :p 2 }} ; DROP GRAPH :absent"));
    assert!(matches!(result, Err(Error::Evaluation(EvalError::Update(_)))), "{result:?}");
    assert_eq!(content(&store), before);
    store.update(&format!("{PREFIX} INSERT DATA {{ :a :p 2 }} ; DROP SILENT GRAPH :absent")).unwrap();
    assert_eq!(store.len(), 2);
    // Chaque opération voit l'effet des précédentes.
    store
        .update(&format!(
            "{PREFIX} INSERT DATA {{ :a :q 10 }} ; INSERT {{ :a :r ?v }} WHERE {{ :a :q ?v }} ; DELETE WHERE {{ :a :q ?v }}"
        ))
        .unwrap();
    assert_eq!(select(&store, &format!("{PREFIX} SELECT ?p ?v WHERE {{ :a ?p ?v FILTER(?p != :p) }}")), [[
        "<http://example.org/r>",
        "\"10\"^^<http://www.w3.org/2001/XMLSchema#integer>"
    ]]);
}

/// `COPY`, `MOVE` et `ADD` sur des graphes de plusieurs centaines de triplets, suivis
/// sur un modèle. En mode disque, sous les réglages d'essai, chaque transfert traverse
/// des centaines de lots et de fusions pendant que le graphe source est lu : la source
/// n'est pas tenue en mémoire, elle est parcourue pendant que la destination s'écrit.
#[test]
fn graph_transfers_of_any_size() {
    use std::collections::{BTreeMap, BTreeSet};
    /// Contenu attendu : triplets (en N-Triples, sans le point) de chaque graphe ; la clé
    /// vide est le graphe par défaut. Un graphe nommé vide existe tant qu'il a une clé.
    type Model = BTreeMap<&'static str, BTreeSet<String>>;
    fn triples(range: std::ops::Range<usize>, step: usize) -> BTreeSet<String> {
        range
            .step_by(step)
            .map(|i| format!("<http://example.org/s{}> <http://example.org/p{}> \"v{i}\"", i % 61, i % 7))
            .collect()
    }
    fn lines(model: &Model) -> Vec<String> {
        let mut lines: Vec<String> = model
            .iter()
            .flat_map(|(graph, triples)| {
                triples.iter().map(move |triple| match *graph {
                    "" => format!("{triple} ."),
                    name => format!("{triple} <http://example.org/{name}> ."),
                })
            })
            .collect();
        lines.sort();
        lines
    }
    fn check(store: &Store, model: &Model, step: &str) {
        let (found, expected) = (content(store), lines(model));
        assert_eq!(found.len(), expected.len(), "{step}");
        assert!(found == expected, "{step} : contenus différents");
        assert_eq!(store.len(), expected.len(), "{step}");
        let mut graphs: Vec<String> = store.named_graphs().iter().map(ToString::to_string).collect();
        graphs.sort();
        let named: Vec<String> =
            model.keys().filter(|name| !name.is_empty()).map(|name| format!("<http://example.org/{name}>")).collect();
        assert_eq!(graphs, named, "{step}");
    }

    let mut model = Model::new();
    model.insert("", triples(0..700, 1));
    model.insert("a", triples(300..1100, 1));
    model.insert("b", triples(0..1500, 5));
    let store = fresh();
    store.load_str(&lines(&model).join("\n"), RdfFormat::NQuads, &LoadOptions::default()).unwrap();
    store.update(&format!("{PREFIX} CREATE GRAPH :vide")).unwrap();
    model.insert("vide", BTreeSet::new());
    check(&store, &model, "chargement");
    assert_eq!(store.len(), 700 + 800 + 300);
    let run = |update: &str| store.update(&format!("{PREFIX} {update}"));

    // ADD : la destination garde son contenu ; 400 triplets y sont déjà.
    run("ADD DEFAULT TO :a").unwrap();
    let default = model[""].clone();
    model.get_mut("a").unwrap().extend(default);
    check(&store, &model, "ADD DEFAULT TO :a");
    assert_eq!(model["a"].len(), 1100);

    // COPY vers un graphe neuf, puis vers un graphe déjà rempli, dont rien ne reste.
    run("COPY :b TO :c").unwrap();
    model.insert("c", model["b"].clone());
    check(&store, &model, "COPY :b TO :c");
    run("COPY :a TO :b").unwrap();
    model.insert("b", model["a"].clone());
    check(&store, &model, "COPY :a TO :b");

    // MOVE : la source disparaît (un graphe nommé), ou se vide (le graphe par défaut).
    run("MOVE :c TO DEFAULT").unwrap();
    let moved = model.remove("c").unwrap();
    model.insert("", moved);
    check(&store, &model, "MOVE :c TO DEFAULT");
    run("MOVE DEFAULT TO :e").unwrap();
    let moved = std::mem::take(model.get_mut("").unwrap());
    model.insert("e", moved);
    check(&store, &model, "MOVE DEFAULT TO :e");
    assert_eq!(model["e"].len(), 300);

    // Source vide : ADD ne change rien ; COPY crée ou vide la destination.
    run("ADD :vide TO :e ; COPY :vide TO :f ; COPY :vide TO :b").unwrap();
    model.insert("f", BTreeSet::new());
    model.insert("b", BTreeSet::new());
    check(&store, &model, "source vide");

    // Un graphe transféré sur lui-même est inchangé.
    run("COPY :a TO :a ; MOVE :a TO :a ; ADD :a TO :a ; MOVE DEFAULT TO DEFAULT").unwrap();
    check(&store, &model, "source et destination identiques");

    // Une source absente est une erreur, qui ne change rien.
    for update in ["COPY :absent TO :a", "MOVE :absent TO :a", "ADD :absent TO :a"] {
        let result = run(update);
        assert!(matches!(result, Err(Error::Evaluation(EvalError::Update(_)))), "{update} : {result:?}");
        check(&store, &model, update);
    }

    // Plusieurs transferts dans une transaction : chacun voit l'effet des précédents.
    run("COPY :a TO :g1 ; ADD :e TO :g1 ; MOVE :g1 TO :g2 ; ADD :g2 TO DEFAULT").unwrap();
    let union: BTreeSet<String> = model["a"].union(&model["e"]).cloned().collect();
    // Les 220 multiples de 5 inférieurs à 1100 sont dans les deux graphes.
    assert_eq!(union.len(), 1100 + 300 - 220);
    model.insert("g2", union.clone());
    model.insert("", union);
    check(&store, &model, "transferts enchaînés");

    // Une transaction qui échoue après un transfert n'en laisse rien.
    let result = run("MOVE :a TO :h ; COPY :g2 TO :e ; DROP GRAPH :absent");
    assert!(matches!(result, Err(Error::Evaluation(EvalError::Update(_)))), "{result:?}");
    check(&store, &model, "transaction abandonnée");
    if on_disk() {
        let disk = store.stats().disk.expect("mesures du mode disque");
        assert!(disk.max_levels >= 3, "{disk:?}");
    }
}

#[test]
fn load_operation_needs_permission() {
    let dir = TempDir::new("load");
    let file = dir.0.join("données.ttl");
    std::fs::write(&file, "<a> <p> <b> , \"x\" .").unwrap();
    let iri = rusted_store::remote::file_iri(&file).unwrap();

    let closed = fresh();
    assert!(matches!(closed.update(&format!("LOAD <{iri}>")), Err(Error::Evaluation(EvalError::Update(_)))));
    closed.update(&format!("LOAD SILENT <{iri}>")).unwrap();
    assert!(closed.is_empty());

    let open = crate::fresh_with(StoreOptions { allow_file_load: true, ..StoreOptions::default() });
    open.update(&format!("LOAD <{iri}> ; LOAD <{iri}> INTO GRAPH <http://example.org/g>")).unwrap();
    assert_eq!(open.len(), 4);
    // Les IRI relatives du document sont résolues par rapport à son adresse.
    let base = iri.rsplit_once('/').unwrap().0;
    assert!(ask(&open, &format!("ASK {{ <{base}/a> <{base}/p> <{base}/b> . GRAPH <http://example.org/g> {{ <{base}/a> <{base}/p> \"x\" }} }}")));
    assert!(open.update("LOAD <file:///fichier/absent.ttl>").is_err());
    // Chargement direct d'un fichier : même résolution des IRI relatives.
    let direct = fresh();
    assert_eq!(direct.load_path(&file, &LoadOptions::default()).unwrap().added, 2);
    assert_eq!(content(&direct), {
        let mut out = Vec::new();
        open.dump(&mut out, RdfFormat::NTriples, None).unwrap();
        let mut lines: Vec<String> = String::from_utf8(out).unwrap().lines().map(str::to_owned).collect();
        lines.sort();
        lines
    });
}

#[test]
fn persistent_store_survives_reopening() {
    let dir = TempDir::new("persistent");
    let expected = {
        let store = crate::open(&dir.0).unwrap();
        assert!(store.stats().persistent);
        assert_eq!(store.storage_mode(), crate::MODE);
        store.load_str(SAMPLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
        store.update(&format!("{PREFIX} INSERT DATA {{ GRAPH :g {{ :a :b _:x . _:x :c \"d\"@fr--rtl }} }} ; CREATE GRAPH :vide")).unwrap();
        store.update(&format!("{PREFIX} DELETE WHERE {{ :alice :age ?a }}")).unwrap();
        // Un second magasin sur le même répertoire est refusé tant que le premier vit.
        assert!(matches!(Store::open(&dir.0), Err(Error::Storage(StorageError::Locked(_)))));
        (content(&store), store.named_graphs().len())
    };
    assert_eq!(expected.1, 2);
    assert_eq!(Store::storage_mode_of(&dir.0), Some(crate::MODE));
    {
        let store = crate::open(&dir.0).unwrap();
        assert_eq!((content(&store), store.named_graphs().len()), expected);
        assert!(ask(&store, &format!("{PREFIX} ASK {{ GRAPH :g {{ :a :b ?x . ?x :c \"d\"@fr--rtl }} }}")));
        // Point de contrôle, puis nouvelles transactions dans le journal.
        assert!(store.checkpoint().unwrap());
        store.update(&format!("{PREFIX} INSERT DATA {{ :après :le :point }} ; DROP GRAPH :vide")).unwrap();
    }
    let store = crate::open(&dir.0).unwrap();
    assert_eq!(store.len(), expected.0.len() + 1);
    assert_eq!(store.named_graphs(), [GraphName::NamedNode(iri("g"))]);
    assert!(ask(&store, &format!("{PREFIX} ASK {{ :après :le :point . :bob :age 25 }}")));
    // Un nœud anonyme créé après la reprise ne se confond pas avec un ancien.
    store.update(&format!("{PREFIX} INSERT DATA {{ GRAPH :g {{ :a :b _:x }} }}")).unwrap();
    assert_eq!(
        select(&store, &format!("{PREFIX} SELECT (COUNT(?x) AS ?c) WHERE {{ GRAPH :g {{ :a :b ?x }} }}")),
        [["\"2\"^^<http://www.w3.org/2001/XMLSchema#integer>"]]
    );
    store.health().unwrap();
    assert!(!Store::new().checkpoint().unwrap(), "un magasin en mémoire n'a pas de point de contrôle");
}

#[test]
fn large_load_is_durable() {
    // Mode mémoire — plus d'un million de modifications : la validation écrit un point
    // de contrôle au lieu d'un enregistrement de journal. Mode disque — les réglages
    // de l'exécutable sous le plus petit budget : le chargement dépasse de loin ce que
    // le journal accepte (8 192 quads), il est validé par le manifeste, et ses données
    // sont dans les fichiers d'index.
    let dir = TempDir::new("bulk");
    let count = 1_100_000;
    let options = || StoreOptions {
        sync: false,
        storage: Some(crate::MODE),
        storage_memory: rusted_store::MIN_STORAGE_MEMORY,
        ..StoreOptions::default()
    };
    let mut document = String::with_capacity(count * 70);
    for i in 0..count {
        document.push_str(&format!("<http://example.org/s{}> <http://example.org/p{}> \"{i}\" .\n", i % 1000, i % 7));
    }
    {
        let store = Store::open_with(&dir.0, options()).unwrap();
        let report = store.load_str(&document, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
        assert_eq!((report.read, report.added), (count as u64, count as u64));
        assert!(dir.0.join(if on_disk() { "MANIFEST" } else { "checkpoint.bin" }).exists());
        if let Some(disk) = store.stats().disk {
            assert!(disk.run_files >= 4 && disk.file_bytes > 4 << 20, "{disk:?}");
        }
    }
    // Sans mode imposé, l'ouverture reconnaît celui du répertoire.
    let store = Store::open(&dir.0).unwrap();
    assert_eq!(store.storage_mode(), crate::MODE);
    assert_eq!(store.len(), count);
    // Les sujets reviennent tous les 1 000 triplets, les prédicats tous les 7 : la
    // paire (s7, p0) revient tous les 7 000, à partir du rang 7.
    let expected = (0..count).filter(|i| i % 1000 == 7 && i % 7 == 0).count();
    assert_eq!(expected, 158);
    assert_eq!(
        select(&store, "SELECT (COUNT(*) AS ?c) WHERE { <http://example.org/s7> <http://example.org/p0> ?o }"),
        [[format!("\"{expected}\"^^<http://www.w3.org/2001/XMLSchema#integer>")]]
    );
    let last = count - 1;
    assert!(ask(&store, &format!("ASK {{ <http://example.org/s{}> <http://example.org/p{}> \"{last}\" }}", last % 1000, last % 7)));
    store.health().unwrap();
}

/// Puits qui modifie le magasin pendant qu'une requête le parcourt.
struct WritingSink {
    store: Store,
    seen: usize,
}

impl ResultSink for WritingSink {
    fn start_solutions(&mut self, _: &[String]) -> Result<(), EvalError> {
        Ok(())
    }

    fn solution(&mut self, _: &rusted_storage::TermDict<'_>, _: &[u64]) -> Result<bool, EvalError> {
        self.seen += 1;
        let object = Term::Literal(Literal::new_simple(format!("ajout {}", self.seen)));
        self.store.insert(&quad("pendant", "p", object, None)).unwrap();
        Ok(true)
    }

    fn boolean(&mut self, _: bool) -> Result<(), EvalError> {
        Ok(())
    }

    fn start_graph(&mut self) -> Result<(), EvalError> {
        Ok(())
    }

    fn triple(&mut self, _: &rusted_storage::TermDict<'_>, _: [u64; 3]) -> Result<bool, EvalError> {
        Ok(true)
    }

    fn finish(&mut self) -> Result<(), EvalError> {
        Ok(())
    }
}

#[test]
fn a_query_reads_a_snapshot() {
    let store = fresh();
    for i in 0..50 {
        store.insert(&quad("avant", "p", Term::Literal(Literal::new_simple(i.to_string())), None)).unwrap();
    }
    // Chaque solution déclenche une écriture : la requête ne doit ni se bloquer ni
    // voir ces écritures.
    let query = rusted_store::parse_query("SELECT * WHERE { ?s <http://example.org/p> ?o }", None).unwrap();
    let mut sink = WritingSink { store: store.clone(), seen: 0 };
    store.evaluate_query(&query, &QueryOptions::default(), &mut sink).unwrap();
    assert_eq!(sink.seen, 50);
    assert_eq!(store.len(), 100);
}

#[test]
fn concurrent_readers_see_whole_transactions() {
    let store = fresh();
    let stop = AtomicBool::new(false);
    let observations = AtomicUsize::new(0);
    let mut rounds = 0;
    std::thread::scope(|scope| {
        let mut readers = Vec::new();
        for _ in 0..3 {
            readers.push(scope.spawn(|| {
                let mut last = 0;
                while !stop.load(Ordering::Relaxed) {
                    // Chaque transaction ajoute une paire : jamais de paire incomplète.
                    let rows = select(
                        &store,
                        &format!("{PREFIX} SELECT (COUNT(?a) AS ?n) (COUNT(?b) AS ?m) WHERE {{ {{ ?x :left ?a }} UNION {{ ?x :right ?b }} }}"),
                    );
                    assert_eq!(rows[0][0], rows[0][1], "transaction vue à moitié");
                    let pairs: usize = rows[0][0].split('"').nth(1).unwrap().parse().unwrap();
                    assert!(pairs >= last, "un lecteur ne recule pas dans le temps");
                    last = pairs;
                    observations.fetch_add(1, Ordering::Relaxed);
                }
                last
            }));
        }
        // L'écrivain continue tant que les lecteurs n'ont pas assez observé.
        while rounds < 300 || (observations.load(Ordering::Relaxed) < 60 && rounds < 50_000) {
            store.update(&format!("{PREFIX} INSERT DATA {{ :n{rounds} :left {rounds} ; :right {rounds} }}")).unwrap();
            rounds += 1;
        }
        stop.store(true, Ordering::Relaxed);
        let seen: Vec<usize> = readers.into_iter().map(|reader| reader.join().unwrap()).collect();
        // Des lecteurs ont observé des états intermédiaires, pas seulement l'état final.
        assert!(observations.load(Ordering::Relaxed) >= 60, "lecteurs affamés");
        assert!(seen.iter().all(|&pairs| pairs <= rounds));
    });
    assert_eq!(store.len(), 2 * rounds);
}

#[test]
fn evaluation_timeout() {
    let store = fresh();
    let document: String =
        (0..400).map(|i| format!("<http://example.org/s{i}> <http://example.org/p> \"{i}\" .\n")).collect();
    store.load_str(&document, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
    // Produit cartésien de 64 millions de solutions : bien plus que le délai accordé.
    let query = "SELECT (COUNT(*) AS ?c) WHERE { ?a ?b ?c . ?d ?e ?f . ?g ?h ?i }";
    let options = QueryOptions { timeout: Some(Duration::from_millis(50)), ..QueryOptions::default() };
    let start = Instant::now();
    let result = store.query_with(query, &options);
    assert!(matches!(result, Err(Error::Evaluation(EvalError::Timeout))), "{result:?}");
    assert!(start.elapsed() < Duration::from_secs(5), "arrêt trop tardif : {:?}", start.elapsed());
    // Le délai par défaut du magasin s'applique aussi, y compris aux mises à jour.
    let limited = crate::fresh_with(StoreOptions { timeout: Some(Duration::from_millis(50)), ..StoreOptions::default() });
    limited.load_str(&document, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
    assert!(matches!(limited.query(query), Err(Error::Evaluation(EvalError::Timeout))));
    let update = "INSERT { <http://example.org/x> <http://example.org/n> ?c } WHERE { SELECT (COUNT(*) AS ?c) WHERE { ?a ?b ?c . ?d ?e ?f . ?g ?h ?i } }";
    assert!(matches!(limited.update(update), Err(Error::Evaluation(EvalError::Timeout))));
    assert_eq!(limited.len(), 400);
}
