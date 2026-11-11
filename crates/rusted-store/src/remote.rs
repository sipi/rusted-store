//! Ressources extérieures au magasin : documents visés par `LOAD` (fichiers, HTTP) et
//! points d'accès visés par `SERVICE`.
//!
//! Le client HTTP est volontairement minimal : HTTP/1.1 sans TLS (`http://`
//! seulement), une connexion par requête, redirections suivies pour `GET`.

use rusted_io::RdfFormat;
use rusted_sparql::{
    GraphLoader, LoadError, LoadedDocument, QueryResults, ResultsReadError, ServiceError, ServiceHandler,
    ServiceResults,
    read_json_results_within, read_xml_results_within,
};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Délai de connexion, de lecture et d'écriture des appels sortants.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Taille maximale d'une réponse acceptée.
const MAX_RESPONSE: u64 = 1 << 30;
const MAX_REDIRECTS: usize = 5;
/// Place laissée aux en-têtes d'une réponse dont seule la taille du corps est bornée.
const RESPONSE_HEAD_ALLOWANCE: u64 = 16 << 10;

// ----- IRI de fichiers -----------------------------------------------------------

/// IRI `file://` d'un chemin, rendu absolu par rapport au répertoire courant.
pub fn file_iri(path: &Path) -> Option<String> {
    let absolute = std::path::absolute(path).ok()?;
    let text = absolute.to_str()?.replace('\\', "/");
    let mut iri = String::from("file://");
    if !text.starts_with('/') {
        iri.push('/');
    }
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' | b'@' | b'!' | b'$'
            | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' => iri.push(byte as char),
            _ => iri.push_str(&format!("%{byte:02X}")),
        }
    }
    Some(iri)
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Chemin désigné par une IRI `file:` locale ; `None` pour toute autre IRI.
pub fn file_path(iri: &str) -> Option<PathBuf> {
    let rest = iri.get(..5).filter(|scheme| scheme.eq_ignore_ascii_case("file:")).map(|_| &iri[5..])?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let path = match rest.strip_prefix("//") {
        Some(after) => {
            let (host, path) = after.split_at(after.find('/')?);
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                return None;
            }
            path
        }
        None => rest,
    };
    let decoded = percent_decode(path)?;
    // `file:///C:/…` : sous Windows, la barre initiale précède la lettre de lecteur.
    let bytes = decoded.as_bytes();
    let windows_drive = cfg!(windows) && bytes.len() > 2 && bytes[0] == b'/' && bytes[2] == b':';
    Some(PathBuf::from(if windows_drive { &decoded[1..] } else { &decoded[..] }))
}

// ----- client HTTP ---------------------------------------------------------------

/// Réponse HTTP entièrement lue.
#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    /// En-têtes, noms en minuscules.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Valeur d'un en-tête (nom en minuscules).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// Échec d'une requête HTTP.
#[derive(Debug)]
pub enum HttpFailure {
    /// La réponse dépasse la taille permise, donnée en octets.
    TooLarge(u64),
    /// Tout autre échec : adresse invalide, connexion, réponse mal formée…
    Other(String),
}

impl std::fmt::Display for HttpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpFailure::TooLarge(limit) => write!(f, "réponse trop volumineuse (plus de {limit} octets)"),
            HttpFailure::Other(message) => f.write_str(message),
        }
    }
}

impl From<String> for HttpFailure {
    fn from(message: String) -> Self {
        HttpFailure::Other(message)
    }
}

#[derive(Debug)]
struct Target {
    host: String,
    port: u16,
    /// Chemin et paramètres, commençant par `/`.
    resource: String,
}

