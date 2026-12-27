//! Inférence, vue de l'évaluateur : ce que l'interface du magasin ne laisse pas observer.
//! Les scénarios d'usage sont dans `rusted-store/tests/scenarios/inference.rs`.

use rusted_sparql::entailment::Base;
use rusted_sparql::{
    Budget, Closure, ClosureCache, ClosureKey, CollectSink, Entailment, EntailmentOptions, EvalError, OnInconsistent,
    QueryOptions, QueryResults, UpdateOptions, evaluate_query, evaluate_update, parse_query, parse_update,
};
use rusted_storage::Storage;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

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

/// Solutions de la requête sous inférence, sur l'état courant du magasin : une ligne de
/// texte par solution, triées.
fn rows(storage: &Storage, text: &str, entailment: EntailmentOptions<'_>) -> Result<Vec<String>, EvalError> {
    let query = parse_query(&format!("{PREFIXES}{text}"), None).expect("requête valide");
    let snapshot = storage.snapshot();
    let options = QueryOptions { entailment: Some(entailment), ..QueryOptions::default() };
    let mut sink = CollectSink::new();
    evaluate_query(&query, snapshot.dictionary(), snapshot.state(), &options, &mut sink)?;
    let QueryResults::Solutions { rows, .. } = sink.into_results().expect("résultats") else { panic!("solutions attendues") };
    let mut lines: Vec<String> = rows
        .iter()
        .map(|row| row.iter().map(|term| term.as_ref().map_or("-".to_owned(), |t| t.to_string())).collect::<Vec<_>>().join(" "))
        .collect();
    lines.sort();
    Ok(lines)
}

/// Nombre de solutions de la requête sous inférence.
fn solutions(storage: &Storage, text: &str, entailment: EntailmentOptions<'_>) -> Result<usize, EvalError> {
    rows(storage, text, entailment).map(|rows| rows.len())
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

/// Ce que fait l'écrivain concurrent d'une requête en cours.
#[derive(Clone, Copy, Debug)]
enum Writer {
    /// Il valide une transaction : un nouvel état est publié, la requête garde le sien.
    Commits,
    /// Il abandonne sa transaction : rien n'est publié, mais les termes qu'elle a nommés
    /// restent au dictionnaire.
    Abandons,
    /// Il abandonne sa transaction, puis une autre requête calcule les fermetures du même
    /// état et les dépose : la requête en cours les y prendra.
    AbandonsThenAnotherQueryRuns,
}

/// Dépôt qui retient tout et qui, à la `when`-ième fermeture demandée, joue l'écrivain
/// concurrent : sa transaction nomme du vocabulaire RDFS que le magasin ignorait.
struct Interfering<'a> {
    storage: &'a Storage,
    regime: Entailment,
    writer: Writer,
    when: usize,
    lookups: AtomicUsize,
    closures: Mutex<HashMap<ClosureKey, Arc<Closure>>>,
    bases: Mutex<HashMap<Entailment, Arc<Base>>>,
    /// Réponses de l'autre requête, si elle a eu lieu.
    other: Mutex<Option<Vec<String>>>,
}

const VOCABULARY_USE: &str = "GRAPH :autre {
    :x rdfs:subClassOf rdfs:Resource .
    :p rdfs:domain rdfs:Class ; rdfs:range rdfs:Literal ; rdfs:subPropertyOf rdfs:member ; rdf:type rdf:Property .
}";

const BOTH_GRAPHS: &str = "SELECT * WHERE { GRAPH :a { ?s ?p ?o } GRAPH :b { ?s ?p ?o } }";

/// L'autre requête : elle nomme du vocabulaire dans les deux graphes, et a des réponses
/// sous chaque régime.
const OTHER_QUERY: &str = "SELECT ?c ?d ?e WHERE {
    { GRAPH :a { ?c rdfs:subClassOf ?d } GRAPH :b { ?d rdfs:subClassOf ?e } }
    UNION { GRAPH :a { ?c rdf:type rdf:Property } GRAPH :b { ?c rdf:type ?d } }
    UNION { GRAPH :a { ?c rdfs:subPropertyOf ?d } GRAPH :b { ?d rdfs:subPropertyOf ?e } }
}";

impl Interfering<'_> {
    fn interfere(&self) {
        let update = parse_update(&format!("{PREFIXES}INSERT DATA {{ {VOCABULARY_USE} }}"), None).expect("mise à jour valide");
        let mut tx = self.storage.transaction();
        evaluate_update(&update, &mut tx, &UpdateOptions::default()).expect("mise à jour exécutée");
        match self.writer {
            Writer::Commits => tx.commit().expect("validation"),
            Writer::Abandons | Writer::AbandonsThenAnotherQueryRuns => {
                // Les termes qu'une transaction nomme deviennent lisibles par tous dès
                // qu'elle consulte son état de travail — ce que fait la clause WHERE
                // d'une opération suivante —, qu'elle soit ensuite validée ou non.
                let _ = tx.state();
                drop(tx);
            }
        }
        let named = self.storage.dictionary().lookup_iri("http://www.w3.org/2000/01/rdf-schema#subClassOf");
        assert!(named.is_some(), "l'écrivain n'a pas fait entrer le vocabulaire au dictionnaire");
        if let Writer::AbandonsThenAnotherQueryRuns = self.writer {
            // Cette requête-ci voit le vocabulaire au dictionnaire ; les fermetures déjà
            // déposées, calculées avant, le portent sous des identifiants privés.
            let options = EntailmentOptions { regime: self.regime, cache: Some(self), ..EntailmentOptions::default() };
            *self.other.lock().unwrap() = Some(rows(self.storage, OTHER_QUERY, options).expect("autre requête"));
        }
    }
}

