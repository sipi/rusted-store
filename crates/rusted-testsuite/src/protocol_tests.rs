//! Tests des protocoles HTTP (SPARQL Protocol, Graph Store Protocol, description de
//! service), exécutés contre un vrai serveur `rusted-server` démarré pour chaque test
//! sur un port local, avec un magasin vide.
//!
//! Les manifestes décrivent chaque test par une suite de requêtes HTTP (vocabulaire
//! « HTTP in RDF ») et, pour chacune, la réponse attendue : états admis, nature du
//! résultat, valeur d'un `ASK`, en-têtes, graphe du corps.

use crate::isomorphism::are_isomorphic;
use crate::manifest::{Graph, RDFS, TestCase, TestFiles, iri_of};
use crate::report::Outcome;
use rusted_io::RdfFormat;
use rusted_model::{GraphName, NamedNode, Quad, Term};
use rusted_server::{Server, ServerHandle, ServerOptions};
use rusted_sparql::QueryResults;
use rusted_store::{LoadOptions, Store};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const HT: &str = "http://www.w3.org/2011/http#";
const CNT: &str = "http://www.w3.org/2011/content#";
const HTS: &str = "http://www.w3.org/2011/http-statusCodes#";
const MF: &str = "http://www.w3.org/2001/sw/DataAccess/tests/test-manifest#";
const UT: &str = "http://www.w3.org/2009/sparql/tests/test-update#";
const SD: &str = "http://www.w3.org/ns/sparql-service-description#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// Hôte sous lequel les manifestes désignent le serveur.
const AUTHORITY: &str = "www.example";

fn literal(term: Option<&Term>) -> Option<String> {
    match term {
        Some(Term::Literal(literal)) => Some(literal.value().to_owned()),
        _ => None,
    }
}

fn start(store: Store) -> Result<ServerHandle, String> {
    let options = ServerOptions { threads: 2, ..Default::default() };
    Server::bind(store, "127.0.0.1:0", options)
        .and_then(Server::spawn)
        .map_err(|e| format!("démarrage du serveur impossible : {e}"))
}

/// Réponse HTTP lue en entier.
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

/// Envoie une requête et lit la réponse jusqu'à la fermeture de la connexion.
fn exchange(
    address: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Result<Reply, String> {
    let mut stream = TcpStream::connect(address).map_err(|e| format!("connexion impossible : {e}"))?;
    let timeout = Some(Duration::from_secs(30));
    stream.set_read_timeout(timeout).and_then(|()| stream.set_write_timeout(timeout)).map_err(|e| e.to_string())?;
    let mut request = format!("{method} {target} HTTP/1.1\r\nHost: {AUTHORITY}\r\nConnection: close\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    let mut bytes = request.into_bytes();
    bytes.extend_from_slice(body.unwrap_or_default());
    stream.write_all(&bytes).map_err(|e| format!("envoi impossible : {e}"))?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| format!("lecture impossible : {e}"))?;

    let head_end = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("réponse sans en-têtes complets")?;
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or("ligne d'état invalide")?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let mut data = &raw[head_end + 4..];
    let chunked = headers.iter().any(|(name, value)| name == "transfer-encoding" && value == "chunked");
    let body = if chunked {
        let mut body = Vec::new();
        loop {
            let line_end = data.windows(2).position(|w| w == b"\r\n").ok_or("corps en morceaux tronqué")?;
            let size = usize::from_str_radix(String::from_utf8_lossy(&data[..line_end]).trim(), 16)
                .map_err(|_| "taille de morceau invalide")?;
            data = &data[line_end + 2..];
            if size == 0 {
                break body;
            }
            if data.len() < size + 2 {
                return Err("corps en morceaux tronqué".to_owned());
            }
            body.extend_from_slice(&data[..size]);
            data = &data[size + 2..];
        }
    } else {
        data.to_vec()
    };
    Ok(Reply { status, headers, body })
}

/// Chemin du serveur testé correspondant à un chemin de manifeste : les manifestes
/// placent le point d'accès SPARQL sous `/sparql/` et le magasin de graphes sous `/gsp`.
fn map_path(path: &str) -> String {
    match path.strip_prefix("/gsp") {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '?']) => format!("/store{rest}"),
        _ => path.to_owned(),
    }
}