fn parse_url(url: &str) -> Result<Target, String> {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Err(format!("{url} : HTTPS n'est pas pris en charge (pas de TLS dans cette version)"));
    }
    if !lower.starts_with("http://") {
        return Err(format!("{url} : seules les adresses http:// sont prises en charge"));
    }
    let rest = &url[7..];
    let rest = rest.split('#').next().unwrap_or(rest);
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, resource) = rest.split_at(end);
    if authority.is_empty() || authority.contains('@') {
        return Err(format!("{url} : adresse invalide ou comportant des identifiants"));
    }
    let (host, port) = match authority.rfind(':') {
        Some(colon) if !authority[colon..].contains(']') => {
            let port = authority[colon + 1..].parse::<u16>().map_err(|_| format!("{url} : port invalide"))?;
            (&authority[..colon], port)
        }
        _ => (authority, 80),
    };
    let resource = match resource.chars().next() {
        Some('/') => resource.to_owned(),
        _ => format!("/{resource}"),
    };
    Ok(Target { host: host.to_owned(), port, resource })
}

fn connect(target: &Target, timeout: Duration) -> Result<TcpStream, String> {
    let host = target.host.trim_start_matches('[').trim_end_matches(']');
    let addresses =
        (host, target.port).to_socket_addrs().map_err(|e| format!("résolution de {host} impossible : {e}"))?;
    let mut last_error = format!("aucune adresse pour {host}");
    for address in addresses {
        match TcpStream::connect_timeout(&address, timeout) {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(e) => last_error = format!("connexion à {address} impossible : {e}"),
        }
    }
    Err(last_error)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Décode sur place un corps transmis par blocs (`Transfer-Encoding: chunked`) et rend
/// sa longueur : le corps décodé occupe le début de `data`.
fn decode_chunked(data: &mut [u8]) -> Result<usize, String> {
    let (mut read, mut write) = (0, 0);
    loop {
        let line_end = read + find(&data[read..], b"\r\n").ok_or("réponse HTTP tronquée (taille de bloc)")?;
        let line = std::str::from_utf8(&data[read..line_end]).map_err(|_| "taille de bloc invalide")?;
        let size = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size, 16).map_err(|_| "taille de bloc invalide")?;
        read = line_end + 2;
        if size == 0 {
            return Ok(write);
        }
        if data.len() - read < size.saturating_add(2) {
            return Err("réponse HTTP tronquée (bloc incomplet)".to_owned());
        }
        // Le bloc recule : les lignes de taille déjà lues laissent toujours la place.
        data.copy_within(read..read + size, write);
        write += size;
        read += size + 2;
    }
}

/// Décode une réponse HTTP lue en entier. Le corps réutilise le tampon reçu : une
/// réponse volumineuse n'occupe la mémoire qu'une fois.
fn parse_response(mut raw: Vec<u8>) -> Result<HttpResponse, String> {
    let head_end = find(&raw, b"\r\n\r\n").ok_or("réponse HTTP sans en-têtes complets")?;
    let head = std::str::from_utf8(&raw[..head_end]).map_err(|_| "en-têtes HTTP illisibles")?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    let status = parts.next().and_then(|code| code.parse::<u16>().ok());
    let (true, Some(status)) = (version.starts_with("HTTP/1."), status) else {
        return Err(format!("ligne d'état HTTP invalide : {status_line}"));
    };
    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    let mut response = HttpResponse { status, headers, body: Vec::new() };
    raw.drain(..head_end + 4);
    let chunked =
        response.header("transfer-encoding").is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
    if chunked {
        let length = decode_chunked(&mut raw)?;
        raw.truncate(length);
    } else if let Some(length) = response.header("content-length") {
        let length: usize = length.parse().map_err(|_| "en-tête Content-Length invalide")?;
        if raw.len() < length {
            return Err("réponse HTTP tronquée".to_owned());
        }
        raw.truncate(length);
    }
    response.body = raw;
    Ok(response)
}

