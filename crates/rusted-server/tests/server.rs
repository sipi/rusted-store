//! Tests de bout en bout du serveur, par de vraies connexions TCP.

use rusted_server::{Server, ServerHandle, ServerOptions};
use rusted_store::remote::{HttpResponse, http_request};
use rusted_store::{QueryResults, RdfFormat, Store, StoreOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const PREFIX: &str = "PREFIX : <http://example.org/> ";

struct Fixture {
    store: Store,
    server: ServerHandle,
}

impl Fixture {
    fn with(store: Store, options: ServerOptions) -> Self {
        let server = Server::bind(store.clone(), "127.0.0.1:0", options).unwrap().spawn().unwrap();
        Self { store, server }
    }

    fn new() -> Self {
        Self::with(Store::new(), ServerOptions { threads: 4, ..Default::default() })
    }

    /// Serveur dont le magasin contient un petit jeu de données.
    fn populated() -> Self {
        let fixture = Self::new();
        fixture
            .store
            .update(&format!(
                "{PREFIX} INSERT DATA {{ :alice :knows :bob ; :name \"Alice\" . :bob :name \"Bob\"@en . \
                 GRAPH :g1 {{ :alice :age 30 }} GRAPH :g2 {{ :bob :age 25 }} }}"
            ))
            .unwrap();
        fixture
    }

    fn address(&self) -> SocketAddr {
        self.server.address()
    }

    fn url(&self, resource: &str) -> String {
        format!("http://{}{resource}", self.address())
    }

    fn request(&self, method: &str, resource: &str, headers: &[(&str, &str)], body: Option<&str>) -> HttpResponse {
        http_request(method, &self.url(resource), headers, body.map(str::as_bytes))
            .unwrap_or_else(|error| panic!("{method} {resource} : {error}"))
    }

    fn get(&self, resource: &str, accept: &str) -> HttpResponse {
        let headers: &[(&str, &str)] = if accept.is_empty() { &[] } else { &[("Accept", accept)] };
        self.request("GET", resource, headers, None)
    }

    fn query(&self, query: &str, accept: &str) -> HttpResponse {
        self.get(&format!("/sparql?query={}", encode(query)), accept)
    }

    fn post(&self, resource: &str, content_type: &str, body: &str) -> HttpResponse {
        self.request("POST", resource, &[("Content-Type", content_type)], Some(body))
    }

    /// Envoie des octets bruts et lit tout ce que le serveur répond jusqu'à la
    /// fermeture de la connexion.
    fn raw(&self, request: &str) -> String {
        let mut stream = TcpStream::connect(self.address()).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
        String::from_utf8_lossy(&response).into_owned()
    }
}

fn encode(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn text(response: &HttpResponse) -> String {
    String::from_utf8(response.body.clone()).unwrap()
}

fn content_type(response: &HttpResponse) -> &str {
    response.header("content-type").unwrap_or("")
}

/// Lit une réponse sur une connexion persistante : état, en-têtes, corps.
fn read_response(reader: &mut BufReader<TcpStream>) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let status: u16 = line.split(' ').nth(1).unwrap_or_else(|| panic!("ligne d'état : {line:?}")).parse().unwrap();
    let mut headers = Vec::new();
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap();
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    let header = |name: &str| headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
    let mut body = Vec::new();
    if header("transfer-encoding").is_some_and(|value| value == "chunked") {
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            let size = usize::from_str_radix(line.trim(), 16).unwrap();
            let mut chunk = vec![0; size + 2];
            reader.read_exact(&mut chunk).unwrap();
            if size == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..size]);
        }
    } else if let Some(length) = header("content-length") {
        body = vec![0; length.parse().unwrap()];
        reader.read_exact(&mut body).unwrap();
    }
    (status, headers, body)
}

fn status_of(raw: &str) -> u16 {
    raw.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or_else(|| panic!("réponse : {raw:?}"))
}

// ----- SPARQL Protocol : requêtes ------------------------------------------------------

