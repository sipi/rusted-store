//! Traitement des requêtes : SPARQL Protocol, Graph Store Protocol, description de
//! service.

use crate::Shared;
use crate::http::{self, Body, Head, HttpError, MediaType, Responder, Response};
use rusted_store::{
    Entailment,
    Error, EvalError, GraphDocument, GraphName, LoadOptions, NamedNode, Query, QueryDataset, QueryForm,
    QueryOptions, RdfFormat, ResultsFormat, Store, UpdateOperation, UpdateOptions,
};
use std::io::{self, BufReader, Cursor};
use std::sync::atomic::{AtomicU64, Ordering};

/// Issue anormale du traitement d'une requête.
pub(crate) enum Failure {
    /// Réponse d'erreur à envoyer.
    Status(HttpError),
    /// La connexion est perdue : il n'y a plus personne à qui répondre.
    Disconnected,
}

impl From<HttpError> for Failure {
    fn from(error: HttpError) -> Self {
        Failure::Status(error)
    }
}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        Failure::Disconnected
    }
}

type Handled = Result<(), Failure>;

fn fail<T>(status: u16, message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Status(HttpError::new(status, message)))
}

/// Taille maximale du texte d'une requête quand le serveur est en lecture seule (il ne
/// reçoit alors aucun corps volumineux légitime).
const READ_ONLY_BODY_LIMIT: u64 = 16 << 20;

/// Réponse à une requête dont l'analyse à elle seule dépasse le plafond de mémoire.
const TEXT_TOO_LARGE: &str = "requête trop volumineuse : son texte et son arbre dépassent le plafond de mémoire \
                              des requêtes ; pour charger des données en masse, employez le Graph Store Protocol";

/// Taille maximale du texte d'une requête ou d'une mise à jour SPARQL reçue en corps
/// de requête HTTP. Ce texte est tenu en mémoire puis analysé sous le plafond de
/// mémoire des requêtes, qui compte le texte : en lire davantage serait inutile.
fn sparql_text_limit(shared: &Shared) -> u64 {
    let limit = shared.options.query_memory_limit.unwrap_or(u64::MAX);
    if shared.options.read_only { limit.min(READ_ONLY_BODY_LIMIT) } else { limit }
}

const RESULTS_OFFERS: [(ResultsFormat, &[&str]); 4] = [
    (ResultsFormat::Json, &["application/sparql-results+json", "application/json"]),
    (ResultsFormat::Xml, &["application/sparql-results+xml", "application/xml", "text/xml"]),
    (ResultsFormat::Csv, &["text/csv"]),
    (ResultsFormat::Tsv, &["text/tab-separated-values"]),
];

/// Formats d'écriture d'un graphe. RDF/XML n'y figure pas : il n'est que lu.
const GRAPH_OFFERS: [(RdfFormat, &[&str]); 4] = [
    (RdfFormat::Turtle, &["text/turtle", "application/x-turtle"]),
    (RdfFormat::NTriples, &["application/n-triples", "text/plain"]),
    (RdfFormat::TriG, &["application/trig"]),
    (RdfFormat::NQuads, &["application/n-quads"]),
];

const DATASET_OFFERS: [(RdfFormat, &[&str]); 2] =
    [(RdfFormat::NQuads, &["application/n-quads"]), (RdfFormat::TriG, &["application/trig"])];

fn content_type(format: RdfFormat) -> String {
    match format {
        RdfFormat::Turtle => "text/turtle; charset=utf-8".to_owned(),
        other => other.media_type().to_owned(),
    }
}

/// En-têtes communs à toutes les réponses.
pub(crate) fn common_headers(shared: &Shared, head: &Head) -> Vec<(&'static str, String)> {
    let mut headers = vec![
        ("Server", concat!("rusted-store/", env!("CARGO_PKG_VERSION")).to_owned()),
        // Un résultat ne doit jamais être interprété comme une page par un navigateur.
        ("X-Content-Type-Options", "nosniff".to_owned()),
    ];
    if shared.options.cors && head.header("origin").is_some() {
        headers.push(("Access-Control-Allow-Origin", "*".to_owned()));
    }
    headers
}