fn request_once(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    max_response: u64,
) -> Result<HttpResponse, HttpFailure> {
    let target = parse_url(url)?;
    let mut stream = connect(&target, TIMEOUT)?;
    let host = if target.port == 80 { target.host.clone() } else { format!("{}:{}", target.host, target.port) };
    let mut head = format!(
        "{method} {} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nUser-Agent: rusted-store/{}\r\n",
        target.resource,
        env!("CARGO_PKG_VERSION")
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    let send = |stream: &mut TcpStream| -> std::io::Result<()> {
        stream.write_all(head.as_bytes())?;
        if let Some(body) = body {
            stream.write_all(body)?;
        }
        stream.flush()
    };
    send(&mut stream).map_err(|e| format!("envoi à {host} impossible : {e}"))?;
    let mut raw = Vec::new();
    stream
        .take(max_response.saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|e| format!("lecture de la réponse de {host} impossible : {e}"))?;
    if raw.len() as u64 > max_response {
        return Err(HttpFailure::TooLarge(max_response));
    }
    Ok(parse_response(raw)?)
}

/// Exécute une requête HTTP et lit toute la réponse. Les redirections sont suivies
/// pour `GET`.
pub fn http_request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<HttpResponse, String> {
    http_request_within(method, url, headers, body, MAX_RESPONSE).map_err(|failure| match failure {
        HttpFailure::TooLarge(limit) => format!("réponse de {url} trop volumineuse (plus de {limit} octets)"),
        HttpFailure::Other(message) => message,
    })
}

/// Comme [`http_request`], en refusant une réponse de plus de `max_response` octets
/// (en-têtes compris), dans la limite de 1 Gio.
pub fn http_request_within(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    max_response: u64,
) -> Result<HttpResponse, HttpFailure> {
    let max_response = max_response.min(MAX_RESPONSE);
    let mut url = url.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        let response = request_once(method, &url, headers, body, max_response)?;
        let redirected = method == "GET" && matches!(response.status, 301 | 302 | 303 | 307 | 308);
        let Some(location) = response.header("location").filter(|_| redirected) else { return Ok(response) };
        url = if location.starts_with('/') {
            let target = parse_url(&url)?;
            format!("http://{}:{}{location}", target.host, target.port)
        } else {
            location.to_owned()
        };
    }
    Err(HttpFailure::Other(format!("{url} : trop de redirections")))
}

// ----- LOAD ----------------------------------------------------------------------

/// Récupère les documents visés par `LOAD`, dans la limite de ce qui est autorisé.
pub struct DocumentLoader {
    pub allow_files: bool,
    pub allow_network: bool,
}

fn format_of_path(path: &str) -> Option<RdfFormat> {
    let name = path.split(['?', '#']).next().unwrap_or(path);
    RdfFormat::from_extension(name.rsplit_once('.')?.1)
}

impl GraphLoader for DocumentLoader {
    fn load(&self, iri: &str) -> Result<LoadedDocument, String> {
        self.load_within(iri, u64::MAX).map_err(|error| match error {
            LoadError::Failed(message) => message,
            LoadError::TooLarge => format!("{iri} : document trop volumineux"),
        })
    }

    fn load_within(&self, iri: &str, max_bytes: u64) -> Result<LoadedDocument, LoadError> {
        let failed = LoadError::Failed;
        if let Some(path) = file_path(iri) {
            if !self.allow_files {
                return Err(failed(format!("{iri} : le chargement de fichiers par LOAD n'est pas autorisé")));
            }
            let format = format_of_path(iri).ok_or_else(|| failed(format!("{iri} : format de document inconnu")))?;
            // La lecture s'arrête un octet après la taille admise : un fichier trop long
            // (ou sans fin, comme un périphérique) n'est jamais lu en entier.
            let file = std::fs::File::open(&path).map_err(|e| failed(format!("{iri} : {e}")))?;
            let mut content = String::new();
            file.take(max_bytes.saturating_add(1))
                .read_to_string(&mut content)
                .map_err(|e| failed(format!("{iri} : {e}")))?;
            if content.len() as u64 > max_bytes {
                return Err(LoadError::TooLarge);
            }
            return Ok(LoadedDocument { format, content, base_iri: Some(iri.to_owned()) });
        }
        if !iri.get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case("http:")) {
            return Err(failed(format!("{iri} : seules les adresses file:// et http:// sont prises en charge")));
        }
        if !self.allow_network {
            return Err(failed(format!("{iri} : les accès réseau de LOAD ne sont pas autorisés")));
        }
        let accept = "text/turtle, application/n-triples;q=0.9, application/n-quads;q=0.9, \
                      application/trig;q=0.9, application/rdf+xml;q=0.8, */*;q=0.1";
        // La taille admise vaut pour le document ; la réponse a en plus ses en-têtes.
        let max_response = max_bytes.saturating_add(RESPONSE_HEAD_ALLOWANCE);
        let response = match http_request_within("GET", iri, &[("Accept", accept)], None, max_response) {
            Ok(response) => response,
            // Refusé à cause de la mémoire de la mise à jour, et non de la limite générale.
            Err(HttpFailure::TooLarge(_)) if max_response < MAX_RESPONSE => return Err(LoadError::TooLarge),
            Err(HttpFailure::TooLarge(limit)) => {
                return Err(failed(format!("réponse de {iri} trop volumineuse (plus de {limit} octets)")));
            }
            Err(HttpFailure::Other(message)) => return Err(failed(message)),
        };
        if response.status != 200 {
            return Err(failed(format!("{iri} : le serveur a répondu {}", response.status)));
        }
        if response.body.len() as u64 > max_bytes {
            return Err(LoadError::TooLarge);
        }
        let format = response
            .header("content-type")
            .and_then(RdfFormat::from_media_type)
            // `text/plain` et les types XML génériques ne disent rien du format.
            .filter(|_| {
                !response.header("content-type").is_some_and(|value| {
                    let value = value.to_ascii_lowercase();
                    value.starts_with("text/plain") || value.starts_with("application/xml") || value.starts_with("text/xml")
                }) || format_of_path(iri).is_none()
            })
            .or_else(|| format_of_path(iri))
            .ok_or_else(|| failed(format!("{iri} : format de document inconnu")))?;
        let content =
            String::from_utf8(response.body).map_err(|_| failed(format!("{iri} : le document n'est pas en UTF-8")))?;
        Ok(LoadedDocument { format, content, base_iri: Some(iri.to_owned()) })
    }
}

