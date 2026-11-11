//! Lecture des manifestes de tests W3C (vocabulaire `mf:`), avec l'analyseur Turtle du
//! projet.
//!
//! Les manifestes sont analysés avec, pour IRI de base, leur adresse canonique
//! `https://w3c.github.io/rdf-tests/…` : l'IRI d'un fichier de test est ainsi à la fois
//! son identifiant, l'IRI de base à utiliser pour l'analyser et, par simple substitution
//! de préfixe, son chemin local.

use rusted_io::RdfFormat;
use rusted_model::vocab::rdf;
use rusted_model::{Quad, Subject, Term};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Préfixe canonique des suites de tests publiées.
pub const TEST_BASE: &str = "https://w3c.github.io/rdf-tests/";

pub const MF: &str = "http://www.w3.org/2001/sw/DataAccess/tests/test-manifest#";
pub const QT: &str = "http://www.w3.org/2001/sw/DataAccess/tests/test-query#";
pub const UT: &str = "http://www.w3.org/2009/sparql/tests/test-update#";
pub const RDFT: &str = "http://www.w3.org/ns/rdftest#";
pub const DAWGT: &str = "http://www.w3.org/2001/sw/DataAccess/tests/test-dawg#";
pub const SD: &str = "http://www.w3.org/ns/sparql-service-description#";
pub const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";

/// Graphe RDF en mémoire, indexé par sujet.
#[derive(Default)]
pub struct Graph {
    by_subject: HashMap<Subject, Vec<(String, Term)>>,
}

impl Graph {
    pub fn from_quads(quads: Vec<Quad>) -> Self {
        let mut by_subject: HashMap<Subject, Vec<(String, Term)>> = HashMap::new();
        for q in quads {
            by_subject.entry(q.subject).or_default().push((q.predicate.into_string(), q.object));
        }
        Self { by_subject }
    }

    /// Objets des triplets `subject predicate ?o`, dans l'ordre du document.
    pub fn objects<'a>(
        &'a self,
        subject: &Subject,
        predicate: &'a str,
    ) -> impl Iterator<Item = &'a Term> {
        self.by_subject
            .get(subject)
            .into_iter()
            .flatten()
            .filter(move |(p, _)| p == predicate)
            .map(|(_, o)| o)
    }

    pub fn object(&self, subject: &Subject, predicate: &str) -> Option<&Term> {
        self.by_subject.get(subject)?.iter().find(|(p, _)| p == predicate).map(|(_, o)| o)
    }

    /// Objet d'un triplet dont le sujet est donné comme terme.
    pub fn object_of(&self, subject: &Term, predicate: &str) -> Option<&Term> {
        let subject = subject.clone().into_subject()?;
        self.by_subject.get(&subject)?.iter().find(|(p, _)| p == predicate).map(|(_, o)| o)
    }

    /// Tous les objets d'un triplet dont le sujet est donné comme terme.
    pub fn objects_of(&self, subject: &Term, predicate: &str) -> Vec<Term> {
        match subject.clone().into_subject() {
            Some(s) => self.objects(&s, predicate).cloned().collect(),
            None => Vec::new(),
        }
    }

    /// Éléments d'une collection RDF.
    pub fn list(&self, head: &Term) -> Vec<Term> {
        let mut items = Vec::new();
        let mut current = head.clone();
        let mut seen = HashSet::new();
        loop {
            if matches!(&current, Term::NamedNode(n) if n.as_str() == rdf::NIL) {
                break;
            }
            let Some(subject) = current.clone().into_subject() else { break };
            if !seen.insert(subject.clone()) {
                break;
            }
            if let Some(first) = self.object(&subject, rdf::FIRST) {
                items.push(first.clone());
            }
            match self.object(&subject, rdf::REST) {
                Some(rest) => current = rest.clone(),
                None => break,
            }
        }
        items
    }

    pub fn subjects(&self) -> impl Iterator<Item = &Subject> {
        self.by_subject.keys()
    }
}

/// Un test décrit par un manifeste.
#[derive(Clone)]
pub struct TestCase {
    /// IRI du test.
    pub id: String,
    pub name: String,
    pub comment: String,
    /// IRI des types (`rdf:type`) du test.
    pub kinds: Vec<String>,
    pub action: Option<Term>,
    pub result: Option<Term>,
    /// Graphe du manifeste, pour lire les propriétés de l'action.
    pub graph: Rc<Graph>,
    /// Statut d'approbation (`rdft:approval` ou `dawgt:approval`), s'il est indiqué.
    pub approval: Option<String>,
}

impl TestCase {
    pub fn has_kind(&self, iri: &str) -> bool {
        self.kinds.iter().any(|k| k == iri)
    }

    /// Nom court du premier type (`mf:QueryEvaluationTest` → `QueryEvaluationTest`).
    pub fn kind_name(&self) -> &str {
        self.kinds
            .iter()
            .find(|k| k.starts_with(MF) || k.starts_with(RDFT))
            .or(self.kinds.first())
            .map(|k| k.rsplit(['#', '/']).next().unwrap_or(k))
            .unwrap_or("")
    }

    /// Identifiant relatif à la racine des suites (`rdf/rdf11/rdf-turtle/manifest.ttl#x`).
    pub fn short_id(&self) -> &str {
        self.id.strip_prefix(TEST_BASE).unwrap_or(&self.id)
    }
}

