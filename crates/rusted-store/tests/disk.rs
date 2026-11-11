//! Mode de stockage sur disque, vu de l'API publique : choix et reconnaissance du mode,
//! équivalence avec le mode mémoire, reprise, mesures, défaillances.

use rusted_store::{
    Error, GraphName, LoadOptions, MIN_STORAGE_MEMORY, NamedNode, Quad, QueryResults, RdfFormat, StorageError,
    StorageMode, Store, StoreOptions, Subject, Term,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Répertoire temporaire supprimé en fin de test.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("rusted-store-disque-{label}-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Réglages des essais : plus petit budget accepté, journal non synchronisé.
fn disk() -> StoreOptions {
    StoreOptions { storage: Some(StorageMode::Disk), storage_memory: MIN_STORAGE_MEMORY, sync: false, ..StoreOptions::default() }
}

/// Réouverture sans nommer le mode : il est reconnu d'après le répertoire.
fn reopened() -> StoreOptions {
    StoreOptions { storage_memory: MIN_STORAGE_MEMORY, sync: false, ..StoreOptions::default() }
}

fn memory() -> StoreOptions {
    StoreOptions { storage: Some(StorageMode::Memory), sync: false, ..StoreOptions::default() }
}

fn iri(name: &str) -> NamedNode {
    NamedNode::new(format!("http://example.org/{name}")).unwrap()
}

/// Contenu complet, en N-Quads triés.
fn content(store: &Store) -> Vec<String> {
    let mut out = Vec::new();
    store.dump(&mut out, RdfFormat::NQuads, None).unwrap();
    let mut lines: Vec<String> = String::from_utf8(out).unwrap().lines().map(str::to_owned).collect();
    lines.sort();
    lines
}

/// Résultat d'une requête sous forme comparable : lignes d'un `SELECT` (triées si
/// `ordered` est faux), booléen, ou triplets triés.
fn answer(store: &Store, query: &str, ordered: bool) -> Vec<String> {
    let results = store.query(query).unwrap_or_else(|error| panic!("{query} : {error}"));
    let mut lines: Vec<String> = match results {
        QueryResults::Solutions { variables, rows } => std::iter::once(variables.join(" "))
            .chain(rows.into_iter().map(|row| {
                row.into_iter().map(|term| term.map_or("-".to_owned(), |t| t.to_string())).collect::<Vec<_>>().join(" ")
            }))
            .collect(),
        QueryResults::Boolean(value) => vec![value.to_string()],
        QueryResults::Graph(triples) => triples.into_iter().map(|triple| triple.to_string()).collect(),
    };
    if !ordered {
        lines.sort();
    }
    lines
}

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// Jeu de données varié, en N-Quads : IRI, nœuds anonymes, littéraux de toutes sortes,
/// textes plus longs qu'une page, termes-triplets, graphes nommés. Le prédicat `p0`
/// relie les sujets entre eux.
fn dataset(range: std::ops::Range<usize>) -> String {
    let mut out = String::new();
    for i in range {
        // Des modulos premiers entre eux : presque toutes les lignes sont distinctes.
        let subject = if i % 97 == 0 { format!("_:s{}", i % 31) } else { format!("<http://example.org/s{}>", i % 1499) };
        let object = match i % 12 {
            0 => format!("<http://example.org/s{}>", (i * 7 + 3) % 1499),
            1 => format!("\"valeur {}\"", i % 997),
            2 => format!("\"texte {}\"@fr", i % 503),
            3 => format!("\"{}\"^^<{XSD}integer>", i % 2003),
            4 => format!("\"{}.5\"^^<{XSD}decimal>", i % 307),
            5 => format!("_:b{}", i % 301),
            6 => format!("<<( <http://example.org/s{}> <http://example.org/p0> \"cité {}\" )>>", i % 211, i % 53),
            7 => format!("\"sens {}\"@ar--rtl", i % 41),
            8 => format!("\"{}\"^^<{XSD}boolean>", i % 24 == 8),
            9 => format!("\"2024-{:02}-{:02}\"^^<{XSD}date>", 1 + i % 12, 1 + i % 28),
            10 => format!("<http://example.org/é/{}>", i % 701),
            _ => format!("\"bloc {} {}\"", i % 43, "0123456789".repeat(450 + i % 3)),
        };
        let graph = match i % 5 {
            3 => " <http://example.org/g0>".to_owned(),
            4 => format!(" <http://example.org/g{}>", 1 + i % 3),
            _ => String::new(),
        };
        out.push_str(&format!("{subject} <http://example.org/p{}> {object}{graph} .\n", i % 12));
    }
    out
}

const TURTLE: &str = r#"
@prefix : <http://example.org/> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
:alice :name "Alice"@fr ; :age 30 ; :knows :bob , :carol ; :list ( 1 2.5 "trois" :quatre ) .
:bob :name "Bob" ; :age 25 ; :knows :carol ; :address [ :city "Toulouse" ; :zip "31000" ] .
:carol :name "Carol"@en--ltr ; :height "1.70"^^xsd:decimal .
:alice :says <<( :bob :age 25 )>> .
<< :bob :knows :carol ~ :r1 >> :since 2020 .
"#;

const TRIG: &str = r#"
@prefix : <http://example.org/> .
:dave :name "Dave" .
:annuaire { :dave :knows :alice , _:x . _:x :name "Anonyme"@fr . }
:vide { }
"#;

const PREFIX: &str = "PREFIX : <http://example.org/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

/// Requêtes comparées d'un mode à l'autre ; `true` : l'ordre des lignes compte.
const QUERIES: &[(&str, bool)] = &[
    ("SELECT (COUNT(*) AS ?c) WHERE { ?s ?p ?o }", true),
    ("SELECT (COUNT(*) AS ?c) WHERE { GRAPH ?g { ?s ?p ?o } }", true),
    ("SELECT ?g (COUNT(*) AS ?c) WHERE { GRAPH ?g { ?s ?p ?o } } GROUP BY ?g ORDER BY ?g", true),
    ("SELECT ?g WHERE { GRAPH ?g { } } ORDER BY ?g", true),
    ("SELECT ?p (COUNT(*) AS ?c) (COUNT(DISTINCT ?s) AS ?d) WHERE { ?s ?p ?o } GROUP BY ?p ORDER BY ?p", true),
    ("SELECT ?p ?o WHERE { :s7 ?p ?o }", false),
    ("SELECT ?s WHERE { ?s :p0 :s10 } ORDER BY ?s", true),
    ("SELECT ?a ?b WHERE { ?a :p0 ?x . ?x :p0 ?b . FILTER(?a = :s5 || ?a = :s77) }", false),
    ("SELECT ?s ?n WHERE { ?s :p3 ?n FILTER(?n >= 1990) } ORDER BY DESC(?n) ?s", true),
    ("SELECT (SUM(?n) AS ?total) (MIN(?n) AS ?min) (MAX(?n) AS ?max) (AVG(?n) AS ?avg) WHERE { ?s :p3 ?n }", true),
    ("SELECT ?s ?v ?t WHERE { ?s :p1 ?v OPTIONAL { ?s :p2 ?t } FILTER(STRENDS(?v, \" 13\")) }", false),
    ("SELECT ?t (LANG(?t) AS ?l) WHERE { :s2 :p2 ?t }", false),
    ("SELECT ?s WHERE { ?s :p2 \"texte 14\"@fr } ORDER BY ?s", true),
    ("SELECT DISTINCT ?l WHERE { ?s :p7 ?t BIND(CONCAT(LANG(?t), \"/\", LANGDIR(?t)) AS ?l) }", false),
    ("SELECT ?d (COUNT(*) AS ?c) WHERE { ?s ?p ?o FILTER(isLiteral(?o)) BIND(DATATYPE(?o) AS ?d) } GROUP BY ?d ORDER BY ?d", true),
    ("SELECT (COUNT(*) AS ?c) WHERE { ?s ?p ?o FILTER(isBlank(?o) || isBlank(?s)) }", true),
    ("SELECT (COUNT(DISTINCT ?b) AS ?c) WHERE { ?s :p5 ?b }", true),
    ("SELECT ?x WHERE { :s3 :p0+ ?x } ORDER BY ?x LIMIT 200", true),
    ("SELECT ?x WHERE { ?x :p0/:p0 :s10 } ORDER BY ?x", true),
    ("SELECT ?x WHERE { :s10 ^:p0 ?x } ORDER BY ?x", true),
    ("SELECT (COUNT(*) AS ?c) WHERE { ?s :p6 ?t FILTER(isTRIPLE(?t)) }", true),
    ("SELECT DISTINCT ?who ?what WHERE { ?s :p6 ?t BIND(SUBJECT(?t) AS ?who) BIND(OBJECT(?t) AS ?what) FILTER(?who = :s17) }", false),
    ("SELECT ?s WHERE { ?s :p6 <<( :s6 :p0 \"cité 6\" )>> } ORDER BY ?s", true),
    ("SELECT (COUNT(*) AS ?c) (SUM(STRLEN(?t)) AS ?len) WHERE { ?s :p11 ?t }", true),
    ("SELECT DISTINCT ?t WHERE { ?s :p11 ?t FILTER(STRSTARTS(?t, \"bloc 7 \")) }", false),
    ("SELECT ?o WHERE { ?s :p10 ?o FILTER(REGEX(STR(?o), \"/é/69[0-9]$\")) } ORDER BY ?o", true),
    ("SELECT ?day (COUNT(*) AS ?c) WHERE { ?s :p9 ?d BIND(DAY(?d) AS ?day) } GROUP BY ?day ORDER BY ?day", true),
    ("SELECT ?b (COUNT(*) AS ?c) WHERE { ?s :p8 ?b } GROUP BY ?b ORDER BY ?b", true),
    ("SELECT ?g ?s WHERE { GRAPH ?g { ?s :p4 \"34.5\"^^xsd:decimal } }", false),
    ("SELECT ?s ?o WHERE { GRAPH :g2 { ?s :p1 ?o } FILTER(?o < \"valeur 12\") }", false),
    ("SELECT ?n ?c WHERE { ?p :name ?n OPTIONAL { ?p :address/:city ?c } } ORDER BY ?n", true),
    ("SELECT ?e WHERE { :alice :list/rdf:rest*/rdf:first ?e }", false),
    ("SELECT ?r ?y WHERE { ?r rdf:reifies <<( :bob :knows :carol )>> ; :since ?y }", false),
    ("SELECT ?g ?n WHERE { GRAPH ?g { :dave :knows ?x . ?x :name ?n } }", false),
    ("ASK { :s1 :p0 ?x . ?x :p0 ?y }", true),
    ("ASK { :s1 :absent ?x }", true),
    ("ASK { GRAPH :vide { ?s ?p ?o } }", true),
    ("CONSTRUCT { ?s :lié ?o } WHERE { ?s :p0 ?o FILTER(?s = :s42) }", false),
    ("CONSTRUCT WHERE { :s9 ?p ?o }", false),
    ("DESCRIBE :alice :s1200", false),
    ("SELECT ?s ?p ?o WHERE { ?s ?p ?o FILTER(?s = :alice || ?s = :bob || ?s = :carol) FILTER(!isBlank(?o)) }", false),
    ("SELECT (COUNT(*) AS ?c) WHERE { ?a :p0 ?b . ?b :p3 ?n . ?b :p1 ?v }", true),
    ("SELECT ?s (COUNT(*) AS ?c) WHERE { ?s ?p ?o } GROUP BY ?s HAVING (COUNT(*) >= 13) ORDER BY ?s", true),
    ("SELECT * WHERE { { :s8 :p1 ?v } UNION { :s8 :p2 ?v } MINUS { ?z :p1 ?v FILTER(?z = :s9) } }", false),
    ("SELECT ?s WHERE { ?s :p3 ?n FILTER NOT EXISTS { ?s :p0 ?x } } ORDER BY ?s LIMIT 20", true),
    ("SELECT ?v WHERE { VALUES ?s { :s1 :s2 :absent } ?s :p1 ?v }", false),
];

/// Les deux magasins répondent pareillement à toutes les requêtes de comparaison et
/// ont le même contenu.
fn assert_equivalent(disk: &Store, memory: &Store, step: &str) {
    for &(query, ordered) in QUERIES {
        let query = format!("PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> {PREFIX}{query}");
        assert_eq!(answer(disk, &query, ordered), answer(memory, &query, ordered), "{step} : {query}");
    }
    assert_eq!(disk.len(), memory.len(), "{step}");
    assert_eq!(disk.is_empty(), memory.is_empty(), "{step}");
    assert_eq!(disk.named_graphs().len(), memory.named_graphs().len(), "{step}");
    let (disk_stats, memory_stats) = (disk.stats(), memory.stats());
    assert_eq!(disk_stats.default_graph_triples, memory_stats.default_graph_triples, "{step}");
    assert_eq!(disk_stats.named_graph_quads, memory_stats.named_graph_quads, "{step}");
    assert_eq!(disk_stats.named_graphs, memory_stats.named_graphs, "{step}");
    let (disk_content, memory_content) = (content(disk), content(memory));
    assert_eq!(disk_content.len(), memory_content.len(), "{step}");
    assert!(disk_content == memory_content, "{step} : contenus différents");
    disk.health().unwrap();
}

/// Fichiers d'un répertoire de données : (nom, taille).
fn files(directory: &Path) -> Vec<(String, u64)> {
    let mut files: Vec<(String, u64)> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap())
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.metadata().unwrap().len()))
        .collect();
    files.sort();
    files
}