/// Traite une requête et envoie sa réponse.
pub(crate) fn handle(shared: &Shared, head: &Head, body: &mut Body<'_>, out: &mut Responder<'_>) {
    match route(shared, head, body, out) {
        Ok(()) | Err(Failure::Disconnected) => {}
        Err(Failure::Status(error)) => {
            // Si le corps de la requête n'a pas été lu et ne peut pas être écarté, la
            // connexion ne servira plus : la réponse l'annonce.
            if !body.drain(crate::DRAIN_LIMIT) {
                out.close();
            }
            let mut response = Response::from(error);
            if response.status == 405 {
                response = response.with_header("Allow", allowed_methods(shared, head));
            }
            let _ = out.send(response);
        }
    }
}

/// Chemin sans barre oblique finale (sauf la racine).
fn normalize(path: &str) -> String {
    match path.strip_suffix('/') {
        Some(trimmed) if !trimmed.is_empty() && !trimmed.starts_with("/store/") => trimmed.to_owned(),
        _ => path.to_owned(),
    }
}

/// Méthodes admises par la ressource que vise la requête.
fn allowed_methods(shared: &Shared, head: &Head) -> &'static str {
    let writable = !shared.options.read_only;
    // Sur `/store`, un paramètre désigne un graphe ; sans paramètre, le magasin.
    let whole_store = head.query.is_empty();
    match normalize(&head.path).as_str() {
        "/query" | "/sparql" => "GET, HEAD, POST, OPTIONS",
        "/update" => "POST, OPTIONS",
        "/store" if writable && whole_store => "GET, HEAD, POST, OPTIONS",
        path if path.starts_with("/store") && writable => "GET, HEAD, PUT, POST, DELETE, OPTIONS",
        _ => "GET, HEAD, OPTIONS",
    }
}

fn route(shared: &Shared, head: &Head, body: &mut Body<'_>, out: &mut Responder<'_>) -> Handled {
    let path = normalize(&head.path);
    let known = matches!(path.as_str(), "/" | "/sparql" | "/query" | "/update" | "/store") || path.starts_with("/store/");
    if head.method == "OPTIONS" {
        if !(known || path == "*") {
            return fail(404, "ressource inconnue");
        }
        let mut response = Response::empty(204).with_header("Allow", allowed_methods(shared, head));
        if shared.options.cors && head.header("origin").is_some() {
            response = response
                .with_header("Access-Control-Allow-Methods", allowed_methods(shared, head))
                .with_header("Access-Control-Allow-Headers", "Accept, Content-Type")
                .with_header("Access-Control-Max-Age", "86400");
        }
        return Ok(out.send(response)?);
    }
    match path.as_str() {
        "/" => home(shared, head, out),
        "/sparql" => sparql(shared, head, body, out, true, true),
        "/query" => sparql(shared, head, body, out, true, false),
        "/update" => sparql(shared, head, body, out, false, true),
        "/store" => graph_store(shared, head, body, out, false),
        _ if path.starts_with("/store/") => graph_store(shared, head, body, out, true),
        _ => fail(404, "ressource inconnue : les points d'accès sont /sparql, /query, /update et /store"),
    }
}

// ----- utilitaires -----------------------------------------------------------------

/// `http://hôte/chemin` : l'adresse sous laquelle le client a joint une ressource.
fn url(head: &Head, path: &str) -> Result<String, Failure> {
    let host = head.header("host").unwrap_or("localhost");
    let valid = !host.is_empty()
        && host.len() <= 255
        && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".-_:[]".contains(&byte));
    if !valid {
        return fail(400, "en-tête Host invalide");
    }
    Ok(format!("http://{host}{path}"))
}

/// Valeur de l'en-tête `Accept` (plusieurs en-têtes valent une liste).
fn accept(head: &Head) -> Option<String> {
    let values: Vec<&str> = head.header_values("accept").collect();
    (!values.is_empty()).then(|| values.join(", "))
}

fn negotiate<T: Copy>(head: &Head, offers: &[(T, &[&str])]) -> Result<T, Failure> {
    match http::negotiate(accept(head).as_deref(), offers) {
        Some(value) => Ok(value),
        None => {
            let supported: Vec<&str> = offers.iter().map(|(_, types)| types[0]).collect();
            fail(406, format!("aucun des formats demandés n'est disponible ; formats proposés : {}", supported.join(", ")))
        }
    }
}

