//! Inférence, vue de l'évaluateur : ce que l'interface du magasin ne laisse pas observer.
//! Les scénarios d'usage sont dans `rusted-store/tests/scenarios/inference.rs`.

use rusted_inference::testing::{Profile, Random, random_graph};
use rusted_model::Triple;
use rusted_sparql::entailment::Base;
use rusted_sparql::{
    Budget, Closure, ClosureCache, ClosureKey, CollectSink, Earlier, Entailment, EntailmentEngine, EntailmentOptions,
    EvalError, OnInconsistent, QueryOptions, QueryResults, UpdateOptions, evaluate_query, evaluate_update, parse_query,
    parse_update,
};
use rusted_storage::{BlankNodeMap, Change, CommitObserver, GraphSelector, Id, Snapshot, Storage};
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

// ---------------------------------------------------------------------------------
// Fermetures tenues à jour
// ---------------------------------------------------------------------------------

/// Dépôt qui tient, comme celui du magasin, le journal de ce que chaque transaction
/// validée a changé : il observe le moteur de stockage, et rend à une requête la
/// fermeture d'un état antérieur avec ce qui a changé depuis.
#[derive(Default)]
struct Journal {
    closures: Mutex<HashMap<ClosureKey, (u64, Arc<Closure>)>>,
    bases: Mutex<HashMap<Entailment, Arc<Base>>>,
    /// Au rang `i`, ce qui mène de l'état `i` à l'état `i + 1`.
    commits: Mutex<Vec<Option<Arc<[Change]>>>>,
    /// Fermetures déposées après une mise à jour, et après un calcul complet.
    updated: AtomicUsize,
    built: AtomicUsize,
    /// Fermetures antérieures abandonnées faute de pouvoir être mises à jour.
    forgotten: AtomicUsize,
}

impl CommitObserver for Journal {
    fn wanted(&self) -> usize {
        usize::MAX
    }

    fn committed(&self, version: u64, changes: Option<Vec<Change>>) {
        let mut commits = self.commits.lock().unwrap();
        assert_eq!(commits.len() as u64 + 1, version, "validations observées dans le désordre");
        commits.push(changes.map(Arc::from));
    }
}

impl Journal {
    /// Dépôt qui observe le magasin, vide.
    fn observing(storage: &Storage) -> Arc<Journal> {
        assert_eq!(storage.snapshot().version(), 0, "le magasin a déjà été modifié");
        let journal = Arc::new(Journal::default());
        storage.set_commit_observer(Some(Arc::clone(&journal) as Arc<dyn CommitObserver>));
        journal
    }

    fn updated(&self) -> usize {
        self.updated.load(Ordering::Relaxed)
    }

    fn built(&self) -> usize {
        self.built.load(Ordering::Relaxed)
    }

    fn forgotten(&self) -> usize {
        self.forgotten.load(Ordering::Relaxed)
    }
}

/// Le journal, vu d'une requête qui lit l'état de numéro `version`.
struct At<'a> {
    journal: &'a Journal,
    version: u64,
}

