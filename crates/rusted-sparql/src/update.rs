//! Exécution des mises à jour (SPARQL 1.2 Update).
//!
//! Toutes les opérations d'une requête de mise à jour s'exécutent dans la transaction
//! fournie par l'appelant : elles sont validées ou abandonnées ensemble.

use crate::algebra::{
    GraphPattern, GraphTarget, QuadPattern, QueryDataset, TermPattern, TransferKind, Update, UpdateOperation,
};
use crate::entailment::{EntailmentEngine, EntailmentOptions, Pending, Views};
use crate::error::EvalError;
use crate::eval::{Dataset, EvalOptions, Evaluator, ServiceHandler, cost};
use crate::exec::{instantiate, instantiate_triple};
use crate::plan::{Planner, TTerm, TemplateLabels};
use rusted_io::RdfFormat;
use rusted_model::{BlankNode, NamedNode, Quad, Term, Triple};
use rusted_storage::dict::BlankNodeMap;
use rusted_storage::hash::FastMap;
use rusted_storage::id::{self, Id};
use rusted_storage::{GraphSelector, TermDict, Transaction};
use std::time::{Duration, Instant};

/// Document obtenu pour une opération `LOAD`.
pub struct LoadedDocument {
    pub format: RdfFormat,
    pub content: String,
    /// IRI de base du document ; à défaut, l'IRI demandée.
    pub base_iri: Option<String>,
}

/// Échec d'un chargement sous plafond de mémoire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// Le document n'a pas pu être obtenu.
    Failed(String),
    /// Le document dépasse la taille admise.
    TooLarge,
}

/// Récupère les documents visés par `LOAD`.
pub trait GraphLoader {
    fn load(&self, iri: &str) -> Result<LoadedDocument, String>;

    /// Comme [`GraphLoader::load`], pour un document d'au plus `max_bytes` octets
    /// ([`u64::MAX`] sans plafond de mémoire) : le chargeur peut refuser un document
    /// plus long avant de l'avoir lu en entier ([`LoadError::TooLarge`]).
    fn load_within(&self, iri: &str, max_bytes: u64) -> Result<LoadedDocument, LoadError> {
        let document = self.load(iri).map_err(LoadError::Failed)?;
        if document.content.len() as u64 > max_bytes {
            return Err(LoadError::TooLarge);
        }
        Ok(document)
    }
}

/// Options d'exécution d'une mise à jour.
#[derive(Default, Clone, Copy)]
pub struct UpdateOptions<'a> {
    /// Durée maximale d'évaluation de chaque clause `WHERE`.
    pub timeout: Option<Duration>,
    /// Plafond, en octets, de la mémoire de travail de chaque opération : évaluation
    /// de la clause `WHERE` et quads à supprimer et à insérer qui en résultent ;
    /// document lu par `LOAD`, arbre de son analyse et quads qu'il produit.
    pub memory_limit: Option<u64>,
    pub service: Option<&'a dyn ServiceHandler>,
    /// Sans chargeur, `LOAD` échoue (ou est ignoré avec `SILENT`).
    pub loader: Option<&'a dyn GraphLoader>,
    /// Jeu de données imposé par le protocole (`using-graph-uri`,
    /// `using-named-graph-uri`) pour les clauses `WHERE`.
    pub dataset: Option<&'a QueryDataset>,
    /// Régime d'inférence des clauses `WHERE` : elles voient les triplets déduits. Les
    /// gabarits `INSERT` et `DELETE` portent sur les triplets explicites.
    ///
    /// Un dépôt de fermetures, s'il est donné, doit valoir pour l'état publié d'où part
    /// la transaction ; celle-ci doit alors garder ses modifications
    /// ([`Transaction::observe`]), faute de quoi ses fermetures sont recalculées dès
    /// qu'elle a écrit.
    pub entailment: Option<EntailmentOptions<'a>>,
}

fn failure<T>(message: impl Into<String>) -> Result<T, EvalError> {
    Err(EvalError::Update(message.into()))
}