/// Lit le corps en entier, comme texte UTF-8.
fn read_text(body: &mut Body<'_>) -> Result<String, Failure> {
    let bytes = body.read_all().map_err(|error| http::body_failure(&error))?;
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(_) => fail(400, "le corps de la requête n'est pas de l'UTF-8"),
    }
}

/// Les écritures sont-elles permises à cette requête ?
fn check_writable(shared: &Shared, head: &Head) -> Handled {
    if shared.options.read_only {
        return fail(403, "le serveur est en lecture seule");
    }
    // Une page Web quelconque peut faire émettre une écriture par le navigateur de
    // qui la visite ; le navigateur signe alors la requête de l'origine de la page.
    if let (Some(origin), false) = (head.header("origin"), shared.options.cors) {
        let host = head.header("host").unwrap_or_default();
        let same = origin.split_once("://").is_some_and(|(_, authority)| authority.eq_ignore_ascii_case(host));
        if !same {
            return fail(403, "écriture refusée : elle provient d'une autre origine Web (voir l'option cors)");
        }
    }
    Ok(())
}

/// Réponse correspondant à un échec du magasin.
fn store_failure(error: Error) -> Failure {
    let status = match &error {
        Error::Syntax(_) => 400,
        // L'évaluation a été abandonnée pour avoir dépassé ses limites de ressources.
        Error::Evaluation(EvalError::Timeout | EvalError::MemoryLimit | EvalError::EntailmentMemory) => 503,
        Error::Evaluation(EvalError::Service(_)) => 502,
        Error::UnsupportedFormat(_) => 415,
        // Erreur de lecture du corps de la requête, transmise par l'analyseur.
        Error::Io(error) => return Failure::Status(io_failure(error)),
        Error::Evaluation(_) | Error::Storage(_) => 500,
    };
    Failure::Status(HttpError::new(status, error.to_string()))
}

fn io_failure(error: &io::Error) -> HttpError {
    let from_body = error.get_ref().is_some_and(|inner| inner.is::<http::BodyError>())
        || matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::UnexpectedEof);
    if from_body { http::body_failure(error) } else { HttpError::new(500, format!("erreur d'entrée-sortie : {error}")) }
}

// ----- SPARQL Protocol ---------------------------------------------------------------

enum Operation {
    Query(String),
    Update(String),
}

fn sparql(
    shared: &Shared,
    head: &Head,
    body: &mut Body<'_>,
    out: &mut Responder<'_>,
    queries: bool,
    updates: bool,
) -> Handled {
    let post = head.method == "POST";
    if !(post || (queries && matches!(head.method.as_str(), "GET" | "HEAD"))) {
        return fail(405, "méthode non admise sur ce point d'accès");
    }
    let mut parameters = http::parse_form(&head.query)?;
    let mut operations: Vec<Operation> = Vec::new();
    if post {
        let Some(media) = head.header("content-type").and_then(MediaType::parse) else {
            return fail(415, "en-tête Content-Type manquant ou invalide");
        };
        if !media.is_utf8() {
            return fail(415, "seul le jeu de caractères UTF-8 est accepté");
        }
        if shared.options.read_only && media.essence == "application/sparql-update" {
            return fail(403, "le serveur est en lecture seule");
        }
        body.restrict(sparql_text_limit(shared)).map_err(|error| http::body_failure(&error))?;
        match media.essence.as_str() {
            "application/x-www-form-urlencoded" => parameters.extend(http::parse_form(&read_text(body)?)?),
            "application/sparql-query" => operations.push(Operation::Query(read_text(body)?)),
            "application/sparql-update" => operations.push(Operation::Update(read_text(body)?)),
            other => {
                return fail(
                    415,
                    format!(
                        "type de contenu {other} non pris en charge : application/sparql-query, \
                         application/sparql-update ou application/x-www-form-urlencoded attendu"
                    ),
                );
            }
        }
    }
    let mut rest = Vec::with_capacity(parameters.len());
    for (name, value) in parameters {
        match name.as_str() {
            "query" => operations.push(Operation::Query(value)),
            "update" => operations.push(Operation::Update(value)),
            _ => rest.push((name, value)),
        }
    }
    let base = url(head, &head.path)?;
    if operations.len() > 1 {
        return fail(400, "une requête HTTP porte exactement une requête ou une mise à jour SPARQL");
    }
    match operations.pop() {
        None if !post && rest.is_empty() => service_description(shared, head, out, &base),
        None => fail(400, "paramètre query ou update manquant"),
        Some(Operation::Query(_)) if !queries => fail(400, "ce point d'accès n'accepte que les mises à jour"),
        Some(Operation::Update(_)) if !updates => fail(400, "ce point d'accès n'accepte que les requêtes"),
        Some(Operation::Update(_)) if !post => fail(405, "une mise à jour s'envoie par la méthode POST"),
        Some(Operation::Query(text)) => query(shared, head, out, &text, &rest, base),
        Some(Operation::Update(text)) => update(shared, head, out, &text, &rest, base),
    }
}