/// Accès aux fichiers des suites de tests, et fabrique des magasins des tests.
pub struct TestFiles {
    root: PathBuf,
    stores: crate::stores::Stores,
}

impl TestFiles {
    /// `root` est le clone local de `w3c/rdf-tests`. Les magasins des tests sont en
    /// mémoire.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into(), stores: crate::stores::Stores::in_memory() }
    }

    /// Comme [`TestFiles::new`], les magasins des tests étant en mode disque.
    pub fn on_disk(root: impl Into<PathBuf>) -> Result<Self, String> {
        Ok(Self { root: root.into(), stores: crate::stores::Stores::on_disk()? })
    }

    /// Fabrique des magasins des tests.
    pub fn stores(&self) -> &crate::stores::Stores {
        &self.stores
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Chemin local d'une IRI de test.
    pub fn path(&self, iri: &str) -> Result<PathBuf, String> {
        let without_fragment = iri.split('#').next().unwrap_or(iri);
        match without_fragment.strip_prefix(TEST_BASE) {
            Some(rel) => Ok(self.root.join(rel)),
            None => Err(format!("IRI hors des suites de tests : {iri}")),
        }
    }

    /// Contenu textuel d'un fichier de test.
    pub fn read(&self, iri: &str) -> Result<String, String> {
        let path = self.path(iri)?;
        let bytes = std::fs::read(&path).map_err(|e| format!("{} : {e}", path.display()))?;
        String::from_utf8(bytes).map_err(|_| format!("{} : UTF-8 invalide", path.display()))
    }

    /// Lit et analyse un fichier RDF ; le format est déduit de l'extension.
    pub fn read_rdf(&self, iri: &str) -> Result<Vec<Quad>, String> {
        let path = self.path(iri)?;
        let format = RdfFormat::from_path(&path)
            .ok_or_else(|| format!("format RDF inconnu : {}", path.display()))?;
        let text = self.read(iri)?;
        rusted_io::parse_to_vec(format, &text, Some(iri.split('#').next().unwrap_or(iri)))
            .map_err(|e| format!("{} : {e}", path.display()))
    }

    /// Charge un manifeste et, récursivement, ceux qu'il inclut.
    pub fn load_manifest(&self, iri: &str) -> Result<Vec<TestCase>, String> {
        let mut tests = Vec::new();
        let mut seen = HashSet::new();
        self.load_manifest_into(iri, &mut tests, &mut seen)?;
        Ok(tests)
    }

    fn load_manifest_into(
        &self,
        iri: &str,
        tests: &mut Vec<TestCase>,
        seen: &mut HashSet<String>,
    ) -> Result<(), String> {
        if !seen.insert(iri.to_owned()) {
            return Ok(());
        }
        let graph = Rc::new(Graph::from_quads(self.read_rdf(iri)?));
        let mut manifests: Vec<&Subject> = graph
            .subjects()
            .filter(|s| {
                graph.object(s, &format!("{MF}include")).is_some()
                    || graph.object(s, &format!("{MF}entries")).is_some()
            })
            .collect();
        manifests.sort_by_key(|s| s.to_string());
        for manifest in manifests {
            for include in graph.objects(manifest, &format!("{MF}include")) {
                for item in graph.list(include) {
                    if let Term::NamedNode(n) = item {
                        self.load_manifest_into(n.as_str(), tests, seen)?;
                    }
                }
            }
            for entries in graph.objects(manifest, &format!("{MF}entries")) {
                for entry in graph.list(entries) {
                    let Some(subject) = entry.clone().into_subject() else { continue };
                    let text = |predicate: &str| -> String {
                        match graph.object(&subject, predicate) {
                            Some(Term::Literal(l)) => l.value().to_owned(),
                            _ => String::new(),
                        }
                    };
                    let kinds: Vec<String> = graph
                        .objects(&subject, rdf::TYPE)
                        .filter_map(|t| match t {
                            Term::NamedNode(n) => Some(n.as_str().to_owned()),
                            _ => None,
                        })
                        .collect();
                    let approval = graph
                        .object(&subject, &format!("{RDFT}approval"))
                        .or_else(|| graph.object(&subject, &format!("{DAWGT}approval")))
                        .and_then(|t| match t {
                            Term::NamedNode(n) => {
                                n.as_str().rsplit('#').next().map(str::to_owned)
                            }
                            _ => None,
                        });
                    tests.push(TestCase {
                        id: match &entry {
                            Term::NamedNode(n) => n.as_str().to_owned(),
                            other => other.to_string(),
                        },
                        name: text(&format!("{MF}name")),
                        comment: text(&format!("{RDFS}comment")),
                        kinds,
                        action: graph.object(&subject, &format!("{MF}action")).cloned(),
                        result: graph.object(&subject, &format!("{MF}result")).cloned(),
                        graph: Rc::clone(&graph),
                        approval,
                    });
                }
            }
        }
        Ok(())
    }
}

/// IRI d'un terme qui doit être une IRI.
pub fn iri_of(term: Option<&Term>) -> Result<&str, String> {
    match term {
        Some(Term::NamedNode(n)) => Ok(n.as_str()),
        Some(other) => Err(format!("IRI attendue, trouvé {other}")),
        None => Err("propriété absente du manifeste".to_owned()),
    }
}
