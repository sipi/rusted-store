//! Exécution des requêtes : de la requête analysée aux résultats poussés dans un
//! [`ResultSink`].

use crate::algebra::{Query, QueryDataset, QueryForm};
use crate::entailment::{EntailmentOptions, Views};
use crate::error::EvalError;
use crate::eval::{ActiveGraph, Dataset, EvalOptions, Evaluator, Row, ServiceHandler, cost};
use crate::plan::{PTerm, Planner, TTerm, TemplateLabels};
use crate::results::ResultSink;
use rusted_storage::hash::FastSet;
use rusted_storage::id::{self, Id};
use rusted_storage::{Dictionary, State, TermDict};
use std::time::{Duration, Instant};

/// Options d'exécution d'une requête.
#[derive(Default, Clone, Copy)]
pub struct QueryOptions<'a> {
    /// Durée maximale d'exécution.
    pub timeout: Option<Duration>,
    /// Plafond, en octets, de la mémoire de travail de l'évaluation : résultats
    /// intermédiaires conservés (jointures par table, tri, `DISTINCT`, groupes,
    /// chemins) et termes calculés. Au-delà, la requête échoue avec
    /// [`EvalError::MemoryLimit`]. Les tailles sont estimées.
    pub memory_limit: Option<u64>,
    /// Gestionnaire des appels `SERVICE` ; sans lui, `SERVICE` échoue (ou ne produit
    /// rien avec `SILENT`).
    pub service: Option<&'a dyn ServiceHandler>,
    /// Jeu de données imposé par le protocole (`default-graph-uri`,
    /// `named-graph-uri`) : il remplace les clauses `FROM` de la requête.
    pub dataset: Option<&'a QueryDataset>,
    /// Régime d'inférence ; sans lui (ou sous le régime simple), appariement simple.
    pub entailment: Option<EntailmentOptions<'a>>,
}

/// Instancie un terme de gabarit pour une solution ; [`id::NONE`] si une variable
/// n'est pas liée ou si un terme-triplet est invalide.
pub(crate) fn instantiate(dict: &TermDict<'_>, term: &TTerm, row: &Row, blank_nodes: &mut [Id]) -> Id {
    match term {
        TTerm::Const(c) => *c,
        TTerm::Var(slot) => row[*slot],
        TTerm::BNode(index) => {
            if blank_nodes[*index] == id::NONE {
                blank_nodes[*index] = dict.fresh_bnode();
            }
            blank_nodes[*index]
        }
        TTerm::Triple(parts) => {
            match instantiate_triple(dict, parts, row, blank_nodes) {
                Some([s, p, o]) => dict.triple_checked(s, p, o).unwrap_or(id::NONE),
                None => id::NONE,
            }
        }
    }
}

/// Instancie un triplet de gabarit ; `None` s'il n'est pas un triplet RDF valide.
pub(crate) fn instantiate_triple(
    dict: &TermDict<'_>,
    template: &[TTerm; 3],
    row: &Row,
    blank_nodes: &mut [Id],
) -> Option<[Id; 3]> {
    let s = instantiate(dict, &template[0], row, blank_nodes);
    if !matches!(id::kind(s), id::KIND_IRI | id::KIND_BNODE) {
        return None;
    }
    let p = instantiate(dict, &template[1], row, blank_nodes);
    if !id::is_iri(p) {
        return None;
    }
    let o = instantiate(dict, &template[2], row, blank_nodes);
    (o != id::NONE).then_some([s, p, o])
}

/// Pile que l'appelant est supposé pouvoir offrir : au-delà, [`with_stack`] exécute
/// le travail dans un fil dédié.
pub const INLINE_STACK: usize = 256 << 10;