/// Jeu de données imposé par les paramètres du protocole.
fn protocol_dataset(
    parameters: &[(String, String)],
    default: &str,
    named: &str,
) -> Result<Option<QueryDataset>, Failure> {
    let mut dataset = QueryDataset::default();
    for (name, value) in parameters {
        let graphs = if name == default {
            &mut dataset.default
        } else if name == named {
            &mut dataset.named
        } else {
            continue;
        };
        match NamedNode::new(value.as_str()) {
            Ok(graph) => graphs.push(graph),
            Err(_) => return fail(400, format!("le paramètre {name} doit être une IRI absolue")),
        }
    }
    Ok((!dataset.default.is_empty() || !dataset.named.is_empty()).then_some(dataset))
}

/// Régime d'inférence demandé par le paramètre `entailment` (nom du régime, ou son IRI
/// du W3C) ; `None` : celui du service.
fn protocol_entailment(parameters: &[(String, String)]) -> Result<Option<Entailment>, Failure> {
    let Some((_, value)) = parameters.iter().find(|(name, _)| name == "entailment") else { return Ok(None) };
    match Entailment::parse(value) {
        Some(regime) => Ok(Some(regime)),
        None => fail(400, "le paramètre entailment doit valoir simple, rdf, rdfs, rhodf ou d"),
    }
}

fn query(
    shared: &Shared,
    head: &Head,
    out: &mut Responder<'_>,
    text: &str,
    parameters: &[(String, String)],
    base: String,
) -> Handled {
    let mut options = QueryOptions {
        base_iri: Some(base),
        timeout: shared.options.query_timeout,
        memory_limit: shared.options.query_memory_limit,
        dataset: None,
        entailment: protocol_entailment(parameters)?,
        entailment_inconsistent: None,
    };
    // L'analyse est soumise au même plafond de mémoire que l'évaluation.
    let query: Query = match shared.store.prepare_query(text, &options) {
        Ok(query) => query,
        Err(Error::Syntax(error)) => return fail(400, format!("requête invalide : {error}")),
        Err(Error::Evaluation(EvalError::MemoryLimit)) => return fail(413, TEXT_TOO_LARGE),
        Err(error) => return Err(store_failure(error)),
    };
    options.dataset = protocol_dataset(parameters, "default-graph-uri", "named-graph-uri")?;
    let headers = |media_type: String| vec![("Content-Type", media_type), ("Vary", "Accept".to_owned())];
    match query.form {
        QueryForm::Select | QueryForm::Ask => {
            let format = negotiate(head, &RESULTS_OFFERS)?;
            let headers = headers(format.media_type().to_owned());
            if head.method == "HEAD" {
                return Ok(out.send(Response { status: 200, headers, body: Vec::new() })?);
            }
            let mut body = out.stream(200, headers);
            match shared.store.write_query_results(&query, &options, format, &mut body) {
                Ok(_) => Ok(body.finish()?),
                Err(error) => abandon(body, error),
            }
        }
        QueryForm::Construct(_) | QueryForm::Describe(_) => {
            let format = negotiate(head, &GRAPH_OFFERS)?;
            let headers = headers(content_type(format));
            if head.method == "HEAD" {
                return Ok(out.send(Response { status: 200, headers, body: Vec::new() })?);
            }
            let mut body = out.stream(200, headers);
            match shared.store.write_query_graph(&query, &options, format, &mut body) {
                Ok(()) => Ok(body.finish()?),
                Err(error) => abandon(body, error),
            }
        }
    }
}