/// Nombre de quads du document [`TURTLE`].
fn turtle_len() -> usize {
    let store = Store::new();
    store.load_str(TURTLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
    store.len()
}

#[test]
fn mode_is_chosen_at_creation_and_recognized_afterwards() {
    let dir = TempDir::new("mode");
    let expected = turtle_len();
    assert!(expected > 20);
    assert_eq!(Store::storage_mode_of(&dir.0), None);
    {
        let store = Store::open_with(&dir.0, disk()).unwrap();
        assert_eq!(store.storage_mode(), StorageMode::Disk);
        let stats = store.stats();
        assert!(stats.persistent);
        assert_eq!(stats.storage, StorageMode::Disk);
        let disk_stats = stats.disk.expect("mesures du mode disque");
        assert_eq!(disk_stats.memory_budget, MIN_STORAGE_MEMORY);
        assert!(disk_stats.cache.capacity > 0 && disk_stats.cache.capacity < MIN_STORAGE_MEMORY);
        store.load_str(TURTLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
        // Un second magasin sur le même répertoire est refusé tant que le premier vit.
        assert!(matches!(Store::open_with(&dir.0, disk()), Err(Error::Storage(StorageError::Locked(_)))));
    }
    assert!(dir.0.join("MANIFEST").exists());
    assert_eq!(Store::storage_mode_of(&dir.0), Some(StorageMode::Disk));
    // Sans indication, le mode est celui du répertoire ; le budget peut changer.
    for memory in [MIN_STORAGE_MEMORY, 64 << 20, 256 << 20] {
        let store = Store::open_with(&dir.0, StoreOptions { storage_memory: memory, sync: false, ..StoreOptions::default() }).unwrap();
        assert_eq!(store.storage_mode(), StorageMode::Disk);
        assert_eq!(store.stats().disk.unwrap().memory_budget, memory);
        assert_eq!(store.len(), expected);
    }
    // `Store::open` aussi.
    assert_eq!(Store::open(&dir.0).unwrap().storage_mode(), StorageMode::Disk);

    // À défaut d'indication, un répertoire neuf est en mode mémoire, comme avant.
    let other = TempDir::new("defaut");
    {
        let store = Store::open_with(&other.0, StoreOptions { sync: false, ..StoreOptions::default() }).unwrap();
        assert_eq!(store.storage_mode(), StorageMode::Memory);
        let stats = store.stats();
        assert!(stats.persistent && stats.storage == StorageMode::Memory && stats.disk.is_none());
        store.load_str(TURTLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
    }
    assert_eq!(Store::storage_mode_of(&other.0), Some(StorageMode::Memory));
    assert!(!other.0.join("MANIFEST").exists());
    assert_eq!(Store::open_with(&other.0, memory()).unwrap().len(), expected);
    // Un magasin sans répertoire est en mémoire.
    let volatile = Store::with_options(disk());
    assert_eq!(volatile.storage_mode(), StorageMode::Memory);
    assert!(!volatile.stats().persistent && volatile.stats().disk.is_none());
}

#[test]
fn a_mismatched_mode_is_refused_without_harm() {
    let on_disk = TempDir::new("refus-disque");
    let in_memory = TempDir::new("refus-memoire");
    Store::open_with(&on_disk.0, disk()).unwrap().load_str(TURTLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
    Store::open_with(&in_memory.0, memory()).unwrap().load_str(TURTLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
    let before = (files(&on_disk.0), files(&in_memory.0));

    // Le message nomme le mode trouvé et la marche à suivre.
    let error = Store::open_with(&on_disk.0, memory()).err().expect("mode mémoire refusé");
    assert!(matches!(error, Error::Storage(StorageError::Mode(_))), "{error:?}");
    let message = error.to_string();
    assert!(message.contains("mode disque") && message.contains("rusted dump") && message.contains("--storage memory"), "{message}");
    let error = Store::open_with(&in_memory.0, disk()).err().expect("mode disque refusé");
    assert!(matches!(error, Error::Storage(StorageError::Mode(_))), "{error:?}");
    let message = error.to_string();
    assert!(message.contains("mode mémoire") && message.contains("rusted dump") && message.contains("--storage disk"), "{message}");

    // Les refus n'ont rien changé aux répertoires, qui s'ouvrent toujours.
    assert_eq!((files(&on_disk.0), files(&in_memory.0)), before);
    let disk_store = Store::open_with(&on_disk.0, reopened()).unwrap();
    let memory_store = Store::open_with(&in_memory.0, StoreOptions { sync: false, ..StoreOptions::default() }).unwrap();
    assert_eq!((disk_store.storage_mode(), memory_store.storage_mode()), (StorageMode::Disk, StorageMode::Memory));
    assert_eq!(content(&disk_store), content(&memory_store));
    assert_eq!(disk_store.len(), turtle_len());

    // Conversion d'un mode à l'autre : export, puis chargement dans un répertoire neuf.
    let converted = TempDir::new("conversion");
    let mut exported = Vec::new();
    memory_store.dump(&mut exported, RdfFormat::NQuads, None).unwrap();
    let target = Store::open_with(&converted.0, disk()).unwrap();
    target.load_read(&exported[..], RdfFormat::NQuads, &LoadOptions::default()).unwrap();
    assert_eq!(target.len(), turtle_len());
    assert_eq!(answer(&target, "SELECT ?s ?p ?o WHERE { ?s ?p ?o FILTER(!isBlank(?s) && !isBlank(?o)) }", false), answer(
        &memory_store,
        "SELECT ?s ?p ?o WHERE { ?s ?p ?o FILTER(!isBlank(?s) && !isBlank(?o)) }",
        false
    ));
}

#[test]
fn a_budget_below_the_minimum_is_refused() {
    let dir = TempDir::new("budget");
    for memory in [0, 1 << 20, MIN_STORAGE_MEMORY - 1] {
        let options = StoreOptions { storage_memory: memory, ..disk() };
        let error = Store::open_with(&dir.0, options).err().expect("budget refusé");
        assert!(matches!(error, Error::Storage(StorageError::Options(_))), "{error:?}");
        let message = error.to_string();
        assert!(message.contains("16 Mio") && message.contains(&memory.to_string()), "{message}");
    }
    // Le refus n'a rien créé.
    assert!(!dir.0.exists());
    // Le budget ne concerne pas le mode mémoire.
    let options = StoreOptions { storage_memory: 0, ..memory() };
    assert_eq!(Store::open_with(&dir.0, options).unwrap().storage_mode(), StorageMode::Memory);
}

#[test]
fn both_modes_answer_alike() {
    let dir = TempDir::new("equivalence");
    let disk_store = Store::open_with(&dir.0, disk()).unwrap();
    let memory_store = Store::new();
    let both = [&disk_store, &memory_store];
    let line_options = LoadOptions::default();

    // Chargements : chemin rapide ligne à ligne, puis formats lus en entier.
    let first = dataset(0..30_000);
    for store in both {
        let report = store.load_str(&first, RdfFormat::NQuads, &line_options).unwrap();
        assert_eq!(report.read, 30_000);
        store.load_str(TURTLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
        store.load_str(TRIG, RdfFormat::TriG, &LoadOptions::default()).unwrap();
    }
    assert_equivalent(&disk_store, &memory_store, "après chargement");
    // Le jeu dépasse ce que le mode disque garde en mémoire : il est dans des fichiers.
    let stats = disk_store.stats().disk.unwrap();
    assert!(stats.run_files >= 9, "{stats:?}");
    assert!(stats.file_bytes > 1 << 20, "{stats:?}");
    assert!(stats.io.bytes_written > 1 << 20, "{stats:?}");

    // Un document invalide ne change rien, dans aucun mode.
    let invalid = format!("{}<http://example.org/s> <http://example.org/p> \"sans fin .\n", dataset(30_000..36_000));
    for store in both {
        assert!(matches!(store.load_str(&invalid, RdfFormat::NQuads, &line_options), Err(Error::Syntax(_))));
    }
    assert_equivalent(&disk_store, &memory_store, "après un chargement refusé");

    // Mises à jour, de la plus petite à celles qui touchent des milliers de quads.
    let updates = [
        "INSERT DATA { :nouveau :p1 \"valeur neuve\" ; :p3 2500 . GRAPH :g9 { :nouveau :p0 :s10 . _:n :p5 _:n } }",
        "DELETE DATA { :s7 :p1 \"valeur 7\" . GRAPH :g0 { :s3 :p3 \"3\"^^xsd:integer } }",
        "DELETE WHERE { ?s :p4 ?o }",
        "DELETE { ?s :p3 ?n } INSERT { ?s :p3bis ?m } WHERE { ?s :p3 ?n BIND(?n + 1 AS ?m) FILTER(?n < 1000) }",
        "INSERT { GRAPH :copie { ?s :p2 ?t } } WHERE { ?s :p2 ?t FILTER(LANG(?t) = \"fr\") }",
        "DELETE { GRAPH ?g { ?s :p1 ?o } } WHERE { GRAPH ?g { ?s :p1 ?o } }",
        "CREATE GRAPH :neuf ; COPY :g1 TO :neuf ; ADD :g2 TO :neuf",
        "MOVE :g3 TO :g4 ; CLEAR GRAPH :g0",
        "DROP GRAPH :copie ; CREATE GRAPH :copie",
        "WITH :neuf DELETE { ?s :p6 ?t } INSERT { ?s :cite ?t } WHERE { ?s :p6 ?t }",
        "DELETE WHERE { ?s :p11 ?long }",
        "INSERT DATA { :alice :says <<( :alice :says <<( :bob :age 25 )>> )>> }",
        "CLEAR DEFAULT",
        "DROP ALL",
    ];
    for (step, update) in updates.iter().enumerate() {
        for store in both {
            store.update(&format!("{PREFIX}{update}")).unwrap_or_else(|error| panic!("{update} : {error}"));
        }
        assert_equivalent(&disk_store, &memory_store, &format!("après la mise à jour {step}"));
        if step == 5 {
            // Le reste se fait sur un magasin rouvert, puis compacté.
            let second = dataset(30_000..45_000);
            for store in both {
                store.load_str(&second, RdfFormat::NQuads, &line_options).unwrap();
            }
            assert_equivalent(&disk_store, &memory_store, "après un second chargement");
        }
        if step == 8 {
            for store in both {
                store.optimize().unwrap();
            }
            assert_equivalent(&disk_store, &memory_store, "après compactage");
        }
    }
    assert!(disk_store.is_empty() && memory_store.is_empty());
    // Un magasin vidé resservi.
    for store in both {
        store.load_str(&dataset(100..5_000), RdfFormat::NQuads, &line_options).unwrap();
    }
    assert_equivalent(&disk_store, &memory_store, "après rechargement");
}

#[test]
fn a_disk_store_survives_reopening() {
    let dir = TempDir::new("reprise");
    let memory_store = Store::new();
    let line_options = LoadOptions::default();
    let mut expected_graphs = 0;
    for round in 0..6 {
        // Le budget change d'une ouverture à l'autre.
        let options = StoreOptions { storage_memory: MIN_STORAGE_MEMORY << (round % 3), ..reopened() };
        let disk_store =
            Store::open_with(&dir.0, if round == 0 { StoreOptions { storage: Some(StorageMode::Disk), ..options } } else { options })
                .unwrap();
        assert_eq!(disk_store.storage_mode(), StorageMode::Disk);
        assert_eq!(disk_store.named_graphs().len(), expected_graphs, "tour {round}");
        assert_equivalent(&disk_store, &memory_store, &format!("à l'ouverture {round}"));
        let both = [&disk_store, &memory_store];
        match round {
            // Gros chargement : dans les fichiers d'index.
            0 => {
                let document = dataset(0..25_000);
                for store in both {
                    store.load_str(&document, RdfFormat::NQuads, &line_options).unwrap();
                    store.load_str(TURTLE, RdfFormat::Turtle, &LoadOptions::default()).unwrap();
                }
            }
            // Petites transactions : seul le journal les porte.
            1 => {
                for i in 0..40 {
                    let update = format!(
                        "{PREFIX}INSERT DATA {{ :journal{i} :p1 \"entrée {i}\"@fr ; :p0 :s{i} . GRAPH :g{} {{ _:x :p5 :journal{i} }} }} ; \
                         DELETE WHERE {{ :s{i} :p1 ?v }}",
                        i % 7
                    );
                    for store in both {
                        store.update(&update).unwrap();
                    }
                }
            }
            // Journal, puis point de contrôle, puis journal encore.
            2 => {
                for store in both {
                    store.update(&format!("{PREFIX}DELETE WHERE {{ ?s :p2 ?t }}")).unwrap();
                    store.load_str(TRIG, RdfFormat::TriG, &LoadOptions::default()).unwrap();
                }
                assert!(disk_store.checkpoint().unwrap());
                assert_eq!(disk_store.stats().disk.unwrap().volatile_entries, 0);
                for store in both {
                    store.update(&format!("{PREFIX}INSERT DATA {{ :après :le :point }} ; CREATE GRAPH :vide")).unwrap();
                }
            }
            // Compactage : chaque index en un seul fichier.
            3 => {
                let document = dataset(25_000..40_000);
                for store in both {
                    store.load_str(&document, RdfFormat::NQuads, &line_options).unwrap();
                }
                disk_store.optimize().unwrap();
                let stats = disk_store.stats().disk.unwrap();
                assert!(stats.max_levels <= 1 && stats.run_files <= 11 && stats.volatile_entries == 0, "{stats:?}");
            }
            // Transaction annulée par une erreur : rien n'en reste après réouverture.
            4 => {
                let invalid = format!("{}ceci n'est pas une ligne\n", dataset(40_000..52_000));
                assert!(disk_store.load_str(&invalid, RdfFormat::NQuads, &line_options).is_err());
                assert!(disk_store.update(&format!("{PREFIX}INSERT DATA {{ :a :b :c }} ; LOAD <http://localhost:1/absent>")).is_err());
                for store in both {
                    store.update(&format!("{PREFIX}DELETE WHERE {{ GRAPH :g1 {{ ?s ?p ?o }} }} ; DROP GRAPH :vide")).unwrap();
                }
            }
            _ => {}
        }
        assert_equivalent(&disk_store, &memory_store, &format!("à la fin du tour {round}"));
        expected_graphs = memory_store.named_graphs().len();
    }
    // Aucun fichier orphelin : le répertoire ne contient que ce que le manifeste cite.
    let store = Store::open_with(&dir.0, reopened()).unwrap();
    let stats = store.stats().disk.unwrap();
    let runs = files(&dir.0).iter().filter(|(name, _)| name.starts_with("run-")).count();
    assert_eq!(runs, stats.run_files);
    assert_eq!(files(&dir.0).iter().map(|(_, size)| size).sum::<u64>(), stats.file_bytes);
}

#[test]
fn elementary_access_on_disk() {
    let dir = TempDir::new("acces");
    let store = Store::open_with(&dir.0, disk()).unwrap();
    let twin = Store::new();
    let both = [&store, &twin];
    for store in both {
        store.load_str(&dataset(0..20_000), RdfFormat::NQuads, &LoadOptions::default()).unwrap();
    }
    let quad = |s: &str, p: &str, o: Term, graph: Option<&str>| Quad {
        subject: Subject::NamedNode(iri(s)),
        predicate: iri(p),
        object: o,
        graph_name: graph.map_or(GraphName::DefaultGraph, |g| GraphName::NamedNode(iri(g))),
    };
    let sorted = |mut quads: Vec<Quad>| {
        let mut lines: Vec<String> = quads.drain(..).map(|quad| quad.to_string()).collect();
        lines.sort();
        lines
    };
    // Ligne 12 du jeu : s12 p0 s87, dans le graphe par défaut.
    let present = quad("s12", "p0", Term::NamedNode(iri("s87")), None);
    let absent = quad("s12", "p0", Term::NamedNode(iri("s88")), None);
    let unknown = quad("s12", "p0", Term::NamedNode(iri("jamais-vu")), Some("g7"));
    for store in both {
        assert!(store.contains(&present) && !store.contains(&absent) && !store.contains(&unknown));
        assert!(!store.insert(&present).unwrap());
        assert!(store.insert(&absent).unwrap() && store.contains(&absent));
        assert!(store.remove(&absent).unwrap() && !store.contains(&absent));
        assert!(!store.remove(&unknown).unwrap());
        assert_eq!(store.extend([&present, &absent, &unknown]).unwrap(), 2);
        assert!(store.contains(&unknown) && store.contains_named_graph(&iri("g7")));
        assert!(!store.contains_named_graph(&iri("g8")));
    }
    assert_eq!(store.len(), twin.len());
    let subject = Subject::NamedNode(iri("s12"));
    let integer = Term::Literal(rusted_store::Literal::new_typed("3", NamedNode::new(format!("{XSD}integer")).unwrap()));
    let g0 = GraphName::NamedNode(iri("g0"));
    let patterns: [(Option<&Subject>, Option<&NamedNode>, Option<&Term>, Option<&GraphName>); 7] = [
        (Some(&subject), Some(&present.predicate), None, None),
        (Some(&subject), None, None, None),
        (None, Some(&present.predicate), Some(&present.object), None),
        (None, None, Some(&integer), None),
        (None, Some(&iri("p3")), None, Some(&g0)),
        (None, None, None, Some(&GraphName::DefaultGraph)),
        (None, Some(&iri("absent")), None, None),
    ];
    for (index, (s, p, o, g)) in patterns.into_iter().enumerate() {
        let found = sorted(store.quads_matching(s, p, o, g));
        assert_eq!(found, sorted(twin.quads_matching(s, p, o, g)), "motif {index}");
        assert_eq!(found.is_empty(), index == 6, "motif {index}");
    }
    assert_eq!(sorted_names(&store), sorted_names(&twin));
    assert_eq!(store.named_graphs().len(), 5);
    for store in both {
        assert!(store.drop_graph(Some(&iri("g0"))).unwrap());
        assert!(!store.drop_graph(Some(&iri("g0"))).unwrap());
    }
    assert_eq!(sorted_names(&store), sorted_names(&twin));
    assert_eq!(content(&store), content(&twin));
    store.health().unwrap();
    store.clear().unwrap();
    assert!(store.is_empty() && store.named_graphs().is_empty());
    drop(store);
    assert!(Store::open_with(&dir.0, reopened()).unwrap().is_empty());
}

fn sorted_names(store: &Store) -> Vec<String> {
    let mut names: Vec<String> = store.named_graphs().iter().map(|name| name.to_string()).collect();
    names.sort();
    names
}

#[test]
fn readers_see_whole_transactions_on_disk() {
    // Chaque transaction ajoute 3 000 quads, assez pour être écrite dans des fichiers
    // et pour faire fusionner des niveaux pendant que des lecteurs parcourent.
    const BATCH: usize = 3_000;
    const ROUNDS: usize = 16;
    let dir = TempDir::new("concurrence");
    let store = Store::open_with(&dir.0, disk()).unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let readers: Vec<_> = (0..3)
            .map(|reader| {
                let store = store.clone();
                let done = &done;
                scope.spawn(move || {
                    let mut seen = 0;
                    let mut rounds = 0;
                    while !done.load(Ordering::Acquire) || rounds == 0 {
                        let count = match reader {
                            0 => store.len(),
                            1 => answer(&store, "SELECT (COUNT(*) AS ?c) WHERE { ?s ?p ?o }", true)[1]
                                .split('"')
                                .nth(1)
                                .unwrap()
                                .parse()
                                .unwrap(),
                            _ => content(&store).len(),
                        };
                        assert_eq!(count % BATCH, 0, "lecteur {reader} : transaction vue à moitié");
                        assert!(count >= seen, "lecteur {reader} : retour en arrière");
                        seen = count;
                        rounds += 1;
                    }
                    rounds
                })
            })
            .collect();
        for round in 0..ROUNDS {
            let quads: Vec<Quad> = (0..BATCH)
                .map(|i| Quad {
                    subject: Subject::NamedNode(iri(&format!("s{}", (round * BATCH + i) % 5000))),
                    predicate: iri(&format!("p{}", i % 9)),
                    object: Term::NamedNode(iri(&format!("o{}", round * BATCH + i))),
                    graph_name: GraphName::DefaultGraph,
                })
                .collect();
            assert_eq!(store.extend(&quads).unwrap(), BATCH);
        }
        done.store(true, Ordering::Release);
        for reader in readers {
            assert!(reader.join().unwrap() >= 1);
        }
    });
    assert_eq!(store.len(), BATCH * ROUNDS);
    store.health().unwrap();
    // Les fichiers remplacés ont disparu avec leurs derniers lecteurs.
    let stats = store.stats().disk.unwrap();
    assert_eq!(files(&dir.0).iter().filter(|(name, _)| name.starts_with("run-")).count(), stats.run_files);
}

#[test]
fn a_damaged_file_is_reported_not_served() {
    let dir = TempDir::new("alteration");
    {
        let store = Store::open_with(&dir.0, disk()).unwrap();
        store.load_str(&dataset(0..20_000), RdfFormat::NQuads, &LoadOptions::default()).unwrap();
        store.optimize().unwrap();
    }
    // Un octet altéré dans le premier bloc de données de chaque fichier d'index.
    let mut damaged = 0;
    for (name, size) in files(&dir.0) {
        if name.starts_with("run-") && size > 4096 {
            let path = dir.0.join(&name);
            let mut bytes = std::fs::read(&path).unwrap();
            bytes[40] ^= 0x10;
            std::fs::write(&path, bytes).unwrap();
            damaged += 1;
        }
    }
    assert!(damaged >= 9, "{damaged} fichiers altérés");
    // L'ouverture ne lit pas les données : elle réussit. Les lectures, elles, échouent
    // au lieu de rendre des résultats incomplets.
    let store = Store::open_with(&dir.0, reopened()).unwrap();
    store.health().unwrap();
    let error = store.query("SELECT (COUNT(*) AS ?c) WHERE { ?s ?p ?o FILTER(isIRI(?o)) }").err().expect("lecture refusée");
    assert!(matches!(error, Error::Storage(StorageError::Corrupted(_))), "{error:?}");
    assert!(error.to_string().contains("run-"), "{error}");
    // Le magasin reste marqué défaillant : exports et écritures sont refusés.
    assert!(matches!(store.health(), Err(Error::Storage(StorageError::Corrupted(_)))));
    assert!(store.dump(&mut Vec::new(), RdfFormat::NQuads, None).is_err());
    assert!(store.update("INSERT DATA { <http://example.org/a> <http://example.org/b> <http://example.org/c> }").is_err());
    assert!(store.load_str(&dataset(0..10), RdfFormat::NQuads, &LoadOptions::default()).is_err());
}
