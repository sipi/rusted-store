//! Plafond de mémoire de travail des requêtes (`QueryOptions::memory_limit`).
//!
//! Pour chaque structure que l'évaluation conserve — tri, lignes distinctes, groupes,
//! agrégats, tables de jointure, chemins, graphes construits, quads d'une mise à jour,
//! termes calculés, résultats rendus en mémoire — on vérifie trois choses : sans
//! plafond la requête aboutit ; sous un plafond trop bas elle échoue proprement avec
//! `EvalError::MemoryLimit` ; sous un plafond suffisant elle rend le même résultat.
//! Les requêtes qui ne conservent rien doivent aboutir sous un plafond minuscule.
//!
//! Le plafond couvre aussi ce qui précède l'évaluation — la requête elle-même (texte,
//! unités lexicales, arbre, IRI développées) et les structures du planificateur — ainsi
//! que les documents lus par `LOAD`.

use rusted_store::{
    Error, EvalError, LoadOptions, QueryOptions, QueryParseError, QueryResults, RdfFormat, ResultsFormat, Store,
    StoreOptions, Term, UpdateOptions, parse_query, parse_query_within, parse_update_within,
};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Write;
use std::time::{Duration, Instant};

const PREFIX: &str = "PREFIX : <http://e/> ";
/// Nombre de sujets `:s…` (chacun porte `:p` et `:label`) et longueur de la chaîne
/// `:n0 :next :n1 :next …`.
const N: usize = 20_000;

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
/// Plafond sous lequel seules aboutissent les requêtes qui ne conservent rien.
const TINY: u64 = 16 * KIB;
/// Plafond suffisant pour toutes les requêtes de ce fichier.
const AMPLE: u64 = 64 * MIB;

fn store_with(options: StoreOptions) -> Store {
    let mut data = String::new();
    for i in 0..N {
        writeln!(data, "<http://e/s{i}> <http://e/p> \"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer> .").unwrap();
        writeln!(data, "<http://e/s{i}> <http://e/label> \"label {i}\" .").unwrap();
        writeln!(data, "<http://e/n{i}> <http://e/next> <http://e/n{}> .", i + 1).unwrap();
    }
    let store = Store::with_options(options);
    store.load_str(&data, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
    store
}

fn store() -> Store {
    store_with(StoreOptions { timeout: Some(Duration::from_secs(120)), ..Default::default() })
}

/// Côté du graphe biparti complet `:dense` (`SIDE` × `SIDE` triplets).
const SIDE: usize = 150;

/// Magasin des cas particuliers : un nœud `:hub` relié à `N` nœuds, une chaîne de `N`
/// nœuds anonymes partant de `:root`, et un graphe nommé dense (peu de nœuds, beaucoup
/// de triplets).
fn special_store() -> Store {
    let mut data = String::new();
    for i in 0..N {
        writeln!(data, "<http://e/hub> <http://e/spoke> <http://e/t{i}> .").unwrap();
        writeln!(data, "_:c{i} <http://e/chain> _:c{} .", i + 1).unwrap();
    }
    writeln!(data, "<http://e/root> <http://e/chain> _:c0 .").unwrap();
    for i in 0..SIDE {
        for j in 0..SIDE {
            writeln!(data, "<http://e/a{i}> <http://e/link> <http://e/b{j}> <http://e/dense> .").unwrap();
        }
    }
    let store = Store::with_options(StoreOptions { timeout: Some(Duration::from_secs(120)), ..Default::default() });
    store.load_str(&data, RdfFormat::NQuads, &LoadOptions::default()).unwrap();
    store
}

/// Issue d'une requête, réduite à ce que les tests comparent.
#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    /// Nombre de solutions ou de triplets, et valeur de la première solution.
    Results(usize, Option<String>),
    Boolean(bool),
    MemoryLimit,
    Failure(String),
}

fn outcome_of<T>(result: Result<T, Error>, describe: impl FnOnce(T) -> Outcome) -> Outcome {
    match result {
        Ok(value) => describe(value),
        Err(Error::Evaluation(EvalError::MemoryLimit)) => Outcome::MemoryLimit,
        Err(error) => Outcome::Failure(error.to_string()),
    }
}

/// Flux qui ne retient des résultats que le nombre de lignes et la deuxième ligne
/// (la première solution d'un résultat CSV, après l'en-tête).
#[derive(Default)]
struct LineCounter {
    lines: usize,
    second: Vec<u8>,
}