/// Échec de la production d'un corps en flux : réponse d'erreur si rien n'est encore
/// parti, coupure de la connexion sinon.
fn abandon(body: http::BodyWriter<'_, '_>, error: Error) -> Handled {
    if body.discard() { Err(store_failure(error)) } else { Err(Failure::Disconnected) }
}

fn update(
    shared: &Shared,
    head: &Head,
    out: &mut Responder<'_>,
    text: &str,
    parameters: &[(String, String)],
    base: String,
) -> Handled {
    check_writable(shared, head)?;
    let mut options = UpdateOptions {
        base_iri: Some(base),
        timeout: shared.options.query_timeout,
        memory_limit: shared.options.query_memory_limit,
        dataset: None,
        entailment: protocol_entailment(parameters)?,
        entailment_inconsistent: None,
    };
    let update = match shared.store.prepare_update(text, &options) {
        Ok(update) => update,
        Err(Error::Syntax(error)) => return fail(400, format!("mise à jour invalide : {error}")),
        Err(Error::Evaluation(EvalError::MemoryLimit)) => return fail(413, TEXT_TOO_LARGE),
        Err(error) => return Err(store_failure(error)),
    };
    let dataset = protocol_dataset(parameters, "using-graph-uri", "using-named-graph-uri")?;
    let own_dataset = update.operations.iter().any(|(operation, _)| {
        matches!(operation, UpdateOperation::DeleteInsert { with, using, .. } if with.is_some() || using.is_some())
    });
    if dataset.is_some() && own_dataset {
        return fail(
            400,
            "les paramètres using-graph-uri et using-named-graph-uri sont incompatibles avec une mise à jour \
             qui emploie WITH, USING ou USING NAMED",
        );
    }
    options.dataset = dataset;
    shared.store.evaluate_update(&update, &options).map_err(store_failure)?;
    Ok(out.send(Response::empty(204))?)
}

// ----- description de service ----------------------------------------------------------

fn service_description_turtle(shared: &Shared, endpoint: &str) -> String {
    let store = &shared.store;
    let mut languages = vec!["sd:SPARQLQuery", "sd:SPARQL11Query", "sd:SPARQL10Query"];
    if !shared.options.read_only {
        languages.extend(["sd:SPARQLUpdate", "sd:SPARQL11Update"]);
    }
    let mut features = vec!["sd:EmptyGraphs"];
    if store.options().allow_network {
        features.push("sd:BasicFederatedQuery");
    }
    // Régime d'inférence par défaut du service, s'il porte une IRI normalisée.
    let entailment = match store.options().entailment.iri() {
        Some(iri) => format!("\x20 sd:defaultEntailmentRegime <{iri}> ;\n"),
        None => String::new(),
    };
    format!(
        "@prefix sd: <http://www.w3.org/ns/sparql-service-description#> .\n\
         @prefix sparql: <http://www.w3.org/ns/sparql#> .\n\
         @prefix format: <http://www.w3.org/ns/formats/> .\n\
         @prefix void: <http://rdfs.org/ns/void#> .\n\
         [] a sd:Service ;\n\
         \x20 sd:endpoint <{endpoint}> ;\n\
         \x20 sd:supportedLanguage {languages} ;\n\
         \x20 sd:supportedVersion sparql:version-1.2, sparql:version-1.2-basic, sparql:version-1.1, sparql:version-1.0 ;\n\
         \x20 sd:resultFormat format:SPARQL_Results_JSON, format:SPARQL_Results_XML, format:SPARQL_Results_CSV,\n\
         \x20   format:SPARQL_Results_TSV, format:Turtle, format:N-Triples, format:TriG, format:N-Quads ;\n\
         \x20 sd:inputFormat format:Turtle, format:N-Triples, format:N-Quads, format:TriG, format:RDF_XML ;\n\
         \x20 sd:feature {features} ;\n\
         {entailment}\
         \x20 sd:defaultDataset [ a sd:Dataset ; sd:defaultGraph [ a sd:Graph ; void:triples {triples} ] ] .\n",
        languages = languages.join(", "),
        features = features.join(", "),
        triples = store.stats().default_graph_triples,
    )
}