// ----- SERVICE -------------------------------------------------------------------

/// Appelle les points d'accès SPARQL distants par le protocole SPARQL (`POST` direct).
pub struct HttpService;


impl ServiceHandler for HttpService {
    fn call(&self, endpoint: &str, query: &str) -> Result<ServiceResults, String> {
        self.call_within(endpoint, query, u64::MAX).map_err(|error| match error {
            ServiceError::Failed(message) => message,
            ServiceError::TooLarge => format!("{endpoint} : réponse trop volumineuse"),
        })
    }

    fn call_within(&self, endpoint: &str, query: &str, memory_left: u64) -> Result<ServiceResults, ServiceError> {
        let headers = [
            ("Content-Type", "application/sparql-query"),
            ("Accept", "application/sparql-results+json, application/sparql-results+xml;q=0.9"),
        ];
        // La réponse est lue en entier, puis ses solutions sont décodées au fil du
        // texte : le texte et les solutions décodées doivent tenir ensemble dans la
        // mémoire de travail qui reste à la requête. Le texte ne peut donc pas en
        // occuper plus de la moitié (une solution décodée occupe plus que son texte).
        let max_response = memory_left / 2;
        let failed = |message: String| ServiceError::Failed(message);
        let response = match http_request_within("POST", endpoint, &headers, Some(query.as_bytes()), max_response) {
            Ok(response) => response,
            // Refusée à cause de la mémoire de la requête, et non de la limite générale.
            Err(HttpFailure::TooLarge(_)) if max_response < MAX_RESPONSE => return Err(ServiceError::TooLarge),
            Err(HttpFailure::TooLarge(limit)) => {
                return Err(failed(format!("réponse de {endpoint} trop volumineuse (plus de {limit} octets)")));
            }
            Err(HttpFailure::Other(message)) => return Err(failed(message)),
        };
        if response.status != 200 {
            return Err(failed(format!("{endpoint} a répondu {}", response.status)));
        }
        let xml = response.header("content-type").is_some_and(|value| value.to_ascii_lowercase().contains("xml"));
        let text = String::from_utf8(response.body).map_err(|_| failed(format!("{endpoint} : réponse non UTF-8")))?;
        // Le décodage compte ce qu'il retient et s'arrête dès que la mémoire restante
        // n'y suffit plus, quelle que soit la forme de la réponse.
        let decode_limit = memory_left.saturating_sub(text.len() as u64);
        let results =
            if xml { read_xml_results_within(&text, decode_limit) } else { read_json_results_within(&text, decode_limit) };
        match results {
            Ok(QueryResults::Solutions { variables, rows }) => Ok((variables, rows)),
            Ok(_) => Err(failed(format!("{endpoint} n'a pas renvoyé de solutions"))),
            Err(ResultsReadError::TooLarge) => Err(ServiceError::TooLarge),
            Err(ResultsReadError::Invalid(e)) => Err(failed(format!("{endpoint} : réponse illisible ({e})"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn file_iris_round_trip() {
        let iri = file_iri(Path::new("/tmp/données rdf/a b.ttl")).unwrap();
        assert_eq!(iri, "file:///tmp/donn%C3%A9es%20rdf/a%20b.ttl");
        assert_eq!(file_path(&iri).unwrap(), PathBuf::from("/tmp/données rdf/a b.ttl"));
        assert_eq!(file_path("file://localhost/etc/hosts").unwrap(), PathBuf::from("/etc/hosts"));
        assert_eq!(file_path("file:/etc/hosts").unwrap(), PathBuf::from("/etc/hosts"));
        assert_eq!(file_path("file://ailleurs/etc/hosts"), None);
        assert_eq!(file_path("http://example.org/a.ttl"), None);
        assert!(file_iri(Path::new("relatif.nt")).unwrap().ends_with("/relatif.nt"));
    }

    #[test]
    fn urls() {
        let target = parse_url("http://example.org:8080/sparql?x=1#frag").unwrap();
        assert_eq!((target.host.as_str(), target.port, target.resource.as_str()), ("example.org", 8080, "/sparql?x=1"));
        let target = parse_url("HTTP://example.org").unwrap();
        assert_eq!((target.host.as_str(), target.port, target.resource.as_str()), ("example.org", 80, "/"));
        let target = parse_url("http://[::1]:7878/q").unwrap();
        assert_eq!((target.host.as_str(), target.port), ("[::1]", 7878));
        let target = parse_url("http://[::1]/q").unwrap();
        assert_eq!((target.host.as_str(), target.port), ("[::1]", 80));
        assert!(parse_url("https://example.org/").unwrap_err().contains("HTTPS"));
        assert!(parse_url("ftp://example.org/").is_err());
        assert!(parse_url("http://user:secret@example.org/").is_err());
        assert!(parse_url("http://example.org:abc/").is_err());
    }

    #[test]
    fn responses() {
        let response = parse_response(b"HTTP/1.1 200 OK\r\nContent-Type: text/turtle\r\nContent-Length: 5\r\n\r\nhelloXX".to_vec()).unwrap();
        assert_eq!((response.status, response.body.as_slice()), (200, &b"hello"[..]));
        assert_eq!(response.header("content-type"), Some("text/turtle"));
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n6;x=y\r\npedia \r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked.to_vec()).unwrap().body, b"Wikipedia ");
        assert_eq!(parse_response(b"HTTP/1.0 404 Not Found\r\n\r\nrien".to_vec()).unwrap().body, b"rien");
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\ncourt".to_vec()).is_err());
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWi".to_vec()).is_err());
        assert!(parse_response(b"SMTP ready\r\n\r\n".to_vec()).is_err());
        assert!(parse_response(b"HTTP/1.1 200 OK\r\n".to_vec()).is_err());
    }

    /// Serveur d'un seul échange : renvoie `response` et rend la requête reçue.
    fn serve_once(response: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            loop {
                let read = stream.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..read]);
                let Some(head_end) = find(&request, b"\r\n\r\n") else { continue };
                let head = String::from_utf8_lossy(&request[..head_end]).to_ascii_lowercase();
                let length = head
                    .split("\r\n")
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |value| value.trim().parse::<usize>().unwrap());
                if request.len() >= head_end + 4 + length {
                    break;
                }
            }
            // Le client peut cesser de lire une réponse qu'il juge trop longue.
            let _ = stream.write_all(response.as_bytes());
            String::from_utf8(request).unwrap()
        });
        (address, handle)
    }

    #[test]
    fn service_call_over_http() {
        let (address, server) = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: application/sparql-results+json\r\nConnection: close\r\n\r\n\
             {\"head\":{\"vars\":[\"x\"]},\"results\":{\"bindings\":[{\"x\":{\"type\":\"literal\",\"value\":\"chat\",\"xml:lang\":\"fr\"}}]}}",
        );
        let (variables, rows) = HttpService.call(&format!("{address}/sparql"), "SELECT * WHERE { ?x ?y ?z }").unwrap();
        assert_eq!(variables, ["x"]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0].as_ref().unwrap().to_string(), "\"chat\"@fr");
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /sparql HTTP/1.1\r\n"), "{request}");
        assert!(request.contains("Content-Type: application/sparql-query\r\n"));
        assert!(request.ends_with("\r\n\r\nSELECT * WHERE { ?x ?y ?z }"));
    }

    /// La réponse d'un service est décodée dans la mémoire qui reste à la requête, quelle
    /// que soit sa forme.
    #[test]
    fn service_responses_are_decoded_within_the_memory_left() {
        fn leak(body: String, media_type: &str) -> &'static str {
            let response =
                format!("HTTP/1.1 200 OK\r\nContent-Type: {media_type}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            Box::leak(response.into_boxed_str())
        }
        let call = |response: &'static str, memory_left: u64| {
            let (address, server) = serve_once(response);
            let outcome = HttpService.call_within(&format!("{address}/sparql"), "SELECT * WHERE { ?x ?y ?z }", memory_left);
            server.join().unwrap();
            outcome
        };
        // 2 000 solutions ordinaires : 110 Ko de texte, près de 500 Ko une fois décodées.
        let row = r#"{"x":{"type":"uri","value":"http://example.org/s"},"y":{"type":"literal","value":"valeur"}}"#;
        let plain = leak(
            format!(r#"{{"head":{{"vars":["x","y"]}},"results":{{"bindings":[{}]}}}}"#, vec![row; 2_000].join(",")),
            "application/sparql-results+json",
        );
        let (variables, rows) = call(plain, u64::MAX).ok().unwrap();
        assert_eq!((variables.len(), rows.len()), (2, 2_000));
        assert_eq!(call(plain, 4 << 20).ok().unwrap().1.len(), 2_000);
        // Texte lisible (moins de la moitié de la mémoire restante), solutions trop lourdes.
        assert!(matches!(call(plain, 400 << 10), Err(ServiceError::TooLarge)));
        // Texte déjà trop long : la lecture s'arrête avant la fin de la réponse.
        assert!(matches!(call(plain, 100 << 10), Err(ServiceError::TooLarge)));
        // Réponse de 150 Ko qui déclare 5 000 variables et 20 000 solutions vides : chaque
        // solution décodée est un vecteur de 5 000 cases (plusieurs gigaoctets en tout).
        let names: Vec<String> = (0..5_000).map(|i| format!("\"v{i}\"")).collect();
        let wide = leak(
            format!(r#"{{"head":{{"vars":[{}]}},"results":{{"bindings":[{}]}}}}"#, names.join(","), vec!["{}"; 20_000].join(",")),
            "application/sparql-results+json",
        );
        assert!(matches!(call(wide, 16 << 20), Err(ServiceError::TooLarge)));
        // En XML : 100 000 éléments de quatre octets hors de toute solution, que l'arbre
        // du document retient et qui en occupent près de deux cents chacun.
        let xml = leak(
            format!(
                "<sparql xmlns='http://www.w3.org/2005/sparql-results#'><head><variable name='x'/></head><results>\
                 <result><binding name='x'><uri>http://example.org/s</uri></binding></result>\
                 <extra>{}</extra></results></sparql>",
                "<e/>".repeat(100_000)
            ),
            "application/sparql-results+xml",
        );
        assert!(matches!(call(xml, 16 << 20), Err(ServiceError::TooLarge)));
        // Une réponse illisible reste un échec du service, non un manque de mémoire.
        let broken = leak(r#"{"head":{"vars":["x"]},"results":{"bindings":[{"x":"#.to_owned(), "application/sparql-results+json");
        assert!(matches!(call(broken, 16 << 20), Err(ServiceError::Failed(message)) if message.contains("illisible")));
    }

    /// Serveur d'un seul échange qui annonce puis envoie `length` octets d'espaces ; rend
    /// le nombre d'octets qu'il a réussi à écrire avant que le client ne ferme la connexion.
    fn serve_spaces(media_type: &'static str, length: usize) -> (String, std::thread::JoinHandle<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while find(&request, b"\r\n\r\n").is_none() {
                let read = stream.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..read]);
            }
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {media_type}\r\nContent-Length: {length}\r\n\r\n");
            stream.write_all(head.as_bytes()).unwrap();
            let chunk = [b' '; 64 << 10];
            let mut written = 0;
            while written < length && stream.write_all(&chunk).is_ok() {
                written += chunk.len();
            }
            written
        });
        (address, handle)
    }

    /// Une réponse plus longue que ce que la mémoire permet n'est pas lue jusqu'au bout :
    /// la lecture s'arrête un octet après la taille admise et la connexion est fermée,
    /// si bien que le serveur ne parvient pas à envoyer la suite (seuls partent les
    /// quelques mégaoctets que les tampons du système acceptent).
    #[test]
    fn oversized_responses_are_not_read_to_the_end() {
        const LENGTH: usize = 96 << 20;
        // SERVICE : le texte de la réponse ne peut occuper que la moitié de la mémoire restante.
        let (address, server) = serve_spaces("application/sparql-results+json", LENGTH);
        let outcome = HttpService.call_within(&format!("{address}/sparql"), "ASK {}", 2 << 20);
        assert!(matches!(outcome, Err(ServiceError::TooLarge)));
        let written = server.join().unwrap();
        assert!(written < LENGTH / 2, "{written} octets envoyés");
        // LOAD : le document ne peut dépasser la taille admise.
        let (address, server) = serve_spaces("text/turtle", LENGTH);
        let loader = DocumentLoader { allow_files: false, allow_network: true };
        assert!(matches!(loader.load_within(&format!("{address}/doc.ttl"), 1 << 20), Err(LoadError::TooLarge)));
        let written = server.join().unwrap();
        assert!(written < LENGTH / 2, "{written} octets envoyés");
        // Appel direct : la limite compte les en-têtes.
        let (address, server) = serve_spaces("text/plain", LENGTH);
        assert!(matches!(http_request_within("GET", &address, &[], None, 4096), Err(HttpFailure::TooLarge(4096))));
        assert!(server.join().unwrap() < LENGTH / 2);
    }

    #[test]
    fn service_failure_is_reported() {
        let (address, server) = serve_once("HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n");
        assert!(HttpService.call(&address, "ASK {}").unwrap_err().contains("500"));
        server.join().unwrap();
    }

    #[test]
    fn load_over_http_follows_redirects() {
        let (final_address, final_server) =
            serve_once("HTTP/1.1 200 OK\r\nContent-Type: text/turtle; charset=utf-8\r\nContent-Length: 13\r\n\r\n<a> <b> <c> .");
        let redirect: &'static str =
            Box::leak(format!("HTTP/1.1 302 Found\r\nLocation: {final_address}/doc\r\nContent-Length: 0\r\n\r\n").into_boxed_str());
        let (address, server) = serve_once(redirect);
        let loader = DocumentLoader { allow_files: false, allow_network: true };
        let document = loader.load(&format!("{address}/ancien")).ok().unwrap();
        assert_eq!((document.format, document.content.as_str()), (RdfFormat::Turtle, "<a> <b> <c> ."));
        assert!(server.join().unwrap().starts_with("GET /ancien HTTP/1.1\r\n"));
        assert!(final_server.join().unwrap().starts_with("GET /doc HTTP/1.1\r\n"));
    }

    #[test]
    fn loading_is_denied_by_default() {
        let loader = DocumentLoader { allow_files: false, allow_network: false };
        assert!(loader.load("file:///etc/hosts").err().unwrap().contains("autorisé"));
        assert!(loader.load("http://127.0.0.1:1/x.ttl").err().unwrap().contains("autorisé"));
        assert!(loader.load("ftp://example.org/x.ttl").is_err());
    }
}
