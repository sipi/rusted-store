//! Tests d'évaluation SPARQL : requêtes (`mf:QueryEvaluationTest`), mises à jour
//! (`mf:UpdateEvaluationTest`) et format CSV (`mf:CSVResultFormatTest`).
//!
//! Chaque test charge ses données dans un magasin neuf — en mémoire ou, si la campagne
//! le demande, en mode disque (voir [`crate::stores`]) : le magasin est alors fermé et
//! rouvert entre le chargement et l'évaluation —, exécute la requête
//! avec le moteur du projet et compare le résultat au résultat attendu : solutions
//! comparées comme multi-ensembles (ou dans l'ordre si la requête a un `ORDER BY`), à
//! un renommage près des nœuds anonymes ; graphes comparés par isomorphisme.

use crate::isomorphism::are_isomorphic;
use crate::manifest::{MF, QT, RDFS, SD, TEST_BASE, TestCase, TestFiles, UT, iri_of};
use crate::report::Outcome;
use crate::stores::TestStorage;
use rusted_io::RdfFormat;
use rusted_model::vocab::{rdf, xsd};
use rusted_model::{BlankNode, GraphName, Literal, NamedNode, Quad, Subject, Term, Triple};
use rusted_sparql::results::{decode_triple, read_csv_rows};
use rusted_sparql::update::{GraphLoader, LoadedDocument};
use rusted_sparql::{
    CollectSink, Entailment, EntailmentEngine, EntailmentOptions, Query, QueryForm, QueryOptions, QueryResults,
    ResultsFormat, ResultsWriter, ServiceHandler,
    ServiceResults, UpdateOptions, evaluate_query, evaluate_update, parse_query, parse_update, read_json_results,
    read_tsv_results, read_xml_results,
};
use rusted_storage::{BlankNodeMap, Snapshot, Storage, TermDict};
use std::collections::{BTreeMap, HashMap, HashSet};

const RS: &str = "http://www.w3.org/2001/sw/DataAccess/tests/result-set#";

/// Durée maximale d'évaluation d'une requête de test.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Comparaison stricte des formes lexicales numériques (variable d'environnement
/// `RUSTED_TEST_STRICT`). Par défaut, deux littéraux numériques de même type et de
/// même valeur sont tenus pour égaux : les résultats attendus ont été produits par
/// d'autres moteurs, dont les formes lexicales calculées (`1.0E0`, `1e0`…) ne sont pas
/// normatives.
fn strict() -> bool {
    std::env::var_os("RUSTED_TEST_STRICT").is_some()
}

// ---------------------------------------------------------------------------------
// Chargement des données
// ---------------------------------------------------------------------------------