fn service_description(shared: &Shared, head: &Head, out: &mut Responder<'_>, endpoint: &str) -> Handled {
    let format = negotiate(head, &GRAPH_OFFERS)?;
    // La description est petite : elle est écrite en Turtle, puis convertie au besoin.
    let description = Store::new();
    description
        .load_str(&service_description_turtle(shared, endpoint), RdfFormat::Turtle, &LoadOptions::default())
        .map_err(store_failure)?;
    let mut body = Vec::new();
    description.dump(&mut body, format, None).map_err(store_failure)?;
    let headers = vec![("Content-Type", content_type(format)), ("Vary", "Accept".to_owned())];
    Ok(out.send(Response { status: 200, headers, body })?)
}

const HOME: &str = "<!DOCTYPE html>\n<html lang=\"fr\">\n<head>\n<meta charset=\"utf-8\">\n<title>rusted-store</title>\n\
<style>body{font-family:sans-serif;max-width:50em;margin:2em auto;padding:0 1em}textarea{width:100%;height:10em;\
font-family:monospace}code{background:#eee;padding:0 .2em}</style>\n</head>\n<body>\n<h1>rusted-store</h1>\n\
<p>Magasin de quads RDF 1.2, interrogeable en SPARQL 1.2.</p>\n\
<form action=\"sparql\" method=\"get\">\n\
<textarea name=\"query\">SELECT * WHERE { ?s ?p ?o } LIMIT 10</textarea>\n\
<p><button type=\"submit\">Exécuter</button></p>\n</form>\n<ul>\n\
<li><code>/sparql</code> : requêtes et mises à jour (SPARQL Protocol) ; <code>/query</code>, <code>/update</code> : \
l'une ou l'autre seulement</li>\n\
<li><code>/store</code> : graphes (Graph Store Protocol) — <code>?default</code>, <code>?graph=IRI</code></li>\n\
<li>un <code>GET</code> sans paramètre sur <code>/sparql</code> rend la description du service</li>\n\
</ul>\n</body>\n</html>\n";

#[derive(Clone, Copy)]
enum HomeFormat {
    Html,
    Description,
}

fn home(shared: &Shared, head: &Head, out: &mut Responder<'_>) -> Handled {
    if !matches!(head.method.as_str(), "GET" | "HEAD") {
        return fail(405, "méthode non admise sur cette ressource");
    }
    let offers: [(HomeFormat, &[&str]); 2] = [
        (HomeFormat::Html, &["text/html"]),
        (HomeFormat::Description, &["text/turtle", "application/n-triples", "application/trig", "application/n-quads"]),
    ];
    match negotiate(head, &offers)? {
        HomeFormat::Html => {
            let headers = vec![("Content-Type", "text/html; charset=utf-8".to_owned()), ("Vary", "Accept".to_owned())];
            Ok(out.send(Response { status: 200, headers, body: HOME.as_bytes().to_vec() })?)
        }
        HomeFormat::Description => service_description(shared, head, out, &url(head, "/sparql")?),
    }
}

// ----- Graph Store Protocol ------------------------------------------------------------

/// Ce que désigne une requête sur `/store`.
enum Target {
    /// Le magasin de graphes lui-même.
    Store,
    Default,
    Named(NamedNode),
}

impl Target {
    fn graph(&self) -> Option<&NamedNode> {
        match self {
            Target::Named(name) => Some(name),
            _ => None,
        }
    }
}