/// Terme constant d'un quad de données (`INSERT DATA`, `DELETE DATA`).
fn data_term(pattern: &TermPattern) -> Result<Term, EvalError> {
    Ok(match pattern {
        TermPattern::NamedNode(n) => Term::NamedNode(n.clone()),
        TermPattern::Literal(l) => Term::Literal(l.clone()),
        TermPattern::BlankNode(label) => Term::BlankNode(BlankNode::new_unchecked(label.clone())),
        TermPattern::Triple(t) => {
            let Some(subject) = data_term(&t.subject)?.into_subject() else {
                return failure("sujet de terme-triplet invalide");
            };
            let Term::NamedNode(predicate) = data_term(&t.predicate)? else {
                return failure("prédicat de terme-triplet invalide");
            };
            Term::Triple(Box::new(Triple { subject, predicate, object: data_term(&t.object)? }))
        }
        TermPattern::Variable(v) => return failure(format!("variable ?{v} dans des données")),
    })
}

/// Composants constants d'un quad de données : sujet, prédicat, objet, graphe.
fn data_quad(quad: &QuadPattern) -> Result<([Term; 3], Option<NamedNode>), EvalError> {
    let subject = data_term(&quad.triple.subject)?;
    let predicate = data_term(&quad.triple.predicate)?;
    let object = data_term(&quad.triple.object)?;
    if !(subject.is_named_node() || subject.is_blank_node()) || !predicate.is_named_node() {
        return failure("triplet invalide dans des données");
    }
    let graph = match &quad.graph {
        None => None,
        Some(TermPattern::NamedNode(n)) => Some(n.clone()),
        Some(_) => return failure("nom de graphe invalide dans des données"),
    };
    Ok(([subject, predicate, object], graph))
}

struct QuadTemplate {
    triple: [TTerm; 3],
    /// Graphe ; `None` : graphe par défaut.
    graph: Option<TTerm>,
}

fn selector(graph: Id) -> GraphSelector {
    if graph == id::NONE { GraphSelector::Default } else { GraphSelector::Named(graph) }
}

fn graph_id(tx: &mut Transaction<'_>, graph: Option<&NamedNode>) -> Id {
    match graph {
        Some(name) => tx.interner().iri(name.as_str()),
        None => id::NONE,
    }
}

fn describe_graph(graph: Option<&NamedNode>) -> String {
    match graph {
        Some(name) => format!("<{}>", name.as_str()),
        None => "par défaut".to_owned(),
    }
}

/// Exécute les opérations d'une requête de mise à jour dans la transaction `tx`.
/// L'appelant valide (`commit`) ou abandonne la transaction selon le résultat.
pub fn evaluate_update(
    update: &Update,
    tx: &mut Transaction<'_>,
    options: &UpdateOptions<'_>,
) -> Result<(), EvalError> {
    // La mise à jour elle-même (texte, arbre, pile) entame son plafond de mémoire.
    update.complexity.check_memory(options.memory_limit)?;
    for (operation, base_iri) in &update.operations {
        evaluate_operation(operation, base_iri.as_deref(), update.complexity.bytes, tx, options)?;
    }
    Ok(())
}