/// Insère des quads dans le magasin ; `graph` impose le graphe de destination.
pub(crate) fn insert_quads(storage: &Storage, quads: &[Quad], graph: Option<&str>) -> Result<(), String> {
    let mut tx = storage.transaction();
    // Une table par document : les étiquettes de nœuds anonymes sont locales au fichier.
    let mut blank_nodes = BlankNodeMap::default();
    let mut encoded = Vec::with_capacity(quads.len());
    let target = {
        let mut interner = tx.interner();
        let target = graph.map(|g| interner.iri(g));
        for quad in quads {
            let g = match target {
                Some(g) => g,
                None => interner.graph_name(&quad.graph_name, &mut blank_nodes),
            };
            encoded.push([
                interner.subject(&quad.subject, &mut blank_nodes),
                interner.iri(quad.predicate.as_str()),
                interner.term(&quad.object, &mut blank_nodes),
                g,
            ]);
        }
        target
    };
    if let Some(g) = target {
        tx.create_graph(g);
    }
    for quad in encoded {
        tx.insert(quad);
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Fichier de données d'un graphe nommé : `(fichier, nom du graphe)`. L'objet de
/// `qt:graphData` / `ut:graphData` est soit l'IRI du fichier (qui nomme alors le
/// graphe), soit un nœud portant `qt:graph` / `ut:graph` et `rdfs:label`.
fn graph_data(test: &TestCase, node: &Term, graph_predicate: &str) -> Result<(String, String), String> {
    match node {
        Term::NamedNode(n) => Ok((n.as_str().to_owned(), n.as_str().to_owned())),
        other => {
            let file = iri_of(test.graph.object_of(other, graph_predicate))?.to_owned();
            let name = match test.graph.object_of(other, &format!("{RDFS}label")) {
                Some(Term::Literal(l)) => l.value().to_owned(),
                Some(Term::NamedNode(n)) => n.as_str().to_owned(),
                _ => file.clone(),
            };
            Ok((file, name))
        }
    }
}

fn rename_subject(subject: &Subject, prefix: &str) -> Subject {
    match subject {
        Subject::BlankNode(b) => Subject::BlankNode(BlankNode::new_unchecked(format!("{prefix}{}", b.as_str()))),
        other => other.clone(),
    }
}

fn rename_term(term: &Term, prefix: &str) -> Term {
    match term {
        Term::BlankNode(b) => Term::BlankNode(BlankNode::new_unchecked(format!("{prefix}{}", b.as_str()))),
        Term::Triple(t) => Term::Triple(Box::new(Triple {
            subject: rename_subject(&t.subject, prefix),
            predicate: t.predicate.clone(),
            object: rename_term(&t.object, prefix),
        })),
        other => other.clone(),
    }
}

/// Quads d'un fichier, nœuds anonymes préfixés pour rester distincts de ceux des
/// autres fichiers ; `graph` impose le graphe.
fn file_quads(files: &TestFiles, iri: &str, graph: Option<&str>, prefix: &str) -> Result<Vec<Quad>, String> {
    Ok(files
        .read_rdf(iri)?
        .iter()
        .map(|q| Quad {
            subject: rename_subject(&q.subject, prefix),
            predicate: q.predicate.clone(),
            object: rename_term(&q.object, prefix),
            graph_name: match graph {
                Some(g) => GraphName::NamedNode(NamedNode::new_unchecked(g)),
                None => match &q.graph_name {
                    GraphName::BlankNode(b) => {
                        GraphName::BlankNode(BlankNode::new_unchecked(format!("{prefix}{}", b.as_str())))
                    }
                    other => other.clone(),
                },
            },
        })
        .collect())
}

/// Contenu complet d'un magasin.
pub(crate) fn store_quads(storage: &Storage) -> Vec<Quad> {
    let snapshot = storage.snapshot();
    let dict = TermDict::new(snapshot.dictionary());
    snapshot
        .state()
        .quads()
        .filter_map(|[s, p, o, g]| {
            let triple = decode_triple(&dict, [s, p, o])?;
            Some(Quad {
                subject: triple.subject,
                predicate: triple.predicate,
                object: triple.object,
                graph_name: dict.decode_graph(g)?,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------------
// SERVICE et LOAD simulés
// ---------------------------------------------------------------------------------

/// Points d'accès simulés : chaque IRI de service est servie par un magasin local.
struct TestServices {
    endpoints: HashMap<String, TestStorage>,
}

impl ServiceHandler for TestServices {
    fn call(&self, endpoint: &str, query: &str) -> Result<ServiceResults, String> {
        let storage = self.endpoints.get(endpoint).ok_or_else(|| format!("service inconnu : {endpoint}"))?;
        let query = parse_query(query, None).map_err(|e| e.to_string())?;
        let snapshot = storage.snapshot();
        let mut sink = CollectSink::new();
        // Un service peut lui-même appeler un autre service simulé.
        let options = QueryOptions { service: Some(self), timeout: Some(TIMEOUT), ..QueryOptions::default() };
        evaluate_query(&query, snapshot.dictionary(), snapshot.state(), &options, &mut sink)
            .map_err(|e| e.to_string())?;
        storage.health()?;
        match sink.into_results() {
            Some(QueryResults::Solutions { variables, rows }) => Ok((variables, rows)),
            _ => Err("le service n'a pas renvoyé de solutions".to_owned()),
        }
    }
}

/// `LOAD` depuis les fichiers des suites de tests.
struct TestLoader<'a> {
    files: &'a TestFiles,
}

impl GraphLoader for TestLoader<'_> {
    fn load(&self, iri: &str) -> Result<LoadedDocument, String> {
        let path = self.files.path(iri)?;
        let format = RdfFormat::from_path(&path).ok_or_else(|| format!("format inconnu : {iri}"))?;
        Ok(LoadedDocument { format, content: self.files.read(iri)?, base_iri: Some(iri.to_owned()) })
    }
}

// ---------------------------------------------------------------------------------
// Résultats attendus
// ---------------------------------------------------------------------------------

/// Lit un ensemble de résultats écrit en RDF (vocabulaire `rs:` du DAWG).
fn read_rdf_results(quads: &[Quad]) -> Result<QueryResults, String> {
    let mut by_subject: HashMap<&Subject, Vec<(&str, &Term)>> = HashMap::new();
    for q in quads {
        by_subject.entry(&q.subject).or_default().push((q.predicate.as_str(), &q.object));
    }
    let result_set = quads
        .iter()
        .find(|q| {
            q.predicate.as_str() == rdf::TYPE
                && matches!(&q.object, Term::NamedNode(n) if n.as_str() == format!("{RS}ResultSet"))
        })
        .map(|q| &q.subject)
        .ok_or("aucun rs:ResultSet dans le fichier de résultats")?;
    let properties = &by_subject[result_set];
    let get = |subject: &Term, predicate: &str| -> Option<&Term> {
        let subject = subject.clone().into_subject()?;
        by_subject.get(&subject)?.iter().find(|(p, _)| *p == predicate).map(|(_, o)| *o)
    };
    if let Some((_, Term::Literal(l))) = properties.iter().find(|(p, _)| *p == format!("{RS}boolean")) {
        return Ok(QueryResults::Boolean(l.value() == "true" || l.value() == "1"));
    }
    let variables: Vec<String> = properties
        .iter()
        .filter(|(p, _)| *p == format!("{RS}resultVariable"))
        .filter_map(|(_, o)| match o {
            Term::Literal(l) => Some(l.value().to_owned()),
            _ => None,
        })
        .collect();
    let mut indexed: Vec<(Option<i64>, Vec<Option<Term>>)> = Vec::new();
    for (_, solution) in properties.iter().filter(|(p, _)| *p == format!("{RS}solution")) {
        let mut row: Vec<Option<Term>> = vec![None; variables.len()];
        let Some(subject) = (*solution).clone().into_subject() else { continue };
        for (_, binding) in by_subject.get(&subject).into_iter().flatten().filter(|(p, _)| *p == format!("{RS}binding"))
        {
            let name = match get(binding, &format!("{RS}variable")) {
                Some(Term::Literal(l)) => l.value().to_owned(),
                _ => return Err("rs:binding sans rs:variable".to_owned()),
            };
            let value = get(binding, &format!("{RS}value")).ok_or("rs:binding sans rs:value")?;
            let index = variables
                .iter()
                .position(|v| *v == name)
                .ok_or_else(|| format!("variable non déclarée : {name}"))?;
            row[index] = Some(value.clone());
        }
        let index = match get(solution, &format!("{RS}index")) {
            Some(Term::Literal(l)) => l.value().parse().ok(),
            _ => None,
        };
        indexed.push((index, row));
    }
    // `rs:index` donne l'ordre des solutions d'un résultat ordonné.
    if indexed.iter().all(|(index, _)| index.is_some()) {
        indexed.sort_by_key(|(index, _)| *index);
    }
    Ok(QueryResults::Solutions { variables, rows: indexed.into_iter().map(|(_, row)| row).collect() })
}

fn extension(iri: &str) -> &str {
    iri.rsplit('.').next().unwrap_or("")
}

fn read_expected(files: &TestFiles, iri: &str, graph_result: bool) -> Result<QueryResults, String> {
    match extension(iri) {
        "srx" => read_xml_results(&files.read(iri)?).map_err(|e| format!("{iri} : {e}")),
        "srj" => read_json_results(&files.read(iri)?).map_err(|e| format!("{iri} : {e}")),
        "tsv" => read_tsv_results(&files.read(iri)?).map_err(|e| format!("{iri} : {e}")),
        _ => {
            let quads = files.read_rdf(iri)?;
            if graph_result {
                Ok(QueryResults::Graph(quads.into_iter().map(Quad::into_triple).collect()))
            } else {
                read_rdf_results(&quads)
            }
        }
    }
}

// ---------------------------------------------------------------------------------
// Comparaison des résultats
// ---------------------------------------------------------------------------------

/// Met un littéral numérique sous forme canonique (hors mode strict).
fn normalize(term: &Term) -> Term {
    match term {
        Term::Literal(l) if !strict() => {
            let canonical = match l.datatype() {
                xsd::INTEGER => rusted_model::xsd::Decimal::parse(l.value()).map(|d| d.to_string()),
                xsd::DECIMAL => rusted_model::xsd::Decimal::parse(l.value()).map(|d| d.to_string()),
                xsd::DOUBLE => rusted_model::xsd::parse_double(l.value()).map(rusted_model::xsd::format_double),
                xsd::FLOAT => rusted_model::xsd::parse_float(l.value()).map(rusted_model::xsd::format_float),
                _ => None,
            };
            match canonical {
                Some(value) if value != l.value() => {
                    Term::Literal(Literal::new_typed(value, NamedNode::new_unchecked(l.datatype())))
                }
                _ => term.clone(),
            }
        }
        Term::Triple(t) => Term::Triple(Box::new(Triple {
            subject: t.subject.clone(),
            predicate: t.predicate.clone(),
            object: normalize(&t.object),
        })),
        _ => term.clone(),
    }
}

fn collect_blank_nodes<'a>(term: &'a Term, out: &mut Vec<&'a str>) {
    match term {
        Term::BlankNode(b) => out.push(b.as_str()),
        Term::Triple(t) => {
            if let Subject::BlankNode(b) = &t.subject {
                out.push(b.as_str());
            }
            collect_blank_nodes(&t.object, out);
        }
        _ => {}
    }
}

/// Écrit un terme en remplaçant chaque nœud anonyme par `label(nœud)`.
fn write_with(term: &Term, label: &dyn Fn(&str) -> String, out: &mut String) {
    match term {
        Term::BlankNode(b) => out.push_str(&label(b.as_str())),
        Term::Triple(t) => {
            out.push_str("<<( ");
            match &t.subject {
                Subject::BlankNode(b) => out.push_str(&label(b.as_str())),
                Subject::NamedNode(n) => out.push_str(&n.to_string()),
            }
            out.push(' ');
            out.push_str(&t.predicate.to_string());
            out.push(' ');
            write_with(&t.object, label, out);
            out.push_str(" )>>");
        }
        other => out.push_str(&other.to_string()),
    }
}

type Row = Vec<Option<Term>>;

fn row_key(row: &Row, label: &dyn Fn(&str) -> String) -> String {
    let mut key = String::new();
    for term in row {
        match term {
            Some(term) => write_with(term, label, &mut key),
            None => key.push('-'),
        }
        key.push('\t');
    }
    key
}

/// Clés des lignes après un tour de raffinement : chaque nœud anonyme est remplacé
/// par l'empreinte de ses occurrences (lignes et colonnes où il apparaît).
fn refined_keys(rows: &[Row]) -> Vec<String> {
    let ground: Vec<String> = rows.iter().map(|row| row_key(row, &|_| "_:".to_owned())).collect();
    let mut signatures: HashMap<&str, Vec<String>> = HashMap::new();
    for (row, key) in rows.iter().zip(&ground) {
        for (column, term) in row.iter().enumerate() {
            let mut blank_nodes = Vec::new();
            if let Some(term) = term {
                collect_blank_nodes(term, &mut blank_nodes);
            }
            for b in blank_nodes {
                signatures.entry(b).or_default().push(format!("{column}:{key}"));
            }
        }
    }
    let hashes: HashMap<&str, String> = signatures
        .into_iter()
        .map(|(b, mut occurrences)| {
            occurrences.sort();
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            for byte in occurrences.join("\n").bytes() {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
            }
            (b, format!("_:{hash:016x}"))
        })
        .collect();
    rows.iter().map(|row| row_key(row, &|b| hashes.get(b).cloned().unwrap_or_default())).collect()
}

/// Bijection en construction entre nœuds anonymes attendus et obtenus.
#[derive(Default)]
struct Bijection {
    forward: HashMap<String, String>,
    backward: HashMap<String, String>,
}

impl Bijection {
    /// Unifie deux termes ; les liaisons ajoutées sont notées dans `added`.
    fn unify(&mut self, expected: &Term, actual: &Term, added: &mut Vec<String>) -> bool {
        match (expected, actual) {
            (Term::BlankNode(e), Term::BlankNode(a)) => self.bind(e.as_str(), a.as_str(), added),
            (Term::Triple(e), Term::Triple(a)) => {
                let subjects = match (&e.subject, &a.subject) {
                    (Subject::BlankNode(e), Subject::BlankNode(a)) => self.bind(e.as_str(), a.as_str(), added),
                    (e, a) => e == a,
                };
                subjects && e.predicate == a.predicate && self.unify(&e.object, &a.object, added)
            }
            (e, a) => e == a,
        }
    }

    fn bind(&mut self, expected: &str, actual: &str, added: &mut Vec<String>) -> bool {
        match (self.forward.get(expected), self.backward.get(actual)) {
            (Some(a), Some(e)) => a == actual && e == expected,
            (None, None) => {
                self.forward.insert(expected.to_owned(), actual.to_owned());
                self.backward.insert(actual.to_owned(), expected.to_owned());
                added.push(expected.to_owned());
                true
            }
            _ => false,
        }
    }

    fn undo(&mut self, added: &[String]) {
        for expected in added {
            if let Some(actual) = self.forward.remove(expected) {
                self.backward.remove(&actual);
            }
        }
    }

    fn unify_rows(&mut self, expected: &Row, actual: &Row, added: &mut Vec<String>) -> bool {
        expected.iter().zip(actual).all(|pair| match pair {
            (Some(e), Some(a)) => self.unify(e, a, added),
            (None, None) => true,
            _ => false,
        })
    }
}

/// Recherche avec retour arrière d'un appariement des lignes compatible avec une
/// bijection des nœuds anonymes.
fn match_rows(
    index: usize,
    expected: &[(String, Row)],
    actual: &[(String, Row)],
    used: &mut [bool],
    bijection: &mut Bijection,
    budget: &mut usize,
) -> bool {
    let Some((key, row)) = expected.get(index) else { return true };
    // Les deux listes sont triées par clé : les candidats sont contigus.
    let start = actual.partition_point(|(k, _)| k < key);
    for candidate in start..actual.len() {
        if actual[candidate].0 != *key {
            break;
        }
        if used[candidate] {
            continue;
        }
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let mut added = Vec::new();
        if bijection.unify_rows(row, &actual[candidate].1, &mut added) {
            used[candidate] = true;
            if match_rows(index + 1, expected, actual, used, bijection, budget) {
                return true;
            }
            used[candidate] = false;
        }
        bijection.undo(&added);
    }
    false
}

/// Décrit ce qui sépare deux listes de solutions : les lignes attendues absentes et
/// les lignes obtenues en trop (nœuds anonymes confondus).
fn describe_difference(variables: &[String], expected: &[Row], actual: &[Row]) -> String {
    let keys = |rows: &[Row]| -> Vec<String> { rows.iter().map(|row| row_key(row, &|_| "_:".to_owned())).collect() };
    let difference = |from: &[String], minus: &[String]| -> Vec<String> {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for key in minus {
            *counts.entry(key).or_default() += 1;
        }
        let mut out = Vec::new();
        for key in from {
            match counts.get_mut(key.as_str()) {
                Some(count) if *count > 0 => *count -= 1,
                _ => out.push(key.trim_end().replace('\t', " ")),
            }
        }
        out
    };
    let (expected_keys, actual_keys) = (keys(expected), keys(actual));
    let list = |mut lines: Vec<String>| -> String {
        let total = lines.len();
        lines.truncate(10);
        if total > lines.len() {
            lines.push(format!("… ({total} lignes)"));
        }
        if lines.is_empty() { "aucune".to_owned() } else { lines.join(" | ") }
    };
    format!(
        "variables [{}] ; lignes attendues absentes : {} ; lignes obtenues en trop : {}",
        variables.join(" "),
        list(difference(&expected_keys, &actual_keys)),
        list(difference(&actual_keys, &expected_keys))
    )
}

/// Compare deux ensembles de solutions.
fn compare_solutions(
    expected_variables: &[String],
    expected_rows: &[Row],
    actual_variables: &[String],
    actual_rows: &[Row],
    ordered: bool,
    lax_cardinality: bool,
) -> Result<(), String> {
    // Colonnes dans un ordre commun : celui des noms de variables triés.
    let mut names: Vec<&String> = expected_variables.iter().collect();
    names.sort();
    names.dedup();
    let mut actual_names: Vec<&String> = actual_variables.iter().collect();
    actual_names.sort();
    actual_names.dedup();
    if names != actual_names {
        return Err(format!(
            "variables différentes : attendu [{}], obtenu [{}]",
            expected_variables.join(" "),
            actual_variables.join(" ")
        ));
    }
    let reorder = |variables: &[String], rows: &[Row]| -> Vec<Row> {
        let columns: Vec<usize> =
            names.iter().map(|name| variables.iter().position(|v| v == *name).unwrap_or(0)).collect();
        rows.iter().map(|row| columns.iter().map(|&c| row[c].as_ref().map(normalize)).collect()).collect()
    };
    let mut expected = reorder(expected_variables, expected_rows);
    let mut actual = reorder(actual_variables, actual_rows);
    let sorted_names: Vec<String> = names.iter().map(|n| (*n).clone()).collect();
    let failure = |reason: &str, expected: &[Row], actual: &[Row]| {
        Err(format!("{reason} — {}", describe_difference(&sorted_names, expected, actual)))
    };
    if lax_cardinality {
        // REDUCED : toute cardinalité entre celle de DISTINCT et celle du résultat
        // complet est admise ; on compare les ensembles.
        let dedup = |rows: &mut Vec<Row>| {
            let mut seen = HashSet::new();
            rows.retain(|row| seen.insert(row_key(row, &|b| format!("_:{b}"))));
        };
        dedup(&mut expected);
        dedup(&mut actual);
    }
    if expected.len() != actual.len() {
        return failure(
            &format!("nombre de solutions : attendu {}, obtenu {}", expected.len(), actual.len()),
            &expected,
            &actual,
        );
    }
    let mut bijection = Bijection::default();
    if ordered {
        for (index, (e, a)) in expected.iter().zip(&actual).enumerate() {
            let mut added = Vec::new();
            if !bijection.unify_rows(e, a, &mut added) {
                return failure(&format!("solution n° {} différente (résultat ordonné)", index + 1), &expected, &actual);
            }
        }
        return Ok(());
    }
    let keyed = |rows: Vec<Row>| -> Vec<(String, Row)> {
        let keys = refined_keys(&rows);
        let mut keyed: Vec<(String, Row)> = keys.into_iter().zip(rows).collect();
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        keyed
    };
    let expected_keyed = keyed(expected.clone());
    let actual_keyed = keyed(actual.clone());
    if expected_keyed.iter().map(|(k, _)| k).ne(actual_keyed.iter().map(|(k, _)| k)) {
        return failure("solutions différentes", &expected, &actual);
    }
    let mut used = vec![false; actual_keyed.len()];
    let mut budget = 2_000_000usize;
    if match_rows(0, &expected_keyed, &actual_keyed, &mut used, &mut bijection, &mut budget) {
        Ok(())
    } else if budget == 0 {
        Err("comparaison des nœuds anonymes trop coûteuse".to_owned())
    } else {
        failure("solutions différentes (nœuds anonymes incompatibles)", &expected, &actual)
    }
}

fn triples_to_quads(triples: &[Triple]) -> Vec<Quad> {
    triples
        .iter()
        .map(|t| Quad {
            subject: t.subject.clone(),
            predicate: t.predicate.clone(),
            object: normalize(&t.object),
            graph_name: GraphName::DefaultGraph,
        })
        .collect()
}

fn describe_quads(quads: &[Quad]) -> String {
    let mut lines: Vec<String> = quads.iter().map(|q| q.to_string()).collect();
    lines.sort();
    let total = lines.len();
    lines.truncate(12);
    if total > lines.len() {
        lines.push(format!("… ({total} quads)"));
    }
    lines.join(" ")
}

fn compare_results(
    expected: &QueryResults,
    actual: &QueryResults,
    ordered: bool,
    lax_cardinality: bool,
) -> Result<(), String> {
    match (expected, actual) {
        (QueryResults::Boolean(e), QueryResults::Boolean(a)) => {
            if e == a { Ok(()) } else { Err(format!("booléen : attendu {e}, obtenu {a}")) }
        }
        (
            QueryResults::Solutions { variables: ev, rows: er },
            QueryResults::Solutions { variables: av, rows: ar },
        ) => compare_solutions(ev, er, av, ar, ordered, lax_cardinality),
        (QueryResults::Graph(e), QueryResults::Graph(a)) => {
            let (e, a) = (triples_to_quads(e), triples_to_quads(a));
            if are_isomorphic(&e, &a) {
                Ok(())
            } else {
                Err(format!("graphes non isomorphes — attendu {} ; obtenu {}", describe_quads(&e), describe_quads(&a)))
            }
        }
        _ => Err("le résultat n'a pas la forme attendue (solutions, booléen ou graphe)".to_owned()),
    }
}

// ---------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------

/// Requête d'un test, analysée, et magasin chargé avec ses données.
struct Prepared {
    query: Query,
    storage: TestStorage,
    services: TestServices,
    /// Régime d'inférence sous lequel le test s'évalue.
    entailment: Option<Entailment>,
}

/// Régime sous lequel évaluer un test qui en admet plusieurs : RDFS s'il est du nombre,
/// sinon RDF, sinon D. `Err` nomme les régimes d'un test qui n'en admet aucun de ceux-là.
fn entailment_of(regimes: &[Term]) -> Result<Entailment, String> {
    const PREFIX: &str = "http://www.w3.org/ns/entailment/";
    let names: Vec<&str> = regimes
        .iter()
        .filter_map(|regime| match regime {
            Term::NamedNode(iri) => Some(iri.as_str().strip_prefix(PREFIX).unwrap_or(iri.as_str())),
            _ => None,
        })
        .collect();
    [("RDFS", Entailment::Rdfs), ("RDF", Entailment::Rdf), ("D", Entailment::D)]
        .into_iter()
        .find(|(name, _)| names.contains(name))
        .map(|(_, regime)| regime)
        .ok_or_else(|| names.join(", "))
}

enum Preparation {
    Ready(Box<Prepared>),
    Done(Outcome),
}

fn prepare_query(files: &TestFiles, test: &TestCase) -> Result<Preparation, String> {
    let action = test.action.as_ref().ok_or("mf:action absent")?;
    let graph = &test.graph;
    // `sd:entailmentRegime` : un régime, ou la liste de ceux sous lesquels le résultat vaut.
    let entailment = match graph.object_of(action, &format!("{SD}entailmentRegime")) {
        Some(regime) => {
            let listed = graph.list(regime);
            let regimes = if listed.is_empty() { vec![regime.clone()] } else { listed };
            match entailment_of(&regimes) {
                Ok(regime) => Some(regime),
                Err(others) => {
                    return Ok(Preparation::Done(Outcome::Skip(format!(
                        "régime d'inférence non pris en charge : {others}"
                    ))));
                }
            }
        }
        None if test.id.contains("/entailment/") => {
            return Ok(Preparation::Done(Outcome::Skip("régime d'inférence non précisé".to_owned())));
        }
        None => None,
    };
    let query_iri = match action {
        Term::NamedNode(n) => n.as_str().to_owned(),
        other => iri_of(graph.object_of(other, &format!("{QT}query")))?.to_owned(),
    };
    let text = files.read(&query_iri)?;
    let query = match parse_query(&text, Some(&query_iri)) {
        Ok(query) => query,
        Err(e) => return Ok(Preparation::Done(Outcome::Fail(format!("requête rejetée : {e}")))),
    };
    let storage = files.stores().storage()?;
    let mut loaded: HashSet<String> = HashSet::new();
    for data in graph.objects_of(action, &format!("{QT}data")) {
        insert_quads(&storage, &files.read_rdf(iri_of(Some(&data))?)?, None)?;
    }
    for node in graph.objects_of(action, &format!("{QT}graphData")) {
        let (file, name) = graph_data(test, &node, &format!("{QT}graph"))?;
        insert_quads(&storage, &files.read_rdf(&file)?, Some(&name))?;
        loaded.insert(name);
    }
    // Les graphes désignés par FROM et FROM NAMED sont les fichiers eux-mêmes.
    if let Some(dataset) = &query.dataset {
        for name in dataset.default.iter().chain(&dataset.named) {
            let iri = name.as_str();
            if iri.starts_with(TEST_BASE) && loaded.insert(iri.to_owned()) && files.path(iri).is_ok_and(|p| p.is_file())
            {
                insert_quads(&storage, &files.read_rdf(iri)?, Some(iri))?;
            }
        }
    }
    let mut services = TestServices { endpoints: HashMap::new() };
    for node in graph.objects_of(action, &format!("{QT}serviceData")) {
        let endpoint = iri_of(graph.object_of(&node, &format!("{QT}endpoint")))?.to_owned();
        let store = files.stores().storage()?;
        for data in graph.objects_of(&node, &format!("{QT}data")) {
            insert_quads(&store, &files.read_rdf(iri_of(Some(&data))?)?, None)?;
        }
        services.endpoints.insert(endpoint, store.reopen()?);
    }
    // En mode disque, la requête lit ce que les fichiers restituent.
    let storage = storage.reopen()?;
    Ok(Preparation::Ready(Box::new(Prepared { query, storage, services, entailment })))
}

/// `mf:QueryEvaluationTest`.
pub fn query_evaluation_test(files: &TestFiles, test: &TestCase) -> Result<Outcome, String> {
    let prepared = match prepare_query(files, test)? {
        Preparation::Ready(prepared) => prepared,
        Preparation::Done(outcome) => return Ok(outcome),
    };
    let Prepared { query, storage, services, entailment } = *prepared;
    let snapshot = storage.snapshot();
    let result_iri = iri_of(test.result.as_ref())?;
    let graph_result = matches!(query.form, QueryForm::Construct(_) | QueryForm::Describe(_));
    let expected = read_expected(files, result_iri, graph_result)?;
    let lax = test.graph.object_of(&Term::NamedNode(NamedNode::new_unchecked(test.id.clone())), &format!("{MF}resultCardinality")).is_some();
    let ordered = !query.select.order_by.is_empty();
    // Sous un régime d'inférence, le test est joué sous chacun des deux moteurs : il ne
    // passe que si les deux rendent les résultats attendus.
    for &engine in engines(entailment) {
        let options = QueryOptions {
            service: Some(&services),
            timeout: Some(TIMEOUT),
            entailment: entailment.map(|regime| EntailmentOptions { regime, engine, ..EntailmentOptions::default() }),
            ..QueryOptions::default()
        };
        let mut sink = CollectSink::new();
        if let Err(e) = evaluate_query(&query, snapshot.dictionary(), snapshot.state(), &options, &mut sink) {
            return Ok(Outcome::Fail(format!("échec de l'évaluation{} : {e}", under(entailment, engine))));
        }
        if let Err(e) = storage.health() {
            return Ok(Outcome::Fail(format!("lecture défaillante : {e}")));
        }
        let actual = sink.into_results().ok_or("aucun résultat produit")?;
        if let Err(reason) = compare_results(&expected, &actual, ordered, lax) {
            return Ok(Outcome::Fail(format!("{reason}{}", under(entailment, engine))));
        }
    }
    Ok(Outcome::Pass)
}

/// Moteurs d'inférence sous lesquels un test est joué : les deux s'il demande un régime
/// d'inférence, un seul — qui ne sert pas — sinon.
fn engines(entailment: Option<Entailment>) -> &'static [EntailmentEngine] {
    match entailment {
        Some(_) => &EntailmentEngine::ALL,
        None => &EntailmentEngine::ALL[..1],
    }
}

/// Mention du moteur d'inférence dans un message d'échec.
fn under(entailment: Option<Entailment>, engine: EntailmentEngine) -> String {
    match entailment {
        Some(_) => format!(" (moteur d'inférence {engine})"),
        None => String::new(),
    }
}

/// `mf:CSVResultFormatTest` : le résultat est écrit en CSV puis comparé, champ par
/// champ, au fichier attendu (les nœuds anonymes à leur étiquette près).
pub fn csv_format_test(files: &TestFiles, test: &TestCase) -> Result<Outcome, String> {
    let prepared = match prepare_query(files, test)? {
        Preparation::Ready(prepared) => prepared,
        Preparation::Done(outcome) => return Ok(outcome),
    };
    let Prepared { query, storage, services, entailment } = *prepared;
    let snapshot = storage.snapshot();
    let expected = files.read(iri_of(test.result.as_ref())?)?;
    for &engine in engines(entailment) {
        let outcome = csv_format_outcome(&query, &snapshot, &storage, &services, entailment, engine, &expected)?;
        if !matches!(outcome, Outcome::Pass) {
            return Ok(outcome);
        }
    }
    Ok(Outcome::Pass)
}

/// Un passage de [`csv_format_test`], sous un moteur d'inférence.
fn csv_format_outcome(
    query: &Query,
    snapshot: &Snapshot,
    storage: &TestStorage,
    services: &TestServices,
    entailment: Option<Entailment>,
    engine: EntailmentEngine,
    expected: &str,
) -> Result<Outcome, String> {
    let options = QueryOptions {
        service: Some(services),
        timeout: Some(TIMEOUT),
        entailment: entailment.map(|regime| EntailmentOptions { regime, engine, ..EntailmentOptions::default() }),
        ..QueryOptions::default()
    };
    let mut writer = ResultsWriter::new(Vec::new(), ResultsFormat::Csv);
    if let Err(e) = evaluate_query(query, snapshot.dictionary(), snapshot.state(), &options, &mut writer) {
        return Ok(Outcome::Fail(format!("échec de l'évaluation{} : {e}", under(entailment, engine))));
    }
    if let Err(e) = storage.health() {
        return Ok(Outcome::Fail(format!("lecture défaillante : {e}")));
    }
    let actual = String::from_utf8(writer.into_inner()).map_err(|e| e.to_string())?;
    let table = |text: &str| -> (Vec<String>, Vec<Vec<String>>) {
        let mut rows = read_csv_rows(text);
        let header = if rows.is_empty() { Vec::new() } else { rows.remove(0) };
        for row in &mut rows {
            for cell in row.iter_mut() {
                if cell.starts_with("_:") {
                    *cell = "_:".to_owned();
                } else if !strict() {
                    // Formes lexicales numériques non normatives.
                    if let Some(decimal) = rusted_model::xsd::Decimal::parse(cell) {
                        *cell = decimal.to_string();
                    } else if cell.contains(['e', 'E']) {
                        if let Some(double) = rusted_model::xsd::parse_double(cell) {
                            *cell = rusted_model::xsd::format_double(double);
                        }
                    }
                }
            }
        }
        if query.select.order_by.is_empty() {
            rows.sort();
        }
        (header, rows)
    };
    let (expected_table, actual_table) = (table(expected), table(&actual));
    Ok(if expected_table == actual_table {
        Outcome::Pass
    } else {
        Outcome::Fail(format!("CSV différent{} — attendu {expected:?} ; obtenu {actual:?}", under(entailment, engine)))
    })
}

/// Données d'un état de magasin décrit par un manifeste (`ut:data`, `ut:graphData`).
fn update_dataset(
    files: &TestFiles,
    test: &TestCase,
    node: &Term,
    storage: Option<&Storage>,
) -> Result<Vec<Quad>, String> {
    let mut quads = Vec::new();
    let mut index = 0;
    for data in test.graph.objects_of(node, &format!("{UT}data")) {
        let iri = iri_of(Some(&data))?;
        index += 1;
        quads.extend(file_quads(files, iri, None, &format!("f{index}_"))?);
        if let Some(storage) = storage {
            insert_quads(storage, &files.read_rdf(iri)?, None)?;
        }
    }
    for graph_node in test.graph.objects_of(node, &format!("{UT}graphData")) {
        let (file, name) = graph_data(test, &graph_node, &format!("{UT}graph"))?;
        index += 1;
        quads.extend(file_quads(files, &file, Some(&name), &format!("f{index}_"))?);
        if let Some(storage) = storage {
            insert_quads(storage, &files.read_rdf(&file)?, Some(&name))?;
        }
    }
    Ok(quads)
}

/// `mf:UpdateEvaluationTest`.
pub fn update_evaluation_test(files: &TestFiles, test: &TestCase) -> Result<Outcome, String> {
    let action = test.action.as_ref().ok_or("mf:action absent")?;
    let request_iri = iri_of(test.graph.object_of(action, &format!("{UT}request")))?.to_owned();
    let text = files.read(&request_iri)?;
    let update = match parse_update(&text, Some(&request_iri)) {
        Ok(update) => update,
        Err(e) => return Ok(Outcome::Fail(format!("mise à jour rejetée : {e}"))),
    };
    let storage = files.stores().storage()?;
    update_dataset(files, test, action, Some(&storage))?;
    let storage = storage.reopen()?;
    let loader = TestLoader { files };
    let options = UpdateOptions { loader: Some(&loader), timeout: Some(TIMEOUT), ..UpdateOptions::default() };
    {
        let mut tx = storage.transaction();
        if let Err(e) = evaluate_update(&update, &mut tx, &options) {
            return Ok(Outcome::Fail(format!("échec de la mise à jour : {e}")));
        }
        tx.commit().map_err(|e| e.to_string())?;
    }
    // En mode disque, l'état comparé est celui que les fichiers restituent.
    let storage = storage.reopen()?;
    let expected = match test.result.as_ref() {
        Some(result) => update_dataset(files, test, result, None)?,
        None => Vec::new(),
    };
    let normalized = |quads: Vec<Quad>| -> Vec<Quad> {
        let mut quads: Vec<Quad> = quads.into_iter().map(|q| Quad { object: normalize(&q.object), ..q }).collect();
        // Un jeu de données est un ensemble de quads.
        let mut seen = HashSet::new();
        quads.retain(|q| seen.insert(q.to_string()));
        quads
    };
    // Le magasin tient le registre des graphes nommés, même vides : `CLEAR` conserve
    // le graphe, `DROP` le supprime. Quand le manifeste énumère les graphes attendus
    // (`ut:graphData`), cette liste est comparée à celle du magasin. Un état attendu
    // donné par un fichier de jeu de données (TriG, N-Quads) ne décrit que des quads :
    // il ne dit rien des graphes vides, que SPARQL Update laisse au choix du magasin.
    let mut expected_graphs: Vec<String> = Vec::new();
    let mut exhaustive = true;
    if let Some(result) = test.result.as_ref() {
        for graph_node in test.graph.objects_of(result, &format!("{UT}graphData")) {
            expected_graphs.push(graph_data(test, &graph_node, &format!("{UT}graph"))?.1);
        }
        for data in test.graph.objects_of(result, &format!("{UT}data")) {
            exhaustive &= !matches!(extension(iri_of(Some(&data))?), "trig" | "nq");
        }
    }
    expected_graphs.sort();
    expected_graphs.dedup();
    let actual_graphs = {
        let snapshot = storage.snapshot();
        let dict = TermDict::new(snapshot.dictionary());
        let mut names: Vec<String> =
            snapshot.state().graph_names().filter_map(|g| dict.iri_str(g).map(|name| name.to_string())).collect();
        names.sort();
        names
    };
    if exhaustive && expected_graphs != actual_graphs {
        return Ok(Outcome::Fail(format!(
            "graphes nommés différents — attendu {expected_graphs:?} ; obtenu {actual_graphs:?}"
        )));
    }
    let expected = normalized(expected);
    let actual = normalized(store_quads(&storage));
    if let Err(e) = storage.health() {
        return Ok(Outcome::Fail(format!("lecture défaillante : {e}")));
    }
    Ok(if are_isomorphic(&expected, &actual) {
        Outcome::Pass
    } else {
        Outcome::Fail(format!(
            "jeux de données différents — attendu {} ; obtenu {}",
            describe_quads(&expected),
            describe_quads(&actual)
        ))
    })
}

/// Résumé du contenu d'un test, pour le diagnostic (`--verbose`).
pub fn describe_test(test: &TestCase) -> String {
    let mut parts: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    if let Some(action) = &test.action {
        for (label, predicate) in [("requête", format!("{QT}query")), ("données", format!("{QT}data")), ("mise à jour", format!("{UT}request"))] {
            for object in test.graph.objects_of(action, &predicate) {
                parts.entry(label).or_default().push(object.to_string().replace(TEST_BASE, ""));
            }
        }
    }
    parts.iter().map(|(label, values)| format!("{label} : {}", values.join(" "))).collect::<Vec<_>>().join(" ; ")
}