impl ClosureCache for At<'_> {
    fn get(&self, key: &ClosureKey) -> Option<Arc<Closure>> {
        let closures = self.journal.closures.lock().unwrap();
        closures.get(key).filter(|(known, _)| *known == self.version).map(|(_, closure)| Arc::clone(closure))
    }

    fn insert(&self, key: ClosureKey, closure: Arc<Closure>) -> Arc<Closure> {
        let mut closures = self.journal.closures.lock().unwrap();
        let counter = if closure.stats().updates > 0 { &self.journal.updated } else { &self.journal.built };
        match closures.get(&key) {
            Some((known, existing)) if *known == self.version => return Arc::clone(existing),
            // La requête lit un état plus ancien que celui du dépôt.
            Some((known, _)) if *known > self.version => {}
            _ => {
                // Une fermeture reportée telle quelle d'un état à l'autre n'est comptée qu'une fois.
                if !closures.get(&key).is_some_and(|(_, existing)| Arc::ptr_eq(existing, &closure)) {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
                closures.insert(key, (self.version, Arc::clone(&closure)));
            }
        }
        closure
    }

    fn base(&self, regime: Entailment) -> Option<Arc<Base>> {
        self.journal.bases.lock().unwrap().get(&regime).cloned()
    }

    fn insert_base(&self, regime: Entailment, base: Arc<Base>) {
        self.journal.bases.lock().unwrap().insert(regime, base);
    }

    fn evict(&self) {}

    fn earlier(&self, key: &ClosureKey) -> Option<Earlier> {
        let closures = self.journal.closures.lock().unwrap();
        let (known, closure) = closures.get(key)?;
        if *known >= self.version {
            return None;
        }
        let commits = self.journal.commits.lock().unwrap();
        let changes: Option<Vec<Arc<[Change]>>> = commits[*known as usize..self.version as usize].iter().cloned().collect();
        Some(Earlier { closure: Arc::clone(closure), changes: changes? })
    }

    fn forget(&self, key: &ClosureKey) {
        let mut closures = self.journal.closures.lock().unwrap();
        if closures.get(key).is_some_and(|(known, _)| *known < self.version) {
            closures.remove(key);
            self.journal.forgotten.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Réponse à une requête sur un instantané : ses lignes triées, ou son erreur.
fn answer(snapshot: &Snapshot, text: &str, entailment: EntailmentOptions<'_>) -> Result<Vec<String>, String> {
    let query = parse_query(&format!("{PREFIXES}{text}"), None).expect("requête valide");
    let options = QueryOptions { entailment: Some(entailment), ..QueryOptions::default() };
    let mut sink = CollectSink::new();
    evaluate_query(&query, snapshot.dictionary(), snapshot.state(), &options, &mut sink).map_err(|error| error.to_string())?;
    let QueryResults::Solutions { rows, .. } = sink.into_results().expect("résultats") else { panic!("solutions attendues") };
    let mut lines: Vec<String> = rows
        .iter()
        .map(|row| row.iter().map(|term| term.as_ref().map_or("-".to_owned(), |t| t.to_string())).collect::<Vec<_>>().join(" "))
        .collect();
    lines.sort();
    Ok(lines)
}

/// La réponse de référence : fermeture recalculée de zéro, par le point fixe naïf.
fn recomputed(snapshot: &Snapshot, text: &str, regime: Entailment) -> Result<Vec<String>, String> {
    answer(snapshot, text, EntailmentOptions { regime, engine: EntailmentEngine::Reference, ..EntailmentOptions::default() })
}

/// La réponse du moteur incrémental, qui prend ses fermetures au journal.
fn maintained(snapshot: &Snapshot, text: &str, regime: Entailment, journal: &Journal) -> Result<Vec<String>, String> {
    let cache = At { journal, version: snapshot.version() };
    answer(snapshot, text, EntailmentOptions { regime, cache: Some(&cache), ..EntailmentOptions::default() })
}

fn update(storage: &Storage, text: &str) {
    let update = parse_update(&format!("{PREFIXES}{text}"), None).expect("mise à jour valide");
    let mut tx = storage.transaction();
    evaluate_update(&update, &mut tx, &UpdateOptions::default()).expect("mise à jour exécutée");
    tx.commit().expect("validation");
}

const ALL: &str = "SELECT ?s ?p ?o WHERE { ?s ?p ?o }";
const ALL_IN_G: &str = "SELECT ?s ?p ?o WHERE { GRAPH :g { ?s ?p ?o } }";
const ALL_IN_G_AND_H: &str = "SELECT ?s ?p ?o FROM :g FROM :h WHERE { ?s ?p ?o }";

/// Après chaque écriture, les réponses du moteur incrémental sont celles de la
/// référence ; `expect_updates` dit si la fermeture doit avoir été mise à jour plutôt
/// que recalculée.
struct Followed {
    storage: Storage,
    journal: Arc<Journal>,
    regime: Entailment,
    queries: Vec<&'static str>,
}

impl Followed {
    fn new(regime: Entailment, queries: &[&'static str], data: &str) -> Self {
        let storage = Storage::new();
        let journal = Journal::observing(&storage);
        let followed = Followed { storage, journal, regime, queries: queries.to_vec() };
        update(&followed.storage, &format!("INSERT DATA {{ {data} }}"));
        followed.check("données initiales");
        assert_eq!(followed.journal.updated(), 0);
        followed
    }

    /// Compare les deux moteurs sur l'état courant ; rend les réponses.
    fn check(&self, context: &str) -> Vec<Result<Vec<String>, String>> {
        let snapshot = self.storage.snapshot();
        self.queries
            .iter()
            .map(|query| {
                let expected = recomputed(&snapshot, query, self.regime);
                let actual = maintained(&snapshot, query, self.regime, &self.journal);
                assert_eq!(actual, expected, "{context} : {query}");
                actual
            })
            .collect()
    }

    /// Applique une mise à jour, puis compare les deux moteurs. La fermeture doit avoir
    /// été mise à jour (`Some(true)`), recalculée (`Some(false)`), ou peu importe.
    fn step(&self, text: &str, expect_update: Option<bool>) -> Vec<Result<Vec<String>, String>> {
        let (updated, built) = (self.journal.updated(), self.journal.built());
        update(&self.storage, text);
        let answers = self.check(text);
        match expect_update {
            Some(true) => {
                assert!(self.journal.updated() > updated, "aucune fermeture mise à jour après : {text}");
                assert_eq!(self.journal.built(), built, "fermeture recalculée après : {text}");
            }
            Some(false) => {
                assert!(self.journal.built() > built, "aucune fermeture recalculée après : {text}");
                assert_eq!(self.journal.updated(), updated, "fermeture mise à jour après : {text}");
            }
            None => {}
        }
        answers
    }
}

fn rows_of(answers: &[Result<Vec<String>, String>]) -> &[String] {
    answers[0].as_ref().expect("réponse")
}

const TYPES_OF_A: &str = "SELECT ?c WHERE { :a rdf:type ?c }";

/// Les classes de `:a`, hors celles que tout terme a sous RDFS.
fn classes(answers: &[Result<Vec<String>, String>]) -> Vec<&str> {
    rows_of(answers)
        .iter()
        .map(String::as_str)
        .filter(|class| class.starts_with("<http://example.org/"))
        .collect()
}

/// Un ajout et un retrait mettent la fermeture à jour ; elle n'est pas recalculée.
#[test]
fn a_write_updates_the_closure_instead_of_recomputing_it() {
    // Le vocabulaire employé ensuite est déjà au dictionnaire : la base du régime vaut
    // d'un bout à l'autre.
    let data = ":C rdfs:subClassOf :D . :D rdfs:subClassOf :E . :p rdfs:domain :C . :q rdfs:range :F . :a :r :b .
        GRAPH :autre { :x rdf:type :y }";
    for regime in [Entailment::Rdfs, Entailment::RhoDf] {
        let followed = Followed::new(regime, &[TYPES_OF_A, ALL], data);
        assert!(classes(&followed.check("avant")).is_empty());
        let answers = followed.step("INSERT DATA { :a :p :b }", Some(true));
        assert_eq!(classes(&answers), ["<http://example.org/C>", "<http://example.org/D>", "<http://example.org/E>"]);
        // Une autre source pour l'une des classes : le retrait de la première ne l'emporte pas.
        let answers = followed.step("INSERT DATA { :a rdf:type :D . :z :q :a }", Some(true));
        assert_eq!(classes(&answers).len(), 4);
        let answers = followed.step("DELETE DATA { :a :p :b }", Some(true));
        assert_eq!(classes(&answers), ["<http://example.org/D>", "<http://example.org/E>", "<http://example.org/F>"]);
        // Un maillon du schéma saute : ce qui en dépendait part, le reste tient.
        let answers = followed.step("DELETE DATA { :D rdfs:subClassOf :E }", Some(true));
        assert_eq!(classes(&answers), ["<http://example.org/D>", "<http://example.org/F>"]);
        let answers = followed.step("DELETE DATA { :a rdf:type :D . :z :q :a }", Some(true));
        assert!(classes(&answers).is_empty());
        assert_eq!(followed.journal.forgotten(), 0);
    }
}

/// Un triplet ajouté puis retiré — dans deux transactions, ou dans une seule — n'a pas
/// changé ; de même un triplet retiré puis remis.
#[test]
fn changes_that_cancel_out_leave_the_closure_as_it_was() {
    let data = ":C rdfs:subClassOf :D . :a rdf:type :D . :b rdf:type :C .";
    let followed = Followed::new(Entailment::Rdfs, &[ALL], data);
    let before = followed.check("avant");
    update(&followed.storage, "INSERT DATA { :a rdf:type :C }");
    update(&followed.storage, "DELETE DATA { :a rdf:type :C }");
    assert_eq!(followed.check("ajout puis retrait, deux transactions"), before);
    update(&followed.storage, "DELETE DATA { :b rdf:type :C }");
    update(&followed.storage, "INSERT DATA { :b rdf:type :C }");
    assert_eq!(followed.check("retrait puis ajout, deux transactions"), before);
    assert_eq!(followed.step("INSERT DATA { :a rdf:type :C } ; DELETE DATA { :a rdf:type :C }", None), before);
    assert_eq!(followed.step("DELETE DATA { :b rdf:type :C } ; INSERT DATA { :b rdf:type :C }", None), before);
    // Trois transactions, dont le bilan est un ajout.
    update(&followed.storage, "INSERT DATA { :a rdf:type :C }");
    update(&followed.storage, "DELETE DATA { :a rdf:type :C }");
    let after = followed.step("INSERT DATA { :a rdf:type :C }", Some(true));
    assert_eq!(rows_of(&after).len(), rows_of(&before).len() + 1);
    // Rien de tout cela n'a fait recalculer la fermeture.
    assert_eq!(followed.journal.built(), 1);
    assert_eq!(followed.journal.forgotten(), 0);
}

/// Chaque fermeture ne suit que les changements de ses graphes ; celle d'une fusion de
/// graphes suit leur réunion, où un triplet reste tant qu'un des graphes le contient.
#[test]
fn each_closure_follows_the_changes_of_its_own_graphs() {
    let data = ":C rdfs:subClassOf :D . :a rdf:type :C .
        GRAPH :g { :C rdfs:subClassOf :E . :a rdf:type :C . :b rdf:type :C }
        GRAPH :h { :C rdfs:subClassOf :F . :a rdf:type :C }";
    let queries = [ALL, ALL_IN_G, ALL_IN_G_AND_H];
    let followed = Followed::new(Entailment::RhoDf, &queries, data);
    let before = followed.check("avant");
    // Un ajout dans :g ne touche ni le graphe par défaut, ni :h.
    let after = followed.step("INSERT DATA { GRAPH :g { :c rdf:type :C } }", Some(true));
    assert_eq!(after[0], before[0]);
    assert_eq!(rows_of(&after[1..]).len(), rows_of(&before[1..]).len() + 2);
    // Un triplet commun aux deux graphes fusionnés quitte l'un : la fusion le garde, avec
    // tout ce qu'il entraîne ; le graphe qu'il quitte perd ce qu'il y entraînait.
    let (alone, merged) = (after[1].clone(), after[2].clone());
    let after = followed.step("DELETE DATA { GRAPH :g { :a rdf:type :C } }", Some(true));
    assert_eq!(after[2], merged);
    assert_eq!(after[1].as_ref().unwrap().len(), alone.as_ref().unwrap().len() - 2);
    // Il quitte l'autre : la fusion le perd à son tour.
    let after = followed.step("DELETE DATA { GRAPH :h { :a rdf:type :C } }", Some(true));
    assert!(!after[2].as_ref().unwrap().iter().any(|row| row.starts_with("<http://example.org/a> ")));
    assert!(merged.as_ref().unwrap().iter().any(|row| row.starts_with("<http://example.org/a> ")));
    // Un triplet déjà dans l'un des graphes entre dans l'autre : la fusion ne change pas.
    let merged = after[2].clone();
    let after = followed.step("INSERT DATA { GRAPH :h { :b rdf:type :C } }", None);
    assert_eq!(after[2], merged);
    let after = followed.step("DELETE DATA { GRAPH :g { :b rdf:type :C } }", None);
    assert_eq!(after[2], merged);
    assert_eq!(followed.journal.forgotten(), 0);
}

/// Un graphe vidé d'un bloc : ses triplets ne sont pas énumérés, sa fermeture est
/// recalculée.
#[test]
fn a_cleared_graph_is_closed_again() {
    let data = ":C rdfs:subClassOf :D . :a rdf:type :C . GRAPH :g { :C rdfs:subClassOf :E . :a rdf:type :C }";
    let followed = Followed::new(Entailment::RhoDf, &[ALL, ALL_IN_G], data);
    let before = followed.check("avant");
    let after = followed.step("CLEAR DEFAULT", None);
    assert!(rows_of(&after).len() < rows_of(&before).len());
    assert_eq!(after[1], before[1]);
    assert!(followed.journal.forgotten() >= 1, "la fermeture du graphe vidé n'a pas été abandonnée");
    // Le graphe se remplit de nouveau.
    followed.step("INSERT DATA { :b rdf:type :C . :C rdfs:subClassOf :D }", None);
    let forgotten = followed.journal.forgotten();
    let after = followed.step("CLEAR ALL", None);
    assert!(after[1].as_ref().unwrap().len() < before[1].as_ref().unwrap().len());
    assert!(followed.journal.forgotten() > forgotten);
    // Un graphe nommé vidé seul : ses triplets sont énumérés, sa fermeture mise à jour.
    followed.step("INSERT DATA { GRAPH :g { :C rdfs:subClassOf :E . :a rdf:type :C } }", None);
    let forgotten = followed.journal.forgotten();
    followed.step("CLEAR GRAPH :g", None);
    assert_eq!(followed.journal.forgotten(), forgotten);
}

/// Un triplet que le régime affirme de lui-même n'est rendu qu'une fois, que le graphe
/// l'énonce ou non.
#[test]
fn axioms_stated_by_the_graph_are_still_returned_once() {
    let axiom = "rdf:type rdf:type rdf:Property";
    // Le vocabulaire est au dictionnaire dès le départ.
    let followed = Followed::new(Entailment::Rdfs, &[ALL, "SELECT ?s WHERE { ?s rdf:type rdf:Property }"], ":a rdf:type rdf:Property .");
    let before = followed.check("avant");
    const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
    let row = format!("<{RDF}type> <{RDF}type> <{RDF}Property>");
    let once = |answers: &[Result<Vec<String>, String>]| rows_of(answers).iter().filter(|line| **line == row).count();
    assert_eq!(once(&before), 1);
    let stated = followed.step(&format!("INSERT DATA {{ {axiom} }}"), Some(true));
    assert_eq!(stated, before, "l'axiome énoncé est rendu deux fois");
    let withdrawn = followed.step(&format!("DELETE DATA {{ {axiom} }}"), Some(true));
    assert_eq!(withdrawn, before, "l'axiome n'est plus rendu");
}

/// Les axiomes d'un `rdf:_n` valent tant que le graphe le mentionne — où que ce soit.
#[test]
fn membership_axioms_follow_the_graph() {
    let members = "SELECT ?p WHERE { ?p rdf:type rdfs:ContainerMembershipProperty }";
    // rdfs:member et les rdf:_n employés ensuite sont au dictionnaire dès le départ.
    let data = ":a rdfs:member :b . GRAPH :autre { :x rdf:_1 :y ; rdf:_2 :y ; rdf:_3 :y . :y :p rdf:_1 }";
    for regime in [Entailment::Rdfs, Entailment::Rdf] {
        let query = if regime == Entailment::Rdfs { members } else { "SELECT ?p WHERE { ?p rdf:type rdf:Property }" };
        let followed = Followed::new(regime, &[query, ALL], data);
        let count = |answers: &[Result<Vec<String>, String>]| {
            rows_of(answers).iter().filter(|row| row.contains("rdf-syntax-ns#_")).count()
        };
        assert_eq!(count(&followed.check("avant")), 0);
        // En prédicat, en objet, en sujet, dans un terme-triplet.
        assert_eq!(count(&followed.step("INSERT DATA { :s rdf:_1 :o }", Some(true))), 1);
        assert_eq!(count(&followed.step("INSERT DATA { :s :p rdf:_2 }", Some(true))), 2);
        assert_eq!(count(&followed.step("INSERT DATA { :s :p <<( :t :q rdf:_3 )>> }", Some(true))), 3);
        // rdf:_1 est mentionné deux fois : il reste tant que l'une demeure.
        assert_eq!(count(&followed.step("INSERT DATA { rdf:_1 :p :o }", Some(true))), 3);
        assert_eq!(count(&followed.step("DELETE DATA { :s rdf:_1 :o }", Some(true))), 3);
        assert_eq!(count(&followed.step("DELETE DATA { rdf:_1 :p :o }", Some(true))), 2);
        assert_eq!(count(&followed.step("DELETE DATA { :s :p <<( :t :q rdf:_3 )>> }", Some(true))), 1);
        assert_eq!(count(&followed.step("DELETE DATA { :s :p rdf:_2 }", Some(true))), 0);
        assert_eq!(followed.journal.forgotten(), 0);
    }
}

/// Un graphe qui devient incohérent, ou qui cesse de l'être : c'est le calcul complet
/// qui en juge, et le message est celui de la référence.
#[test]
fn consistency_is_judged_again_when_it_may_have_changed() {
    let data = ":p rdfs:range rdf:langString . :q rdfs:range xsd:string . :a :r \"texte\" . :b :r :c .";
    let followed = Followed::new(Entailment::Rdfs, &[ALL], &data.replace("xsd:string", "<http://www.w3.org/2001/XMLSchema#string>"));
    assert!(followed.check("avant")[0].is_ok());
    // Une chaîne rangée parmi les chaînes étiquetées : contradiction.
    let broken = followed.step("INSERT DATA { :a :p \"texte\" }", Some(false));
    assert!(broken[0].as_ref().is_err_and(|message| message.contains("langString")), "{broken:?}");
    // Tant que le graphe est incohérent, chaque écriture le fait juger de nouveau.
    let still = followed.step("INSERT DATA { :z :r :z }", Some(false));
    assert!(still[0].is_err());
    let repaired = followed.step("DELETE DATA { :a :p \"texte\" }", Some(false));
    assert!(repaired[0].is_ok());
    // Un terme quelconque dans deux types sans valeur commune.
    followed.step("INSERT DATA { :b :p :d }", Some(true));
    let broken = followed.step("INSERT DATA { :e :q :d }", Some(false));
    assert!(broken[0].is_err(), "{broken:?}");
    followed.step("DELETE DATA { :e :q :d }", Some(false));
    // Un littéral mal formé.
    let broken = followed.step("INSERT DATA { :a :r \"\\uFFFE\" }", Some(false));
    assert!(broken[0].as_ref().is_err_and(|message| message.contains("forme valide")), "{broken:?}");
    let repaired = followed.step("DELETE DATA { :a :r \"\\uFFFE\" }", Some(false));
    assert!(repaired[0].is_ok());
    followed.step("INSERT DATA { :f :r :g }", Some(true));
}

/// Du vocabulaire RDFS que le magasin ignorait entre au dictionnaire : la base du
/// régime, qui le portait sous un nom privé, ne vaut plus, et la fermeture est
/// recalculée.
#[test]
fn vocabulary_entering_the_dictionary_makes_the_closure_computed_again() {
    for regime in [Entailment::Rdfs, Entailment::RhoDf] {
        let followed = Followed::new(regime, &[TYPES_OF_A, ALL], ":a :p :b . :c :p :d .");
        let none = followed.storage.dictionary().lookup_iri("http://www.w3.org/2000/01/rdf-schema#domain");
        assert!(none.is_none(), "le vocabulaire est déjà au dictionnaire");
        followed.step("INSERT DATA { :e :p :f }", Some(true));
        // rdfs:domain entre au dictionnaire avec ce triplet.
        let answers = followed.step("INSERT DATA { :p rdfs:domain :C }", Some(false));
        assert_eq!(classes(&answers), ["<http://example.org/C>"]);
        // Il y est désormais : les écritures suivantes mettent la fermeture à jour.
        let answers = followed.step("INSERT DATA { :p rdfs:domain :D }", Some(true));
        assert_eq!(classes(&answers), ["<http://example.org/C>", "<http://example.org/D>"]);
        // Une transaction abandonnée nomme rdfs:range : rien n'est publié, mais le terme
        // reste au dictionnaire. La fermeture, calculée avant, le porte sous un nom privé.
        let abandoned = parse_update(&format!("{PREFIXES}INSERT DATA {{ :p rdfs:range :E }}"), None).unwrap();
        let mut tx = followed.storage.transaction();
        evaluate_update(&abandoned, &mut tx, &UpdateOptions::default()).unwrap();
        let _ = tx.state();
        drop(tx);
        followed.check("après la transaction abandonnée");
        let answers = followed.step("INSERT DATA { :z :p :a . :p rdfs:range :E }", Some(false));
        assert_eq!(classes(&answers), ["<http://example.org/C>", "<http://example.org/D>", "<http://example.org/E>"]);
    }
}

/// Une requête qui lit un état ancien ne reçoit pas la fermeture d'un état plus
/// récent, et la sienne ne remplace pas celle-là.
#[test]
fn a_query_on_an_older_state_gets_its_own_closure() {
    let followed = Followed::new(Entailment::RhoDf, &[ALL], ":C rdfs:subClassOf :D . :a rdf:type :C .");
    let old = followed.storage.snapshot();
    let before = recomputed(&old, ALL, Entailment::RhoDf);
    let after = followed.step("INSERT DATA { :b rdf:type :C }", Some(true));
    assert_ne!(after[0], before);
    let built = followed.journal.built();
    assert_eq!(maintained(&old, ALL, Entailment::RhoDf, &followed.journal), before);
    assert_eq!(followed.journal.built(), built, "la fermeture de l'état ancien a pris la place de la récente");
    assert_eq!(followed.check("état courant, ensuite"), after);
    assert_eq!(maintained(&old, ALL, Entailment::RhoDf, &followed.journal), before);
}

const GRAPHS: [Option<&str>; 3] = [None, Some("http://example.org/g"), Some("http://example.org/h")];

/// Une transaction tirée au sort, écrite par le moteur de stockage dans l'un des trois
/// graphes : ajouts, retraits, ajouts annulés dans la transaction même, vidages. Rend
/// faux si elle a été abandonnée — ses termes restent alors au dictionnaire.
fn random_transaction(storage: &Storage, pool: &[Triple], blank_nodes: &mut BlankNodeMap, random: &mut Random) -> bool {
    let mut tx = storage.transaction();
    for _ in 0..1 + random.below(6) {
        let triple = random.pick(pool);
        let graph = *random.pick(&GRAPHS);
        let quad: [Id; 4] = {
            let mut interner = tx.interner();
            let graph = graph.map_or(rusted_storage::id::NONE, |iri| interner.iri(iri));
            [
                interner.subject(&triple.subject, blank_nodes),
                interner.iri(triple.predicate.as_str()),
                interner.term(&triple.object, blank_nodes),
                graph,
            ]
        };
        match random.below(100) {
            0..50 => tx.insert(quad),
            50..82 => tx.remove(quad),
            // Ajouté puis retiré, ou l'inverse, l'état de travail consulté entre les deux.
            82..88 => {
                tx.insert(quad);
                let _ = tx.state();
                tx.remove(quad);
            }
            88..94 => {
                tx.remove(quad);
                let _ = tx.state();
                tx.insert(quad);
            }
            94..96 if quad[3] == rusted_storage::id::NONE => tx.clear(GraphSelector::Default),
            94..99 => tx.clear(GraphSelector::Named(quad[3])),
            _ => tx.clear(GraphSelector::AnyNamed),
        }
    }
    if random.chance(8) {
        let _ = tx.state();
        drop(tx);
        return false;
    }
    tx.commit().expect("validation");
    true
}

fn cases() -> u64 {
    std::env::var("RUSTED_INFERENCE_CASES").ok().and_then(|text| text.parse().ok()).unwrap_or(120)
}

/// CA-INF-11 : au fil d'écritures quelconques, les réponses du moteur incrémental —
/// qui met ses fermetures à jour — sont celles de la référence, qui les recalcule de
/// zéro : mêmes lignes, mêmes refus, mêmes messages. Sous chaque régime, pour un graphe
/// seul comme pour une fusion de graphes, sur l'état courant comme sur un état ancien.
#[test]
fn maintained_answers_are_recomputed_answers() {
    let regimes = [Entailment::Rdfs, Entailment::RhoDf, Entailment::Rdf];
    let queries = [ALL, ALL_IN_G, ALL_IN_G_AND_H];
    let (mut updated, mut built, mut forgotten, mut refused, mut compared, mut old_states) = (0, 0, 0, 0u64, 0u64, 0u64);
    for seed in 0..cases() {
        let mut random = Random::new(seed + 0x00C0_FFEE);
        let profile = [Profile::Free, Profile::Rdf11, Profile::RhoDf][(seed % 3) as usize];
        let size = 16 + random.below(30);
        let mut pool = random_graph(&mut random, profile, size);
        // De quoi rendre le graphe incohérent de temps à autre : une chaîne rangée parmi
        // les chaînes étiquetées, un terme dans deux types disjoints, un littéral mal formé.
        if profile != Profile::RhoDf {
            pool.extend(rusted_inference::testing::turtle(
                "ex:p0 rdfs:range rdf:langString . ex:i0 ex:p0 \"a\" . ex:c0 a xsd:string , rdf:langString . ex:i1 ex:p1 \"\\uFFFE\" .",
            ));
        }
        let storage = Storage::new();
        let journal = Journal::observing(&storage);
        let mut blank_nodes = BlankNodeMap::default();
        let mut previous: Option<Snapshot> = None;
        // Une graine sur deux, tous les termes sont au dictionnaire dès le départ, rangés
        // dans un graphe que personne n'interroge : aucune écriture n'y fera entrer de
        // vocabulaire, et les fermetures ne seront abandonnées que pour d'autres raisons.
        if seed % 2 == 0 {
            let mut tx = storage.transaction();
            for triple in &pool {
                let quad = {
                    let mut interner = tx.interner();
                    [
                        interner.subject(&triple.subject, &mut blank_nodes),
                        interner.iri(triple.predicate.as_str()),
                        interner.term(&triple.object, &mut blank_nodes),
                        interner.iri("http://example.org/autre"),
                    ]
                };
                tx.insert(quad);
            }
            tx.commit().expect("validation");
        }
        for step in 0..12 {
            for _ in 0..1 + random.below(3) {
                random_transaction(&storage, &pool, &mut blank_nodes, &mut random);
            }
            let snapshot = storage.snapshot();
            for regime in regimes {
                for query in queries {
                    // Une fermeture n'est pas demandée à chaque état : elle doit aussi
                    // franchir plusieurs transactions d'un coup.
                    if random.chance(30) {
                        continue;
                    }
                    let expected = recomputed(&snapshot, query, regime);
                    let actual = maintained(&snapshot, query, regime, &journal);
                    assert_eq!(actual, expected, "graine {seed}, étape {step}, {regime:?} : {query}");
                    refused += u64::from(expected.is_err());
                    compared += 1;
                }
            }
            // Une requête attardée sur l'état précédent.
            if let Some(old) = previous.as_ref().filter(|_| random.chance(40)) {
                let (regime, query) = (*random.pick(&regimes), *random.pick(&queries));
                let expected = recomputed(old, query, regime);
                assert_eq!(maintained(old, query, regime, &journal), expected, "graine {seed}, étape {step}, état ancien");
                old_states += 1;
            }
            previous = Some(snapshot);
        }
        updated += journal.updated();
        built += journal.built();
        forgotten += journal.forgotten();
    }
    // Le test a exercé les deux chemins, des refus, et des états anciens.
    let cases = cases() as usize;
    assert!(updated > 20 * cases, "{updated} fermetures mises à jour pour {cases} graines");
    assert!(built > 5 * cases && forgotten > cases, "{built} fermetures recalculées, {forgotten} abandonnées");
    assert!(refused > cases as u64 && compared > 50 * cases as u64 && old_states > cases as u64, "{refused} refus, {compared} comparaisons");
    println!("{updated} fermetures mises à jour, {built} recalculées, {forgotten} abandonnées, {refused} refus, {compared} comparaisons");
}

/// Requêtes dont les motifs ont toutes les formes : sujet, prédicat, objet liés ou non ;
/// jointures, où un motif est relu pour chaque solution du précédent ; termes absents du
/// graphe ; vocabulaire RDFS ; un graphe nommé, une fusion de graphes.
const SHAPES: [&str; 24] = [
    "SELECT ?s WHERE { ?s rdf:type :c0 }",
    "SELECT ?s ?o WHERE { ?s :p1 ?o }",
    "SELECT ?p ?o WHERE { :i0 ?p ?o }",
    "SELECT ?s ?p WHERE { ?s ?p :c1 }",
    "SELECT ?c WHERE { :i1 rdf:type ?c }",
    "SELECT ?p WHERE { :i2 ?p :i3 }",
    "SELECT (COUNT(*) AS ?n) WHERE { :i2 rdf:type :c3 }",
    "SELECT ?s ?c WHERE { ?s :p0 ?o . ?s rdf:type ?c }",
    "SELECT ?s ?p ?t WHERE { ?s rdf:type :c2 . ?s ?p ?t }",
    "SELECT ?a ?c WHERE { ?a :p0 ?b . ?b :p1 ?c . ?c rdf:type :c0 }",
    "SELECT ?x ?y WHERE { ?x rdfs:subClassOf ?y }",
    "SELECT ?x WHERE { ?x rdfs:subClassOf :c2 }",
    "SELECT ?x WHERE { ?x rdfs:subPropertyOf :p2 }",
    "SELECT ?x ?y WHERE { ?x rdfs:subPropertyOf ?y . ?s ?x ?o }",
    "SELECT ?p ?o WHERE { :jamais ?p ?o }",
    "SELECT ?o WHERE { rdf:_7 rdf:type ?o }",
    "SELECT ?p ?o WHERE { rdf:_1 ?p ?o }",
    "SELECT ?s WHERE { ?s rdf:type rdf:Property }",
    "SELECT ?s WHERE { ?s rdf:type <http://www.w3.org/2001/XMLSchema#string> }",
    "SELECT ?s ?o WHERE { ?s rdfs:member ?o }",
    "SELECT ?l ?c WHERE { ?s :p1 ?l . ?l rdf:type ?c }",
    "SELECT ?s WHERE { GRAPH :g { ?s rdf:type rdfs:Class } }",
    "SELECT ?s ?c FROM :g FROM :h WHERE { ?s rdf:type ?c . ?c rdfs:subClassOf :c1 }",
    "SELECT ?g ?s WHERE { GRAPH ?g { ?s rdf:type :c0 } }",
];

/// La réponse du moteur arrière : aucune fermeture, des preuves à la demande.
fn proved(snapshot: &Snapshot, text: &str, regime: Entailment, journal: &Journal) -> Result<Vec<String>, String> {
    let cache = At { journal, version: snapshot.version() };
    let budget = Arc::new(Budget::new(1 << 30));
    let options = EntailmentOptions { regime, cache: Some(&cache), engine: EntailmentEngine::Backward, budget: Some(&budget), ..EntailmentOptions::default() };
    let outcome = answer(snapshot, text, options);
    // Rien n'est gardé d'une requête : ni tables, ni fermeture calculée pour elle.
    drop(cache);
    let kept: u64 = journal.closures.lock().unwrap().values().map(|(_, closure)| closure.bytes()).sum();
    let bases = journal.bases.lock().unwrap().len() as u64;
    assert!(budget.used() <= kept + bases * 64_000, "{} octets imputés après la requête, {kept} tenus par les relevés", budget.used());
    outcome
}

/// CA-INF-25 : au fil d'écritures quelconques, les réponses du moteur arrière — qui ne
/// calcule aucune fermeture — sont celles de la référence : mêmes lignes, mêmes refus,
/// mêmes messages. Sous chaque régime, pour des motifs de toutes formes, un graphe seul
/// comme une fusion de graphes, l'état courant comme un état ancien.
#[test]
fn proved_answers_are_recomputed_answers() {
    let regimes = [Entailment::Rdfs, Entailment::RhoDf, Entailment::Rdf];
    let (mut refused, mut compared, mut old_states, mut rows, mut surveys) = (0u64, 0u64, 0u64, 0u64, 0usize);
    for seed in 0..cases() {
        let mut random = Random::new(seed + 0x0BAC_0000);
        let profile = [Profile::Free, Profile::Rdf11, Profile::RhoDf][(seed % 3) as usize];
        let size = 16 + random.below(30);
        let mut pool = random_graph(&mut random, profile, size);
        // De quoi rendre le graphe incohérent de temps à autre, de plusieurs façons à la
        // fois — c'est alors la même contradiction qui doit être désignée.
        if profile != Profile::RhoDf {
            pool.extend(rusted_inference::testing::turtle(
                "ex:p0 rdfs:range rdf:langString . ex:i0 ex:p0 \"a\" . ex:c0 a xsd:string , rdf:langString . ex:i1 ex:p1 \"\\uFFFE\" .
                 ex:i2 ex:p2 \"\\uFFFF\" . ex:i3 ex:p3 <<( ex:i0 ex:p1 \"\\u0000\" )>> . xsd:string rdfs:subClassOf ex:c1 . ex:c1 rdfs:subClassOf rdf:langString .",
            ));
        }
        let storage = Storage::new();
        let journal = Journal::observing(&storage);
        let mut blank_nodes = BlankNodeMap::default();
        let mut previous: Option<Snapshot> = None;
        // Une graine sur deux, tous les termes sont au dictionnaire dès le départ ; sinon
        // ils y entrent au fil des écritures, et le relevé doit les y trouver à mesure.
        if seed % 2 == 0 {
            let mut tx = storage.transaction();
            for triple in &pool {
                let quad = {
                    let mut interner = tx.interner();
                    [
                        interner.subject(&triple.subject, &mut blank_nodes),
                        interner.iri(triple.predicate.as_str()),
                        interner.term(&triple.object, &mut blank_nodes),
                        interner.iri("http://example.org/autre"),
                    ]
                };
                tx.insert(quad);
            }
            tx.commit().expect("validation");
        }
        for step in 0..10 {
            for _ in 0..1 + random.below(3) {
                random_transaction(&storage, &pool, &mut blank_nodes, &mut random);
            }
            let snapshot = storage.snapshot();
            for regime in regimes {
                let mut queries = vec![*random.pick(&[ALL, ALL_IN_G, ALL_IN_G_AND_H])];
                queries.extend((0..5).map(|_| *random.pick(&SHAPES)));
                for query in queries {
                    let expected = recomputed(&snapshot, query, regime);
                    let actual = proved(&snapshot, query, regime, &journal);
                    assert_eq!(actual, expected, "graine {seed}, étape {step}, {regime:?} : {query}");
                    refused += u64::from(expected.is_err());
                    rows += expected.map_or(0, |rows| rows.len() as u64);
                    compared += 1;
                }
            }
            // Une requête attardée sur l'état précédent.
            if let Some(old) = previous.as_ref().filter(|_| random.chance(40)) {
                let (regime, query) = (*random.pick(&regimes), *random.pick(&SHAPES));
                let expected = recomputed(old, query, regime);
                assert_eq!(proved(old, query, regime, &journal), expected, "graine {seed}, étape {step}, état ancien : {query}");
                old_states += 1;
            }
            previous = Some(snapshot);
        }
        surveys += journal.built();
        assert_eq!(journal.updated(), 0, "un relevé ne se met pas à jour : il se refait");
    }
    let cases = cases();
    assert!(refused > 5 * cases && compared > 150 * cases && old_states > cases, "{refused} refus, {compared} comparaisons");
    assert!(rows > 1000 * cases && surveys as u64 > 20 * cases, "{rows} lignes, {surveys} relevés");
    println!("{compared} comparaisons, {rows} lignes, {refused} refus, {old_states} états anciens, {surveys} relevés");
}