fn evaluate_operation(
    operation: &UpdateOperation,
    base_iri: Option<&str>,
    update_bytes: u64,
    tx: &mut Transaction<'_>,
    options: &UpdateOptions<'_>,
) -> Result<(), EvalError> {
    match operation {
        UpdateOperation::InsertData(quads) => {
            // Les nœuds anonymes des données sont neufs, et propres à l'opération.
            let mut blank_nodes = BlankNodeMap::default();
            let mut encoded = Vec::with_capacity(quads.len());
            {
                let mut interner = tx.interner();
                for quad in quads {
                    let ([s, p, o], graph) = data_quad(quad)?;
                    encoded.push([
                        interner.term(&s, &mut blank_nodes),
                        interner.term(&p, &mut blank_nodes),
                        interner.term(&o, &mut blank_nodes),
                        graph.map_or(id::NONE, |g| interner.iri(g.as_str())),
                    ]);
                }
            }
            encoded.into_iter().for_each(|quad| tx.insert(quad));
            Ok(())
        }
        UpdateOperation::DeleteData(quads) => {
            // Rend visibles les termes créés par les opérations précédentes.
            tx.state();
            let dictionary = tx.dictionary();
            for quad in quads {
                let ([s, p, o], graph) = data_quad(quad)?;
                let graph = match graph {
                    None => Some(id::NONE),
                    Some(name) => dictionary.lookup_iri(name.as_str()),
                };
                // Un terme inconnu du dictionnaire ne figure dans aucun quad.
                if let (Some(s), Some(p), Some(o), Some(g)) =
                    (dictionary.lookup(&s), dictionary.lookup(&p), dictionary.lookup(&o), graph)
                {
                    tx.remove([s, p, o, g]);
                }
            }
            Ok(())
        }
        UpdateOperation::DeleteInsert { delete, insert, with, using, pattern } => {
            delete_insert(delete, insert, with.as_ref(), using.as_ref(), pattern, base_iri, update_bytes, tx, options)
        }
        UpdateOperation::Load { silent, source, destination } => {
            match load(source, destination.as_ref(), update_bytes, tx, options) {
                Err(EvalError::Update(_)) if *silent => Ok(()),
                result => result,
            }
        }
        UpdateOperation::Clear { silent, target } => match target {
            GraphTarget::Default => {
                tx.clear(GraphSelector::Default);
                Ok(())
            }
            GraphTarget::Named(name) => {
                let graph = graph_id(tx, Some(name));
                if tx.state().contains_graph(graph) {
                    tx.clear(GraphSelector::Named(graph));
                    Ok(())
                } else if *silent {
                    Ok(())
                } else {
                    failure(format!("CLEAR : le graphe <{}> n'existe pas", name.as_str()))
                }
            }
            GraphTarget::AllNamed => {
                tx.clear(GraphSelector::AnyNamed);
                Ok(())
            }
            GraphTarget::All => {
                tx.clear(GraphSelector::Default);
                tx.clear(GraphSelector::AnyNamed);
                Ok(())
            }
        },
        UpdateOperation::Drop { silent, target } => match target {
            GraphTarget::Default => {
                tx.clear(GraphSelector::Default);
                Ok(())
            }
            GraphTarget::Named(name) => {
                let graph = graph_id(tx, Some(name));
                if tx.drop_graph(graph) || *silent {
                    Ok(())
                } else {
                    failure(format!("DROP : le graphe <{}> n'existe pas", name.as_str()))
                }
            }
            GraphTarget::AllNamed => {
                tx.drop_named_graphs();
                Ok(())
            }
            GraphTarget::All => {
                tx.clear(GraphSelector::Default);
                tx.drop_named_graphs();
                Ok(())
            }
        },
        UpdateOperation::Create { silent, graph } => {
            let id = graph_id(tx, Some(graph));
            if tx.create_graph(id) || *silent {
                Ok(())
            } else {
                failure(format!("CREATE : le graphe <{}> existe déjà", graph.as_str()))
            }
        }
        UpdateOperation::Transfer { kind, silent, source, destination } => {
            if source == destination {
                return Ok(());
            }
            let from = graph_id(tx, source.as_ref());
            let to = graph_id(tx, destination.as_ref());
            if from != id::NONE && !tx.state().contains_graph(from) {
                return if *silent {
                    Ok(())
                } else {
                    failure(format!("le graphe source {} n'existe pas", describe_graph(source.as_ref())))
                };
            }
            if matches!(kind, TransferKind::Copy | TransferKind::Move) {
                tx.clear(selector(to));
            }
            if to != id::NONE {
                // Le graphe de destination existe, même si la source est vide.
                tx.create_graph(to);
            }
            // La source est lue au fil de l'eau sur un instantané de l'état de travail,
            // pendant que la transaction écrit la destination : son contenu n'est jamais
            // tenu en entier en mémoire, et les ajouts sont appliqués par lots (mode
            // disque). Source et destination diffèrent : les ajouts ne changent pas ce
            // qui reste à lire.
            let before = tx.state().clone();
            for [s, p, o, _] in before.scan(selector(from), id::NONE, id::NONE, id::NONE) {
                tx.insert([s, p, o, to]);
            }
            drop(before);
            if *kind == TransferKind::Move {
                if from == id::NONE {
                    tx.clear(GraphSelector::Default);
                } else {
                    tx.drop_graph(from);
                }
            }
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn delete_insert(
    delete: &[QuadPattern],
    insert: &[QuadPattern],
    with: Option<&NamedNode>,
    using: Option<&QueryDataset>,
    pattern: &GraphPattern,
    base_iri: Option<&str>,
    update_bytes: u64,
    tx: &mut Transaction<'_>,
    options: &UpdateOptions<'_>,
) -> Result<(), EvalError> {
    let state = tx.state().clone();
    let dict = TermDict::new(tx.dictionary());
    let with_graph = with.map(|name| dict.iri(name.as_str()));
    // Jeu de données de la clause WHERE : celui du protocole, sinon celui de USING,
    // sinon le graphe de WITH comme graphe par défaut, sinon celui du magasin.
    let dataset = match (options.dataset.or(using), with_graph) {
        (Some(clauses), _) => Dataset::from_clauses(&dict, clauses),
        (None, Some(graph)) => Dataset { default: vec![graph], named: None },
        (None, None) => Dataset::store(),
    };
    // L'échéance et le plafond de mémoire valent dès la planification.
    let deadline = options.timeout.map(|timeout| Instant::now() + timeout);
    // L'état de travail d'une transaction n'est pas un état publié. Tant qu'elle n'a rien
    // écrit, c'est encore celui d'où elle est partie, et les fermetures du dépôt valent
    // pour lui. Ensuite, elles sont mises à jour pour cette opération à partir de ce que
    // la transaction a changé, sans être déposées ; sous le moteur de référence, elles
    // sont recalculées.
    let entailment = options.entailment.filter(|_| !rusted_inference::mutation::is("sparql:update-explicit")).map(
        |entailment| match entailment.engine {
            // Le moteur arrière ne prend rien au dépôt pour un état de travail : il en
            // dresse le relevé, sans fermeture.
            EntailmentEngine::Incremental | EntailmentEngine::Backward => entailment,
            EntailmentEngine::Reference => EntailmentOptions { cache: None, ..entailment },
        },
    );
    let pending = match (tx.changed(), tx.observed_changes()) {
        (false, _) => Pending::Nothing,
        (true, Some(changes)) => Pending::Changes(changes),
        (true, None) => Pending::Unknown,
    };
    let views = Views::new(entailment, &dict, &state, &dataset.default, deadline).map(|views| views.with_pending(pending));
    let mut planner = Planner::new(&dict, &state, &dataset);
    planner.set_entailment(entailment.map(|entailment| entailment.regime), views.as_ref());
    planner.set_limits(deadline, options.memory_limit.map(|limit| limit.saturating_sub(update_bytes)));
    let node = planner.plan_pattern(pattern)?;
    let mut labels = TemplateLabels::new();
    let mut template = |quads: &[QuadPattern], planner: &mut Planner<'_>| -> Vec<QuadTemplate> {
        quads
            .iter()
            .map(|quad| QuadTemplate {
                triple: planner.template_triple(&quad.triple, &mut labels),
                graph: match &quad.graph {
                    Some(graph) => Some(planner.template_term(graph, &mut labels)),
                    None => with_graph.map(TTerm::Const),
                },
            })
            .collect()
    };
    let delete_templates = template(delete, &mut planner);
    let insert_templates = template(insert, &mut planner);
    planner.check_limits()?;
    let eval_options = EvalOptions {
        base_iri,
        timeout: options.timeout,
        deadline,
        memory_limit: options.memory_limit,
        query_bytes: update_bytes.saturating_add(planner.memory_bytes()),
        service: options.service,
        entailment: views.as_ref(),
    };
    let evaluator =
        Evaluator::new(&dict, &state, &dataset, planner.slot_count(), planner.cache_count(), &eval_options);
    let mut deletes = PendingQuads::default();
    let mut inserts = PendingQuads::default();
    // Toutes les solutions sont calculées avant la première modification : les quads
    // à supprimer et à insérer s'accumulent, et comptent dans la mémoire de travail,
    // avec ce que leur application au magasin demandera.
    let mut memory = evaluator.reservation();
    let mut blank_nodes = vec![id::NONE; labels.len()];
    evaluator.run(&node, &mut |row| {
        // Les nœuds anonymes du gabarit sont neufs pour chaque solution.
        blank_nodes.fill(id::NONE);
        for (templates, quads) in [(&delete_templates, &mut deletes), (&insert_templates, &mut inserts)] {
            for template in templates {
                let graph = match &template.graph {
                    None => id::NONE,
                    Some(graph) => {
                        let graph = instantiate(&dict, graph, row, &mut blank_nodes);
                        if !id::is_iri(graph) {
                            continue;
                        }
                        graph
                    }
                };
                if let Some([s, p, o]) = instantiate_triple(&dict, &template.triple, row, &mut blank_nodes) {
                    memory.grow(quads.push([s, p, o, graph]))?;
                }
            }
        }
        Ok(true)
    })?;
    drop(evaluator);
    // Suppressions d'abord, puis insertions. Un quad dont un terme n'existe que dans
    // le dictionnaire de la requête ne peut pas figurer dans le magasin.
    deletes.triples.retain(|quad| !quad.iter().any(|&term| id::is_local(term)));
    deletes.quads.retain(|quad| !quad.iter().any(|&term| id::is_local(term)));
    tx.remove_batch(deletes.triples, deletes.quads);
    // Les quads à insérer sont traduits sur place vers le dictionnaire du magasin.
    // Comptent encore dans la mémoire de travail : la table des nœuds anonymes créés
    // par le gabarit (un par solution et par étiquette), et les termes calculés que la
    // traduction ajoute au dictionnaire du magasin.
    let mut global_blank_nodes: FastMap<Id, Id> = FastMap::default();
    {
        let mut interner = tx.interner();
        let mut globalize = |quad: &mut [Id]| -> Result<(), EvalError> {
            let known = global_blank_nodes.len();
            let created = interner.created_bytes();
            for term in quad.iter_mut() {
                *term = dict.globalize(*term, &mut interner, &mut global_blank_nodes);
            }
            let fresh = global_blank_nodes.len() - known;
            let added = fresh * cost::table_entry(std::mem::size_of::<(Id, Id)>())
                + usize::try_from(interner.created_bytes() - created).unwrap_or(usize::MAX);
            if added > 0 { memory.grow(added) } else { Ok(()) }
        };
        for triple in &mut inserts.triples {
            globalize(triple)?;
        }
        for quad in &mut inserts.quads {
            globalize(quad)?;
        }
    }
    tx.insert_batch(inserts.triples, inserts.quads);
    Ok(())
}

/// Mémoire que demande l'application au magasin d'un quad du graphe par défaut, en
/// plus de sa place dans la liste d'attente : deux fois ses entrées d'index (une clé
/// par permutation, trois ici). Une fois pour les entrées elles-mêmes ; une fois pour
/// la réécriture d'un niveau de l'index de la taille du lot, dont l'ancienne version
/// vit jusqu'à la validation. C'est le plus haut mesuré quand le lot est fusionné dans
/// un niveau de sa taille (`docs/performances.md`, § 4) ; la réécriture de niveaux
/// plus grands que le lot relève de l'entretien du magasin et n'est pas comptée.
const APPLY_TRIPLE_BYTES: usize = 2 * 3 * std::mem::size_of::<[Id; 3]>();
/// De même pour un quad d'un graphe nommé, indexé selon six permutations.
const APPLY_QUAD_BYTES: usize = 2 * 6 * std::mem::size_of::<[Id; 4]>();

/// Quads en attente d'être remis à la transaction, rangés comme elle les attend : les
/// triplets du graphe par défaut (`[s, p, o]`) et les quads des graphes nommés
/// (`[g, s, p, o]`). La transaction reprend ces deux vecteurs sans les copier.
#[derive(Default)]
struct PendingQuads {
    triples: Vec<[Id; 3]>,
    quads: Vec<[Id; 4]>,
    /// Capacité déjà comptée de chacun des deux vecteurs.
    charged: (usize, usize),
}

impl PendingQuads {
    /// Ajoute le quad `[s, p, o, graphe]` et rend le nombre d'octets dont la mémoire
    /// de travail s'accroît : la liste, comptée pour sa capacité, et l'application du
    /// quad au magasin.
    fn push(&mut self, [s, p, o, graph]: [Id; 4]) -> usize {
        if graph == id::NONE {
            self.triples.push([s, p, o]);
            let grown = self.triples.capacity() - self.charged.0;
            self.charged.0 = self.triples.capacity();
            grown * std::mem::size_of::<[Id; 3]>() + APPLY_TRIPLE_BYTES
        } else {
            self.quads.push([graph, s, p, o]);
            let grown = self.quads.capacity() - self.charged.1;
            self.charged.1 = self.quads.capacity();
            grown * std::mem::size_of::<[Id; 4]>() + APPLY_QUAD_BYTES
        }
    }
}
/// Mémoire estimée d'une entrée de la table des nœuds anonymes d'un document, hors
/// texte de l'étiquette : case de la table au pire moment de sa croissance, en-tête et
/// arrondi du bloc de l'étiquette.
const BLANK_NODE_ENTRY_BYTES: u64 = 128;
const _: () = assert!(
    BLANK_NODE_ENTRY_BYTES as usize >= cost::table_entry(std::mem::size_of::<(Box<str>, Id)>()) + 32
);

/// Longueur cumulée des étiquettes des nœuds anonymes d'un quad.
fn blank_label_bytes(quad: &Quad) -> usize {
    fn subject(subject: &rusted_model::Subject) -> usize {
        match subject {
            rusted_model::Subject::BlankNode(node) => node.as_str().len(),
            rusted_model::Subject::NamedNode(_) => 0,
        }
    }
    fn term(value: &Term) -> usize {
        match value {
            Term::BlankNode(node) => node.as_str().len(),
            Term::Triple(triple) => subject(&triple.subject) + term(&triple.object),
            Term::NamedNode(_) | Term::Literal(_) => 0,
        }
    }
    let graph = match &quad.graph_name {
        rusted_model::GraphName::BlankNode(node) => node.as_str().len(),
        _ => 0,
    };
    subject(&quad.subject) + term(&quad.object) + graph
}

fn load(
    source: &NamedNode,
    destination: Option<&NamedNode>,
    update_bytes: u64,
    tx: &mut Transaction<'_>,
    options: &UpdateOptions<'_>,
) -> Result<(), EvalError> {
    let Some(loader) = options.loader else {
        return failure(format!("LOAD <{}> : aucun chargeur de documents n'est configuré", source.as_str()));
    };
    // Sous un plafond de mémoire, le texte du document, l'arbre de son analyse, ses
    // quads encodés et leur application au magasin, la table de ses nœuds anonymes et
    // les termes qu'il ajoute au dictionnaire doivent tenir dans ce que la mise à jour
    // laisse du plafond. Le document n'est donc pas lu au-delà de cette taille.
    let budget = options.memory_limit.map_or(u64::MAX, |limit| limit.saturating_sub(update_bytes));
    let document = match loader.load_within(source.as_str(), budget) {
        Ok(document) => document,
        Err(LoadError::TooLarge) => return Err(EvalError::MemoryLimit),
        Err(LoadError::Failed(message)) => return failure(format!("LOAD <{}> : {message}", source.as_str())),
    };
    let base = document.base_iri.as_deref().unwrap_or(source.as_str());
    let left = budget.saturating_sub(document.content.len() as u64);
    // Part de ce qui reste accordée aux structures de l'analyse : les trois quarts pour
    // l'arbre d'un document RDF/XML, bien plus lourd que le texte ; un quart pour la
    // table des préfixes de Turtle et de TriG ; rien pour N-Triples et N-Quads, qui ne
    // retiennent rien. Le reste va aux quads, à la table des nœuds anonymes et aux
    // termes nouveaux : un préfixe ou une IRI de base très longs, employés des milliers
    // de fois, décrivent en quelques kilooctets des gigaoctets de termes.
    let tree_limit = match document.format {
        RdfFormat::RdfXml => left - left / 4,
        RdfFormat::Turtle | RdfFormat::TriG => left / 4,
        RdfFormat::NTriples | RdfFormat::NQuads => 0,
    };
    let quads_limit = left - tree_limit;
    // Les quads sont encodés au fil de l'analyse et insérés seulement si le document
    // entier est valide : un document invalide ne laisse rien dans le magasin.
    let mut blank_nodes = BlankNodeMap::default();
    let mut encoded = PendingQuads::default();
    let mut used = 0u64;
    let mut exhausted = false;
    let (outcome, destination) = {
        let mut interner = tx.interner();
        let destination = destination.map(|name| interner.iri(name.as_str()));
        let outcome = rusted_io::parse_str_within(
            document.format,
            &document.content,
            Some(base),
            usize::try_from(tree_limit).unwrap_or(usize::MAX),
            &mut |quad: Quad| {
                if exhausted {
                    return;
                }
                let known = blank_nodes.len();
                let created = interner.created_bytes();
                // Avec INTO GRAPH, tout le document va dans le graphe indiqué ; sinon,
                // les quads d'un document de jeu de données gardent leur graphe.
                let graph = match destination {
                    Some(graph) => graph,
                    None => interner.graph_name(&quad.graph_name, &mut blank_nodes),
                };
                // La liste des quads encodés, pour sa capacité, et l'application du quad
                // au magasin ; puis ce que les termes du quad ont ajouté au dictionnaire
                // (rien pour un terme déjà connu).
                used += encoded.push([
                    interner.subject(&quad.subject, &mut blank_nodes),
                    interner.iri(quad.predicate.as_str()),
                    interner.term(&quad.object, &mut blank_nodes),
                    graph,
                ]) as u64;
                used += interner.created_bytes() - created;
                // Nœuds anonymes rencontrés pour la première fois : leur entrée dans la
                // table, et leur étiquette (majorée par celles de tout le quad).
                let fresh = (blank_nodes.len() - known) as u64;
                if fresh > 0 {
                    used += fresh * BLANK_NODE_ENTRY_BYTES + blank_label_bytes(&quad) as u64;
                }
                if used > quads_limit {
                    // Plus de place : les quads suivants sont ignorés, et l'opération
                    // échouera à la fin de l'analyse.
                    exhausted = true;
                    encoded = PendingQuads::default();
                    blank_nodes = BlankNodeMap::default();
                }
            },
        );
        (outcome, destination)
    };
    match outcome {
        Ok(()) if exhausted => return Err(EvalError::MemoryLimit),
        Ok(()) => {}
        Err(rusted_io::BoundedParseError::TooLarge) => return Err(EvalError::MemoryLimit),
        // Un manque de mémoire prime sur une erreur que la suite du document contiendrait.
        Err(rusted_io::BoundedParseError::Syntax(_)) if exhausted => return Err(EvalError::MemoryLimit),
        Err(rusted_io::BoundedParseError::Syntax(error)) => {
            return failure(format!("LOAD <{}> : {error}", source.as_str()));
        }
    }
    if let Some(graph) = destination {
        tx.create_graph(graph);
    }
    // Le texte du document n'est plus utile : il est rendu avant que la transaction
    // n'applique les quads.
    drop(document);
    tx.insert_batch(encoded.triples, encoded.quads);
    Ok(())
}