fn graph_target(head: &Head, direct: bool) -> Result<Target, Failure> {
    let parameters = http::parse_form(&head.query)?;
    let graphs: Vec<&str> =
        parameters.iter().filter(|(name, _)| name == "graph").map(|(_, value)| value.as_str()).collect();
    let default = parameters.iter().any(|(name, _)| name == "default");
    if direct {
        if default || !graphs.is_empty() {
            return fail(400, "un graphe désigné par son adresse ne prend pas de paramètre graph ou default");
        }
        // Identification directe : l'adresse de la requête est le nom du graphe.
        return match NamedNode::new(url(head, &head.path)?) {
            Ok(name) => Ok(Target::Named(name)),
            Err(_) => fail(400, "l'adresse de la requête n'est pas une IRI valide"),
        };
    }
    match (graphs.as_slice(), default) {
        ([], false) => Ok(Target::Store),
        ([], true) => Ok(Target::Default),
        ([graph], false) => match NamedNode::new(*graph) {
            Ok(name) => Ok(Target::Named(name)),
            Err(_) => fail(400, "le paramètre graph doit être une IRI absolue"),
        },
        _ => fail(400, "un seul graphe peut être désigné : soit graph=<IRI>, soit default"),
    }
}

fn graph_store(shared: &Shared, head: &Head, body: &mut Body<'_>, out: &mut Responder<'_>, direct: bool) -> Handled {
    let target = graph_target(head, direct)?;
    match (head.method.as_str(), &target) {
        ("GET" | "HEAD", _) => graph_get(shared, head, out, &target),
        ("POST", _) => {
            check_writable(shared, head)?;
            graph_write(shared, head, body, out, &target, false)
        }
        ("PUT", Target::Default | Target::Named(_)) => {
            check_writable(shared, head)?;
            graph_write(shared, head, body, out, &target, true)
        }
        ("DELETE", Target::Default | Target::Named(_)) => {
            check_writable(shared, head)?;
            if shared.store.drop_graph(target.graph()).map_err(store_failure)? {
                Ok(out.send(Response::empty(204))?)
            } else {
                fail(404, "ce graphe n'existe pas")
            }
        }
        _ => fail(405, "méthode non admise sur cette ressource"),
    }
}

fn graph_get(shared: &Shared, head: &Head, out: &mut Responder<'_>, target: &Target) -> Handled {
    if let Target::Named(name) = target {
        if !shared.store.contains_named_graph(name) {
            return fail(404, "ce graphe n'existe pas");
        }
    }
    let (format, graph) = match target {
        // Extension : le magasin entier, dans un format de jeu de données.
        Target::Store => (negotiate(head, &DATASET_OFFERS)?, None),
        Target::Default => (negotiate(head, &GRAPH_OFFERS[..2])?, Some(GraphName::DefaultGraph)),
        Target::Named(name) => (negotiate(head, &GRAPH_OFFERS[..2])?, Some(GraphName::NamedNode(name.clone()))),
    };
    let headers = vec![("Content-Type", content_type(format)), ("Vary", "Accept".to_owned())];
    if head.method == "HEAD" {
        return Ok(out.send(Response { status: 200, headers, body: Vec::new() })?);
    }
    let mut body = out.stream(200, headers);
    match shared.store.dump(&mut body, format, graph.as_ref()) {
        Ok(()) => Ok(body.finish()?),
        Err(error) => abandon(body, error),
    }
}

/// Format d'un document RDF reçu, d'après son type de contenu ou, à défaut, le nom du
/// fichier téléversé.
fn document_format(content_type: Option<&str>, filename: Option<&str>) -> Result<RdfFormat, Failure> {
    let by_name = || filename.and_then(|name| name.rsplit_once('.')).and_then(|(_, ext)| RdfFormat::from_extension(ext));
    let Some(content_type) = content_type else {
        // Sans indication, le protocole demande de tenter RDF/XML.
        return Ok(by_name().unwrap_or(RdfFormat::RdfXml));
    };
    let Some(media) = MediaType::parse(content_type) else {
        return fail(415, "en-tête Content-Type invalide");
    };
    if !media.is_utf8() {
        return fail(415, "seul le jeu de caractères UTF-8 est accepté");
    }
    // Types génériques : le nom du fichier est plus précis.
    let generic = matches!(media.essence.as_str(), "application/octet-stream" | "text/plain");
    match (generic.then(by_name).flatten(), RdfFormat::from_media_type(&media.essence)) {
        (Some(format), _) | (None, Some(format)) => Ok(format),
        (None, None) => fail(
            415,
            format!(
                "type de contenu {} non pris en charge : text/turtle, application/n-triples, application/rdf+xml, \
                 application/n-quads ou application/trig attendu",
                media.essence
            ),
        ),
    }
}