impl Write for LineCounter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        for &byte in buffer {
            if byte == b'\n' {
                self.lines += 1;
            } else if self.lines == 1 && byte != b'\r' {
                self.second.push(byte);
            }
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn options(limit: Option<u64>) -> QueryOptions {
    QueryOptions { memory_limit: limit, ..Default::default() }
}

/// Évalue un `SELECT` en flux : aucun résultat n'est conservé par l'appelant.
fn select(store: &Store, query: &str, limit: Option<u64>) -> Outcome {
    let result =
        store.query_to_results(&format!("{PREFIX}{query}"), &options(limit), ResultsFormat::Csv, LineCounter::default());
    outcome_of(result, |counter| {
        let first = (counter.lines > 1).then(|| String::from_utf8_lossy(&counter.second).into_owned());
        Outcome::Results(counter.lines.saturating_sub(1), first)
    })
}

/// Évalue un `CONSTRUCT` ou un `DESCRIBE` en flux et rend les lignes N-Triples écrites.
fn graph_lines(store: &Store, query: &str, limit: Option<u64>) -> Result<Vec<String>, Outcome> {
    let mut out = Vec::new();
    match store.query_to_graph(&format!("{PREFIX}{query}"), &options(limit), RdfFormat::NTriples, &mut out) {
        Ok(()) => Ok(String::from_utf8(out).unwrap().lines().map(str::to_owned).collect()),
        Err(Error::Evaluation(EvalError::MemoryLimit)) => Err(Outcome::MemoryLimit),
        Err(error) => Err(Outcome::Failure(error.to_string())),
    }
}

/// Évalue une requête et rend ses résultats en mémoire (`Store::query_with`).
fn collected(store: &Store, query: &str, limit: Option<u64>) -> Outcome {
    outcome_of(store.query_with(&format!("{PREFIX}{query}"), &options(limit)), |results| match results {
        QueryResults::Solutions { rows, .. } => Outcome::Results(rows.len(), None),
        QueryResults::Graph(triples) => Outcome::Results(triples.len(), None),
        QueryResults::Boolean(value) => Outcome::Boolean(value),
    })
}

/// Vérifie qu'une requête aboutit sans plafond, échoue sous `too_low` et rend le même
/// résultat sous un plafond suffisant. Renvoie ce résultat.
#[track_caller]
fn bounded(store: &Store, query: &str, too_low: u64) -> Outcome {
    let reference = select(store, query, None);
    assert!(matches!(reference, Outcome::Results(..)), "sans plafond : {reference:?}\n{query}");
    let started = Instant::now();
    assert_eq!(select(store, query, Some(too_low)), Outcome::MemoryLimit, "plafond de {too_low} octets\n{query}");
    assert!(started.elapsed() < Duration::from_secs(30), "échec tardif : {:?}\n{query}", started.elapsed());
    assert_eq!(select(store, query, Some(AMPLE)), reference, "plafond suffisant\n{query}");
    reference
}

/// Plus petit plafond, au kibioctet près, sous lequel `attempt` aboutit.
#[track_caller]
fn smallest_limit(mut attempt: impl FnMut(u64) -> Outcome) -> u64 {
    let reference = attempt(AMPLE);
    assert!(
        !matches!(reference, Outcome::MemoryLimit | Outcome::Failure(_)),
        "sous un plafond suffisant : {reference:?}"
    );
    let (mut low, mut high) = (0, AMPLE);
    while high - low > KIB {
        let middle = low + (high - low) / 2;
        match attempt(middle) {
            Outcome::MemoryLimit => low = middle,
            Outcome::Failure(message) => panic!("échec inattendu sous un plafond de {middle} octets : {message}"),
            _ => high = middle,
        }
    }
    high
}

/// Vérifie qu'une requête aboutit sous un plafond minuscule, avec le même résultat
/// que sans plafond. Renvoie ce résultat.
#[track_caller]
fn unbounded(store: &Store, query: &str) -> Outcome {
    let reference = select(store, query, None);
    assert!(matches!(reference, Outcome::Results(..)), "sans plafond : {reference:?}\n{query}");
    assert_eq!(select(store, query, Some(TINY)), reference, "plafond minuscule\n{query}");
    reference
}

fn count(outcome: &Outcome) -> usize {
    match outcome {
        Outcome::Results(count, _) => *count,
        other => panic!("résultats attendus : {other:?}"),
    }
}

fn first(outcome: &Outcome) -> &str {
    match outcome {
        Outcome::Results(_, Some(first)) => first,
        other => panic!("une première solution est attendue : {other:?}"),
    }
}

#[test]
fn streaming_queries_need_no_working_memory() {
    let store = store();
    assert_eq!(count(&unbounded(&store, "SELECT ?s ?o WHERE { ?s :p ?o }")), N);
    assert_eq!(count(&unbounded(&store, "SELECT ?s ?o ?l WHERE { ?s :p ?o . ?s :label ?l }")), N);
    assert_eq!(count(&unbounded(&store, "SELECT ?s WHERE { ?s :p ?o FILTER(?o >= 10) }")), N - 10);
    assert_eq!(count(&unbounded(&store, "SELECT ?s WHERE { ?s :p ?o } OFFSET 100 LIMIT 50")), 50);
    assert_eq!(count(&unbounded(&store, "SELECT ?s ?l WHERE { ?s :p ?o OPTIONAL { ?s :label ?l } }")), N);
    assert_eq!(count(&unbounded(&store, "SELECT ?s WHERE { { ?s :p ?o } UNION { ?s :label ?o } }")), 2 * N);
    assert_eq!(count(&unbounded(&store, "SELECT ?s WHERE { ?s :p ?o FILTER NOT EXISTS { ?s :next ?x } }")), N);
    // Un agrégat sans regroupement ne garde qu'un groupe.
    let totals = unbounded(&store, "SELECT (COUNT(*) AS ?c) (SUM(?o) AS ?t) WHERE { ?s :p ?o }");
    assert_eq!(first(&totals), format!("{N},{}", N * (N - 1) / 2));
    // Peu de valeurs distinctes : peu de mémoire.
    assert_eq!(count(&unbounded(&store, "SELECT DISTINCT ?p WHERE { ?s ?p ?o }")), 3);
    assert_eq!(count(&unbounded(&store, "SELECT ?p (COUNT(*) AS ?c) WHERE { ?s ?p ?o } GROUP BY ?p")), 3);
    // Un calcul sur des entiers ne crée aucun terme à conserver.
    assert_eq!(count(&unbounded(&store, "SELECT (?o + 1 AS ?c) WHERE { ?s :p ?o }")), N);
    // Un pas de chemin sans répétition ne retient rien.
    assert_eq!(count(&unbounded(&store, "SELECT ?s ?x WHERE { ?s :p|:label ?x }")), 2 * N);
    assert_eq!(collected(&store, "ASK { ?s :p 7 }", Some(TINY)), Outcome::Boolean(true));
}

#[test]
fn sorting_is_bounded() {
    let store = store();
    let sorted = bounded(&store, "SELECT ?o ?s WHERE { ?s :p ?o } ORDER BY DESC(?o)", MIB);
    assert_eq!(count(&sorted), N);
    assert_eq!(first(&sorted), format!("{},http://e/s{}", N - 1, N - 1));
    // Une tranche initiale ne demande que la mémoire de la tranche.
    let top = select(&store, "SELECT ?o WHERE { ?s :p ?o } ORDER BY DESC(?o) LIMIT 10", Some(512 * KIB));
    assert_eq!(count(&top), 10, "{top:?}");
    assert_eq!(first(&top), (N - 1).to_string());
    // Avec DISTINCT, toutes les lignes sont triées : la mémoire redevient proportionnelle.
    let distinct = "SELECT DISTINCT ?o WHERE { ?s :p ?o } ORDER BY DESC(?o) LIMIT 10";
    assert_eq!(count(&bounded(&store, distinct, 512 * KIB)), 10);
}

#[test]
fn distinct_rows_are_bounded() {
    let store = store();
    assert_eq!(count(&bounded(&store, "SELECT DISTINCT ?s ?o WHERE { ?s :p ?o }", 512 * KIB)), N);
    // Les lignes écartées ne coûtent rien : seules les lignes distinctes sont retenues.
    let repeated = "SELECT DISTINCT ?l WHERE { ?s :label ?l . ?t :p 1 . ?u :p 2 }";
    assert_eq!(count(&bounded(&store, repeated, 512 * KIB)), N);
}

#[test]
fn groups_and_aggregates_are_bounded() {
    let store = store();
    let groups = "SELECT ?s (COUNT(*) AS ?c) WHERE { ?s ?p ?o } GROUP BY ?s";
    assert_eq!(count(&bounded(&store, groups, MIB)), 2 * N);
    let distinct_values = bounded(&store, "SELECT (COUNT(DISTINCT ?o) AS ?c) WHERE { ?s ?p ?o }", 512 * KIB);
    // Entiers, libellés et nœuds de la chaîne (sauf le premier, qui n'est jamais objet).
    assert_eq!(first(&distinct_values), (3 * N).to_string());
    let distinct_rows = bounded(&store, "SELECT (COUNT(DISTINCT *) AS ?c) WHERE { ?s :p ?o }", 512 * KIB);
    assert_eq!(first(&distinct_rows), N.to_string());
    // Un agrégat DISTINCT par groupe : chaque groupe a son ensemble de valeurs.
    let per_group = "SELECT ?s (COUNT(DISTINCT ?o) AS ?c) WHERE { ?s :p ?o } GROUP BY ?s";
    assert_eq!(count(&bounded(&store, per_group, MIB)), N);
    // Le texte concaténé compte, pendant sa construction puis comme terme calculé.
    let concat = bounded(&store, "SELECT (STRLEN(GROUP_CONCAT(?l; separator=\"\")) AS ?n) WHERE { ?s :label ?l }", 256 * KIB);
    let expected: usize = (0..N).map(|i| format!("label {i}").len()).sum();
    assert_eq!(first(&concat), expected.to_string());
}

#[test]
fn materialized_tables_are_bounded() {
    let store = store();
    // MINUS dont la seule variable commune n'est liée à coup sûr d'aucun côté :
    // l'opérande droit est matérialisé (ici il n'écarte rien, `?l` n'y étant jamais lié).
    let minus = "SELECT ?s WHERE { ?s :p ?o OPTIONAL { ?s :label ?l } MINUS { ?x :next ?y OPTIONAL { ?y :label ?l } } }";
    assert_eq!(count(&bounded(&store, minus, 128 * KIB)), N);
    // Sans variable commune possible, MINUS n'écarte rien et ne matérialise rien.
    assert_eq!(count(&unbounded(&store, "SELECT ?s WHERE { ?s :p ?o MINUS { ?x :label ?l } }")), N);
    // Sous-requête jointe par une table indexée sur la variable commune.
    let sub_select = "SELECT ?s ?c WHERE { ?s :p ?o { SELECT ?s (COUNT(*) AS ?c) WHERE { ?s ?q ?x } GROUP BY ?s } }";
    assert_eq!(count(&bounded(&store, sub_select, MIB)), N);
}

#[test]
fn property_paths_are_bounded() {
    let store = store();
    // Fermeture depuis un nœud : l'ensemble des nœuds atteints.
    let closure = bounded(&store, "SELECT (COUNT(*) AS ?c) WHERE { :n0 :next+ ?o }", 256 * KIB);
    assert_eq!(first(&closure), N.to_string());
    let backwards = bounded(&store, &format!("SELECT (COUNT(*) AS ?c) WHERE {{ ?s :next* :n{N} }}"), 256 * KIB);
    assert_eq!(first(&backwards), (N + 1).to_string());
    // Deux extrémités libres : la liste des nœuds du graphe.
    let all_nodes = bounded(&store, "SELECT (COUNT(*) AS ?c) WHERE { ?x :label* ?y }", MIB);
    // Chaque nœud avec lui-même (4 N + 1 nœuds), plus chaque sujet avec son libellé.
    assert_eq!(first(&all_nodes), (5 * N + 1).to_string());
    // Zéro ou un pas, extrémités libres : les couples déjà donnés.
    let optional_step = bounded(&store, "SELECT (COUNT(*) AS ?c) WHERE { ?x :label? ?y }", MIB);
    assert_eq!(first(&optional_step), (5 * N + 1).to_string());
    // La mémoire d'une fermeture est rendue : vingt mille fermetures d'un nœud chacune
    // tiennent sous un plafond que leur somme dépasserait.
    let many = select(&store, "SELECT (COUNT(*) AS ?c) WHERE { ?s :label ?l . ?s :p+ ?o }", Some(256 * KIB));
    assert_eq!(first(&many), N.to_string(), "{many:?}");
    // Un pas ou plus, extrémités libres : la liste des nœuds de départ.
    let starts = bounded(&store, "SELECT (COUNT(*) AS ?c) WHERE { ?x :label+ ?y }", 256 * KIB);
    assert_eq!(first(&starts), N.to_string());
    // Zéro ou un pas d'un chemin à nombreux aboutissements, depuis un nœud ou vers un nœud.
    let forward = bounded(&store, "SELECT (COUNT(*) AS ?c) WHERE { :n0 (:next+)? ?o }", 128 * KIB);
    assert_eq!(first(&forward), (N + 1).to_string());
    let backward = bounded(&store, &format!("SELECT (COUNT(*) AS ?c) WHERE {{ ?s (:next+)? :n{N} }}"), 128 * KIB);
    assert_eq!(first(&backward), (N + 1).to_string());
}

#[test]
fn dense_graphs_and_hubs_are_bounded() {
    let store = special_store();
    // Zéro ou un pas, extrémités libres, dans un graphe dense : les couples donnés
    // l'emportent sur la liste des nœuds.
    let pairs = bounded(&store, "SELECT (COUNT(*) AS ?c) WHERE { GRAPH :dense { ?x :link? ?y } }", 256 * KIB);
    assert_eq!(first(&pairs), (2 * SIDE + SIDE * SIDE).to_string());
    // Nœud à très grand éventail : ses voisins sont listés avant d'être visités, même
    // quand le parcours s'arrête au premier.
    let hub = bounded(&store, "SELECT (COUNT(*) AS ?c) WHERE { :hub :spoke+ :t0 }", 64 * KIB);
    assert_eq!(first(&hub), "1");
    // DESCRIBE suit les nœuds anonymes : il retient ceux qu'il a décrits.
    let describe = "DESCRIBE :root";
    assert_eq!(graph_lines(&store, describe, None).unwrap().len(), N + 1);
    assert_eq!(graph_lines(&store, describe, Some(256 * KIB)).unwrap_err(), Outcome::MemoryLimit);
    assert_eq!(graph_lines(&store, describe, Some(AMPLE)).unwrap().len(), N + 1);
}

#[test]
fn working_memory_is_released_between_sub_evaluations() {
    let store = store();
    // Chaque EXISTS trie le résultat de sa sous-requête : la mémoire de chaque tri est
    // rendue, sinon leur somme (vingt mille lignes) dépasserait le plafond.
    let query = "SELECT (COUNT(*) AS ?c) WHERE { ?s :p ?o FILTER EXISTS { SELECT ?x WHERE { ?x :p ?o } ORDER BY ?x } }";
    let outcome = select(&store, query, Some(256 * KIB));
    assert_eq!(first(&outcome), N.to_string(), "{outcome:?}");
    // Même chose pour les groupes et les lignes distinctes d'une sous-requête répétée.
    let query = "SELECT (COUNT(*) AS ?c) WHERE { ?s :p ?o FILTER EXISTS { SELECT DISTINCT ?x (COUNT(*) AS ?n) WHERE { ?x :p ?o } GROUP BY ?x } }";
    let outcome = select(&store, query, Some(256 * KIB));
    assert_eq!(first(&outcome), N.to_string(), "{outcome:?}");
}

#[test]
fn constructed_graphs_are_bounded() {
    let store = store();
    let construct = "CONSTRUCT { ?s :q ?o } WHERE { { ?s :p ?o } UNION { ?s :p ?o } }";
    let reference = graph_lines(&store, construct, None).unwrap();
    assert_eq!(reference.len(), N, "chaque triplet une seule fois");
    let expected: HashSet<&str> = reference.iter().map(String::as_str).collect();

    // Rendu en mémoire, le graphe doit être sans doublon : sous un plafond trop bas, la
    // requête échoue.
    assert_eq!(collected(&store, construct, Some(256 * KIB)), Outcome::MemoryLimit);
    assert_eq!(collected(&store, construct, Some(AMPLE)), Outcome::Results(N, None));

    // Écrit dans un document, le graphe peut répéter des triplets : la requête aboutit
    // et décrit le même graphe.
    let degraded = graph_lines(&store, construct, Some(256 * KIB)).unwrap();
    assert!(degraded.len() > N && degraded.len() <= 2 * N, "{} lignes", degraded.len());
    assert_eq!(degraded.iter().map(String::as_str).collect::<HashSet<_>>(), expected);
    assert_eq!(graph_lines(&store, construct, Some(AMPLE)).unwrap().len(), N);

    // Rendu en mémoire, le graphe n'a jamais de doublon, quel que soit le plafond — y
    // compris quand le tri d'une sous-requête occupe presque toute la mémoire permise
    // et que l'ensemble des triplets émis ne peut plus grandir.
    let squeezed = "CONSTRUCT { ?s :q ?o } WHERE { SELECT ?s ?o WHERE { { ?s :p ?o } UNION { ?s :p ?o } } ORDER BY ?o }";
    let mut refusals = 0;
    let limits: Vec<u64> = (4..=64).map(|step| step * 256 * KIB).collect();
    for &limit in &limits {
        match collected(&store, squeezed, Some(limit)) {
            Outcome::MemoryLimit => refusals += 1,
            outcome => assert_eq!(outcome, Outcome::Results(N, None), "plafond de {} Kio", limit / KIB),
        }
    }
    assert!(refusals > 0 && refusals < limits.len(), "{refusals} refus : les deux issues sont attendues");

    // DESCRIBE retient les ressources décrites.
    let describe = "DESCRIBE ?s WHERE { ?s :p ?o }";
    assert_eq!(graph_lines(&store, describe, None).unwrap().len(), 2 * N);
    assert_eq!(graph_lines(&store, describe, Some(256 * KIB)).unwrap_err(), Outcome::MemoryLimit);
    assert_eq!(graph_lines(&store, describe, Some(AMPLE)).unwrap().len(), 2 * N);
}

#[test]
fn updates_are_bounded_and_atomic() {
    let store = store();
    let before = store.len();
    let update = format!("{PREFIX} INSERT {{ ?s :q ?o }} WHERE {{ ?s :p ?o }}");
    let limited = |limit: u64| UpdateOptions { memory_limit: Some(limit), ..Default::default() };
    // Les quads à insérer s'accumulent avant d'être appliqués.
    let refused = store.update_with(&update, &limited(256 * KIB));
    assert!(matches!(refused, Err(Error::Evaluation(EvalError::MemoryLimit))), "{refused:?}");
    assert_eq!(store.len(), before, "une mise à jour refusée ne modifie rien");
    // Une opération refusée annule aussi celles qui la précèdent.
    let two_steps = format!("{PREFIX} INSERT DATA {{ :a :b :c }} ; INSERT {{ ?s :q ?o }} WHERE {{ ?s :p ?o }}");
    let refused = store.update_with(&two_steps, &limited(256 * KIB));
    assert!(matches!(refused, Err(Error::Evaluation(EvalError::MemoryLimit))), "{refused:?}");
    assert_eq!(store.len(), before);
    // La clause WHERE est soumise au même plafond que les requêtes.
    let sorted = format!("{PREFIX} INSERT {{ ?s :first ?o }} WHERE {{ SELECT ?s ?o WHERE {{ ?s :p ?o }} ORDER BY ?o LIMIT 5 }}");
    store.update_with(&sorted, &limited(512 * KIB)).unwrap();
    assert_eq!(store.len(), before + 5);
    let grouped = format!("{PREFIX} INSERT {{ ?s :count ?c }} WHERE {{ SELECT ?s (COUNT(*) AS ?c) WHERE {{ ?s ?p ?o }} GROUP BY ?s }}");
    let refused = store.update_with(&grouped, &limited(512 * KIB));
    assert!(matches!(refused, Err(Error::Evaluation(EvalError::MemoryLimit))), "{refused:?}");
    assert_eq!(store.len(), before + 5);
    // Comptent aussi : la table des nœuds anonymes que le gabarit crée (un par
    // solution), et les termes calculés que l'insertion inscrit au dictionnaire du
    // magasin, en plus de leur copie dans celui de la requête.
    let smallest = |update: &str| {
        let update = format!("{PREFIX} {update}");
        smallest_limit(|limit| {
            // Chaque essai part du même magasin : une mise à jour qui aboutit le modifie.
            outcome_of(self::store().update_with(&update, &limited(limit)), |()| Outcome::Boolean(true))
        })
    };
    let plain = smallest("INSERT { ?s :q ?o } WHERE { ?s :p ?o }");
    // Le coût propre de la mise à jour reste compté pendant qu'elle s'évalue : allongée
    // d'un commentaire de 4 Mo, elle demande 4 Mo de plus.
    let padded = smallest(&format!("INSERT {{ ?s :q ?o }} WHERE {{ ?s :p ?o }} #{}", "x".repeat(4 << 20)));
    assert!(plain > MIB && padded >= plain + 4 * MIB, "sans commentaire : {plain} octets ; avec : {padded} octets");
    let blank = smallest("INSERT { _:b :q ?o } WHERE { ?s :p ?o }");
    assert!(blank >= plain + (N * 48) as u64, "sans nœud anonyme : {plain} octets ; avec : {blank} octets");
    let computed = "?s :p ?o BIND(CONCAT(\"valeur \", STR(?o)) AS ?t)";
    let evaluated = smallest_limit(|limit| select(&store, &format!("SELECT (COUNT(?t) AS ?c) WHERE {{ {computed} }}"), Some(limit)));
    let inserted = smallest(&format!("INSERT {{ ?s :q ?t }} WHERE {{ {computed} }}"));
    assert!(
        inserted >= evaluated + (N * (32 + 48)) as u64,
        "termes calculés : {evaluated} octets ; puis insérés : {inserted} octets"
    );
    // Sous un plafond suffisant, la mise à jour s'applique.
    store.update_with(&update, &limited(AMPLE)).unwrap();
    assert_eq!(store.len(), before + 5 + N);
    store.update_with(&format!("{PREFIX} DELETE {{ ?s :q ?o }} WHERE {{ ?s :q ?o }}"), &limited(AMPLE)).unwrap();
    assert_eq!(store.len(), before + 5);
}

/// Valeur entière de l'unique solution d'une requête de décompte.
fn counted(results: Result<QueryResults, Error>) -> String {
    match results {
        Ok(QueryResults::Solutions { rows, .. }) => match rows.as_slice() {
            [row] => match row.as_slice() {
                [Some(Term::Literal(literal))] => literal.value().to_owned(),
                other => panic!("un entier est attendu : {other:?}"),
            },
            other => panic!("une solution est attendue : {} solutions", other.len()),
        },
        Ok(other) => panic!("des solutions sont attendues : {other:?}"),
        Err(error) => panic!("la requête a échoué : {error}"),
    }
}

/// La requête elle-même compte dans le plafond : son texte, ses unités lexicales, son
/// arbre et ses IRI développées. L'analyse s'arrête dès que le plafond est dépassé —
/// quelques centaines de kilooctets de texte peuvent demander des gigaoctets.
#[test]
fn the_query_itself_is_bounded() {
    let store = Store::new();
    let limited = |limit: u64| QueryOptions { memory_limit: Some(limit), ..Default::default() };
    let started = Instant::now();
    let long = "a".repeat(100_000);
    let count = |block: String| format!("SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?x {{ {block} }} }}");
    let bombs = [
        // Un préfixe de 100 Ko employé 1 500 fois : le texte (110 Ko) et ses unités
        // lexicales tiennent largement sous le plafond, pas les 150 Mo de noms développés.
        format!("PREFIX p: <http://e/{long}/> {}", count("p:x ".repeat(1_500))),
        // Une IRI de base de 100 Ko et 1 500 IRI relatives.
        format!("BASE <http://e/{long}/> {}", count("<x> ".repeat(1_500))),
        // Le même préfixe dans des motifs de triplets, puis dans un gabarit.
        format!("PREFIX p: <http://e/{long}/> SELECT * WHERE {{ {} }}", "?s p:p ?o . ".repeat(1_500)),
        format!("PREFIX p: <http://e/{long}/> CONSTRUCT {{ {} }} WHERE {{ ?s ?p ?o }}", "?s p:p ?o . ".repeat(1_500)),
        // Deux millions de valeurs d'un chiffre : 4 Mo de texte, des centaines de
        // mégaoctets d'unités lexicales et de termes.
        count("1 ".repeat(2_000_000)),
        // Un seul littéral plus long que le plafond.
        format!("SELECT * WHERE {{ ?s ?p \"{}\" }}", "x".repeat(8 << 20)),
        // Un commentaire plus long que le plafond : le texte compte, même s'il ne
        // produit aucune unité lexicale.
        format!("SELECT * WHERE {{ ?s ?p ?o }} #{}", "x".repeat(8 << 20)),
    ];
    for bomb in &bombs {
        let head = &bomb[..bomb.len().min(60)];
        let refused = store.query_with(bomb, &limited(4 * MIB));
        assert!(matches!(refused, Err(Error::Evaluation(EvalError::MemoryLimit))), "{head}… : {}", refused.is_ok());
        assert_eq!(parse_query_within(bomb, None, Some(4 * MIB)).err(), Some(QueryParseError::MemoryLimit), "{head}…");
        let prepared = store.prepare_query(bomb, &limited(4 * MIB));
        assert!(matches!(prepared, Err(Error::Evaluation(EvalError::MemoryLimit))), "{head}…");
    }
    assert!(started.elapsed() < Duration::from_secs(20), "refus tardifs : {:?}", started.elapsed());

    // Le coût propre d'une requête est mesuré par l'analyse : c'est le seuil exact en
    // dessous duquel elle est refusée.
    let values = count("1 ".repeat(20_000));
    let own = parse_query(&values, None).unwrap().complexity.bytes;
    assert!(own > 2 * MIB && own < 16 * MIB, "coût propre de 20 000 valeurs : {own} octets");
    assert!(matches!(store.query_with(&values, &limited(own - 1)), Err(Error::Evaluation(EvalError::MemoryLimit))));
    assert_eq!(counted(store.query_with(&values, &limited(own + 64 * KIB))), "20000");
    assert_eq!(counted(store.query_with(&values, &QueryOptions::default())), "20000");
    // Ce coût reste compté pendant l'évaluation : la même requête, allongée d'un
    // commentaire, demande d'autant plus de mémoire pour trier les mêmes lignes.
    let data = self::store();
    let sorted = "SELECT ?o ?s WHERE { ?s <http://e/p> ?o } ORDER BY DESC(?o)";
    let padded = format!("{sorted} #{}", "x".repeat(4 << 20));
    let padding = parse_query(&padded, None).unwrap().complexity.bytes - parse_query(sorted, None).unwrap().complexity.bytes;
    assert!(padding >= 4 * MIB && padding < 5 * MIB, "coût du commentaire : {padding} octets");
    let smallest = |query: &str| {
        smallest_limit(|limit| {
            let written = data.query_to_results(query, &limited(limit), ResultsFormat::Csv, LineCounter::default());
            outcome_of(written, |counter| Outcome::Results(counter.lines, None))
        })
    };
    let (short, long) = (smallest(sorted), smallest(&padded));
    assert!(short > 2 * MIB, "tri de {N} lignes : {short} octets");
    // (Les plus petits plafonds sont cherchés au kibioctet près.)
    assert!(long + 2 * KIB >= short + padding, "sans commentaire : {short} octets ; avec : {long} octets");
    // Une requête ordinaire ne coûte que quelques kilooctets.
    let small = parse_query("SELECT * WHERE { ?s ?p ?o } LIMIT 10", None).unwrap().complexity.bytes;
    assert!(small < TINY, "coût propre d'une petite requête : {small} octets");
    // Le plafond du magasin vaut à défaut de celui de l'appel.
    let strict = Store::with_options(StoreOptions { memory_limit: Some(MIB), ..Default::default() });
    assert!(matches!(strict.query(&values), Err(Error::Evaluation(EvalError::MemoryLimit))));
    assert_eq!(counted(strict.query_with(&values, &limited(AMPLE))), "20000");

    // Une erreur de syntaxe reste une erreur de syntaxe, avec sa position.
    for limit in [Some(64 * KIB), Some(AMPLE), None] {
        let options = QueryOptions { memory_limit: limit, ..Default::default() };
        let error = store.query_with("SELECT * WHERE { ?s ?p }", &options).unwrap_err();
        assert!(matches!(&error, Error::Syntax(syntax) if syntax.line == 1), "{error}");
    }
    // … même au bout d'une requête volumineuse qui tient sous le plafond.
    let broken = format!("{} }}", count("1 ".repeat(20_000)));
    assert!(matches!(store.query_with(&broken, &limited(AMPLE)), Err(Error::Syntax(_))));

    // Mises à jour : les données en ligne comptent de même, et rien n'est modifié.
    let data: String = (0..N).map(|i| format!("<http://e/s{i}> <http://e/p> {i} . ")).collect();
    let insert = format!("INSERT DATA {{ {data} }}");
    let update = |limit: u64| UpdateOptions { memory_limit: Some(limit), ..Default::default() };
    let refused = store.update_with(&insert, &update(MIB));
    assert!(matches!(refused, Err(Error::Evaluation(EvalError::MemoryLimit))), "{refused:?}");
    assert_eq!(parse_update_within(&insert, None, Some(MIB)).err(), Some(QueryParseError::MemoryLimit));
    assert!(matches!(store.prepare_update(&insert, &update(MIB)), Err(Error::Evaluation(EvalError::MemoryLimit))));
    assert!(store.is_empty());
    // Une opération valide suivie de données trop volumineuses : tout est refusé.
    let two_steps = format!("INSERT DATA {{ <http://e/a> <http://e/b> <http://e/c> }} ; {insert}");
    assert!(matches!(store.update_with(&two_steps, &update(MIB)), Err(Error::Evaluation(EvalError::MemoryLimit))));
    assert!(store.is_empty());
    store.update_with(&insert, &update(AMPLE)).unwrap();
    assert_eq!(store.len(), N);
}

/// Les structures du planificateur comptent aussi. Une requête de 20 000 variables et
/// de 3 000 branches d'union s'écrit en 250 Ko et coûte une vingtaine de mégaoctets à
/// l'analyse ; le planificateur attache à chaque branche des ensembles de variables,
/// dont la taille totale croît comme le produit des deux nombres (40 Mo de plus ici).
#[test]
fn planning_is_bounded() {
    let store = Store::new();
    let limited = |limit: u64| QueryOptions { memory_limit: Some(limit), ..Default::default() };
    let header: String = (0..20_000).map(|i| format!("?v{i} ")).collect();
    let branches = vec!["{ ?v19999 <http://e/p> 1 }"; 3_000].join(" UNION ");
    let query = format!("SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ({header}) {{ }} {branches} }}");
    assert!(query.len() < 300 << 10);
    let own = parse_query(&query, None).unwrap().complexity.bytes;
    assert!(own < 32 * MIB, "coût propre : {own} octets");
    // La requête tient sous ce plafond — son analyse aboutit —, sa planification non.
    let options = limited(own + 4 * MIB);
    let prepared = store.prepare_query(&query, &options).unwrap();
    let started = Instant::now();
    let refused = store.query_with(&query, &options);
    assert!(matches!(refused, Err(Error::Evaluation(EvalError::MemoryLimit))), "{}", refused.is_ok());
    let refused = store.write_query_results(&prepared, &options, ResultsFormat::Csv, Vec::new());
    assert!(matches!(refused, Err(Error::Evaluation(EvalError::MemoryLimit))), "{}", refused.is_ok());
    assert!(started.elapsed() < Duration::from_secs(10), "refus tardif : {:?}", started.elapsed());
    // Sous un plafond du double de ce que la requête occupe vraiment, elle aboutit.
    assert_eq!(counted(store.query_with(&query, &limited(128 * MIB))), "0");
    assert_eq!(counted(store.query_with(&query, &QueryOptions::default())), "0");
    // Même chose dans la clause WHERE d'une mise à jour (ici par une sous-requête, dont
    // la projection demande les variables de chaque branche).
    let update =
        format!("INSERT {{ <http://e/s> <http://e/p> ?v0 }} WHERE {{ SELECT * WHERE {{ VALUES ({header}) {{ }} {branches} }} }}");
    let own = rusted_store::parse_update(&update, None).unwrap().complexity.bytes;
    let refused = store.update_with(&update, &UpdateOptions { memory_limit: Some(own + 4 * MIB), ..Default::default() });
    assert!(matches!(refused, Err(Error::Evaluation(EvalError::MemoryLimit))), "{refused:?}");
    store.update_with(&update, &UpdateOptions { memory_limit: Some(128 * MIB), ..Default::default() }).unwrap();
    assert!(store.is_empty());

    // L'échéance vaut dès la planification : elle n'attend pas la première solution.
    let expired = QueryOptions { timeout: Some(Duration::ZERO), ..Default::default() };
    let started = Instant::now();
    let outcome = store.query_with(&query, &expired);
    assert!(matches!(outcome, Err(Error::Evaluation(EvalError::Timeout))), "{}", outcome.is_ok());
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

/// `LOAD` lit le document entier : sa taille, les structures de son analyse (arbre
/// RDF/XML, table des préfixes Turtle), ses quads en attente, la table de ses nœuds
/// anonymes et les termes qu'il ajoute au dictionnaire comptent dans le plafond de la
/// mise à jour.
#[test]
fn loaded_documents_are_bounded() {
    let directory = std::env::temp_dir().join(format!("rusted-store-memory-load-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let write = |name: &str, content: String| -> (String, u64) {
        let path = directory.join(name);
        std::fs::write(&path, &content).unwrap();
        (rusted_store::remote::file_iri(&path).unwrap(), content.len() as u64)
    };
    // 20 000 triplets ordinaires : 1 Mo de texte, près de 4 Mo pour les triplets en
    // attente et leur application au magasin, 2 Mo de termes nouveaux.
    let (plain, plain_size) =
        write("plain.nt", (0..N).map(|i| format!("<http://e/doc{i}> <http://e/p> \"valeur {i}\" .\n")).collect());
    // 40 000 nœuds anonymes distincts : 0,6 Mo de texte, plus de 5 Mo de table.
    let (blank, blank_size) = write("blank.nt", (0..N).map(|i| format!("_:a{i} <http://e/p> _:b{i} .\n")).collect());
    // 30 000 préfixes distincts : 1 Mo de texte, plus de 6 Mo de table.
    let (prefixes, prefixes_size) = write(
        "prefixes.ttl",
        (0..30_000).map(|i| format!("@prefix p{i}: <http://e/{i}/> .\n")).collect::<String>() + "p0:s p1:p p2:o .\n",
    );
    // RDF/XML : 40 000 éléments de douze octets, qui en occupent plusieurs centaines
    // chacun dans l'arbre XML du document (0,5 Mo de texte).
    let (dense, dense_size) = write(
        "dense.rdf",
        format!(
            "<rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#' xmlns:n='http://e/'>\
             <rdf:Description rdf:about='http://e/s'>{}</rdf:Description></rdf:RDF>",
            "<n:p>1</n:p>".repeat(40_000)
        ),
    );
    // Turtle : un préfixe de 20 Ko employé par 4 000 noms distincts — 80 Mo de termes
    // pour 70 Ko de texte.
    let (expansion, expansion_size) = write(
        "expansion.ttl",
        format!("@prefix p: <http://e/{}/> .\n", "a".repeat(20_000))
            + &(0..2_000).map(|i| format!("p:s{i} <http://e/p> p:o{i} .\n")).collect::<String>(),
    );
    assert!(plain_size > 900 * KIB && blank_size < MIB && prefixes_size < 2 * MIB && dense_size < 512 * KIB);
    assert!(expansion_size < 128 * KIB);

    let store = Store::with_options(StoreOptions { allow_file_load: true, ..Default::default() });
    let load = |iri: &str, room: Option<u64>| {
        let update = format!("LOAD <{iri}>");
        // Le plafond laisse `room` octets au-delà du coût propre de la mise à jour.
        let own = rusted_store::parse_update(&update, None).unwrap().complexity.bytes;
        let options = UpdateOptions { memory_limit: room.map(|room| own + room), ..Default::default() };
        store.update_with(&update, &options)
    };
    let refused = |iri: &str, room: u64| {
        let before = store.len();
        let started = Instant::now();
        let outcome = load(iri, Some(room));
        assert!(matches!(outcome, Err(Error::Evaluation(EvalError::MemoryLimit))), "{iri} sous {room} octets : {outcome:?}");
        assert!(started.elapsed() < Duration::from_secs(10), "{iri} : échec tardif ({:?})", started.elapsed());
        assert_eq!(store.len(), before, "un chargement refusé ne modifie rien");
    };
    // Document plus long que la mémoire disponible : il n'est pas lu en entier.
    refused(&plain, 512 * KIB);
    // Fichier sans fin (ici `/dev/zero`, sous un nom que `LOAD` accepte) : la lecture
    // s'arrête un octet après la taille admise.
    #[cfg(unix)]
    {
        let link = directory.join("endless.nt");
        std::os::unix::fs::symlink("/dev/zero", &link).unwrap();
        refused(&rusted_store::remote::file_iri(&link).unwrap(), 4 * MIB);
    }
    // Document lisible, mais dont les quads en attente ne tiennent pas dans ce qui reste.
    refused(&plain, plain_size + 512 * KIB);
    // Table des nœuds anonymes, table des préfixes, arbre XML.
    refused(&blank, blank_size + 2 * MIB);
    refused(&prefixes, prefixes_size + 4 * MIB);
    refused(&dense, 8 * MIB);
    // Termes nouveaux : le texte et ses quads tiendraient largement.
    refused(&expansion, 8 * MIB);
    // SILENT ne masque pas un manque de mémoire, et l'échec annule toute la mise à jour.
    let before = store.len();
    let silent = format!("INSERT DATA {{ <http://e/a> <http://e/b> <http://e/c> }} ; LOAD SILENT <{plain}>");
    let own = rusted_store::parse_update(&silent, None).unwrap().complexity.bytes;
    let outcome = store.update_with(&silent, &UpdateOptions { memory_limit: Some(own + 512 * KIB), ..Default::default() });
    assert!(matches!(outcome, Err(Error::Evaluation(EvalError::MemoryLimit))), "{outcome:?}");
    assert_eq!(store.len(), before);

    // Sous un plafond suffisant, puis sans plafond, tout se charge.
    load(&plain, Some(plain_size + 8 * MIB)).unwrap();
    assert_eq!(store.len(), N);
    // Les termes d'un document ne comptent que s'ils sont nouveaux : rechargé, le même
    // document tient sous un plafond qui ne lui suffit pas dans un magasin vide.
    load(&plain, Some(plain_size + 4 * MIB)).unwrap();
    assert_eq!(store.len(), N);
    // Ses triplets en attente et leur application, eux, comptent toujours.
    refused(&plain, plain_size + 3 * MIB);
    let empty = Store::with_options(StoreOptions { allow_file_load: true, ..Default::default() });
    let update = format!("LOAD <{plain}>");
    let own = rusted_store::parse_update(&update, None).unwrap().complexity.bytes;
    let outcome = empty.update_with(&update, &UpdateOptions { memory_limit: Some(own + plain_size + 4 * MIB), ..Default::default() });
    assert!(matches!(outcome, Err(Error::Evaluation(EvalError::MemoryLimit))), "{outcome:?}");
    assert!(empty.is_empty());
    load(&blank, Some(blank_size + 12 * MIB)).unwrap();
    assert_eq!(store.len(), 2 * N);
    load(&prefixes, Some(prefixes_size + 32 * MIB)).unwrap();
    assert_eq!(store.len(), 2 * N + 1);
    load(&dense, Some(dense_size + 64 * MIB)).unwrap();
    assert_eq!(store.len(), 2 * N + 2, "40 000 fois le même triplet");
    load(&blank, None).unwrap();
    assert_eq!(store.len(), 3 * N + 2, "les nœuds anonymes d'un second chargement sont neufs");
    load(&expansion, Some(expansion_size + 128 * MIB)).unwrap();
    assert_eq!(store.len(), 3 * N + 2 + 2_000);
    std::fs::remove_dir_all(&directory).unwrap();
}

/// Les termes qu'un `LOAD` ajoute au dictionnaire du magasin comptent pour ce qu'ils
/// y occupent au moment défavorable (texte, case de la table de hachage qui double,
/// position), tels que mesurés (`docs/performances.md`, § 4) ; les termes déjà connus
/// ne comptent pas.
#[test]
fn terms_added_by_a_load_are_counted() {
    let directory = std::env::temp_dir().join(format!("rusted-store-memory-terms-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let write = |name: &str, content: &str| -> String {
        let path = directory.join(name);
        std::fs::write(&path, content).unwrap();
        rusted_store::remote::file_iri(&path).unwrap()
    };
    // N triplets ordinaires, puis N triplets dont l'objet est un terme-triplet formé
    // des mêmes termes : le second document n'apporte au dictionnaire que ses
    // termes-triplets, si le premier est déjà chargé et si `:r…` et `:q` sont connus.
    let (mut plain, mut quoted, mut names, mut text) = (String::new(), String::new(), String::new(), 0);
    for i in 0..N {
        let (subject, value) = (format!("http://e/doc{i}"), format!("valeur {i}"));
        text += subject.len() + value.len();
        writeln!(plain, "<{subject}> <http://e/p> \"{value}\" .").unwrap();
        writeln!(quoted, "<http://e/r{i}> <http://e/q> <<( <{subject}> <http://e/p> \"{value}\" )>> .").unwrap();
        writeln!(names, "<http://e/r{i}> <http://e/q> <http://e/r{i}> .").unwrap();
    }
    let (plain_iri, quoted_iri) = (write("plain.nt", &plain), write("quoted.nt", &quoted));
    // Plus petit plafond sous lequel `LOAD <iri>` aboutit dans un magasin où `known` est
    // déjà chargé. Chaque essai part d'un magasin neuf : un chargement refusé laisse
    // au dictionnaire les termes qu'il a eu le temps d'y inscrire.
    let smallest = |iri: &str, known: &[&str]| {
        let update = format!("LOAD <{iri}>");
        smallest_limit(|limit| {
            let store = Store::with_options(StoreOptions { allow_file_load: true, ..Default::default() });
            for document in known {
                store.load_str(document, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
            }
            let options = UpdateOptions { memory_limit: Some(limit), ..Default::default() };
            outcome_of(store.update_with(&update, &options), |()| Outcome::Boolean(true))
        })
    };
    // 2 N chaînes nouvelles : leur texte et au moins 45 octets chacune.
    let (new_strings, known_strings) = (smallest(&plain_iri, &[]), smallest(&plain_iri, &[&plain]));
    assert!(
        new_strings >= known_strings + (text + 2 * N * 45) as u64,
        "chaînes connues : {known_strings} octets ; nouvelles : {new_strings} octets"
    );
    // N termes-triplets nouveaux : au moins 135 octets chacun.
    let new_triples = smallest(&quoted_iri, &[&plain, &names]);
    let known_triples = smallest(&quoted_iri, &[&plain, &names, &quoted]);
    assert!(
        new_triples >= known_triples + (N * 135) as u64,
        "termes-triplets connus : {known_triples} octets ; nouveaux : {new_triples} octets"
    );
    std::fs::remove_dir_all(&directory).unwrap();
}

/// Requête de quelques lignes dont le résultat double de taille à chaque `BIND`.
fn doubling(steps: usize, tail: &str) -> String {
    let mut query = String::from("SELECT ?r WHERE { BIND(\"aaaaaaaa\" AS ?v0) ");
    for step in 1..=steps {
        write!(query, "BIND(CONCAT(?v{}, ?v{}) AS ?v{step}) ", step - 1, step - 1).unwrap();
    }
    write!(query, "BIND({} AS ?r) }}", tail.replace("?last", &format!("?v{steps}"))).unwrap();
    query
}

#[test]
fn string_amplification_is_stopped_early() {
    let store = store();
    let limit = Some(16 * MIB);
    // Chaque requête demanderait de 8 Gio à plusieurs téraoctets : elle doit échouer
    // vite, avant d'avoir alloué.
    let bombs = [
        // 8 octets doublés 40 fois.
        doubling(40, "STRLEN(?last)"),
        // Un texte de 1 Mio dont chaque caractère est remplacé par le texte entier.
        doubling(17, "STRLEN(REPLACE(?last, \"a\", ?last))"),
        // Même chose avec un motif calculé (expression régulière compilée à l'exécution).
        doubling(17, "STRLEN(REPLACE(?last, STR(\"a\"), ?last))"),
        // Fonctions qui allongent le texte, appliquées à un texte proche du plafond.
        doubling(19, "STRLEN(ENCODE_FOR_URI(?last))"),
        doubling(19, "STRLEN(UCASE(?last))"),
        doubling(19, "STRLEN(LCASE(?last))"),
        doubling(19, "STRLEN(CONCAT(?last, ?last, ?last, ?last))"),
    ];
    for bomb in &bombs {
        let started = Instant::now();
        assert_eq!(select(&store, bomb, limit), Outcome::MemoryLimit, "{bomb}");
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}\n{bomb}", started.elapsed());
    }
    // Sous le plafond, les mêmes fonctions rendent leur résultat.
    let small = select(&store, &doubling(10, "STRLEN(REPLACE(?last, \"a\", \"bc\"))"), limit);
    assert_eq!(first(&small), (2 * 8 * 1024).to_string());
    let small = select(&store, &doubling(10, "STRLEN(ENCODE_FOR_URI(CONCAT(?last, \"é\")))"), limit);
    assert_eq!(first(&small), (8 * 1024 + 6).to_string());
    // Une erreur d'expression ordinaire reste une erreur d'expression : la variable
    // n'est pas liée et la requête aboutit.
    let unbound = select(&store, "SELECT ?r WHERE { BIND(CONCAT(\"a\", 1) AS ?r) }", limit);
    assert_eq!(unbound, Outcome::Results(1, Some(String::new())));
}

#[test]
fn computed_terms_count_until_the_end_of_the_query() {
    let store = store();
    // Un terme nouveau par solution : ces termes vivent jusqu'à la fin de la requête,
    // même si les solutions sont écrites au fil de l'eau.
    let computed = "SELECT (CONCAT(?l, \"!\") AS ?c) WHERE { ?s :label ?l }";
    assert_eq!(count(&bounded(&store, computed, MIB)), N);
    let triples = "SELECT (TRIPLE(?s, :q, ?o) AS ?t) WHERE { ?s :p ?o }";
    assert_eq!(count(&bounded(&store, triples, MIB)), N);
    // Un terme calculé qui existe déjà dans le magasin ne coûte rien.
    assert_eq!(count(&unbounded(&store, "SELECT (STR(?l) AS ?c) WHERE { ?s :label ?l }")), N);
}

#[test]
fn collected_results_are_bounded() {
    let store = store();
    let query = "SELECT ?s ?l WHERE { ?s :label ?l }";
    // En flux, la requête ne retient rien ; rendus en mémoire, ses résultats comptent.
    assert_eq!(count(&unbounded(&store, query)), N);
    assert_eq!(collected(&store, query, Some(MIB)), Outcome::MemoryLimit);
    assert_eq!(collected(&store, query, Some(AMPLE)), Outcome::Results(N, None));
    assert_eq!(collected(&store, query, None), Outcome::Results(N, None));
    // Les résultats conservés et les structures de l'évaluation partagent un seul
    // budget : triée puis rendue en mémoire, la requête demande la somme des deux.
    let sorted = "SELECT ?s ?l WHERE { ?s :label ?l } ORDER BY ?l";
    let sorting = smallest_limit(|limit| select(&store, sorted, Some(limit)));
    let collecting = smallest_limit(|limit| collected(&store, query, Some(limit)));
    let both = smallest_limit(|limit| collected(&store, sorted, Some(limit)));
    assert!(sorting > MIB && collecting > MIB, "tri : {sorting} octets ; collecte : {collecting} octets");
    assert!(
        both >= sorting + collecting - sorting.min(collecting) / 4,
        "tri : {sorting} octets ; collecte : {collecting} octets ; les deux : {both} octets"
    );
    // Une colonne non liée occupe sa place dans chaque ligne rendue.
    let narrow = smallest_limit(|limit| collected(&store, "SELECT ?s WHERE { ?s :p ?o }", Some(limit)));
    let sparse = "SELECT ?s ?a ?b ?c ?d ?e ?f ?g WHERE { ?s :p ?o }";
    let wide = smallest_limit(|limit| collected(&store, sparse, Some(limit)));
    let unbound = (N * 7 * std::mem::size_of::<Option<Term>>()) as u64;
    assert!(wide >= narrow + unbound * 9 / 10, "1 colonne : {narrow} octets ; 8 colonnes : {wide} octets");
}

/// Les coûts unitaires visent le moment le plus défavorable : un vecteur compte pour
/// sa capacité (à 2^14 + 1 éléments, il vient de doubler), et les comptes par élément
/// ne descendent pas sous la mémoire réellement allouée à ce moment-là, telle qu'elle
/// a été mesurée (`docs/performances.md`, § 4).
#[test]
fn estimates_cover_the_unfavourable_moments() {
    let store = store();
    let rows = |n: usize| format!("{{ SELECT ?s ?o WHERE {{ ?s :p ?o }} LIMIT {n} }}");
    // Dernière taille avant le doublement d'un vecteur.
    let full = 1usize << 14;
    // Saut du plus petit plafond quand un vecteur d'éléments de `unit` octets double.
    #[track_caller]
    fn doubled(what: &str, unit: usize, full: usize, mut smallest: impl FnMut(usize) -> u64) {
        let (before, after) = (smallest(full), smallest(full + 1));
        assert!(
            after >= before + (full * unit) as u64 * 9 / 10,
            "{what} : {before} octets pour {full} éléments, {after} octets pour un de plus"
        );
    }
    doubled("lignes à trier", 64, full, |n| {
        smallest_limit(|limit| select(&store, &format!("SELECT ?s ?o WHERE {{ {} }} ORDER BY ?o", rows(n)), Some(limit)))
    });
    doubled("groupes", 32, full, |n| {
        let query = format!("SELECT ?s (COUNT(*) AS ?c) WHERE {{ {} }} GROUP BY ?s", rows(n));
        smallest_limit(|limit| select(&store, &query, Some(limit)))
    });
    doubled("solutions rendues en mémoire", 20, full, |n| {
        smallest_limit(|limit| collected(&store, &format!("SELECT ?s WHERE {{ {} }}", rows(n)), Some(limit)))
    });
    doubled("triplets rendus en mémoire", std::mem::size_of::<rusted_store::Triple>(), full, |n| {
        let query = format!("CONSTRUCT {{ ?s :q ?o }} WHERE {{ {} }}", rows(n));
        smallest_limit(|limit| collected(&store, &query, Some(limit)))
    });
    // Plus petit plafond d'une mise à jour. Chaque essai part du même magasin : une
    // mise à jour qui aboutit le modifie.
    let updated = |update: String| {
        smallest_limit(|limit| {
            let options = UpdateOptions { memory_limit: Some(limit), ..Default::default() };
            outcome_of(self::store().update_with(&update, &options), |()| Outcome::Boolean(true))
        })
    };
    let (key3, key4) = (std::mem::size_of::<[u64; 3]>(), std::mem::size_of::<[u64; 4]>());
    let insert = |n: usize| format!("{PREFIX} INSERT {{ ?s :q ?o }} WHERE {{ {} }}", rows(n));
    let insert_named = |n: usize| format!("{PREFIX} INSERT {{ GRAPH :g {{ ?s :q ?o }} }} WHERE {{ {} }}", rows(n));
    let delete = |n: usize| format!("{PREFIX} DELETE {{ ?s :p ?o }} WHERE {{ {} }}", rows(n));
    doubled("triplets à insérer", key3, full, |n| updated(insert(n)));
    doubled("quads à insérer dans un graphe nommé", key4, full, |n| updated(insert_named(n)));
    doubled("triplets à supprimer", key3, full, |n| updated(delete(n)));

    // Comptes par élément, au moment où une table de hachage vient de doubler
    // (7/8 × 2^14 + 1 éléments) ou, pour le tri, quand son vecteur vient de doubler.
    #[track_caller]
    fn at_least(what: &str, elements: usize, bytes_each: usize, smallest: u64) {
        assert!(
            smallest >= (elements * bytes_each) as u64,
            "{what} : {smallest} octets pour {elements} éléments, soit moins de {bytes_each} octets chacun"
        );
    }
    let dense = full / 8 * 7 + 1;
    let smallest = |query: String| smallest_limit(|limit| select(&store, &query, Some(limit)));
    at_least("lignes distinctes", dense, 90, smallest(format!("SELECT DISTINCT ?s ?o WHERE {{ {} }}", rows(dense))));
    at_least(
        "groupes",
        dense,
        300,
        smallest(format!("SELECT ?s (COUNT(*) AS ?c) WHERE {{ {} }} GROUP BY ?s", rows(dense))),
    );
    at_least(
        "table de jointure",
        dense,
        160,
        smallest(format!("SELECT (COUNT(*) AS ?c) WHERE {{ ?s :label ?l {} }}", rows(dense))),
    );
    at_least(
        "lignes à trier",
        full + 1,
        250,
        smallest(format!("SELECT ?s ?o WHERE {{ {} }} ORDER BY ?o", rows(full + 1))),
    );
    // Un triplet à écrire compte pour sa place dans la liste d'attente et pour deux
    // fois ses entrées d'index : sept clés de trois identifiants en tout (une et deux
    // fois trois) ; treize clés de quatre identifiants pour un quad d'un graphe nommé
    // (une et deux fois six).
    at_least("triplets à insérer", full, 7 * key3, updated(insert(full)));
    at_least("triplets à supprimer", full, 7 * key3, updated(delete(full)));
    at_least("quads à insérer dans un graphe nommé", full, 13 * key4, updated(insert_named(full)));
    // Deux termes calculés par ligne : la chaîne de l'entier, puis la concaténation.
    at_least(
        "termes calculés",
        2 * dense,
        145,
        smallest(format!(
            "SELECT (COUNT(?t) AS ?c) WHERE {{ {} BIND(CONCAT(\"valeur \", STR(?o)) AS ?t) }}",
            rows(dense)
        )),
    );
}

#[test]
fn the_store_default_applies_unless_overridden() {
    let store = store_with(StoreOptions { memory_limit: Some(256 * KIB), ..Default::default() });
    let query = format!("{PREFIX} SELECT ?s WHERE {{ ?s :p ?o }} ORDER BY ?o");
    let refused = store.query(&query);
    assert!(matches!(refused, Err(Error::Evaluation(EvalError::MemoryLimit))), "{}", refused.is_ok());
    let allowed = store.query_with(&query, &options(Some(AMPLE)));
    assert!(matches!(&allowed, Ok(QueryResults::Solutions { rows, .. }) if rows.len() == N), "{}", allowed.is_ok());
    let update = format!("{PREFIX} INSERT {{ ?s :q ?o }} WHERE {{ ?s :p ?o }}");
    let refused = store.update(&update);
    assert!(matches!(refused, Err(Error::Evaluation(EvalError::MemoryLimit))), "{refused:?}");
    store.update_with(&update, &UpdateOptions { memory_limit: Some(AMPLE), ..Default::default() }).unwrap();
    // Le message nomme la cause.
    let message = store.query(&query).unwrap_err().to_string();
    assert!(message.contains("plafond de mémoire"), "{message}");
}