impl ClosureCache for Interfering<'_> {
    fn get(&self, key: &ClosureKey) -> Option<Arc<Closure>> {
        if self.lookups.fetch_add(1, Ordering::Relaxed) + 1 == self.when {
            self.interfere();
        }
        self.closures.lock().unwrap().get(key).cloned()
    }

    fn insert(&self, key: ClosureKey, closure: Arc<Closure>) -> Arc<Closure> {
        Arc::clone(self.closures.lock().unwrap().entry(key).or_insert(closure))
    }

    fn base(&self, regime: Entailment) -> Option<Arc<Base>> {
        self.bases.lock().unwrap().get(&regime).cloned()
    }

    fn insert_base(&self, regime: Entailment, base: Arc<Base>) {
        self.bases.lock().unwrap().insert(regime, base);
    }

    fn evict(&self) {}
}

/// Une requête garde, jusqu'à sa fin, le nom qu'elle a donné à un terme (règle d'unicité
/// de `TermDict`). Si un écrivain fait entrer au dictionnaire, pendant qu'elle s'exécute,
/// une IRI du vocabulaire qu'elle a déjà nommée, les fermetures calculées ensuite la
/// portent sous son identifiant du magasin : la requête doit continuer d'y reconnaître
/// son terme, et ses réponses rester celles qu'elle aurait eues seule.
#[test]
fn a_concurrent_writer_naming_vocabulary_does_not_change_the_answers() {
    const DATA: &str = "GRAPH :a { :x :p :y . :x rdf:type :C . :C :p :D } GRAPH :b { :x :q :z . :z rdf:type :C . :C :p :D }";
    let queries = [
        // Jointure sur des termes du vocabulaire venus de deux fermetures.
        "SELECT ?p WHERE { GRAPH :a { ?p rdf:type rdf:Property } GRAPH :b { ?p rdf:type rdf:Property } }",
        // Vocabulaire écrit dans les motifs.
        "SELECT ?c ?d WHERE { GRAPH :a { ?c rdfs:subClassOf ?d } GRAPH :b { ?c rdfs:subClassOf ?d } }",
        "SELECT ?c WHERE { GRAPH :a { ?c rdfs:subClassOf rdfs:Resource } GRAPH :b { rdfs:Class rdfs:subClassOf ?c } }",
        // Un même terme ne compte qu'une fois.
        "SELECT DISTINCT ?p WHERE { { GRAPH :a { ?p rdfs:domain ?c } } UNION { GRAPH :b { ?p rdfs:domain ?c } } }",
        "SELECT ?t (COUNT(*) AS ?n) WHERE { { GRAPH :a { rdfs:domain rdf:type ?t } } UNION { GRAPH :b { rdfs:domain rdf:type ?t } } } GROUP BY ?t",
        BOTH_GRAPHS,
    ];
    // Les régimes dont les fermetures passent par le dépôt, où l'écrivain intervient.
    for regime in [Entailment::Rdfs, Entailment::RhoDf, Entailment::Rdf] {
        // Référence : la requête seule.
        let undisturbed =
            |query: &str| rows(&store(DATA), query, EntailmentOptions { regime, ..EntailmentOptions::default() }).unwrap();
        let other_alone = undisturbed(OTHER_QUERY);
        let mut answered = 0;
        for query in queries {
            let alone = undisturbed(query);
            answered += usize::from(!alone.is_empty());
            for writer in [Writer::Commits, Writer::Abandons, Writer::AbandonsThenAnotherQueryRuns] {
                for when in [1, 2] {
                    let storage = store(DATA);
                    let cache = Interfering {
                        storage: &storage,
                        regime,
                        writer,
                        when,
                        lookups: AtomicUsize::new(0),
                        closures: Mutex::default(),
                        bases: Mutex::default(),
                        other: Mutex::default(),
                    };
                    let options = EntailmentOptions { regime, cache: Some(&cache), ..EntailmentOptions::default() };
                    let disturbed = rows(&storage, query, options).unwrap();
                    // Une requête qui a des réponses a demandé les deux fermetures.
                    let intervened = cache.lookups.load(Ordering::Relaxed) >= when;
                    assert!(intervened || alone.is_empty(), "{regime:?} : l'écrivain n'est pas intervenu : {query}");
                    assert_eq!(disturbed, alone, "{regime:?}, {writer:?} à la fermeture {when} : {query}");
                    if let Some(other) = cache.other.lock().unwrap().take() {
                        assert_eq!(other, other_alone, "{regime:?}, autre requête, à la fermeture {when} de : {query}");
                    }
                }
            }
        }
        // Chaque régime a des réponses à perdre ; `rdfs` en a à toutes les requêtes.
        assert!(answered >= 2 && !other_alone.is_empty(), "{regime:?} : {answered}");
        assert!(regime != Entailment::Rdfs || answered == queries.len());
    }
}