#[test]
fn queries_by_get_and_post() {
    let server = Fixture::populated();
    let select = format!("{PREFIX} SELECT ?name WHERE {{ ?person :name ?name }} ORDER BY ?name");
    let expected = "{\"head\":{\"vars\":[\"name\"]},\"results\":{\"bindings\":[\n{\"name\":{\"type\":\"literal\",\"value\":\"Alice\"}},\n{\"name\":{\"type\":\"literal\",\"value\":\"Bob\",\"xml:lang\":\"en\"}}\n]}}";

    // GET.
    let response = server.query(&select, "");
    assert_eq!(response.status, 200);
    assert_eq!(content_type(&response), "application/sparql-results+json");
    assert_eq!(text(&response).trim(), expected);
    assert_eq!(response.header("vary"), Some("Accept"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert!(response.header("date").is_some_and(|date| date.ends_with(" GMT")));
    assert!(response.header("server").is_some_and(|server| server.starts_with("rusted-store/")));

    // POST formulaire, POST direct ; la barre oblique finale est tolérée.
    let form = server.post("/sparql", "application/x-www-form-urlencoded", &format!("query={}", encode(&select)));
    assert_eq!((form.status, text(&form).trim()), (200, expected));
    let direct = server.post("/sparql/", "application/sparql-query; charset=UTF-8", &select);
    assert_eq!((direct.status, text(&direct).trim()), (200, expected));
    let dedicated = server.post("/query", "application/sparql-query", &select);
    assert_eq!((dedicated.status, text(&dedicated).trim()), (200, expected));

    // ASK, CONSTRUCT, DESCRIBE.
    let ask = server.query(&format!("{PREFIX} ASK {{ :alice :knows :bob }}"), "");
    assert_eq!(text(&ask).trim(), r#"{"head":{},"boolean":true}"#);
    let construct = server.query(&format!("{PREFIX} CONSTRUCT {{ ?s :label ?n }} WHERE {{ ?s :name ?n }}"), "");
    assert_eq!((construct.status, content_type(&construct)), (200, "text/turtle; charset=utf-8"));
    let graph = Store::new();
    graph.load_str(&text(&construct), RdfFormat::Turtle, &Default::default()).unwrap();
    assert_eq!(graph.len(), 2);
    let describe = server.query(&format!("{PREFIX} DESCRIBE :alice"), "application/n-triples");
    assert_eq!((describe.status, content_type(&describe)), (200, "application/n-triples"));
    assert_eq!(text(&describe).lines().count(), 2);
}

#[test]
fn result_formats_are_negotiated() {
    let server = Fixture::populated();
    let select = format!("{PREFIX} SELECT ?p ?n WHERE {{ ?p :name ?n }} ORDER BY ?n");
    let xml = server.query(&select, "application/sparql-results+xml");
    assert_eq!(content_type(&xml), "application/sparql-results+xml");
    assert!(text(&xml).contains("<literal xml:lang=\"en\">Bob</literal>"), "{}", text(&xml));
    let csv = server.query(&select, "text/csv");
    assert_eq!(content_type(&csv), "text/csv; charset=utf-8");
    assert_eq!(text(&csv), "p,n\r\nhttp://example.org/alice,Alice\r\nhttp://example.org/bob,Bob\r\n");
    let tsv = server.query(&select, "text/tab-separated-values");
    assert_eq!(text(&tsv), "?p\t?n\n<http://example.org/alice>\t\"Alice\"\n<http://example.org/bob>\t\"Bob\"@en\n");
    // Qualités, plages génériques, synonymes.
    let preferred = server.query(&select, "text/csv;q=0.3, application/sparql-results+xml;q=0.9, */*;q=0.1");
    assert_eq!(content_type(&preferred), "application/sparql-results+xml");
    assert_eq!(content_type(&server.query(&select, "application/json")), "application/sparql-results+json");
    assert_eq!(content_type(&server.query(&select, "text/*")), "text/csv; charset=utf-8");
    assert_eq!(content_type(&server.query(&select, "*/*")), "application/sparql-results+json");
    // Un navigateur.
    let browser = server.query(&select, "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8");
    assert_eq!(content_type(&browser), "application/sparql-results+xml");
    // Rien d'acceptable.
    let refused = server.query(&select, "text/html");
    assert_eq!(refused.status, 406);
    assert!(text(&refused).contains("application/sparql-results+json"));
    // Un graphe ne s'écrit pas en RDF/XML (lecture seule), ni des solutions en Turtle.
    let construct = format!("{PREFIX} CONSTRUCT WHERE {{ ?s :name ?n }}");
    assert_eq!(server.query(&construct, "application/rdf+xml").status, 406);
    assert_eq!(content_type(&server.query(&construct, "application/rdf+xml, application/n-triples;q=0.5")), "application/n-triples");
    assert_eq!(server.query(&select, "text/turtle").status, 406);
}

#[test]
fn protocol_datasets() {
    let server = Fixture::populated();
    let g1 = encode("http://example.org/g1");
    let g2 = encode("http://example.org/g2");
    let ages = encode("SELECT ?s ?age WHERE { ?s <http://example.org/age> ?age } ORDER BY ?age");
    let count = |response: &HttpResponse| text(response).matches("\"age\":").count();
    // Sans jeu de données : le graphe par défaut du magasin n'a pas d'âges.
    assert_eq!(count(&server.get(&format!("/sparql?query={ages}"), "")), 0);
    assert_eq!(count(&server.get(&format!("/sparql?query={ages}&default-graph-uri={g1}"), "")), 1);
    assert_eq!(count(&server.get(&format!("/sparql?query={ages}&default-graph-uri={g1}&default-graph-uri={g2}"), "")), 2);
    // Le jeu de données du protocole remplace celui de la requête.
    let from = encode("SELECT ?s ?age FROM <http://example.org/g2> WHERE { ?s <http://example.org/age> ?age }");
    let response = server.get(&format!("/sparql?query={from}&default-graph-uri={g1}"), "");
    assert!(text(&response).contains("alice") && !text(&response).contains("/bob"));
    // Graphes nommés ; paramètres dans l'adresse d'un POST direct.
    let named = "SELECT ?g WHERE { GRAPH ?g { ?s ?p ?o } }";
    let response = server.post(&format!("/sparql?named-graph-uri={g2}"), "application/sparql-query", named);
    assert!(text(&response).contains("/g2") && !text(&response).contains("/g1"));
    // Un graphe inconnu est vide ; une IRI relative est refusée.
    let missing = encode("http://example.org/absent");
    assert_eq!(count(&server.get(&format!("/sparql?query={ages}&default-graph-uri={missing}"), "")), 0);
    assert_eq!(server.get(&format!("/sparql?query={ages}&default-graph-uri=relatif"), "").status, 400);
}

#[test]
fn invalid_query_requests() {
    let server = Fixture::populated();
    let ask = encode("ASK {}");
    // Syntaxe.
    let response = server.query("SELECT * WHERE { ?s ?p }", "");
    assert_eq!(response.status, 400);
    assert!(text(&response).contains("ligne 1"), "{}", text(&response));
    // Opérations multiples ou absentes.
    assert_eq!(server.get(&format!("/sparql?query={ask}&query={ask}"), "").status, 400);
    assert_eq!(server.get(&format!("/sparql?query={ask}&update=CLEAR+ALL"), "").status, 400);
    assert_eq!(server.get("/sparql?default-graph-uri=http%3A%2F%2Fe%2Fg", "").status, 400);
    assert_eq!(server.post("/sparql", "application/x-www-form-urlencoded", "x=1").status, 400);
    assert_eq!(server.post("/sparql?query=ASK%20%7B%7D", "application/sparql-query", "ASK {}").status, 400);
    // Types de contenu.
    assert_eq!(server.post("/sparql", "text/plain", "ASK {}").status, 415);
    assert_eq!(server.request("POST", "/sparql", &[], Some("ASK {}")).status, 415);
    assert_eq!(server.request("POST", "/sparql", &[], Some("query=ASK%20%7B%7D")).status, 415);
    assert_eq!(server.post("/sparql", "application/sparql-query; charset=UTF-16", "ASK {}").status, 415);
    let not_utf8 = http_request("POST", &server.url("/sparql"), &[("Content-Type", "application/sparql-query")], Some(&[b'A', 0xff, b'K'])).unwrap();
    assert_eq!(not_utf8.status, 400);
    // Codage des paramètres.
    assert_eq!(server.get("/sparql?query=ASK%20%7B%7", "").status, 400);
    assert_eq!(server.get("/sparql?query=%FF", "").status, 400);
    // Méthodes.
    let put = server.request("PUT", &format!("/sparql?query={ask}"), &[], None);
    assert_eq!(put.status, 405);
    assert_eq!(put.header("allow"), Some("GET, HEAD, POST, OPTIONS"));
    assert_eq!(server.request("DELETE", "/query", &[], None).status, 405);
    // Mise à jour envoyée au point d'accès des requêtes, et inversement.
    assert_eq!(server.post("/query", "application/sparql-update", "CLEAR ALL").status, 400);
    assert_eq!(server.post("/update", "application/sparql-query", "ASK {}").status, 400);
    assert_eq!(server.get("/update", "").status, 405);
    // Ressource inconnue.
    assert_eq!(server.get("/inconnu", "").status, 404);
    assert_eq!(server.store.len(), 5, "rien n'a été modifié");
}

// ----- SPARQL Protocol : mises à jour ----------------------------------------------------

#[test]
fn updates() {
    let server = Fixture::populated();
    let insert = format!("{PREFIX} INSERT DATA {{ :carol :name \"Carol\" }}");
    let response = server.post("/sparql", "application/sparql-update", &insert);
    assert_eq!((response.status, response.body.len()), (204, 0));
    assert_eq!(server.store.len(), 6);
    let form = format!("update={}", encode(&format!("{PREFIX} DELETE DATA {{ :carol :name \"Carol\" }}")));
    assert_eq!(server.post("/update", "application/x-www-form-urlencoded", &form).status, 204);
    assert_eq!(server.store.len(), 5);

    // Jeu de données du protocole : USING pour chaque opération.
    let copy = format!("{PREFIX} INSERT {{ ?s :seen ?age }} WHERE {{ ?s :age ?age }}");
    assert_eq!(server.post("/update", "application/sparql-update", &copy).status, 204);
    assert_eq!(server.store.len(), 5, "sans jeu de données, le motif lit le graphe par défaut");
    let using = format!("/update?using-graph-uri={}", encode("http://example.org/g1"));
    assert_eq!(server.post(&using, "application/sparql-update", &copy).status, 204);
    assert_eq!(server.store.len(), 6);
    // Incompatible avec WITH ou USING dans la mise à jour.
    let with = format!("{PREFIX} WITH :g1 DELETE {{ ?s :age ?a }} WHERE {{ ?s :age ?a }}");
    assert_eq!(server.post(&using, "application/sparql-update", &with).status, 400);
    assert_eq!(server.store.len(), 6);

    // L'IRI de base est l'adresse du point d'accès.
    let relative = "INSERT DATA { <s> <p> <o> }";
    assert_eq!(server.post("/update", "application/sparql-update", relative).status, 204);
    let subject = format!("http://{}/s", server.address());
    assert!(matches!(server.store.query(&format!("ASK {{ <{subject}> ?p ?o }}")), Ok(QueryResults::Boolean(true))));

    // Erreurs : syntaxe, méthode, opérations multiples ; une mise à jour qui échoue
    // n'applique aucune de ses opérations.
    let before = server.store.len();
    assert_eq!(server.post("/update", "application/sparql-update", "CLEAR XYZ").status, 400);
    assert_eq!(server.get("/sparql?update=CLEAR+ALL", "").status, 405);
    assert_eq!(server.post("/update", "application/x-www-form-urlencoded", "update=CLEAR+NAMED&update=CLEAR+DEFAULT").status, 400);
    let failing = format!("{PREFIX} INSERT DATA {{ :x :p 1 }} ; CREATE GRAPH :g1");
    let response = server.post("/update", "application/sparql-update", &failing);
    assert_eq!(response.status, 500);
    assert!(!text(&response).is_empty());
    assert_eq!(server.store.len(), before);
    // LOAD n'est pas autorisé par défaut.
    assert_eq!(server.post("/update", "application/sparql-update", "LOAD <file:///etc/passwd>").status, 500);
    assert_eq!(server.post("/update", "application/sparql-update", "LOAD SILENT <file:///etc/passwd>").status, 204);
    assert_eq!(server.store.len(), before);
}

#[test]
fn read_only_server() {
    let store = Store::new();
    store.update(&format!("{PREFIX} INSERT DATA {{ :a :p 1 }}")).unwrap();
    let server = Fixture::with(store, ServerOptions { read_only: true, threads: 2, ..Default::default() });
    assert_eq!(server.query("ASK { ?s ?p ?o }", "").status, 200);
    assert_eq!(server.post("/sparql", "application/sparql-update", "CLEAR ALL").status, 403);
    assert_eq!(server.post("/update", "application/x-www-form-urlencoded", "update=CLEAR+ALL").status, 403);
    assert_eq!(server.request("PUT", "/store?default", &[("Content-Type", "text/turtle")], Some("")).status, 403);
    assert_eq!(server.post("/store?default", "text/turtle", "<http://e/s> <http://e/p> 2 .").status, 403);
    assert_eq!(server.request("DELETE", "/store?default", &[], None).status, 403);
    assert_eq!(server.get("/store?default", "").status, 200);
    assert_eq!(server.store.len(), 1);
    // La description de service n'annonce pas les mises à jour.
    let description = text(&server.get("/sparql", "application/n-triples"));
    assert!(description.contains("sparql-service-description#SPARQLQuery>"));
    assert!(!description.contains("Update"));
    let options = server.request("OPTIONS", "/store", &[], None);
    assert_eq!(options.header("allow"), Some("GET, HEAD, OPTIONS"));
}

// ----- Graph Store Protocol ------------------------------------------------------------

fn graph_of(response: &HttpResponse) -> Store {
    let format = RdfFormat::from_media_type(content_type(response)).expect("type de contenu RDF");
    let store = Store::new();
    store.load_str(&text(response), format, &Default::default()).unwrap();
    store
}

#[test]
fn graph_store_protocol() {
    let server = Fixture::new();
    let graph = format!("/store?graph={}", encode("http://example.org/people"));
    let john = "@prefix foaf: <http://xmlns.com/foaf/0.1/> . <http://example.org/john> a foaf:Person ; foaf:name \"John\" .";
    let jane = "<http://example.org/jane> <http://xmlns.com/foaf/0.1/name> \"Jane\" .";
    let turtle = [("Content-Type", "text/turtle; charset=utf-8")];

    // PUT crée, puis remplace.
    assert_eq!(server.get(&graph, "").status, 404);
    assert_eq!(server.request("PUT", &graph, &turtle, Some(john)).status, 201);
    let response = server.get(&graph, "text/turtle");
    assert_eq!((response.status, content_type(&response)), (200, "text/turtle; charset=utf-8"));
    assert_eq!(graph_of(&response).len(), 2);
    assert_eq!(server.request("PUT", &graph, &turtle, Some(jane)).status, 204);
    assert_eq!(graph_of(&server.get(&graph, "application/n-triples")).len(), 1);
    // POST fusionne.
    assert_eq!(server.post(&graph, "text/turtle", john).status, 204);
    assert_eq!(graph_of(&server.get(&graph, "")).len(), 3);
    assert_eq!(server.post(&graph, "text/turtle", "").status, 204);
    // POST crée un graphe absent.
    let other = format!("/store?graph={}", encode("http://example.org/other"));
    assert_eq!(server.post(&other, "application/n-triples", jane).status, 201);
    assert_eq!(server.store.named_graphs().len(), 2);
    // Le graphe par défaut existe toujours.
    assert_eq!(server.get("/store?default", "").status, 200);
    assert_eq!(server.request("PUT", "/store?default", &turtle, Some(john)).status, 204);
    assert_eq!(graph_of(&server.get("/store?default", "")).len(), 2);
    assert_eq!(server.store.len(), 2 + 3 + 1);

    // HEAD : comme GET, sans corps.
    let head = server.raw(&format!("HEAD {graph} HTTP/1.1\r\nHost: test\r\nAccept: text/turtle; charset=utf-8\r\nConnection: close\r\n\r\n"));
    assert_eq!(status_of(&head), 200);
    assert!(head.contains("Content-Type: text/turtle; charset=utf-8\r\n") && head.ends_with("\r\n\r\n"), "{head}");
    let absent = format!("/store?graph={}", encode("http://example.org/absent"));
    assert_eq!(status_of(&server.raw(&format!("HEAD {absent} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n"))), 404);

    // PUT d'un document vide : graphe vide, mais existant.
    assert_eq!(server.request("PUT", &absent, &turtle, Some("")).status, 201);
    let empty = server.get(&absent, "application/n-triples");
    assert_eq!((empty.status, empty.body.len()), (200, 0));

    // DELETE.
    assert_eq!(server.request("DELETE", &absent, &[], None).status, 204);
    assert_eq!(server.request("DELETE", &absent, &[], None).status, 404);
    assert_eq!(server.get(&absent, "").status, 404);
    assert_eq!(server.request("DELETE", "/store?default", &[], None).status, 204);
    assert_eq!(graph_of(&server.get("/store?default", "")).len(), 0);

    // RDF/XML en entrée ; sans Content-Type, le protocole demande d'essayer RDF/XML.
    let rdf_xml = "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:e=\"http://e/\"><rdf:Description rdf:about=\"http://e/s\"><e:p>v</e:p></rdf:Description></rdf:RDF>";
    assert_eq!(server.request("PUT", &other, &[("Content-Type", "application/rdf+xml")], Some(rdf_xml)).status, 204);
    assert_eq!(server.request("PUT", &other, &[], Some(rdf_xml)).status, 204);
    assert_eq!(graph_of(&server.get(&other, "")).len(), 1);
    // … mais jamais en sortie.
    assert_eq!(server.get(&other, "application/rdf+xml").status, 406);
    // Les IRI relatives du document se résolvent par rapport au nom du graphe.
    assert_eq!(server.request("PUT", &other, &turtle, Some("<> <p> <o> .")).status, 204);
    assert!(text(&server.get(&other, "application/n-triples")).starts_with("<http://example.org/other> <http://example.org/p> <http://example.org/o>"));
}

#[test]
fn graph_store_errors() {
    let server = Fixture::new();
    let graph = format!("/store?graph={}", encode("http://example.org/g"));
    let turtle = [("Content-Type", "text/turtle")];
    // Document invalide : rien n'est modifié.
    let response = server.request("PUT", &graph, &turtle, Some("<http://e/s> <http://e/p> ."));
    assert_eq!(response.status, 400);
    assert!(text(&response).contains("ligne 1"), "{}", text(&response));
    assert_eq!(server.get(&graph, "").status, 404);
    assert_eq!(server.request("PUT", &graph, &turtle, Some("<http://e/s> <http://e/p> 1 .")).status, 201);
    assert_eq!(server.post(&graph, "text/turtle", "<http://e/s> <http://e/p> 2 . oups").status, 400);
    assert_eq!(server.store.len(), 1);
    // Types de contenu.
    assert_eq!(server.post(&graph, "application/json", "{}").status, 415);
    assert_eq!(server.post(&graph, "text/turtle; charset=iso-8859-1", "").status, 415);
    let dataset = server.post(&graph, "application/n-quads", "<http://e/s> <http://e/p> <http://e/o> <http://e/h> .");
    assert_eq!(dataset.status, 415, "un jeu de données ne s'écrit pas dans un graphe désigné");
    assert_eq!(server.store.len(), 1);
    // Désignation du graphe.
    assert_eq!(server.get("/store?graph=relatif", "").status, 400);
    assert_eq!(server.get(&format!("{graph}&default"), "").status, 400);
    assert_eq!(server.get(&format!("{graph}&graph=http%3A%2F%2Fe%2Fh"), "").status, 400);
    // Méthodes.
    let patch = server.request("PATCH", &graph, &turtle, Some(""));
    assert_eq!(patch.status, 405);
    assert_eq!(patch.header("allow"), Some("GET, HEAD, PUT, POST, DELETE, OPTIONS"));
    assert_eq!(server.request("PUT", "/store", &turtle, Some("")).status, 405);
    assert_eq!(server.request("DELETE", "/store", &[], None).status, 405);
    // Formats de sortie.
    assert_eq!(server.get(&graph, "application/trig").status, 406);
    assert_eq!(server.get(&graph, "image/png").status, 406);
}

#[test]
fn graph_store_multipart_and_graph_creation() {
    let server = Fixture::new();
    let graph = format!("/store?graph={}", encode("http://example.org/g"));
    let multipart = "--XYZ\r\nContent-Disposition: form-data; name=\"a\"; filename=\"last.ttl\"\r\nContent-Type: text/turtle; charset=utf-8\r\n\r\n\
                     <http://e/p1> <http://e/family> \"Doe\" .\r\n\r\n--XYZ\r\nContent-Disposition: form-data; name=\"b\"; filename=\"first.nt\"\r\n\r\n\
                     <http://e/p1> <http://e/given> \"Jane\" .\r\n--XYZ--\r\n";
    let response = server.post(&graph, "multipart/form-data; boundary=XYZ", multipart);
    assert_eq!(response.status, 201);
    assert_eq!(graph_of(&server.get(&graph, "")).len(), 2);
    // Un document invalide parmi plusieurs : aucun n'est chargé.
    let broken = multipart.replace("\"Jane\" .", "\"Jane\"");
    assert_eq!(server.post(&graph, "multipart/form-data; boundary=XYZ", &broken.replace("Doe", "Smith")).status, 400);
    assert_eq!(server.store.len(), 2);
    assert_eq!(server.post(&graph, "multipart/form-data", multipart).status, 400);
    assert_eq!(server.post(&graph, "multipart/form-data; boundary=ABC", multipart).status, 400);

    // POST sur le magasin : le serveur crée un graphe et en donne le nom.
    let created = server.post("/store", "text/turtle", "[] <http://e/p> \"x\" .");
    assert_eq!(created.status, 201);
    let location = created.header("location").unwrap().to_owned();
    assert!(location.starts_with(&server.url("/store/")), "{location}");
    assert_eq!(graph_of(&server.get(&format!("/store?graph={}", encode(&location)), "")).len(), 1);
    let again = server.post("/store", "text/turtle", "[] <http://e/p> \"y\" .");
    assert_ne!(again.header("location").unwrap(), location);
    // Le nom donné est aussi l'adresse du graphe (identification directe).
    let direct = &location[server.url("").len()..];
    assert_eq!(graph_of(&server.get(direct, "")).len(), 1);
    assert_eq!(server.request("PUT", direct, &[("Content-Type", "text/turtle")], Some("")).status, 204);
    assert_eq!(server.request("DELETE", direct, &[], None).status, 204);
    assert_eq!(server.get(direct, "").status, 404);
    assert_eq!(server.request("PUT", "/store/people/1.ttl", &[("Content-Type", "text/turtle")], Some("<> a <#Thing> .")).status, 201);
    let name = server.url("/store/people/1.ttl");
    assert!(matches!(
        server.store.query(&format!("ASK {{ GRAPH <{name}> {{ <{name}> a <{name}#Thing> }} }}")),
        Ok(QueryResults::Boolean(true))
    ));
    assert_eq!(server.get("/store/people/1.ttl?default", "").status, 400);

    // Extension : le jeu de données entier.
    let dump = server.get("/store", "");
    assert_eq!((dump.status, content_type(&dump)), (200, "application/n-quads"));
    let copy = Fixture::new();
    assert_eq!(copy.post("/store", "application/n-quads", &text(&dump)).status, 204);
    assert_eq!(copy.store.len(), server.store.len());
    assert_eq!(copy.store.named_graphs().len(), server.store.named_graphs().len());
    assert_eq!(content_type(&server.get("/store", "application/trig")), "application/trig");
    assert_eq!(server.get("/store", "text/turtle").status, 406);
}

// ----- description de service, page d'accueil --------------------------------------------

#[test]
fn service_description_and_home() {
    let server = Fixture::populated();
    let description = server.get("/sparql", "");
    assert_eq!((description.status, content_type(&description)), (200, "text/turtle; charset=utf-8"));
    let graph = graph_of(&description);
    let sd = "http://www.w3.org/ns/sparql-service-description#";
    let endpoint = server.url("/sparql");
    let ask = |pattern: &str| matches!(graph.query(&format!("PREFIX sd: <{sd}> ASK {{ {pattern} }}")), Ok(QueryResults::Boolean(true)));
    assert!(ask(&format!("?service a sd:Service ; sd:endpoint <{endpoint}>")));
    assert!(ask("?service sd:supportedLanguage sd:SPARQLQuery, sd:SPARQLUpdate"));
    assert!(ask("?service sd:supportedVersion <http://www.w3.org/ns/sparql#version-1.2>"));
    assert!(ask("?service sd:resultFormat <http://www.w3.org/ns/formats/SPARQL_Results_JSON>"));
    assert!(ask("?service sd:defaultDataset [ sd:defaultGraph [ <http://rdfs.org/ns/void#triples> 3 ] ]"));
    assert!(!ask("?service sd:feature sd:BasicFederatedQuery"), "le réseau n'est pas autorisé");
    // Autres représentations et autres adresses.
    assert_eq!(content_type(&server.get("/sparql", "application/n-triples")), "application/n-triples");
    assert!(text(&server.get("/query/", "application/n-triples")).contains(&format!("<{}>", server.url("/query/"))));
    assert_eq!(server.get("/sparql", "text/html").status, 406);
    // Page d'accueil pour les navigateurs, description pour les autres.
    let home = server.get("/", "text/html,application/xhtml+xml,*/*;q=0.8");
    assert_eq!((home.status, content_type(&home)), (200, "text/html; charset=utf-8"));
    assert!(text(&home).contains("<form action=\"sparql\""));
    assert!(text(&server.get("/", "text/turtle")).contains(&format!("sd:endpoint <{endpoint}>")) || text(&server.get("/", "text/turtle")).contains(&endpoint));
    assert_eq!(server.post("/", "text/plain", "x").status, 405);
}

// ----- HTTP ----------------------------------------------------------------------------

#[test]
fn persistent_connections_and_pipelining() {
    let server = Fixture::populated();
    let ask = encode("ASK { ?s ?p ?o }");
    let stream = TcpStream::connect(server.address()).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    // Trois requêtes à la suite sur la même connexion, dont une avec corps.
    for _ in 0..2 {
        write!(writer, "GET /sparql?query={ask} HTTP/1.1\r\nHost: test\r\n\r\n").unwrap();
        let (status, headers, body) = read_response(&mut reader);
        assert_eq!((status, String::from_utf8(body).unwrap().trim()), (200, r#"{"head":{},"boolean":true}"#));
        assert!(!headers.iter().any(|(name, _)| name == "connection"));
    }
    let update = "INSERT DATA { <http://e/s> <http://e/p> 1 }";
    write!(writer, "POST /update HTTP/1.1\r\nHost: test\r\nContent-Type: application/sparql-update\r\nContent-Length: {}\r\n\r\n{update}", update.len()).unwrap();
    assert_eq!(read_response(&mut reader).0, 204);
    // Deux requêtes envoyées d'un coup, la seconde demandant la fermeture.
    write!(writer, "GET /sparql?query={ask} HTTP/1.1\r\nHost: test\r\n\r\nGET /inconnu HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n").unwrap();
    assert_eq!(read_response(&mut reader).0, 200);
    let (status, headers, _) = read_response(&mut reader);
    assert_eq!(status, 404);
    assert!(headers.contains(&("connection".to_owned(), "close".to_owned())));
    let mut rest = Vec::new();
    assert_eq!(reader.read_to_end(&mut rest).unwrap(), 0, "le serveur a fermé la connexion");
    assert_eq!(server.store.len(), 6);

    // Une erreur dont le corps a été lu n'empêche pas de réutiliser la connexion.
    let stream = TcpStream::connect(server.address()).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    write!(writer, "POST /sparql HTTP/1.1\r\nHost: test\r\nContent-Type: text/plain\r\nContent-Length: 6\r\n\r\nASK {{}}").unwrap();
    assert_eq!(read_response(&mut reader).0, 415);
    write!(writer, "GET /sparql?query={ask} HTTP/1.1\r\nHost: test\r\n\r\n").unwrap();
    assert_eq!(read_response(&mut reader).0, 200);
}

#[test]
fn request_bodies() {
    let server = Fixture::new();
    // Corps découpé en morceaux.
    let chunked = "POST /update HTTP/1.1\r\nHost: test\r\nContent-Type: application/sparql-update\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n\
                   18\r\nINSERT DATA { <http://e/\r\n16\r\ns> <http://e/p> 42 } ;\r\n0\r\n\r\n";
    assert_eq!(status_of(&server.raw(chunked)), 204);
    assert_eq!(server.store.len(), 1);
    // « Expect: 100-continue » : le serveur invite le client à envoyer le corps.
    let stream = TcpStream::connect(server.address()).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let document = "<http://e/s> <http://e/p> \"43\" .\n";
    write!(writer, "POST /store?default HTTP/1.1\r\nHost: test\r\nContent-Type: application/n-triples\r\nContent-Length: {}\r\nExpect: 100-continue\r\n\r\n", document.len()).unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "HTTP/1.1 100 Continue\r\n");
    reader.read_line(&mut line).unwrap();
    writer.write_all(document.as_bytes()).unwrap();
    assert_eq!(read_response(&mut reader).0, 204);
    assert_eq!(server.store.len(), 2);
    // Requête refusée avant la lecture du corps : pas d'invitation, connexion fermée.
    let refused = server.raw("POST /inconnu HTTP/1.1\r\nHost: test\r\nContent-Length: 5\r\nExpect: 100-continue\r\n\r\n");
    assert!(refused.starts_with("HTTP/1.1 404 "), "{refused}");
    assert!(refused.contains("Connection: close"));
    assert_eq!(status_of(&server.raw("POST /update HTTP/1.1\r\nHost: test\r\nExpect: autre-chose\r\nContent-Length: 0\r\n\r\n")), 417);
    // Chargement en flux d'un corps volumineux, par morceaux.
    let mut stream = TcpStream::connect(server.address()).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    stream.write_all(b"PUT /store?graph=http%3A%2F%2Fe%2Fbig HTTP/1.1\r\nHost: test\r\nContent-Type: application/n-triples\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").unwrap();
    let mut sent = 0;
    for block in 0..200 {
        let lines: String = (0..500).map(|i| format!("<http://e/s{}> <http://e/p> \"{}\" .\n", block * 500 + i, i)).collect();
        sent += 500;
        write!(stream, "{:x}\r\n{lines}\r\n", lines.len()).unwrap();
    }
    stream.write_all(b"0\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert_eq!(status_of(&response), 201);
    assert_eq!(server.store.len(), 2 + sent);
}

#[test]
fn malformed_and_oversized_requests() {
    let options = ServerOptions { threads: 2, max_body_bytes: 1000, max_header_bytes: 2000, ..Default::default() };
    let server = Fixture::with(Store::new(), options);
    for (request, status) in [
        ("GARBAGE\r\n\r\n", 400),
        ("GET /sparql\r\n\r\n", 400),
        ("GET /sparql HTTP/3\r\nHost: a\r\n\r\n", 505),
        ("GET /sparql HTTP/1.1\r\n\r\n", 400),
        ("GET /sparql HTTP/1.1\r\nHost: a\r\nBad Header: x\r\n\r\n", 400),
        ("POST /update HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\nhello!", 400),
        ("POST /update HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n", 400),
        ("POST /update HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: gzip\r\n\r\n", 501),
        ("POST /update HTTP/1.1\r\nHost: a\r\nContent-Type: application/sparql-update\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n", 400),
        ("POST /update HTTP/1.1\r\nHost: a\r\nContent-Type: application/sparql-update\r\nContent-Length: 2000\r\n\r\n", 413),
    ] {
        let response = server.raw(request);
        assert_eq!(status_of(&response), status, "{request:?} → {response:?}");
        assert!(response.contains("Connection: close\r\n"), "{request:?}");
    }
    // Un nom d'hôte invalide ne peut pas servir à former des IRI.
    assert_eq!(status_of(&server.raw("GET /sparql HTTP/1.1\r\nHost: a b\r\nConnection: close\r\n\r\n")), 400);
    assert_eq!(status_of(&server.raw("GET /sparql HTTP/1.1\r\nHost: a/<b>\r\nConnection: close\r\n\r\n")), 400);
    // En-têtes trop volumineux.
    let long = format!("GET /sparql?query={} HTTP/1.1\r\nHost: a\r\n\r\n", "a".repeat(3000));
    assert_eq!(status_of(&server.raw(&long)), 431);
    let many = format!("GET /sparql HTTP/1.1\r\nHost: a\r\n{}\r\n", "X-Header: valeur\r\n".repeat(200));
    assert_eq!(status_of(&server.raw(&many)), 431);
    // Corps en morceaux dépassant la limite.
    let chunk = "x".repeat(600);
    let big = format!(
        "POST /update HTTP/1.1\r\nHost: a\r\nContent-Type: application/sparql-update\r\nTransfer-Encoding: chunked\r\n\r\n258\r\n{chunk}\r\n258\r\n{chunk}\r\n0\r\n\r\n"
    );
    assert_eq!(status_of(&server.raw(&big)), 413);
    // Corps annoncé mais jamais envoyé : le serveur n'attend pas indéfiniment.
    let options = ServerOptions { threads: 2, read_timeout: Duration::from_millis(300), ..Default::default() };
    let slow = Fixture::with(Store::new(), options);
    let started = Instant::now();
    let response = slow.raw("POST /update HTTP/1.1\r\nHost: a\r\nContent-Type: application/sparql-update\r\nContent-Length: 50\r\n\r\nINSERT");
    assert_eq!(status_of(&response), 408, "{response}");
    assert!(started.elapsed() < Duration::from_secs(5));
    // Requête jamais terminée.
    let started = Instant::now();
    let response = slow.raw("GET /sparql HTTP/1.1\r\nHost: a\r\n");
    assert_eq!(status_of(&response), 408, "{response}");
    assert!(started.elapsed() < Duration::from_secs(5));
    // Le serveur répond toujours.
    assert_eq!(server.query("ASK {}", "").status, 200);
    assert_eq!(slow.query("ASK {}", "").status, 200);
}

#[test]
fn http_1_0_head_and_options() {
    let server = Fixture::populated();
    let ask = encode("ASK { ?s ?p ?o }");
    // HTTP/1.0 : pas d'en-tête Host exigé, connexion fermée après la réponse.
    let response = server.raw(&format!("GET /sparql?query={ask} HTTP/1.0\r\n\r\n"));
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n") && response.contains("Connection: close\r\n"), "{response}");
    assert!(response.ends_with("{\"head\":{},\"boolean\":true}\n"));
    // HEAD sur une requête : en-têtes de la réponse, sans évaluation ni corps.
    let head = server.raw(&format!("HEAD /sparql?query={ask} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n"));
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n") && head.ends_with("\r\n\r\n"), "{head}");
    assert!(head.contains("Content-Type: application/sparql-results+json\r\n"));
    let head = server.raw("HEAD /sparql?query=ASK HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    assert!(head.starts_with("HTTP/1.1 400 ") && head.ends_with("\r\n\r\n"), "{head}");
    // OPTIONS.
    let options = server.request("OPTIONS", "/sparql", &[], None);
    assert_eq!((options.status, options.header("allow")), (204, Some("GET, HEAD, POST, OPTIONS")));
    assert_eq!(server.request("OPTIONS", "/store", &[], None).header("allow"), Some("GET, HEAD, POST, OPTIONS"));
    assert_eq!(server.request("OPTIONS", "/store?default", &[], None).header("allow"), Some("GET, HEAD, PUT, POST, DELETE, OPTIONS"));
    assert_eq!(server.request("OPTIONS", "/update", &[], None).header("allow"), Some("POST, OPTIONS"));
    assert_eq!(server.request("OPTIONS", "/store/g", &[], None).header("allow"), Some("GET, HEAD, PUT, POST, DELETE, OPTIONS"));
    assert_eq!(server.request("OPTIONS", "/inconnu", &[], None).status, 404);
    assert_eq!(status_of(&server.raw("OPTIONS * HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")), 204);
}

#[test]
fn large_results_are_streamed() {
    let server = Fixture::new();
    let lines: String = (0..60_000).map(|i| format!("<http://e/s{i}> <http://e/p> \"{i}\" .\n")).collect();
    assert_eq!(server.post("/store?default", "application/n-triples", &lines).status, 204);
    // Solutions.
    let response = server.query("SELECT ?s ?o WHERE { ?s ?p ?o }", "text/tab-separated-values");
    assert_eq!(response.status, 200);
    assert_eq!(response.header("transfer-encoding"), Some("chunked"));
    assert_eq!(text(&response).lines().count(), 60_001);
    let json = server.query("SELECT ?s ?o WHERE { ?s ?p ?o }", "");
    assert_eq!(text(&json).matches("\"type\":\"uri\"").count(), 60_000);
    assert!(text(&json).trim_end().ends_with("]}}"));
    // Graphes.
    let graph = server.query("CONSTRUCT WHERE { ?s ?p ?o }", "application/n-triples");
    assert_eq!(text(&graph).lines().count(), 60_000);
    let dump = server.get("/store?default", "text/turtle");
    assert_eq!(dump.header("transfer-encoding"), Some("chunked"));
    assert_eq!(graph_of(&dump).len(), 60_000);
    // Un petit résultat a une longueur connue.
    let small = server.query("SELECT ?s WHERE { ?s ?p \"7\" }", "");
    assert!(small.header("content-length").is_some() && small.header("transfer-encoding").is_none());
}

#[test]
fn evaluation_deadline() {
    let options = ServerOptions { threads: 2, query_timeout: Some(Duration::from_millis(200)), ..Default::default() };
    let server = Fixture::with(Store::new(), options);
    let block: String = (0..2000).map(|i| format!("{i} ")).collect();
    let product = format!("SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?a {{ {block} }} VALUES ?b {{ {block} }} VALUES ?c {{ {block} }} }}");
    let started = Instant::now();
    let response = server.post("/sparql", "application/sparql-query", &product);
    assert_eq!(response.status, 503, "{}", text(&response));
    assert!(started.elapsed() < Duration::from_secs(10));
    let update = format!("INSERT {{ ?a <http://e/p> ?b }} WHERE {{ VALUES ?a {{ {block} }} VALUES ?b {{ {block} }} VALUES ?c {{ {block} }} }}");
    assert_eq!(server.post("/update", "application/sparql-update", &update).status, 503);
    assert_eq!(server.store.len(), 0);
    assert_eq!(server.query("ASK {}", "").status, 200);
}

#[test]
fn cross_origin_writes_are_refused_unless_cors_is_enabled() {
    let server = Fixture::new();
    let host = server.address().to_string();
    let update = "INSERT DATA { <http://e/s> <http://e/p> 1 }";
    let form = format!("update={}", encode(update));
    let with_origin = |origin: &str| {
        server.request("POST", "/update", &[("Content-Type", "application/x-www-form-urlencoded"), ("Origin", origin)], Some(&form))
    };
    // Une page d'un autre site ne peut pas faire écrire le navigateur de son visiteur.
    assert_eq!(with_origin("http://evil.example").status, 403);
    assert_eq!(with_origin("null").status, 403);
    assert_eq!(server.request("DELETE", "/store?default", &[("Origin", "http://evil.example")], None).status, 403);
    assert_eq!(server.request("PUT", "/store?default", &[("Origin", "http://evil.example"), ("Content-Type", "text/turtle")], Some("")).status, 403);
    assert_eq!(server.store.len(), 0);
    // La même origine, ou pas d'origine du tout (client non navigateur), sont admises.
    assert_eq!(with_origin(&format!("http://{host}")).status, 204);
    assert_eq!(server.post("/update", "application/sparql-update", update).status, 204);
    // Les lectures ne sont pas concernées, mais aucune permission CORS n'est donnée.
    let read = server.request("GET", "/sparql?query=ASK%20%7B%7D", &[("Origin", "http://evil.example")], None);
    assert_eq!(read.status, 200);
    assert_eq!(read.header("access-control-allow-origin"), None);

    let open = Fixture::with(Store::new(), ServerOptions { threads: 2, cors: true, ..Default::default() });
    let response = open.request("POST", "/update", &[("Content-Type", "application/sparql-update"), ("Origin", "http://app.example")], Some(update));
    assert_eq!(response.status, 204);
    assert_eq!(response.header("access-control-allow-origin"), Some("*"));
    let preflight = open.request("OPTIONS", "/sparql", &[("Origin", "http://app.example"), ("Access-Control-Request-Method", "POST")], None);
    assert_eq!(preflight.status, 204);
    assert_eq!(preflight.header("access-control-allow-methods"), Some("GET, HEAD, POST, OPTIONS"));
    assert_eq!(preflight.header("access-control-allow-headers"), Some("Accept, Content-Type"));
}

#[test]
fn concurrent_clients() {
    let server = Fixture::with(Store::new(), ServerOptions { threads: 4, ..Default::default() });
    let clients = 24;
    std::thread::scope(|scope| {
        for client in 0..clients {
            let server = &server;
            scope.spawn(move || {
                for round in 0..10 {
                    let update = format!("INSERT DATA {{ <http://e/c{client}> <http://e/p> {round} }}");
                    assert_eq!(server.post("/update", "application/sparql-update", &update).status, 204);
                    let response = server.query(&format!("SELECT (COUNT(*) AS ?n) WHERE {{ <http://e/c{client}> ?p ?o }}"), "text/csv");
                    assert_eq!(text(&response), format!("n\r\n{}\r\n", round + 1));
                }
            });
        }
    });
    assert_eq!(server.store.len(), clients * 10);
}

#[test]
fn saturation_is_answered_with_503() {
    let options = ServerOptions { threads: 1, max_pending: 1, ..Default::default() };
    let server = Fixture::with(Store::new(), options);
    // Une connexion muette occupe l'unique fil ; une deuxième attend ; la troisième
    // est refusée sur-le-champ.
    let silent = TcpStream::connect(server.address()).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let mut waiting = TcpStream::connect(server.address()).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let refused = server.raw("GET /sparql?query=ASK%20%7B%7D HTTP/1.1\r\nHost: test\r\n\r\n");
    assert!(refused.starts_with("HTTP/1.1 503 ") && refused.contains("Retry-After: 1"), "{refused}");
    // La connexion muette est abandonnée au profit de celle qui attend.
    waiting.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    waiting.write_all(b"GET /sparql?query=ASK%20%7B%7D HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n").unwrap();
    let mut response = String::new();
    waiting.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    drop(silent);
    assert_eq!(server.query("ASK {}", "").status, 200);
}

#[test]
fn stopping_the_server() {
    let server = Fixture::populated();
    let address = server.address();
    // Une connexion persistante oisive ne retient pas l'arrêt.
    let mut idle = TcpStream::connect(address).unwrap();
    idle.write_all(b"GET /sparql?query=ASK%20%7B%7D HTTP/1.1\r\nHost: test\r\n\r\n").unwrap();
    let mut reader = BufReader::new(idle.try_clone().unwrap());
    assert_eq!(read_response(&mut reader).0, 200);
    let started = Instant::now();
    server.server.stop();
    assert!(started.elapsed() < Duration::from_secs(5), "arrêt en {:?}", started.elapsed());
    assert!(TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_err() || {
        // Le port peut avoir été repris : au moins, plus personne ne répond.
        let mut stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        let _ = stream.write_all(b"GET / HTTP/1.1\r\nHost: test\r\n\r\n");
        let mut buffer = [0; 16];
        !matches!(stream.read(&mut buffer), Ok(read) if read > 0)
    });
}

#[test]
fn evaluation_memory_limit() {
    let options = ServerOptions { threads: 2, query_memory_limit: Some(256 << 10), ..Default::default() };
    let server = Fixture::with(Store::new(), options);
    let lines: String = (0..20_000).map(|i| format!("<http://e/s{i}> <http://e/p> \"{i}\" .\n")).collect();
    assert_eq!(server.post("/store?default", "application/n-triples", &lines).status, 204);
    // Une requête qui ne conserve rien n'est pas concernée.
    let all = server.query("SELECT ?s ?o WHERE { ?s ?p ?o }", "text/csv");
    assert_eq!((all.status, text(&all).lines().count()), (200, 20_001));
    // Trier vingt mille lignes ne tient pas dans 256 Kio : 503, avec la cause.
    let sorted = server.query("SELECT ?s ?o WHERE { ?s ?p ?o } ORDER BY ?o", "text/csv");
    assert_eq!(sorted.status, 503, "{}", text(&sorted));
    assert!(text(&sorted).contains("plafond de mémoire"), "{}", text(&sorted));
    // Les trois premières, si.
    let top = server.query(
        "SELECT ?o WHERE { ?s ?p ?o } ORDER BY DESC(<http://www.w3.org/2001/XMLSchema#integer>(?o)) LIMIT 3",
        "text/csv",
    );
    assert_eq!((top.status, text(&top).as_str()), (200, "o\r\n19999\r\n19998\r\n19997\r\n"));
    // Une requête de quelques lignes qui fabrique un texte de plusieurs gigaoctets.
    let mut bomb = String::from("SELECT (STRLEN(?v30) AS ?n) WHERE { BIND(\"aaaaaaaa\" AS ?v0) ");
    (1..=30).for_each(|i| bomb.push_str(&format!("BIND(CONCAT(?v{}, ?v{}) AS ?v{i}) ", i - 1, i - 1)));
    bomb.push('}');
    let started = Instant::now();
    assert_eq!(server.post("/sparql", "application/sparql-query", &bomb).status, 503);
    assert!(started.elapsed() < Duration::from_secs(5));
    // Un graphe construit est écrit au fil de l'eau, au-delà de ce que la mémoire
    // permet de dédoublonner.
    let graph = server.query("CONSTRUCT { ?s <http://e/q> ?o } WHERE { ?s ?p ?o }", "application/n-triples");
    assert_eq!((graph.status, text(&graph).lines().count()), (200, 20_000));
    // Lignes distinctes : la réponse a pu commencer avant l'échec ; le client reçoit
    // alors une réponse tronquée (connexion coupée), jamais un résultat d'apparence
    // complète.
    let url = server.url(&format!("/sparql?query={}", encode("SELECT DISTINCT ?s ?o WHERE { ?s ?p ?o }")));
    match http_request("GET", &url, &[("Accept", "text/csv")], None) {
        Ok(response) => assert_eq!(response.status, 503, "{} lignes", text(&response).lines().count()),
        Err(error) => assert!(error.contains("tronquée") || error.contains("incompl"), "{error}"),
    }
    // Mise à jour : même plafond, et rien n'est modifié.
    let update = "INSERT { ?s <http://e/q> ?o } WHERE { ?s ?p ?o }";
    let refused = server.post("/update", "application/sparql-update", update);
    assert_eq!(refused.status, 503, "{}", text(&refused));
    assert_eq!(server.store.len(), 20_000);
    // Le serveur répond toujours.
    assert_eq!(server.query("ASK {}", "").status, 200);

    // Sans plafond, tout cela aboutit.
    let unlimited = Fixture::with(server.store.clone(), ServerOptions { threads: 2, query_memory_limit: None, ..Default::default() });
    let sorted = unlimited.query("SELECT ?s ?o WHERE { ?s ?p ?o } ORDER BY ?o", "text/csv");
    assert_eq!((sorted.status, text(&sorted).lines().count()), (200, 20_001));
    assert_eq!(unlimited.post("/update", "application/sparql-update", update).status, 204);
    assert_eq!(unlimited.store.len(), 40_000);
}

/// Le texte d'une requête, ses unités lexicales et son arbre comptent dans le plafond de
/// mémoire : une requête qui le dépasse à elle seule est refusée dès l'analyse, sans
/// être évaluée (413), quel que soit le chemin par lequel elle arrive.
#[test]
fn oversized_requests_are_refused_at_parsing() {
    let limited = |limit: u64| ServerOptions { threads: 2, query_memory_limit: Some(limit), ..Default::default() };
    let server = Fixture::with(Store::new(), limited(1 << 20));
    let started = Instant::now();
    let refused = |response: HttpResponse, what: &str| {
        assert_eq!(response.status, 413, "{what} : {}", text(&response));
        assert!(text(&response).contains("plafond de mémoire") || text(&response).contains("trop volumineux"), "{what}");
    };
    // Corps plus long que le plafond : la lecture s'arrête avant sa fin.
    let padded = format!("SELECT * WHERE {{ ?s ?p ?o }} #{}", "x".repeat(2 << 20));
    refused(server.post("/sparql", "application/sparql-query", &padded), "corps de requête");
    refused(server.post("/update", "application/sparql-update", &padded), "corps de mise à jour");
    refused(server.post("/sparql", "application/x-www-form-urlencoded", &format!("query={}", encode(&padded))), "formulaire");
    // Texte court, arbre volumineux : 20 000 valeurs s'écrivent en 110 Ko et coûtent
    // plusieurs mégaoctets à l'analyse.
    let values: String = (0..20_000).map(|i| format!("{i} ")).collect();
    let wide = format!("SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?x {{ {values} }} }}");
    assert!(wide.len() < 128 << 10);
    refused(server.post("/sparql", "application/sparql-query", &wide), "VALUES");
    refused(server.post("/sparql", "application/x-www-form-urlencoded", &format!("query={}", encode(&wide))), "VALUES par formulaire");
    // Un préfixe de 100 Ko employé 1 000 fois : le texte (104 Ko) et ses unités lexicales
    // tiennent sous le plafond, pas les 100 Mo de noms développés.
    let bomb = format!(
        "PREFIX p: <http://e/{}/> SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?x {{ {} }} }}",
        "a".repeat(100_000),
        "p:x ".repeat(1_000)
    );
    refused(server.post("/sparql", "application/sparql-query", &bomb), "préfixe");
    // Données en ligne d'une mise à jour : la réponse indique l'autre voie.
    let data: String = (0..20_000).map(|i| format!("<http://e/s{i}> <http://e/p> {i} . ")).collect();
    let insert = format!("INSERT DATA {{ {data} }}");
    let response = server.post("/update", "application/sparql-update", &insert);
    assert_eq!(response.status, 413, "{}", text(&response));
    assert!(text(&response).contains("Graph Store Protocol"), "{}", text(&response));
    assert!(server.store.is_empty());
    assert!(started.elapsed() < Duration::from_secs(10), "refus tardifs : {:?}", started.elapsed());
    // Une erreur de syntaxe reste une erreur de syntaxe, et une requête ordinaire passe.
    assert_eq!(server.post("/sparql", "application/sparql-query", "SELECT * WHERE { ?s ?p }").status, 400);
    assert_eq!(server.post("/update", "application/sparql-update", "INSERT DATA { <http://e/s> }").status, 400);
    assert_eq!(text(&server.query("SELECT (COUNT(*) AS ?n) WHERE { VALUES ?x { 1 2 3 } }", "text/csv")), "n\r\n3\r\n");
    // Sous un plafond suffisant, les mêmes textes sont acceptés.
    let ample = Fixture::with(server.store.clone(), limited(64 << 20));
    let counted = ample.post("/sparql", "application/sparql-query", &wide);
    assert_eq!(counted.status, 200, "{}", text(&counted));
    assert!(text(&counted).contains("\"20000\""), "{}", text(&counted));
    assert_eq!(ample.post("/update", "application/sparql-update", &insert).status, 204);
    assert_eq!(ample.store.len(), 20_000);
    // Les mêmes données passent, sous le petit plafond, par le Graph Store Protocol.
    let lines: String = (0..20_000).map(|i| format!("<http://e/t{i}> <http://e/p> \"{i}\" .\n")).collect();
    assert_eq!(server.post("/store?default", "application/n-triples", &lines).status, 204);
    assert_eq!(server.store.len(), 40_000);
}

// ----- fédération et chargement entre deux serveurs --------------------------------------

#[test]
fn service_and_load_between_two_servers() {
    let remote = Fixture::populated();
    let local_store = Store::with_options(StoreOptions { allow_network: true, ..Default::default() });
    local_store.update(&format!("{PREFIX} INSERT DATA {{ :alice :city \"Toulouse\" . :bob :city \"Lyon\" }}")).unwrap();
    let local = Fixture::with(local_store, ServerOptions { threads: 2, ..Default::default() });
    let endpoint = remote.url("/sparql");

    // SERVICE : jointure entre données locales et distantes.
    let federated = format!(
        "{PREFIX} SELECT ?name ?city WHERE {{ ?person :city ?city SERVICE <{endpoint}> {{ ?person :name ?name }} }} ORDER BY ?name"
    );
    let response = local.query(&federated, "text/csv");
    assert_eq!(response.status, 200, "{}", text(&response));
    assert_eq!(text(&response), "name,city\r\nAlice,Toulouse\r\nBob,Lyon\r\n");
    // Service injoignable : 502, ou solution vide avec SILENT.
    let unreachable = format!("SELECT * WHERE {{ SERVICE <http://127.0.0.1:9/sparql> {{ ?s ?p ?o }} }}");
    assert_eq!(local.query(&unreachable, "").status, 502);
    assert_eq!(local.query(&unreachable.replace("SERVICE", "SERVICE SILENT"), "").status, 200);
    // Le serveur distant, lui, n'autorise pas le réseau.
    assert_eq!(remote.query(&format!("SELECT * WHERE {{ SERVICE <{endpoint}> {{ ?s ?p ?o }} }}"), "").status, 500);
    // La description de service annonce la fédération.
    assert!(text(&local.get("/sparql", "application/n-triples")).contains("BasicFederatedQuery"));

    // Les solutions reçues d'un service comptent dans la mémoire de la requête.
    let lines: String = (0..20_000).map(|i| format!("<http://e/s{i}> <http://e/p> \"valeur {i}\" .\n")).collect();
    assert_eq!(remote.post("/store?default", "application/n-triples", &lines).status, 204);
    let limited_store = Store::with_options(StoreOptions { allow_network: true, ..Default::default() });
    let serving = |limit: u64| {
        Fixture::with(limited_store.clone(), ServerOptions { threads: 2, query_memory_limit: Some(limit), ..Default::default() })
    };
    let count = |inner: &str| format!("SELECT (COUNT(*) AS ?n) WHERE {{ SERVICE <{endpoint}> {{ {inner} }} }}");
    let everything = count("?s <http://e/p> ?o");
    // Réponse de plusieurs mégaoctets sous un plafond de 1 Mio : refusée avant d'être lue
    // en entier. Ce n'est pas un échec du service : SILENT n'y change rien.
    let tight = serving(1 << 20);
    for query in [everything.clone(), everything.replace("SERVICE", "SERVICE SILENT")] {
        let refused = tight.query(&query, "text/csv");
        assert_eq!(refused.status, 503, "{}", text(&refused));
        assert!(text(&refused).contains("plafond de mémoire"), "{}", text(&refused));
    }
    // Réponse assez petite pour être lue, mais dont les solutions décodées dépassent le
    // plafond. La requête elle-même entame le plafond (une requête fédérée s'évalue
    // dans un fil dédié, dont la pile est comptée) : le plafond choisi lui laisse
    // 96 Kio de mémoire de travail.
    let some = count("SELECT ?s ?o WHERE { ?s <http://e/p> ?o } LIMIT 400");
    let own = rusted_store::parse_query(&some, None).unwrap().complexity.bytes;
    assert!(own > 256 << 10 && own < 512 << 10, "coût propre de la requête : {own} octets");
    let tiny = serving(own + (96 << 10));
    let refused = tiny.query(&some, "text/csv");
    assert_eq!(refused.status, 503, "{}", text(&refused));
    let few = count("SELECT ?s ?o WHERE { ?s <http://e/p> ?o } LIMIT 20");
    assert_eq!(text(&tiny.query(&few, "text/csv")), "n\r\n20\r\n");
    assert_eq!(text(&tight.query(&some, "text/csv")), "n\r\n400\r\n");
    // Un plafond inférieur au coût propre de la requête la refuse dès l'analyse : 413.
    let refused = serving(own / 2).query(&few, "text/csv");
    assert_eq!(refused.status, 413, "{}", text(&refused));
    assert!(text(&refused).contains("plafond de mémoire"), "{}", text(&refused));
    // Sous un plafond suffisant, la réponse entière est jointe.
    assert_eq!(text(&serving(64 << 20).query(&everything, "text/csv")), "n\r\n20000\r\n");

    // LOAD d'un graphe servi par le Graph Store Protocol de l'autre serveur.
    let source = remote.url(&format!("/store?graph={}", encode("http://example.org/g1")));
    let load = format!("LOAD <{source}> INTO GRAPH <http://example.org/copy>");
    assert_eq!(local.post("/update", "application/sparql-update", &load).status, 204);
    assert!(matches!(
        local.store.query(&format!("{PREFIX} ASK {{ GRAPH :copy {{ :alice :age 30 }} }}")),
        Ok(QueryResults::Boolean(true))
    ));
    let missing = format!("LOAD <{}>", remote.url("/store?graph=http%3A%2F%2Fexample.org%2Fabsent"));
    assert_eq!(local.post("/update", "application/sparql-update", &missing).status, 500);
}

#[test]
fn updates_through_the_server_are_durable() {
    let directory = std::env::temp_dir().join(format!("rusted-server-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    {
        let server = Fixture::with(Store::open(&directory).unwrap(), ServerOptions { threads: 2, ..Default::default() });
        assert_eq!(server.post("/update", "application/sparql-update", "INSERT DATA { <http://e/s> <http://e/p> 1 }").status, 204);
        assert_eq!(server.post("/store?graph=http%3A%2F%2Fe%2Fg", "text/turtle", "<http://e/s> <http://e/p> 2 .").status, 201);
    }
    let reopened = Store::open(&directory).unwrap();
    assert_eq!(reopened.len(), 2);
    assert_eq!(reopened.named_graphs().len(), 1);
    drop(reopened);
    let _ = std::fs::remove_dir_all(&directory);
}


#[test]
fn early_errors_reach_a_client_that_is_still_sending() {
    let server = Fixture::new();
    // Document invalide dès la première ligne, suivi de plusieurs mégaoctets.
    let mut document = String::from("ceci n'est pas du N-Triples\n");
    for i in 0..60_000 {
        document.push_str(&format!("<http://e/s{i}> <http://e/p> \"{i}\" .\n"));
    }
    let response = server.post("/store?default", "application/n-triples", &document);
    assert_eq!(response.status, 400);
    assert!(text(&response).contains("ligne 1"), "{}", text(&response));
    assert_eq!(server.store.len(), 0);
    // De même pour un type de contenu refusé avant toute lecture du corps.
    assert_eq!(server.post("/store?default", "application/json", &document).status, 415);
    assert_eq!(server.post("/inconnu", "text/plain", &document).status, 404);
}

/// Inférence : régime par défaut du service, paramètre `entailment` de chaque requête,
/// refus d'un graphe incohérent, description de service.
#[test]
fn entailment_regimes() {
    const RDFS: &str = "PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#> ";
    let data = format!(
        "{PREFIX}{RDFS} INSERT DATA {{ :Article rdfs:subClassOf :Publication . :b1 a :Publication . :b2 a :Article }}"
    );
    let query = format!("{PREFIX} SELECT ?x WHERE {{ ?x a :Publication }}");
    let count = |response: &HttpResponse| {
        assert_eq!(response.status, 200, "{}", text(response));
        text(response).lines().count() - 1
    };
    let csv = "text/csv";

    // Service sans inférence : le paramètre en demande une, requête par requête.
    let fixture = Fixture::new();
    fixture.store.update(&data).unwrap();
    assert_eq!(count(&fixture.query(&query, csv)), 1);
    let with = |regime: &str| fixture.get(&format!("/sparql?query={}&entailment={regime}", encode(&query)), csv);
    assert_eq!(count(&with("rdfs")), 2);
    assert_eq!(count(&with("rhodf")), 2);
    assert_eq!(count(&with("RDFS")), 2);
    assert_eq!(count(&with(&encode("http://www.w3.org/ns/entailment/RDFS"))), 2);
    assert_eq!(count(&with("rdf")), 1);
    assert_eq!(count(&with("simple")), 1);
    let unknown = with("owl");
    assert_eq!(unknown.status, 400);
    assert!(text(&unknown).contains("entailment"), "{}", text(&unknown));
    // Par POST, en formulaire.
    let form = format!("query={}&entailment=rdfs", encode(&query));
    let posted = fixture.request("POST", "/sparql", &[("Content-Type", "application/x-www-form-urlencoded"), ("Accept", csv)], Some(&form));
    assert_eq!(count(&posted), 2);
    // Mise à jour : la clause WHERE voit les triplets déduits.
    let update = format!("{PREFIX} INSERT {{ ?x :listed true }} WHERE {{ ?x a :Publication }}");
    let response = fixture.post("/update?entailment=rdfs", "application/sparql-update", &update);
    assert_eq!(response.status, 204, "{}", text(&response));
    assert_eq!(count(&fixture.query(&format!("{PREFIX} SELECT ?x WHERE {{ ?x :listed true }}"), csv)), 2);
    // La description de service annonce le régime par défaut.
    let description = text(&fixture.get("/sparql", "text/turtle"));
    assert!(description.contains("entailment/Simple"), "{description}");

    // Service sous RDFS par défaut.
    let store = Store::with_options(StoreOptions { entailment: rusted_store::Entailment::Rdfs, ..StoreOptions::default() });
    let rdfs = Fixture::with(store, ServerOptions { threads: 2, ..Default::default() });
    rdfs.store.update(&data).unwrap();
    assert_eq!(count(&rdfs.query(&query, csv)), 2);
    assert_eq!(count(&rdfs.get(&format!("/sparql?query={}&entailment=simple", encode(&query)), csv)), 1);
    assert!(text(&rdfs.get("/sparql", "text/turtle")).contains("entailment/RDFS"));
    // Le Graph Store rend les triplets explicites.
    let graph = rdfs.get("/store?default", "application/n-triples");
    assert_eq!(text(&graph).lines().count(), 3);
    // Un graphe incohérent : la requête est refusée, le message désigne la contradiction.
    rdfs.store
        .update(&format!("{PREFIX}{RDFS} INSERT DATA {{ :p rdfs:range <http://www.w3.org/1999/02/22-rdf-syntax-ns#langString> . :a :p \"x\" }}"))
        .unwrap();
    let refused = rdfs.query(&query, csv);
    assert_eq!(refused.status, 500);
    assert!(text(&refused).contains("incohérent") && text(&refused).contains("langString"), "{}", text(&refused));
    // Sans inférence, le même graphe reste interrogeable.
    assert_eq!(count(&rdfs.get(&format!("/sparql?query={}&entailment=simple", encode(&query)), csv)), 1);
}

/// Arrêter le serveur au moment où un fil de traitement finit de répondre ne doit pas
/// bloquer : l'ordre d'arrêt pouvait tomber entre l'instant où ce fil lisait « pas
/// d'arrêt » et celui où il se mettait en attente, et [`ServerHandle::stop`] attendait
/// alors sans fin un fil que plus rien ne réveillerait.
///
/// Essai statistique : l'entrelacement fautif se produisait environ une fois sur
/// cinquante mille arrêts. Le nombre de tours par défaut tient en une seconde et ne
/// l'atteint que rarement ; `RUSTED_STOP_ROUNDS` l'allonge (250 000 pour une preuve).
/// Un blocage est rendu en échec, non en attente sans fin.
#[test]
fn stopping_right_after_a_reply_does_not_hang() {
    const CLIENTS: usize = 2;
    let rounds: usize = std::env::var("RUSTED_STOP_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(1500).max(1);
    let (sender, receiver) = std::sync::mpsc::channel();
    for client in 0..CLIENTS {
        let sender = sender.clone();
        std::thread::spawn(move || {
            for round in 0..rounds {
                let options = ServerOptions { threads: 2, ..Default::default() };
                let server = Server::bind(Store::new(), "127.0.0.1:0", options).unwrap().spawn().unwrap();
                let mut stream = TcpStream::connect(server.address()).unwrap();
                stream.write_all(b"GET /sparql?query=ASK%20%7B%7D HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
                let mut response = Vec::new();
                let _ = stream.read_to_end(&mut response);
                assert!(response.starts_with(b"HTTP/1.1 200"), "{}", String::from_utf8_lossy(&response));
                drop(stream);
                sender.send((client, round, false)).unwrap();
                server.stop();
                sender.send((client, round, true)).unwrap();
            }
        });
    }
    drop(sender);
    // Dernier arrêt entrepris par chaque client, et s'il est revenu.
    let mut last = [(0, true); CLIENTS];
    loop {
        match receiver.recv_timeout(Duration::from_secs(20)) {
            Ok((client, round, stopped)) => last[client] = (round, stopped),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let blocked: Vec<String> = last
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, stopped))| !stopped)
                    .map(|(client, (round, _))| format!("client {client}, tour {round}"))
                    .collect();
                panic!("arrêt du serveur bloqué depuis 20 s : {}", blocked.join(" ; "));
            }
        }
    }
    // Tous les clients sont allés au bout : aucun n'a échoué en route.
    assert!(last.iter().all(|&(round, stopped)| stopped && round + 1 == rounds), "{last:?}");
}