static GRAPH_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Nom neuf pour un graphe créé par `POST /store`.
fn new_graph_name(shared: &Shared, head: &Head) -> Result<NamedNode, Failure> {
    use std::hash::{BuildHasher, Hasher};
    let prefix = url(head, "/store/")?;
    loop {
        // L'aléa que la bibliothèque standard réserve à ses tables de hachage, mêlé à
        // l'heure et à un compteur.
        let word = || {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u64(GRAPH_COUNTER.fetch_add(1, Ordering::Relaxed));
            hasher.write_u128(std::time::UNIX_EPOCH.elapsed().map_or(0, |elapsed| elapsed.as_nanos()));
            hasher.finish()
        };
        let name = format!("{prefix}{:016x}{:016x}", word(), word());
        match NamedNode::new(name) {
            Ok(name) if !shared.store.contains_named_graph(&name) => return Ok(name),
            Ok(_) => {}
            Err(_) => return fail(400, "en-tête Host invalide"),
        }
    }
}

fn graph_write(
    shared: &Shared,
    head: &Head,
    body: &mut Body<'_>,
    out: &mut Responder<'_>,
    target: &Target,
    replace: bool,
) -> Handled {
    let store = &shared.store;
    let content_type = head.header("content-type");
    let endpoint = url(head, &normalize(&head.path))?;
    // IRI de base des documents : le graphe visé, sinon l'adresse du magasin.
    let base = target.graph().map_or(endpoint.as_str(), NamedNode::as_str).to_owned();
    let multipart = content_type.and_then(MediaType::parse).filter(|media| media.essence == "multipart/form-data");

    // Documents téléversés par formulaire : tous sont ajoutés au graphe visé.
    if let Some(media) = multipart {
        let Some(boundary) = media.parameter("boundary") else {
            return fail(400, "paramètre boundary manquant dans Content-Type");
        };
        let content = body.read_all().map_err(|error| http::body_failure(&error))?;
        let parts = http::parse_multipart(&content, boundary)?;
        let mut readers = Vec::with_capacity(parts.len());
        for part in &parts {
            let format = document_format(part.content_type.as_deref(), part.filename.as_deref())?;
            readers.push((Cursor::new(part.content), format));
        }
        let mut documents: Vec<GraphDocument<'_>> = readers
            .iter_mut()
            .map(|(reader, format)| GraphDocument { reader, format: *format, base_iri: Some(&base) })
            .collect();
        return finish_write(shared, head, out, target, replace, &mut documents);
    }

    let format = document_format(content_type, None)?;
    if !replace && body.is_empty() {
        // Rien à ajouter.
        return Ok(out.send(Response::empty(204))?);
    }
    let mut reader = BufReader::with_capacity(64 << 10, &mut *body);
    if let (Target::Store, true) = (target, format.supports_named_graphs()) {
        // Extension : un document de jeu de données est chargé dans le magasin, chaque
        // quad dans son graphe.
        let options = LoadOptions { base_iri: Some(base), graph: None };
        store.load_read(reader, format, &options).map_err(store_failure)?;
        return Ok(out.send(Response::empty(204))?);
    }
    let mut documents = [GraphDocument { reader: &mut reader, format, base_iri: Some(&base) }];
    finish_write(shared, head, out, target, replace, &mut documents)
}

fn finish_write(
    shared: &Shared,
    head: &Head,
    out: &mut Responder<'_>,
    target: &Target,
    replace: bool,
    documents: &mut [GraphDocument<'_>],
) -> Handled {
    let store = &shared.store;
    let created = match target {
        Target::Store => {
            // Création d'un graphe dont le serveur choisit le nom.
            let name = new_graph_name(shared, head)?;
            store.extend_graph(Some(&name), documents).map_err(store_failure)?;
            return Ok(out.send(Response::empty(201).with_header("Location", name.as_str()))?);
        }
        target if replace => store.replace_graph(target.graph(), documents),
        target => store.extend_graph(target.graph(), documents),
    }
    .map_err(store_failure)?;
    Ok(out.send(Response::empty(if created { 201 } else { 204 }))?)
}