/// Exécute `work`, dont la récursion demande `stack` octets de pile : sur place si la
/// demande est modeste, sinon dans un fil d'exécution créé pour l'occasion avec une
/// pile à sa mesure.
///
/// La planification et l'évaluation d'une requête sont récursives ; la pile qu'elles
/// consomment est majorée par [`crate::algebra::Complexity::stack_bytes`]. Les
/// requêtes ordinaires s'exécutent sur place, sans surcoût ; seules les requêtes très
/// longues ou très imbriquées paient la création d'un fil.
pub fn with_stack<R: Send>(stack: usize, work: impl FnOnce() -> R + Send) -> Result<R, EvalError> {
    if stack <= INLINE_STACK {
        return Ok(work());
    }
    // Marge : les consommations mesurées valent pour une cible et un compilateur.
    let size = stack.saturating_mul(2).max(1 << 20);
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("rusted-query".to_owned())
            .stack_size(size)
            .spawn_scoped(scope, work)
            .map_err(|e| {
                EvalError::Unsupported(format!(
                    "requête trop complexe : impossible de réserver une pile de {} Mio ({e})",
                    size >> 20
                ))
            })?;
        match handle.join() {
            Ok(value) => Ok(value),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

/// Évalue une requête sur un état du magasin et pousse ses résultats dans `sink`.
///
/// L'appelant fournit la pile : voir [`with_stack`] et la mesure `query.complexity`.
pub fn evaluate_query(
    query: &Query,
    dictionary: &Dictionary,
    state: &State,
    options: &QueryOptions<'_>,
    sink: &mut dyn ResultSink,
) -> Result<(), EvalError> {
    // La requête elle-même (texte, arbre, pile) entame son plafond de mémoire.
    query.complexity.check_memory(options.memory_limit)?;
    let dict = TermDict::new(dictionary);
    let dataset = match options.dataset.or(query.dataset.as_ref()) {
        Some(clauses) => Dataset::from_clauses(&dict, clauses),
        None => Dataset::store(),
    };
    // L'échéance court dès maintenant : la planification y est soumise, comme elle
    // est soumise à ce qui reste du plafond de mémoire.
    let deadline = options.timeout.map(|timeout| Instant::now() + timeout);
    let views = Views::new(options.entailment, &dict, state, &dataset.default, deadline);
    let mut planner = Planner::new(&dict, state, &dataset);
    planner.set_entailment(options.entailment.map(|entailment| entailment.regime), views.as_ref());
    planner.set_limits(deadline, options.memory_limit.map(|limit| limit.saturating_sub(query.complexity.bytes)));
    let plan = planner.plan_select(&query.select, true)?;
    // Options de l'évaluation, une fois la planification terminée : ce que le plan
    // retient s'ajoute à la requête elle-même.
    let evaluation = |planner: &Planner<'_>| -> Result<EvalOptions<'_>, EvalError> {
        planner.check_limits()?;
        Ok(EvalOptions {
            base_iri: query.base_iri.as_deref(),
            timeout: options.timeout,
            deadline,
            memory_limit: options.memory_limit,
            query_bytes: query.complexity.bytes.saturating_add(planner.memory_bytes()),
            service: options.service,
            entailment: views.as_ref(),
        })
    };
    match &query.form {
        QueryForm::Select => {
            let eval_options = evaluation(&planner)?;
            let evaluator =
                Evaluator::new(&dict, state, &dataset, planner.slot_count(), planner.cache_count(), &eval_options);
            sink.start_solutions(&query.select.projection)?;
            let mut values = Vec::with_capacity(plan.projection.len());
            evaluator.run_select(&plan, &mut |row| {
                values.clear();
                values.extend(plan.projection.iter().map(|&slot| row[slot]));
                let proceed = sink.solution(&dict, &values)?;
                // Ce que le puits garde en mémoire compte dans le budget de la requête.
                evaluator.retain_output(sink.retained_bytes())?;
                Ok(proceed)
            })?;
        }
        QueryForm::Ask => {
            let eval_options = evaluation(&planner)?;
            let evaluator =
                Evaluator::new(&dict, state, &dataset, planner.slot_count(), planner.cache_count(), &eval_options);
            let mut found = false;
            evaluator.run_select(&plan, &mut |_| {
                found = true;
                Ok(false)
            })?;
            sink.boolean(found)?;
        }
        QueryForm::Construct(template) => {
            let mut labels = TemplateLabels::new();
            let templates: Vec<[TTerm; 3]> =
                template.iter().map(|triple| planner.template_triple(triple, &mut labels)).collect();
            let eval_options = evaluation(&planner)?;
            let evaluator =
                Evaluator::new(&dict, state, &dataset, planner.slot_count(), planner.cache_count(), &eval_options);
            sink.start_graph()?;
            // Le résultat est un graphe : chaque triplet n'est émis qu'une fois, ce qui
            // demande de retenir les triplets émis. Quand le plafond de mémoire ne le
            // permet plus, l'évaluation échoue, sauf si le puits écrit un document :
            // elle se poursuit alors sans dédoublonner (un triplet répété ne change pas
            // le graphe décrit), et un export volumineux reste possible.
            let mut seen: Option<FastSet<[Id; 3]>> = Some(FastSet::default());
            let mut memory = evaluator.reservation();
            let mut blank_nodes = vec![id::NONE; labels.len()];
            evaluator.run_select(&plan, &mut |row| {
                // Les nœuds anonymes du gabarit sont neufs pour chaque solution.
                blank_nodes.fill(id::NONE);
                for template in &templates {
                    let Some(triple) = instantiate_triple(&dict, template, row, &mut blank_nodes) else {
                        continue;
                    };
                    if let Some(emitted) = &mut seen {
                        if !emitted.insert(triple) {
                            continue;
                        }
                        if let Err(error) = memory.grow(cost::TRIPLE_SET_ENTRY) {
                            if !sink.accepts_repeated_triples() {
                                return Err(error);
                            }
                            seen = None;
                            memory.shrink_to(0);
                        }
                    }
                    let proceed = sink.triple(&dict, triple)?;
                    evaluator.retain_output(sink.retained_bytes())?;
                    if !proceed {
                        return Ok(false);
                    }
                }
                Ok(true)
            })?;
        }
        QueryForm::Describe(resources) => {
            let targets: Vec<PTerm> = resources.iter().map(|resource| planner.plain_term(resource)).collect();
            let eval_options = evaluation(&planner)?;
            let evaluator =
                Evaluator::new(&dict, state, &dataset, planner.slot_count(), planner.cache_count(), &eval_options);
            sink.start_graph()?;
            let mut described: FastSet<Id> = FastSet::default();
            let mut pending: Vec<Id> = Vec::new();
            let mut memory = evaluator.reservation();
            let entry = cost::ID_SET_ENTRY + cost::NODE_LIST_ENTRY;
            for target in &targets {
                if let PTerm::Const(resource) = target {
                    if described.insert(*resource) {
                        pending.push(*resource);
                    }
                }
            }
            evaluator.run_select(&plan, &mut |row| {
                for target in &targets {
                    if let PTerm::Var(slot) = target {
                        let resource = row[*slot];
                        if resource != id::NONE && described.insert(resource) {
                            pending.push(resource);
                            memory.grow(entry)?;
                        }
                    }
                }
                Ok(true)
            })?;
            // Description concise bornée : les triplets dont la ressource est le sujet
            // et, récursivement, ceux des nœuds anonymes qu'ils atteignent.
            pending.reverse();
            let mut proceed = true;
            while let (true, Some(resource)) = (proceed, pending.pop()) {
                if !matches!(id::kind(resource), id::KIND_IRI | id::KIND_BNODE) {
                    continue;
                }
                // La description est faite de triplets explicites, quel que soit le régime.
                proceed = evaluator.scan_description(ActiveGraph::Default, resource, &mut |triple| {
                    let proceed = sink.triple(&dict, triple)?;
                    evaluator.retain_output(sink.retained_bytes())?;
                    if !proceed {
                        return Ok(false);
                    }
                    if id::is_bnode(triple[2]) && described.insert(triple[2]) {
                        pending.push(triple[2]);
                        memory.grow(entry)?;
                    }
                    Ok(true)
                })?;
            }
        }
    }
    sink.finish()
}
