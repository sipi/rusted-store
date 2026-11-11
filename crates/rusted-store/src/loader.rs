//! Chargement de documents RDF dans une transaction.
//!
//! N-Triples et N-Quads sont lus ligne à ligne : la mémoire de l'analyse ne dépend pas
//! de la taille du document, et les lignes courantes (sans échappement ni
//! terme-triplet) sont encodées directement depuis le tampon de lecture, sans
//! construire de terme. Les autres formats sont lus en entier puis analysés.
//!
//! Le verrou d'écriture du dictionnaire n'est tenu que le temps d'un lot de quads :
//! les requêtes concurrentes ne sont pas bloquées pendant un long chargement.

use crate::{Error, LoadOptions};
use rusted_io::ntriples::{self, SimpleTerm};
use rusted_io::{RdfFormat, SyntaxError};
use rusted_model::Quad;
use rusted_storage::{BlankNodeMap, Id, Interner, Transaction, id};
use std::io::{self, BufRead};

/// Nombre de quads encodés sous un même verrou du dictionnaire.
const BATCH: usize = 4096;

/// Encode un quad ; les nœuds anonymes sont renommés par `blank_nodes`.
pub(crate) fn encode_quad(interner: &mut Interner<'_>, quad: &Quad, blank_nodes: &mut BlankNodeMap) -> [Id; 4] {
    [
        interner.subject(&quad.subject, blank_nodes),
        interner.iri(quad.predicate.as_str()),
        interner.term(&quad.object, blank_nodes),
        interner.graph_name(&quad.graph_name, blank_nodes),
    ]
}

#[inline]
fn encode_simple(interner: &mut Interner<'_>, term: SimpleTerm<'_>, blank_nodes: &mut BlankNodeMap) -> Id {
    match term {
        SimpleTerm::Iri(iri) => interner.iri(iri),
        SimpleTerm::BlankNode(label) => interner.blank_node(label, blank_nodes),
        SimpleTerm::Literal { value, language: Some(language), .. } => interner.lang_literal(value, language, None),
        SimpleTerm::Literal { value, datatype: Some(datatype), .. } => interner.typed_literal(value, datatype),
        SimpleTerm::Literal { value, .. } => interner.simple_literal(value),
    }
}

fn invalid_utf8(error: io::Error, line: usize) -> Error {
    if error.kind() == io::ErrorKind::InvalidData {
        Error::Syntax(SyntaxError::new(line, 1, "le document n'est pas encodé en UTF-8"))
    } else {
        Error::Io(error)
    }
}

/// Charge un document dans la transaction ; renvoie le nombre de quads lus.
pub(crate) fn load(
    tx: &mut Transaction<'_>,
    reader: impl BufRead,
    format: RdfFormat,
    options: &LoadOptions,
) -> Result<u64, Error> {
    let mut blank_nodes = BlankNodeMap::default();
    // Graphe recevant les triplets du graphe par défaut du document.
    let target = match &options.graph {
        Some(graph) => tx.interner().graph_name(graph, &mut blank_nodes),
        None => id::NONE,
    };
    match format {
        RdfFormat::NTriples => load_lines(tx, reader, false, target, blank_nodes),
        RdfFormat::NQuads => load_lines(tx, reader, true, target, blank_nodes),
        _ => load_document(tx, reader, format, options.base_iri.as_deref(), target, blank_nodes),
    }
}

fn load_lines(
    tx: &mut Transaction<'_>,
    mut reader: impl BufRead,
    quads: bool,
    target: Id,
    mut blank_nodes: BlankNodeMap,
) -> Result<u64, Error> {
    let mut batch: Vec<[Id; 4]> = Vec::with_capacity(BATCH);
    let mut buffer = String::new();
    let mut line_no = 0;
    let mut count = 0u64;
    let mut end = false;
    while !end {
        {
            let mut interner = tx.interner();
            while batch.len() < BATCH {
                buffer.clear();
                if reader.read_line(&mut buffer).map_err(|e| invalid_utf8(e, line_no + 1))? == 0 {
                    end = true;
                    break;
                }
                line_no += 1;
                let line = buffer.strip_suffix('\n').unwrap_or(&buffer);
                let line = line.strip_suffix('\r').unwrap_or(line);
                if let Some(simple) = ntriples::parse_line_fast(line, quads) {
                    let graph = match simple.graph {
                        Some(graph) => encode_simple(&mut interner, graph, &mut blank_nodes),
                        None => target,
                    };
                    batch.push([
                        encode_simple(&mut interner, simple.subject, &mut blank_nodes),
                        interner.iri(simple.predicate),
                        encode_simple(&mut interner, simple.object, &mut blank_nodes),
                        graph,
                    ]);
                    continue;
                }
                // Analyse complète, qui fait autorité ; un retour chariot isolé termine
                // lui aussi une ligne.
                for part in line.split('\r') {
                    if let Some(quad) = ntriples::parse_line(part, quads, line_no)? {
                        let mut ids = encode_quad(&mut interner, &quad, &mut blank_nodes);
                        if ids[3] == id::NONE {
                            ids[3] = target;
                        }
                        batch.push(ids);
                    }
                }
            }
        }
        count += batch.len() as u64;
        for ids in batch.drain(..) {
            tx.insert(ids);
        }
        // Mode disque : après une erreur d'écriture, la transaction ne sera pas
        // validée ; inutile de lire la suite.
        if tx.has_failed() {
            break;
        }
    }
    Ok(count)
}

fn flush(tx: &mut Transaction<'_>, pending: &mut Vec<Quad>, blank_nodes: &mut BlankNodeMap, target: Id) {
    let mut batch: Vec<[Id; 4]> = Vec::with_capacity(pending.len());
    {
        let mut interner = tx.interner();
        for quad in pending.drain(..) {
            let mut ids = encode_quad(&mut interner, &quad, blank_nodes);
            if ids[3] == id::NONE {
                ids[3] = target;
            }
            batch.push(ids);
        }
    }
    for ids in batch {
        tx.insert(ids);
    }
}

fn load_document(
    tx: &mut Transaction<'_>,
    mut reader: impl BufRead,
    format: RdfFormat,
    base_iri: Option<&str>,
    target: Id,
    mut blank_nodes: BlankNodeMap,
) -> Result<u64, Error> {
    let mut content = String::new();
    reader.read_to_string(&mut content).map_err(|e| invalid_utf8(e, 1))?;
    let mut pending: Vec<Quad> = Vec::with_capacity(BATCH);
    let mut count = 0u64;
    rusted_io::parse_str(format, &content, base_iri, &mut |quad| {
        count += 1;
        pending.push(quad);
        if pending.len() >= BATCH {
            flush(tx, &mut pending, &mut blank_nodes, target);
        }
    })?;
    flush(tx, &mut pending, &mut blank_nodes, target);
    Ok(count)
}
