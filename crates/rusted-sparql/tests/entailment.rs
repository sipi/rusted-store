//! Inférence, vue de l'évaluateur : ce que l'interface du magasin ne laisse pas observer.
//! Les scénarios d'usage sont dans `rusted-store/tests/scenarios/inference.rs`.

use rusted_sparql::entailment::Base;
use rusted_sparql::{
    Budget, Closure, ClosureCache, ClosureKey, CollectSink, Entailment, EntailmentOptions, EvalError, OnInconsistent,
    QueryOptions, QueryResults, UpdateOptions, evaluate_query, evaluate_update, parse_query, parse_update,
};
use rusted_storage::Storage;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const PREFIXES: &str = "PREFIX : <http://example.org/>
PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
";

/// Dépôt qui ne retient rien et compte ce qui lui est demandé. Chaque calcul d'une
/// fermeture commence par la lui demander : le nombre de demandes est celui des calculs.
#[derive(Default)]
struct Counting {
    lookups: AtomicUsize,
    evictions: AtomicUsize,
}

impl Counting {
    fn lookups(&self) -> usize {
        self.lookups.load(Ordering::Relaxed)
    }

    fn evictions(&self) -> usize {
        self.evictions.load(Ordering::Relaxed)
    }
}

impl ClosureCache for Counting {
    fn get(&self, _: &ClosureKey) -> Option<Arc<Closure>> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        None
    }

    fn insert(&self, _: ClosureKey, closure: Arc<Closure>) -> Arc<Closure> {
        closure
    }

    fn base(&self, _: Entailment) -> Option<Arc<Base>> {
        None
    }

    fn insert_base(&self, _: Entailment, _: Arc<Base>) {}

    fn evict(&self) {
        self.evictions.fetch_add(1, Ordering::Relaxed);
    }
}

fn store(data: &str) -> Storage {
    let storage = Storage::new();
    let update = parse_update(&format!("{PREFIXES}INSERT DATA {{ {data} }}"), None).expect("mise à jour valide");
    let mut tx = storage.transaction();
    evaluate_update(&update, &mut tx, &UpdateOptions::default()).expect("mise à jour exécutée");
    tx.commit().expect("validation");
    storage
}

/// Nombre de solutions de la requête sous inférence.
fn solutions(storage: &Storage, text: &str, entailment: EntailmentOptions<'_>) -> Result<usize, EvalError> {
    let query = parse_query(&format!("{PREFIXES}{text}"), None).expect("requête valide");
    let snapshot = storage.snapshot();
    let options = QueryOptions { entailment: Some(entailment), ..QueryOptions::default() };
    let mut sink = CollectSink::new();
    evaluate_query(&query, snapshot.dictionary(), snapshot.state(), &options, &mut sink)?;
    match sink.into_results().expect("résultats") {
        QueryResults::Solutions { rows, .. } => Ok(rows.len()),
        _ => panic!("solutions attendues"),
    }
}

/// Trois motifs sur un même graphe : l'optimiseur puis l'évaluateur consultent sa
/// fermeture bien plus d'une fois.
const THREE_PATTERNS: &str = "SELECT * WHERE { ?x rdf:type :C . ?x :p ?y . ?y :p ?z }";

#[test]
fn a_closure_is_computed_once_per_evaluation() {
    let storage = store(":p rdfs:domain :C . :a :p :b . :b :p :c .");
    let cache = Counting::default();
    let options = EntailmentOptions { regime: Entailment::Rdfs, cache: Some(&cache), ..EntailmentOptions::default() };
    assert_eq!(solutions(&storage, THREE_PATTERNS, options).unwrap(), 1);
    assert_eq!(cache.lookups(), 1);
    assert_eq!(cache.evictions(), 0);

    // Un graphe par fermeture : le graphe par défaut et un graphe nommé en font deux.
    let storage = store(":p rdfs:domain :C . :a :p :b . GRAPH :g { :q rdfs:range :C . :c :q :a . :d :q :a }");
    let cache = Counting::default();
    let options = EntailmentOptions { regime: Entailment::Rdfs, cache: Some(&cache), ..EntailmentOptions::default() };
    let both = "SELECT * WHERE { ?x rdf:type :C . ?x :p ?y . GRAPH :g { ?x rdf:type :C . ?z :q ?x } }";
    assert_eq!(solutions(&storage, both, options).unwrap(), 2);
    assert_eq!(cache.lookups(), 2);
}

#[test]
fn a_failed_computation_is_not_attempted_twice() {
    // Plafond de mémoire : un octet ne suffit à aucune fermeture.
    let storage = store(":p rdfs:domain :C . :a :p :b . :b :p :c .");
    let cache = Counting::default();
    let budget = Arc::new(Budget::new(1));
    let options = EntailmentOptions {
        regime: Entailment::Rdfs,
        budget: Some(&budget),
        cache: Some(&cache),
        ..EntailmentOptions::default()
    };
    let outcome = solutions(&storage, THREE_PATTERNS, options);
    assert!(matches!(outcome, Err(EvalError::EntailmentMemory)), "{outcome:?}");
    assert_eq!(cache.lookups(), 1, "le calcul qui a échoué a été retenté");
    assert_eq!(cache.evictions(), 1, "le dépôt est vidé une fois avant de renoncer");
    assert_eq!(budget.used(), 0, "rien ne reste imputé au budget après l'échec");
}

#[test]
fn an_inconsistent_graph_is_closed_once_and_refused_at_each_access() {
    let storage = store(":p rdfs:range rdf:langString . :a :p \"texte\" . :a rdf:type :C . :a :p :b . :b :p :c .");
    let cache = Counting::default();
    let options = EntailmentOptions { regime: Entailment::Rdfs, cache: Some(&cache), ..EntailmentOptions::default() };
    let outcome = solutions(&storage, THREE_PATTERNS, options);
    let Err(EvalError::Inconsistent(message)) = outcome else { panic!("{outcome:?}") };
    assert!(message.contains("langString"), "{message}");
    assert_eq!(cache.lookups(), 1, "la fermeture du graphe incohérent a été recalculée");

    // Sur demande, la même fermeture répond.
    let cache = Counting::default();
    let options = EntailmentOptions {
        regime: Entailment::Rdfs,
        on_inconsistent: OnInconsistent::Ignore,
        cache: Some(&cache),
        ..EntailmentOptions::default()
    };
    assert_eq!(solutions(&storage, THREE_PATTERNS, options).unwrap(), 1);
    assert_eq!(cache.lookups(), 1);
}