/// Vrai si l'état de la réponse figure parmi les états attendus.
fn status_matches(expected: &[Term], status: u16) -> Result<bool, String> {
    for term in expected {
        let iri = iri_of(Some(term))?;
        let name = iri.strip_prefix(HTS).ok_or_else(|| format!("état inconnu : {iri}"))?;
        let matches = match name {
            "StatusCode2xx" => (200..300).contains(&status),
            "StatusCode3xx" => (300..400).contains(&status),
            "StatusCode4xx" => (400..500).contains(&status),
            "OK" => status == 200,
            "Created" => status == 201,
            "Accepted" => status == 202,
            "NoContent" => status == 204,
            "NotFound" => status == 404,
            other => return Err(format!("état inconnu : {other}")),
        };
        if matches {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Type de média sans paramètre, en minuscules.
fn essence(content_type: &str) -> String {
    content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase()
}

const BOOLEAN_TYPES: [&str; 2] = ["application/sparql-results+json", "application/sparql-results+xml"];
const TABULAR_TYPES: [&str; 4] =
    ["application/sparql-results+json", "application/sparql-results+xml", "text/csv", "text/tab-separated-values"];

fn parse_rdf(content_type: &str, body: &[u8], base: &str) -> Result<Vec<Quad>, String> {
    let format = RdfFormat::from_media_type(content_type).ok_or_else(|| format!("{content_type} n'est pas un format RDF"))?;
    let text = std::str::from_utf8(body).map_err(|_| "corps qui n'est pas de l'UTF-8".to_owned())?;
    rusted_io::parse_to_vec(format, text, Some(base)).map_err(|e| format!("corps RDF invalide : {e}"))
}

fn boolean_of(reply: &Reply) -> Result<bool, String> {
    let text = std::str::from_utf8(&reply.body).map_err(|_| "corps qui n'est pas de l'UTF-8".to_owned())?;
    let results = match essence(reply.header("content-type").unwrap_or_default()).as_str() {
        "application/sparql-results+json" => rusted_sparql::read_json_results(text)?,
        "application/sparql-results+xml" => rusted_sparql::read_xml_results(text)?,
        other => return Err(format!("résultat booléen attendu, type {other} reçu")),
    };
    match results {
        QueryResults::Boolean(value) => Ok(value),
        _ => Err("résultat booléen attendu".to_owned()),
    }
}

/// Vérifie une réponse contre sa description ; renvoie la raison d'un écart.
fn check_response(graph: &Graph, response: &Term, reply: &Reply, variables: &mut Vec<(String, String)>) -> Result<(), String> {
    let expected = graph.objects_of(response, &format!("{MF}expectedStatus"));
    if !expected.is_empty() && !status_matches(&expected, reply.status)? {
        let names: Vec<String> =
            expected.iter().filter_map(|t| iri_of(Some(t)).ok()).map(|iri| iri.replace(HTS, "")).collect();
        return Err(format!(
            "état {} reçu, {} attendu ({})",
            reply.status,
            names.join(" ou "),
            String::from_utf8_lossy(&reply.body).trim()
        ));
    }
    let content_type = reply.header("content-type").unwrap_or_default().to_owned();
    if let Some(format) = literal(graph.object_of(response, &format!("{MF}expectedFormat")).as_deref()) {
        let kind = essence(&content_type);
        let ok = match format.as_str() {
            "boolean" => BOOLEAN_TYPES.contains(&kind.as_str()) && boolean_of(reply).is_ok(),
            "tabular" => TABULAR_TYPES.contains(&kind.as_str()),
            "RDF" => parse_rdf(&content_type, &reply.body, "http://www.example/").is_ok(),
            other => return Err(format!("nature de résultat inconnue : {other}")),
        };
        if !ok {
            return Err(format!("résultat de nature « {format} » attendu, type {content_type} reçu"));
        }
    }
    if let Some(expected) = literal(graph.object_of(response, &format!("{MF}expectedBoolean")).as_deref()) {
        let value = boolean_of(reply)?;
        if value.to_string() != expected {
            return Err(format!("résultat {value}, {expected} attendu"));
        }
    }
    if let Some(variable) = literal(graph.object_of(response, &format!("{MF}expectedLocation")).as_deref()) {
        let location = reply.header("location").ok_or("en-tête Location attendu")?;
        variables.push((variable, location.to_owned()));
    }
    // En-têtes attendus.
    let mut expected_type = None;
    if let Some(headers) = graph.object_of(response, &format!("{HT}headers")) {
        for header in graph.list(headers) {
            let name = literal(graph.object_of(&header, &format!("{HT}fieldName")).as_deref()).unwrap_or_default();
            let value = literal(graph.object_of(&header, &format!("{HT}fieldValue")).as_deref()).unwrap_or_default();
            let actual = reply.header(&name.to_ascii_lowercase()).ok_or_else(|| format!("en-tête {name} attendu"))?;
            let normalize = |value: &str| value.to_ascii_lowercase().replace(' ', "");
            if normalize(actual) != normalize(&value) {
                return Err(format!("en-tête {name} : « {actual} » reçu, « {value} » attendu"));
            }
            if name.eq_ignore_ascii_case("content-type") {
                expected_type = Some(value);
            }
        }
    }
    // Corps attendu : un graphe, comparé à isomorphisme près.
    if let Some(body) = graph.object_of(response, &format!("{HT}body")) {
        let chars = literal(graph.object_of(body, &format!("{CNT}chars")).as_deref()).ok_or("corps attendu sans contenu")?;
        let base = "http://www.example/";
        let expected = parse_rdf(expected_type.as_deref().unwrap_or("text/turtle"), chars.as_bytes(), base)?;
        let actual = parse_rdf(&content_type, &reply.body, base)?;
        if !are_isomorphic(&expected, &actual) {
            return Err(format!(
                "graphe reçu ({} triplets) différent du graphe attendu ({} triplets)",
                actual.len(),
                expected.len()
            ));
        }
    }
    Ok(())
}

/// `mf:ProtocolTest` et `mf:GraphStoreProtocolTest` : une suite de requêtes HTTP.
pub fn http_test(files: &TestFiles, test: &TestCase) -> Result<Outcome, String> {
    let graph = &test.graph;
    // En mode disque, le répertoire du magasin est supprimé à la fin du test, après
    // l'arrêt du serveur.
    let (store, _scratch) = files.stores().store()?;
    let health = store.clone();
    let subject = Term::NamedNode(NamedNode::new_unchecked(test.id.clone()));
    // Graphes nommés présents avant le test.
    for data in graph.objects_of(&subject, &format!("{UT}graphData")) {
        let file = iri_of(graph.object_of(&data, &format!("{UT}graph")).as_deref())?.to_owned();
        let name = literal(graph.object_of(&data, &format!("{RDFS}label")).as_deref()).ok_or("graphe sans nom")?;
        let format = RdfFormat::from_path(&files.path(&file)?).ok_or("format de données inconnu")?;
        let options = LoadOptions {
            base_iri: Some(file.clone()),
            graph: Some(GraphName::NamedNode(NamedNode::new(name).map_err(|e| e.to_string())?)),
        };
        store.load_str(&files.read(&file)?, format, &options).map_err(|e| e.to_string())?;
    }
    for data in graph.objects_of(&subject, &format!("{UT}data")) {
        let file = iri_of(Some(&data))?.to_owned();
        let format = RdfFormat::from_path(&files.path(&file)?).ok_or("format de données inconnu")?;
        let options = LoadOptions { base_iri: Some(file.clone()), graph: None };
        store.load_str(&files.read(&file)?, format, &options).map_err(|e| e.to_string())?;
    }
    let server = start(store)?;
    let action = test.action.as_ref().ok_or("test sans action")?;
    let requests = graph.object_of(action, &format!("{HT}requests")).ok_or("action sans requêtes")?;
    let mut variables: Vec<(String, String)> = Vec::new();
    for (index, request) in graph.list(requests).iter().enumerate() {
        let substitute = |text: String| variables.iter().fold(text, |text, (name, value)| text.replace(name, value));
        let method = literal(graph.object_of(request, &format!("{HT}methodName")).as_deref()).ok_or("requête sans méthode")?;
        let path = literal(graph.object_of(request, &format!("{HT}absolutePath")).as_deref()).ok_or("requête sans chemin")?;
        let target = map_path(&substitute(path));
        let mut headers = Vec::new();
        if let Some(list) = graph.object_of(request, &format!("{HT}headers")) {
            for header in graph.list(list) {
                let name = literal(graph.object_of(&header, &format!("{HT}fieldName")).as_deref()).unwrap_or_default();
                let value = literal(graph.object_of(&header, &format!("{HT}fieldValue")).as_deref()).unwrap_or_default();
                headers.push((name, value));
            }
        }
        let body = match graph.object_of(request, &format!("{HT}body")) {
            None => None,
            Some(body) => {
                let chars = substitute(literal(graph.object_of(body, &format!("{CNT}chars")).as_deref()).unwrap_or_default());
                let encoding = literal(graph.object_of(body, &format!("{CNT}characterEncoding")).as_deref());
                Some(match encoding.as_deref() {
                    Some("UTF-16") => {
                        // Gros-boutiste, précédé de sa marque d'ordre d'octets.
                        let mut bytes = vec![0xfe, 0xff];
                        bytes.extend(chars.encode_utf16().flat_map(u16::to_be_bytes));
                        bytes
                    }
                    _ => chars.into_bytes(),
                })
            }
        };
        let reply = exchange(server.address(), &method, &target, &headers, body.as_deref())?;
        let Some(response) = graph.object_of(request, &format!("{HT}resp")) else { continue };
        if let Err(reason) = check_response(graph, response, &reply, &mut variables) {
            return Ok(Outcome::Fail(format!("requête {} ({method} {target}) : {reason}", index + 1)));
        }
    }
    if let Err(e) = health.health() {
        return Ok(Outcome::Fail(format!("lecture défaillante : {e}")));
    }
    Ok(Outcome::Pass)
}

/// Termes du vocabulaire de description de service (SPARQL 1.2 Service Description).
const SD_TERMS: [&str; 41] = [
    "endpoint", "feature", "defaultEntailmentRegime", "entailmentRegime", "defaultSupportedEntailmentProfile",
    "supportedEntailmentProfile", "extensionFunction", "extensionAggregate", "languageExtension",
    "supportedLanguage", "supportedVersion", "propertyFeature", "defaultDataset", "availableGraphs",
    "resultFormat", "inputFormat", "defaultGraph", "namedGraph", "name", "graph", "Service", "Feature",
    "Language", "Function", "Aggregate", "EntailmentRegime", "EntailmentProfile", "GraphCollection", "Dataset",
    "Graph", "NamedGraph", "SPARQL10Query", "SPARQL11Query", "SPARQL11Update", "SPARQLQuery", "SPARQLUpdate",
    "DereferencesURIs", "UnionDefaultGraph", "RequiresDataset", "EmptyGraphs", "BasicFederatedQuery",
];

/// `mf:ServiceDescriptionTest`. Les manifestes ne décrivent ces tests que par leur
/// nom ; le harnais vérifie, selon le test :
///
/// * `returns-rdf` — un `GET` sans paramètre sur le point d'accès rend du RDF ;
/// * `has-endpoint-triple` — ce RDF contient `?service sd:endpoint <point d'accès>` ;
/// * `conforms-to-schema` — il n'emploie de l'espace de noms `sd:` que des termes du
///   vocabulaire, et les domaines et codomaines des propriétés employées sont respectés
///   (le service est un `sd:Service`, son jeu de données un `sd:Dataset`, son graphe
///   par défaut un `sd:Graph`, ses langages des instances de `sd:Language`).
pub fn service_description_test(test: &TestCase) -> Result<Outcome, String> {
    let server = start(Store::new())?;
    let accept = [("Accept".to_owned(), "text/turtle".to_owned())];
    let reply = exchange(server.address(), "GET", "/sparql/", &accept, None)?;
    if reply.status != 200 {
        return Ok(Outcome::Fail(format!("état {} reçu", reply.status)));
    }
    let endpoint = format!("http://{AUTHORITY}/sparql/");
    let quads = match parse_rdf(reply.header("content-type").unwrap_or_default(), &reply.body, &endpoint) {
        Ok(quads) => quads,
        Err(reason) => return Ok(Outcome::Fail(reason)),
    };
    let is = |term: &Term, iri: &str| matches!(term, Term::NamedNode(node) if node.as_str() == iri);
    let has_type = |subject: &Term, class: &str| {
        quads.iter().any(|q| Term::from(q.subject.clone()) == *subject && q.predicate.as_str() == RDF_TYPE && is(&q.object, &format!("{SD}{class}")))
    };
    let services: Vec<Term> = quads
        .iter()
        .filter(|q| q.predicate.as_str() == format!("{SD}endpoint") && is(&q.object, &endpoint))
        .map(|q| Term::from(q.subject.clone()))
        .collect();
    let name = test.id.rsplit('#').next().unwrap_or_default();
    let failure = match name {
        "returns-rdf" => quads.is_empty().then(|| "description vide".to_owned()),
        "has-endpoint-triple" => services.is_empty().then(|| format!("aucun triplet sd:endpoint <{endpoint}>")),
        "conforms-to-schema" => {
            let mut problems = Vec::new();
            for quad in &quads {
                let mut terms = vec![quad.predicate.as_str().to_owned()];
                if let Term::NamedNode(node) = &quad.object {
                    terms.push(node.as_str().to_owned());
                }
                for term in terms {
                    if let Some(local) = term.strip_prefix(SD) {
                        if !SD_TERMS.contains(&local) {
                            problems.push(format!("terme inconnu sd:{local}"));
                        }
                    }
                }
                let object = &quad.object;
                let subject = Term::from(quad.subject.clone());
                let (domain, range): (Option<&str>, Option<&str>) = match quad.predicate.as_str().strip_prefix(SD) {
                    Some("endpoint" | "feature" | "supportedVersion" | "resultFormat" | "inputFormat") => (Some("Service"), None),
                    Some("supportedLanguage") => (Some("Service"), Some("Language")),
                    Some("defaultDataset") => (Some("Service"), Some("Dataset")),
                    Some("defaultGraph") => (Some("Dataset"), Some("Graph")),
                    Some("namedGraph") => (Some("Dataset"), Some("NamedGraph")),
                    _ => (None, None),
                };
                if domain.is_some_and(|class| !has_type(&subject, class)) {
                    problems.push(format!("le sujet de {} n'est pas un sd:{}", quad.predicate, domain.unwrap_or_default()));
                }
                // Les langages sont des instances définies par le vocabulaire lui-même.
                let known_language = ["SPARQL10Query", "SPARQL11Query", "SPARQL11Update", "SPARQLQuery", "SPARQLUpdate"]
                    .iter()
                    .any(|language| is(object, &format!("{SD}{language}")));
                if range.is_some_and(|class| !(has_type(object, class) || (class == "Language" && known_language))) {
                    problems.push(format!("l'objet de {} n'est pas un sd:{}", quad.predicate, range.unwrap_or_default()));
                }
            }
            if services.is_empty() {
                problems.push("aucun service décrit".to_owned());
            }
            (!problems.is_empty()).then(|| problems.join(" ; "))
        }
        other => return Ok(Outcome::Skip(format!("test de description de service inconnu : {other}"))),
    };
    Ok(failure.map_or(Outcome::Pass, Outcome::Fail))
}
