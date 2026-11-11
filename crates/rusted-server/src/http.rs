//! HTTP/1.1, le strict nécessaire : lecture des requêtes, écriture des réponses,
//! types de média, formulaires.
//!
//! L'analyse est volontairement stricte : toute requête ambiguë (longueur déclarée
//! deux fois, en-tête mal formé, codage de transfert inconnu) est refusée plutôt
//! qu'interprétée, et chaque taille est bornée.

use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

/// Échec du traitement d'une requête : code d'état et message destiné au client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError {
    pub status: u16,
    pub message: String,
}

impl HttpError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self { status, message: message.into() }
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.status, self.message)
    }
}

/// Version du protocole annoncée par le client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    Http10,
    Http11,
}

/// Ligne de requête et en-têtes.
#[derive(Debug, Clone)]
pub struct Head {
    pub method: String,
    /// Chemin tel que reçu (encodé), sans la chaîne de requête.
    pub path: String,
    /// Chaîne de requête telle que reçue, sans le « ? » ; vide si absente.
    pub query: String,
    pub version: Version,
    /// En-têtes, noms en minuscules, dans l'ordre de réception.
    pub headers: Vec<(String, String)>,
}

impl Head {
    /// Première valeur de l'en-tête `name` (en minuscules).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Toutes les valeurs de l'en-tête `name` (en minuscules).
    pub fn header_values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers.iter().filter(move |(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Vrai si le client demande la fermeture de la connexion après la réponse.
    pub fn wants_close(&self) -> bool {
        let token = |wanted: &str| {
            self.header_values("connection")
                .flat_map(|value| value.split(','))
                .any(|item| item.trim().eq_ignore_ascii_case(wanted))
        };
        match self.version {
            Version::Http11 => token("close"),
            Version::Http10 => !token("keep-alive"),
        }
    }
}

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// Lit une ligne (terminée par LF, CR facultatif) d'au plus `limit` octets, sans son
/// terminateur. `Ok(None)` : fin du flux avant le premier octet.
fn read_line(reader: &mut dyn BufRead, limit: usize, line: &mut Vec<u8>) -> Result<Option<()>, HttpError> {
    line.clear();
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_error(&error)),
        };
        if available.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(HttpError::new(400, "requête interrompue"))
            };
        }
        let (taken, complete) = match available.iter().position(|&byte| byte == b'\n') {
            Some(position) => (position + 1, true),
            None => (available.len(), false),
        };
        if line.len() + taken > limit + 2 {
            return Err(HttpError::new(431, "ligne de requête ou en-tête trop long"));
        }
        line.extend_from_slice(&available[..taken]);
        reader.consume(taken);
        if complete {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(()));
        }
    }
}

/// Code d'état correspondant à une erreur de lecture du flux.
fn io_error(error: &io::Error) -> HttpError {
    match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => HttpError::new(408, "délai de lecture dépassé"),
        _ => HttpError::new(400, "lecture de la requête impossible"),
    }
}

/// Lit la ligne de requête et les en-têtes ; `Ok(None)` si le client a fermé la
/// connexion avant d'envoyer une requête. `max_bytes` borne la taille de l'ensemble.
pub fn read_head(reader: &mut dyn BufRead, max_bytes: usize) -> Result<Option<Head>, HttpError> {
    let mut budget = max_bytes;
    let mut line = Vec::new();
    // Les lignes vides qui précèdent la requête sont ignorées (RFC 9112, § 2.2).
    let mut blank_lines = 0;
    loop {
        if read_line(reader, budget, &mut line)?.is_none() {
            return Ok(None);
        }
        if !line.is_empty() {
            break;
        }
        blank_lines += 1;
        if blank_lines > 4 {
            return Err(HttpError::new(400, "ligne de requête attendue"));
        }
    }
    budget = budget.saturating_sub(line.len() + 2);
    let request_line = std::str::from_utf8(&line).map_err(|_| HttpError::new(400, "ligne de requête invalide"))?;
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(HttpError::new(400, "ligne de requête invalide"));
    };
    if method.is_empty() || !method.bytes().all(is_token_char) {
        return Err(HttpError::new(400, "méthode invalide"));
    }
    let version = match version {
        "HTTP/1.1" => Version::Http11,
        "HTTP/1.0" => Version::Http10,
        other if other.starts_with("HTTP/") => return Err(HttpError::new(505, "version de HTTP non prise en charge")),
        _ => return Err(HttpError::new(400, "ligne de requête invalide")),
    };
    if target.is_empty() || target.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
        return Err(HttpError::new(400, "cible de la requête invalide"));
    }
    // Forme absolue (`http://hôte/chemin`) : l'autorité est celle de `Host`.
    let mut authority = None;
    let target = match target.strip_prefix("http://").or_else(|| target.strip_prefix("https://")) {
        Some(rest) => {
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            authority = Some(rest[..end].to_owned());
            if rest[end..].starts_with('/') { rest[end..].to_owned() } else { format!("/{}", &rest[end..]) }
        }
        None => target.to_owned(),
    };
    if !(target.starts_with('/') || target == "*") {
        return Err(HttpError::new(400, "cible de la requête invalide"));
    }
    let target = target.split('#').next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let method = method.to_owned();
    let (path, query) = (path.to_owned(), query.to_owned());

    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        if read_line(reader, budget, &mut line)?.is_none() {
            return Err(HttpError::new(400, "requête interrompue"));
        }
        if line.is_empty() {
            break;
        }
        budget = budget.checked_sub(line.len() + 2).ok_or_else(|| HttpError::new(431, "en-têtes trop volumineux"))?;
        if headers.len() >= 128 {
            return Err(HttpError::new(431, "trop d'en-têtes"));
        }
        // Le repliement de ligne est obsolète et source d'ambiguïtés : refusé.
        if line[0] == b' ' || line[0] == b'\t' {
            return Err(HttpError::new(400, "en-tête replié sur plusieurs lignes"));
        }
        let Some(colon) = line.iter().position(|&byte| byte == b':') else {
            return Err(HttpError::new(400, "en-tête sans « : »"));
        };
        let name = &line[..colon];
        if name.is_empty() || !name.iter().copied().all(is_token_char) {
            return Err(HttpError::new(400, "nom d'en-tête invalide"));
        }
        let value = &line[colon + 1..];
        if value.iter().any(|&byte| (byte < b' ' && byte != b'\t') || byte == 0x7f) {
            return Err(HttpError::new(400, "valeur d'en-tête invalide"));
        }
        let name = String::from_utf8_lossy(name).to_ascii_lowercase();
        let value = String::from_utf8_lossy(value).trim_matches([' ', '\t']).to_owned();
        headers.push((name, value));
    }
    let mut head = Head { method, path, query, version, headers };
    if let Some(authority) = authority {
        head.headers.retain(|(name, _)| name != "host");
        head.headers.push(("host".to_owned(), authority));
    }
    if head.header_values("host").count() > 1 {
        return Err(HttpError::new(400, "plusieurs en-têtes Host"));
    }
    if head.version == Version::Http11 && head.header("host").is_none() {
        return Err(HttpError::new(400, "en-tête Host manquant"));
    }
    Ok(Some(head))
}

/// Cadrage du corps d'une requête.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// Pas de corps.
    None,
    /// Corps de longueur déclarée.
    Length(u64),
    /// Corps découpé en morceaux (`Transfer-Encoding: chunked`).
    Chunked,
}

/// Détermine le cadrage du corps d'après les en-têtes.
pub fn framing(head: &Head) -> Result<Framing, HttpError> {
    let mut encodings = head.header_values("transfer-encoding").peekable();
    let has_length = head.header("content-length").is_some();
    if encodings.peek().is_some() {
        // Deux indications de longueur : terrain des attaques par désynchronisation.
        if has_length {
            return Err(HttpError::new(400, "Content-Length et Transfer-Encoding présents ensemble"));
        }
        if head.version == Version::Http10 {
            return Err(HttpError::new(400, "Transfer-Encoding n'existe pas en HTTP/1.0"));
        }
        let all: Vec<&str> = encodings.collect();
        if all.len() != 1 || !all[0].trim().eq_ignore_ascii_case("chunked") {
            return Err(HttpError::new(501, "codage de transfert non pris en charge"));
        }
        return Ok(Framing::Chunked);
    }
    let mut length: Option<u64> = None;
    for value in head.header_values("content-length").flat_map(|value| value.split(',')) {
        let value = value.trim();
        if value.is_empty() || value.len() > 19 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(HttpError::new(400, "Content-Length invalide"));
        }
        let parsed: u64 = value.parse().map_err(|_| HttpError::new(400, "Content-Length invalide"))?;
        if length.is_some_and(|previous| previous != parsed) {
            return Err(HttpError::new(400, "Content-Length contradictoires"));
        }
        length = Some(parsed);
    }
    Ok(match length {
        None | Some(0) => Framing::None,
        Some(length) => Framing::Length(length),
    })
}

/// Raison de l'échec de la lecture d'un corps (portée par une `io::Error`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyError {
    /// Le corps dépasse la taille admise.
    TooLarge,
    /// Le découpage en morceaux est mal formé, ou le corps est tronqué.
    Malformed,
}

impl fmt::Display for BodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BodyError::TooLarge => "corps de requête trop volumineux",
            BodyError::Malformed => "corps de requête mal formé ou tronqué",
        })
    }
}

impl std::error::Error for BodyError {}

fn body_error(error: BodyError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// Code d'état et message correspondant à une erreur de lecture du corps.
pub fn body_failure(error: &io::Error) -> HttpError {
    match error.get_ref().and_then(|inner| inner.downcast_ref::<BodyError>()) {
        Some(BodyError::TooLarge) => HttpError::new(413, BodyError::TooLarge.to_string()),
        Some(BodyError::Malformed) => HttpError::new(400, BodyError::Malformed.to_string()),
        None => match error.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => HttpError::new(408, "délai de lecture dépassé"),
            _ => HttpError::new(400, "lecture du corps de la requête impossible"),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyState {
    Done,
    Length(u64),
    /// Avant la ligne de taille d'un morceau.
    ChunkSize,
    /// Dans les données d'un morceau.
    ChunkData(u64),
    /// Avant la fin de ligne qui suit les données d'un morceau.
    ChunkEnd,
    Failed,
}

/// Corps d'une requête, lu au fil de l'eau.
pub struct Body<'a> {
    reader: &'a mut dyn BufRead,
    state: BodyState,
    /// Octets de corps encore admis.
    allowance: u64,
    /// Flux où écrire « 100 Continue » avant la première lecture, si le client l'attend.
    continue_to: Option<&'a mut dyn Write>,
}

impl<'a> Body<'a> {
    /// `limit` borne la taille du corps ; une longueur déclarée supérieure doit avoir
    /// été refusée auparavant.
    pub fn new(reader: &'a mut dyn BufRead, framing: Framing, limit: u64) -> Self {
        let state = match framing {
            Framing::None => BodyState::Done,
            Framing::Length(length) => BodyState::Length(length),
            Framing::Chunked => BodyState::ChunkSize,
        };
        Self { reader, state, allowance: limit, continue_to: None }
    }

    /// Abaisse à `limit` octets la taille admise pour ce qui reste du corps. Échoue
    /// d'emblée si la longueur déclarée la dépasse ; un corps envoyé par morceaux
    /// échouera à la lecture, une fois la limite franchie.
    pub fn restrict(&mut self, limit: u64) -> io::Result<()> {
        self.allowance = self.allowance.min(limit);
        match self.state {
            BodyState::Length(length) if length > self.allowance => self.fail(BodyError::TooLarge),
            _ => Ok(()),
        }
    }

    /// Le client attend « 100 Continue » avant d'envoyer le corps.
    pub fn expect_continue(mut self, stream: &'a mut dyn Write) -> Self {
        if self.state != BodyState::Done {
            self.continue_to = Some(stream);
        }
        self
    }

    /// Vrai si le corps a été lu en entier (ou s'il n'y en a pas).
    pub fn is_done(&self) -> bool {
        self.state == BodyState::Done
    }

    /// Vrai si la requête n'a pas de corps.
    pub fn is_empty(&self) -> bool {
        self.state == BodyState::Done
    }

    /// Longueur déclarée du corps restant à lire, si elle est connue.
    pub fn declared_length(&self) -> Option<u64> {
        match self.state {
            BodyState::Done => Some(0),
            BodyState::Length(length) => Some(length),
            _ => None,
        }
    }

    /// Lit et écarte le reste du corps, s'il tient en `max` octets ; renvoie `true` si
    /// la connexion peut servir à la requête suivante.
    pub fn drain(&mut self, max: u64) -> bool {
        // Un client qui attend encore « 100 Continue » n'a rien envoyé : la connexion
        // est désynchronisée.
        if self.continue_to.is_some() {
            return false;
        }
        let mut buffer = [0u8; 8192];
        let mut drained = 0u64;
        while !self.is_done() {
            match self.read(&mut buffer) {
                Ok(0) | Err(_) => return false,
                Ok(read) => {
                    drained += read as u64;
                    if drained > max {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Lit le corps en entier.
    pub fn read_all(&mut self) -> io::Result<Vec<u8>> {
        let mut content = Vec::new();
        if let BodyState::Length(length) = self.state {
            content.reserve(length.min(1 << 20) as usize);
        }
        self.read_to_end(&mut content)?;
        Ok(content)
    }

    fn fail<T>(&mut self, error: BodyError) -> io::Result<T> {
        self.state = BodyState::Failed;
        Err(body_error(error))
    }

    fn line(&mut self, line: &mut Vec<u8>) -> io::Result<()> {
        match read_line(self.reader, 1024, line) {
            Ok(Some(())) => Ok(()),
            Ok(None) => self.fail(BodyError::Malformed),
            Err(error) if error.status == 408 => {
                self.state = BodyState::Failed;
                Err(io::Error::new(io::ErrorKind::TimedOut, "délai de lecture dépassé"))
            }
            Err(_) => self.fail(BodyError::Malformed),
        }
    }

    fn read_data(&mut self, buffer: &mut [u8], remaining: u64) -> io::Result<usize> {
        let wanted = buffer.len().min(usize::try_from(remaining).unwrap_or(usize::MAX));
        let read = loop {
            match self.reader.read(&mut buffer[..wanted]) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                other => break other,
            }
        };
        match read {
            Ok(0) => self.fail(BodyError::Malformed),
            Ok(read) => {
                if read as u64 > self.allowance {
                    return self.fail(BodyError::TooLarge);
                }
                self.allowance -= read as u64;
                Ok(read)
            }
            Err(error) => {
                self.state = BodyState::Failed;
                Err(error)
            }
        }
    }
}

impl Read for Body<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if let Some(stream) = self.continue_to.take() {
            stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            stream.flush()?;
        }
        let mut line = Vec::new();
        loop {
            match self.state {
                BodyState::Done => return Ok(0),
                BodyState::Failed => return Err(body_error(BodyError::Malformed)),
                BodyState::Length(remaining) => {
                    let read = self.read_data(buffer, remaining)?;
                    let remaining = remaining - read as u64;
                    self.state = if remaining == 0 { BodyState::Done } else { BodyState::Length(remaining) };
                    return Ok(read);
                }
                BodyState::ChunkSize => {
                    self.line(&mut line)?;
                    // Les extensions de morceau (« ;nom=valeur ») sont ignorées.
                    let digits = line.split(|&byte| byte == b';').next().unwrap_or_default().trim_ascii();
                    if digits.is_empty() || digits.len() > 16 || !digits.iter().all(u8::is_ascii_hexdigit) {
                        return self.fail(BodyError::Malformed);
                    }
                    let size = digits.iter().fold(0u64, |size, &digit| {
                        size * 16 + u64::from((digit as char).to_digit(16).unwrap_or(0))
                    });
                    if size == 0 {
                        // En-têtes de fin, ignorés, jusqu'à la ligne vide.
                        let mut trailer_bytes = 0;
                        loop {
                            self.line(&mut line)?;
                            if line.is_empty() {
                                break;
                            }
                            trailer_bytes += line.len();
                            if trailer_bytes > 8192 {
                                return self.fail(BodyError::Malformed);
                            }
                        }
                        self.state = BodyState::Done;
                        return Ok(0);
                    }
                    if size > self.allowance {
                        return self.fail(BodyError::TooLarge);
                    }
                    self.state = BodyState::ChunkData(size);
                }
                BodyState::ChunkData(remaining) => {
                    let read = self.read_data(buffer, remaining)?;
                    let remaining = remaining - read as u64;
                    self.state = if remaining == 0 { BodyState::ChunkEnd } else { BodyState::ChunkData(remaining) };
                    return Ok(read);
                }
                BodyState::ChunkEnd => {
                    self.line(&mut line)?;
                    if !line.is_empty() {
                        return self.fail(BodyError::Malformed);
                    }
                    self.state = BodyState::ChunkSize;
                }
            }
        }
    }
}

// ----- réponses ------------------------------------------------------------------

/// Libellé d'un code d'état.
pub fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        411 => "Length Required",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        417 => "Expectation Failed",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "",
    }
}

/// Date au format des en-têtes HTTP (`Sun, 06 Nov 1994 08:49:37 GMT`).
pub fn http_date(time: SystemTime) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs());
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Date civile à partir du nombre de jours (algorithme de H. Hinnant).
    let shifted = days + 719_468;
    let (era, day_of_era) = (shifted / 146_097, shifted % 146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        DAYS[((days + 4) % 7) as usize],
        day,
        MONTHS[(month - 1) as usize],
        year,
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Réponse tenue en mémoire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl Response {
    /// Réponse sans corps.
    pub fn empty(status: u16) -> Self {
        Self { status, headers: Vec::new(), body: Vec::new() }
    }

    /// Réponse en texte brut.
    pub fn text(status: u16, message: impl Into<String>) -> Self {
        let mut body = message.into().into_bytes();
        body.push(b'\n');
        Self { status, headers: vec![("Content-Type", "text/plain; charset=utf-8".to_owned())], body }
    }

    pub fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

impl From<HttpError> for Response {
    fn from(error: HttpError) -> Self {
        Response::text(error.status, error.message)
    }
}

/// Écrit la réponse à une requête sur la connexion.
pub struct Responder<'a> {
    stream: &'a mut (dyn Write + Send),
    version: Version,
    /// Requête `HEAD` : les en-têtes seuls sont envoyés.
    head_only: bool,
    /// Vrai si la connexion peut servir à d'autres requêtes après cette réponse.
    keep_alive: bool,
    /// En-têtes ajoutés à toute réponse.
    common: Vec<(&'static str, String)>,
    status: Option<u16>,
    bytes: u64,
    /// Une réponse a été commencée et n'a pas pu être menée à terme.
    broken: bool,
}

/// Taille à partir de laquelle une réponse en flux commence à être envoyée.
const STREAM_THRESHOLD: usize = 64 << 10;
/// Taille des morceaux d'une réponse en flux.
const CHUNK_SIZE: usize = 32 << 10;

impl<'a> Responder<'a> {
    pub fn new(
        stream: &'a mut (dyn Write + Send),
        head: &Head,
        keep_alive: bool,
        common: Vec<(&'static str, String)>,
    ) -> Self {
        Self {
            stream,
            version: head.version,
            head_only: head.method == "HEAD",
            keep_alive: keep_alive && !head.wants_close(),
            common,
            status: None,
            bytes: 0,
            broken: false,
        }
    }

    /// Code d'état de la réponse envoyée, s'il y en a une.
    pub fn status(&self) -> Option<u16> {
        self.status
    }

    /// Octets de corps envoyés.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Vrai si la connexion peut être réutilisée.
    pub fn keep_alive(&self) -> bool {
        self.keep_alive && !self.broken && self.status.is_some()
    }

    /// Demande la fermeture de la connexion après la réponse.
    pub fn close(&mut self) {
        self.keep_alive = false;
    }

    fn write_head(&mut self, status: u16, headers: &[(&'static str, String)], framing: &str) -> io::Result<()> {
        let mut head = format!("HTTP/1.1 {status} {}\r\nDate: {}\r\n", reason(status), http_date(SystemTime::now()));
        for (name, value) in self.common.iter().chain(headers) {
            // Une valeur contenant un saut de ligne falsifierait la réponse.
            if value.bytes().any(|byte| byte == b'\r' || byte == b'\n') {
                continue;
            }
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        head.push_str(framing);
        if !self.keep_alive {
            head.push_str("Connection: close\r\n");
        }
        head.push_str("\r\n");
        self.status = Some(status);
        self.stream.write_all(head.as_bytes())
    }

    /// Envoie une réponse tenue en mémoire.
    pub fn send(&mut self, response: Response) -> io::Result<()> {
        if self.status.is_some() {
            return Ok(());
        }
        let bodiless = matches!(response.status, 100..=199 | 204 | 304);
        let framing = if bodiless {
            String::new()
        } else if self.head_only && response.body.is_empty() {
            // Réponse à HEAD : la longueur du corps correspondant n'est pas connue.
            String::new()
        } else {
            format!("Content-Length: {}\r\n", response.body.len())
        };
        let result = self.write_head(response.status, &response.headers, &framing).and_then(|()| {
            if !bodiless && !self.head_only {
                self.bytes += response.body.len() as u64;
                self.stream.write_all(&response.body)?;
            }
            self.stream.flush()
        });
        if result.is_err() {
            self.broken = true;
        }
        result
    }

    /// Commence une réponse dont le corps est produit au fil de l'eau.
    ///
    /// Rien n'est envoyé tant que le corps tient en mémoire tampon : si sa production
    /// échoue d'ici là, [`BodyWriter::discard`] permet de répondre par une erreur. Au-delà,
    /// la réponse part par morceaux ; un échec ne peut alors plus être signalé qu'en
    /// coupant la connexion, la réponse restant visiblement incomplète.
    pub fn stream<'r>(&'r mut self, status: u16, headers: Vec<(&'static str, String)>) -> BodyWriter<'r, 'a> {
        BodyWriter { responder: self, status, headers, buffer: Vec::new(), committed: false, finished: false }
    }
}

/// Corps d'une réponse en flux (voir [`Responder::stream`]).
pub struct BodyWriter<'r, 'a> {
    responder: &'r mut Responder<'a>,
    status: u16,
    headers: Vec<(&'static str, String)>,
    buffer: Vec<u8>,
    committed: bool,
    finished: bool,
}

impl BodyWriter<'_, '_> {
    /// Vrai si le début de la réponse est déjà parti.
    pub fn is_committed(&self) -> bool {
        self.committed
    }

    fn chunked(&self) -> bool {
        self.responder.version == Version::Http11
    }

    fn commit(&mut self) -> io::Result<()> {
        self.committed = true;
        let headers = std::mem::take(&mut self.headers);
        let framing = if self.chunked() {
            "Transfer-Encoding: chunked\r\n"
        } else {
            // HTTP/1.0 : la fin du corps est la fermeture de la connexion.
            self.responder.keep_alive = false;
            ""
        };
        self.responder.write_head(self.status, &headers, framing)
    }

    fn send_buffer(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let responder = &mut *self.responder;
        responder.bytes += self.buffer.len() as u64;
        if !responder.head_only {
            if responder.version == Version::Http11 {
                write!(responder.stream, "{:x}\r\n", self.buffer.len())?;
                responder.stream.write_all(&self.buffer)?;
                responder.stream.write_all(b"\r\n")?;
            } else {
                responder.stream.write_all(&self.buffer)?;
            }
        }
        self.buffer.clear();
        Ok(())
    }

    /// Termine la réponse.
    pub fn finish(mut self) -> io::Result<()> {
        self.finished = true;
        let result = if self.committed {
            self.send_buffer().and_then(|()| {
                if self.chunked() && !self.responder.head_only {
                    self.responder.stream.write_all(b"0\r\n\r\n")?;
                }
                self.responder.stream.flush()
            })
        } else {
            // Le corps entier tient en mémoire : réponse de longueur connue.
            let response =
                Response { status: self.status, headers: std::mem::take(&mut self.headers), body: std::mem::take(&mut self.buffer) };
            self.responder.send(response)
        };
        if result.is_err() {
            self.responder.broken = true;
        }
        result
    }

    /// Abandonne la réponse. Renvoie `true` si rien n'était parti : l'appelant peut
    /// alors envoyer une réponse d'erreur. Sinon la connexion sera coupée.
    pub fn discard(mut self) -> bool {
        self.finished = true;
        if self.committed {
            self.responder.broken = true;
        }
        !self.committed
    }
}

impl Write for BodyWriter<'_, '_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(data);
        let threshold = if self.committed { CHUNK_SIZE } else { STREAM_THRESHOLD };
        if self.buffer.len() >= threshold {
            let result = (|| {
                if !self.committed {
                    self.commit()?;
                }
                self.send_buffer()
            })();
            if result.is_err() {
                self.responder.broken = true;
            }
            result?;
        }
        Ok(data.len())
    }

    /// Sans effet : les données partent quand la mémoire tampon est pleine ou à la fin
    /// de la réponse.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for BodyWriter<'_, '_> {
    fn drop(&mut self) {
        if !self.finished && self.committed {
            self.responder.broken = true;
        }
    }
}

// ----- types de média, formulaires -------------------------------------------------

/// Décode les séquences `%XX` ; avec `form`, « + » vaut une espace.
pub fn percent_decode(input: &str, form: bool) -> Result<String, HttpError> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                let hex = bytes.get(index + 1..index + 3).and_then(|pair| std::str::from_utf8(pair).ok());
                let value = hex.filter(|pair| pair.bytes().all(|byte| byte.is_ascii_hexdigit()));
                let Some(value) = value.and_then(|pair| u8::from_str_radix(pair, 16).ok()) else {
                    return Err(HttpError::new(400, "séquence « % » invalide"));
                };
                decoded.push(value);
                index += 3;
            }
            b'+' if form => {
                decoded.push(b' ');
                index += 1;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).map_err(|_| HttpError::new(400, "paramètre qui n'est pas de l'UTF-8"))
}

/// Paramètres d'une chaîne de requête ou d'un corps `application/x-www-form-urlencoded`.
pub fn parse_form(input: &str) -> Result<Vec<(String, String)>, HttpError> {
    let mut parameters = Vec::new();
    for pair in input.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        parameters.push((percent_decode(name, true)?, percent_decode(value, true)?));
    }
    Ok(parameters)
}

/// Type de média et ses paramètres.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaType {
    /// `type/sous-type`, en minuscules.
    pub essence: String,
    /// Paramètres, noms en minuscules.
    pub parameters: Vec<(String, String)>,
}

impl MediaType {
    /// Analyse une valeur de `Content-Type` ou un élément de `Accept`.
    pub fn parse(value: &str) -> Option<MediaType> {
        let mut parts = split_unquoted(value, ';').into_iter();
        let essence = parts.next()?.trim().to_ascii_lowercase();
        let (kind, subtype) = essence.split_once('/')?;
        if kind.is_empty() || subtype.is_empty() || !essence.bytes().all(|byte| is_token_char(byte) || byte == b'/') {
            return None;
        }
        let mut parameters = Vec::new();
        for part in parts {
            let Some((name, value)) = part.split_once('=') else { continue };
            let value = value.trim();
            let value = match value.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) {
                Some(quoted) => quoted.replace("\\\"", "\"").replace("\\\\", "\\"),
                None => value.to_owned(),
            };
            parameters.push((name.trim().to_ascii_lowercase(), value));
        }
        Some(MediaType { essence, parameters })
    }

    pub fn parameter(&self, name: &str) -> Option<&str> {
        self.parameters.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Vrai si le jeu de caractères déclaré, s'il y en a un, est UTF-8.
    pub fn is_utf8(&self) -> bool {
        self.parameter("charset").is_none_or(|charset| charset.eq_ignore_ascii_case("utf-8") || charset.eq_ignore_ascii_case("utf8"))
    }
}

/// Découpe `value` sur `separator`, hors des chaînes entre guillemets.
fn split_unquoted(value: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (index, c) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == separator && !quoted {
            parts.push(&value[start..index]);
            start = index + c.len_utf8();
        }
    }
    parts.push(&value[start..]);
    parts
}

/// Négociation de contenu : parmi `offers` (valeur et types de média qui la désignent,
/// par ordre de préférence du serveur), celle que l'en-tête `Accept` préfère. Sans
/// en-tête, la première offre ; `None` si aucune n'est acceptable.
///
/// Le premier type de chaque offre est celui que portera la réponse : lui seul répond
/// aux plages génériques (`text/*`, `*/*`). Les suivants sont des synonymes, reconnus
/// quand ils sont demandés nommément.
pub fn negotiate<T: Copy>(accept: Option<&str>, offers: &[(T, &[&str])]) -> Option<T> {
    let accept = accept.map(str::trim).filter(|accept| !accept.is_empty());
    let Some(accept) = accept else { return offers.first().map(|(value, _)| *value) };
    // Plages acceptées : (type, sous-type, qualité).
    let mut ranges: Vec<(String, String, f32)> = Vec::new();
    for item in split_unquoted(accept, ',') {
        let Some(media) = MediaType::parse(item) else { continue };
        let quality = match media.parameter("q") {
            None => 1.0,
            Some(q) => match q.trim().parse::<f32>() {
                Ok(q) if (0.0..=1.0).contains(&q) => q,
                _ => continue,
            },
        };
        let (kind, subtype) = media.essence.split_once('/').unwrap_or(("*", "*"));
        ranges.push((kind.to_owned(), subtype.to_owned(), quality));
    }
    // Qualité d'un type : celle de la plage la plus précise qui le couvre.
    let quality_of = |media_type: &str, synonym: bool| -> f32 {
        let (kind, subtype) = media_type.split_once('/').unwrap_or((media_type, ""));
        let mut best: Option<(u8, f32)> = None;
        for (range_kind, range_subtype, quality) in &ranges {
            let precision = if range_kind == kind && range_subtype == subtype {
                3
            } else if synonym {
                continue;
            } else if range_kind == kind && range_subtype == "*" {
                2
            } else if range_kind == "*" && range_subtype == "*" {
                1
            } else {
                continue;
            };
            if best.is_none_or(|(known, _)| precision > known) {
                best = Some((precision, *quality));
            }
        }
        best.map_or(0.0, |(_, quality)| quality)
    };
    let mut chosen: Option<(T, f32)> = None;
    for (value, media_types) in offers {
        let quality = media_types
            .iter()
            .enumerate()
            .map(|(index, media_type)| quality_of(media_type, index > 0))
            .fold(0.0, f32::max);
        if quality > 0.0 && chosen.is_none_or(|(_, best)| quality > best) {
            chosen = Some((*value, quality));
        }
    }
    chosen.map(|(value, _)| value)
}

/// Partie d'un corps `multipart/form-data`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part<'a> {
    pub content_type: Option<String>,
    pub filename: Option<String>,
    pub content: &'a [u8],
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() || from > haystack.len() - needle.len() {
        return None;
    }
    haystack[from..].windows(needle.len()).position(|window| window == needle).map(|position| position + from)
}

/// Découpe un corps `multipart/form-data` en ses parties.
pub fn parse_multipart<'a>(body: &'a [u8], boundary: &str) -> Result<Vec<Part<'a>>, HttpError> {
    let malformed = || HttpError::new(400, "corps multipart/form-data mal formé");
    if boundary.is_empty() || boundary.len() > 70 {
        return Err(HttpError::new(400, "délimiteur multipart invalide"));
    }
    let delimiter = format!("--{boundary}");
    let delimiter = delimiter.as_bytes();
    let mut parts = Vec::new();
    // Le premier délimiteur ouvre la première partie ; ce qui le précède est ignoré.
    let mut position = match body.starts_with(delimiter) {
        true => delimiter.len(),
        false => find(body, &[b"\n", delimiter].concat(), 0).ok_or_else(malformed)? + 1 + delimiter.len(),
    };
    loop {
        if body[position..].starts_with(b"--") {
            return Ok(parts);
        }
        // Fin de la ligne du délimiteur.
        let line_end = find(body, b"\n", position).ok_or_else(malformed)?;
        if !body[position..line_end].iter().all(|byte| matches!(byte, b' ' | b'\t' | b'\r')) {
            return Err(malformed());
        }
        position = line_end + 1;
        // En-têtes de la partie, jusqu'à la ligne vide.
        let (mut content_type, mut filename) = (None, None);
        loop {
            let line_end = find(body, b"\n", position).ok_or_else(malformed)?;
            let line = body[position..line_end].strip_suffix(b"\r").unwrap_or(&body[position..line_end]);
            position = line_end + 1;
            if line.is_empty() {
                break;
            }
            let line = String::from_utf8_lossy(line);
            let Some((name, value)) = line.split_once(':') else { return Err(malformed()) };
            match name.trim().to_ascii_lowercase().as_str() {
                "content-type" => content_type = Some(value.trim().to_owned()),
                "content-disposition" => {
                    // `form-data; name="…"; filename="…"` se lit comme un type de média.
                    filename = MediaType::parse(&format!("x/{}", value.trim()))
                        .and_then(|disposition| disposition.parameter("filename").map(str::to_owned));
                }
                _ => {}
            }
        }
        // Contenu, jusqu'au délimiteur suivant (précédé d'une fin de ligne).
        let next = find(body, &[b"\n", delimiter].concat(), position.saturating_sub(1)).ok_or_else(malformed)?;
        let content_end = if next >= position && next > 0 && body[next - 1] == b'\r' { next - 1 } else { next };
        let content = if content_end >= position { &body[position..content_end] } else { &body[position..position] };
        parts.push(Part { content_type, filename, content });
        if parts.len() > 1024 {
            return Err(HttpError::new(400, "trop de parties dans le corps multipart/form-data"));
        }
        position = next + 1 + delimiter.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn head(text: &str) -> Result<Option<Head>, HttpError> {
        read_head(&mut Cursor::new(text.as_bytes().to_vec()), 4096)
    }

    #[test]
    fn request_heads() {
        let parsed = head("\r\nGET /sparql?query=ASK%20%7B%7D&x=1 HTTP/1.1\r\nHost: example.org:8080\r\nAccept:  text/turtle \r\nX-A: 1\r\nx-a: 2\r\n\r\n")
            .unwrap()
            .unwrap();
        assert_eq!(
            (parsed.method.as_str(), parsed.path.as_str(), parsed.query.as_str()),
            ("GET", "/sparql", "query=ASK%20%7B%7D&x=1")
        );
        assert_eq!(parsed.version, Version::Http11);
        assert_eq!(parsed.header("accept"), Some("text/turtle"));
        assert_eq!(parsed.header_values("x-a").collect::<Vec<_>>(), ["1", "2"]);
        assert!(!parsed.wants_close());
        // Fins de ligne nues, forme absolue, HTTP/1.0.
        let parsed = head("POST http://h.example/a/b?c#d HTTP/1.0\nConnection: Keep-Alive\n\n").unwrap().unwrap();
        assert_eq!((parsed.path.as_str(), parsed.query.as_str()), ("/a/b", "c"));
        assert_eq!(parsed.header("host"), Some("h.example"));
        assert!(!parsed.wants_close());
        assert!(head("GET / HTTP/1.0\r\n\r\n").unwrap().unwrap().wants_close());
        assert!(head("GET / HTTP/1.1\r\nHost: a\r\nConnection: foo, Close\r\n\r\n").unwrap().unwrap().wants_close());
        assert_eq!(head("OPTIONS * HTTP/1.1\r\nHost: a\r\n\r\n").unwrap().unwrap().path, "*");
        // Connexion fermée sans requête.
        assert!(head("").unwrap().is_none());
        assert!(head("\r\n").unwrap().is_none());
    }

    #[test]
    fn malformed_heads_are_rejected() {
        let status = |text: &str| head(text).unwrap_err().status;
        assert_eq!(status("GET /\r\n\r\n"), 400);
        assert_eq!(status("GET / HTTP/2.0\r\nHost: a\r\n\r\n"), 505);
        assert_eq!(status("GET / FTP/1.1\r\nHost: a\r\n\r\n"), 400);
        assert_eq!(status("GET  / HTTP/1.1\r\nHost: a\r\n\r\n"), 400);
        assert_eq!(status("G(T / HTTP/1.1\r\nHost: a\r\n\r\n"), 400);
        assert_eq!(status("GET sparql HTTP/1.1\r\nHost: a\r\n\r\n"), 400);
        assert_eq!(status("GET / HTTP/1.1\r\n\r\n"), 400, "Host est obligatoire en HTTP/1.1");
        assert_eq!(status("GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n"), 400);
        assert_eq!(status("GET / HTTP/1.1\r\nHost: a\r\nX-A : 1\r\n\r\n"), 400, "espace avant « : »");
        assert_eq!(status("GET / HTTP/1.1\r\nHost: a\r\nX-A: 1\r\n folded\r\n\r\n"), 400);
        assert_eq!(status("GET / HTTP/1.1\r\nHost: a\r\nno colon\r\n\r\n"), 400);
        assert_eq!(status("GET / HTTP/1.1\r\nHost: a\r\nX-A: a\u{0}b\r\n\r\n"), 400);
        assert_eq!(status("GET / HTTP/1.1\r\nHost: a\r\nX-A: 1"), 400, "requête interrompue");
        assert_eq!(status(&format!("GET /{} HTTP/1.1\r\nHost: a\r\n\r\n", "a".repeat(5000))), 431);
        assert_eq!(status(&format!("GET / HTTP/1.1\r\nHost: a\r\n{}\r\n", "X-A: 1\r\n".repeat(600))), 431);
        assert_eq!(status(&format!("GET / HTTP/1.1\r\nHost: a\r\n{}\r\n", "A: 1\r\n".repeat(200))), 431);
    }

    fn framing_of(headers: &str) -> Result<Framing, HttpError> {
        framing(&head(&format!("POST / HTTP/1.1\r\nHost: a\r\n{headers}\r\n")).unwrap().unwrap())
    }

    #[test]
    fn body_framing() {
        assert_eq!(framing_of(""), Ok(Framing::None));
        assert_eq!(framing_of("Content-Length: 0\r\n"), Ok(Framing::None));
        assert_eq!(framing_of("Content-Length: 12\r\n"), Ok(Framing::Length(12)));
        assert_eq!(framing_of("Content-Length: 12\r\nContent-Length: 12\r\n"), Ok(Framing::Length(12)));
        assert_eq!(framing_of("Content-Length: 12, 12\r\n"), Ok(Framing::Length(12)));
        assert_eq!(framing_of("Transfer-Encoding: Chunked\r\n"), Ok(Framing::Chunked));
        for (headers, status) in [
            ("Content-Length: 12\r\nContent-Length: 13\r\n", 400),
            ("Content-Length: -1\r\n", 400),
            ("Content-Length: +1\r\n", 400),
            ("Content-Length: 1e3\r\n", 400),
            ("Content-Length: 99999999999999999999\r\n", 400),
            ("Content-Length: 5\r\nTransfer-Encoding: chunked\r\n", 400),
            ("Transfer-Encoding: gzip, chunked\r\n", 501),
            ("Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n", 501),
        ] {
            assert_eq!(framing_of(headers).unwrap_err().status, status, "{headers}");
        }
    }

    fn read_body(input: &[u8], framing: Framing, limit: u64) -> Result<(Vec<u8>, Vec<u8>), u16> {
        let mut reader = Cursor::new(input.to_vec());
        let mut body = Body::new(&mut reader, framing, limit);
        let content = body.read_all().map_err(|error| body_failure(&error).status)?;
        assert!(body.is_done());
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();
        Ok((content, rest))
    }

    #[test]
    fn bodies() {
        assert_eq!(read_body(b"hello, next", Framing::Length(5), 100), Ok((b"hello".to_vec(), b", next".to_vec())));
        assert_eq!(read_body(b"hel", Framing::Length(5), 100), Err(400), "corps tronqué");
        assert_eq!(read_body(b"hello", Framing::Length(5), 4), Err(413));
        let chunked = b"5\r\nhello\r\n6;ext=1\r\n, worl\r\n1\nd\n0\r\nTrailer: x\r\n\r\nNEXT";
        assert_eq!(read_body(chunked, Framing::Chunked, 100), Ok((b"hello, world".to_vec(), b"NEXT".to_vec())));
        assert_eq!(read_body(b"0\r\n\r\n", Framing::Chunked, 100), Ok((Vec::new(), Vec::new())));
        assert_eq!(read_body(chunked, Framing::Chunked, 11), Err(413));
        for malformed in [
            &b"5\r\nhel"[..],
            b"5\r\nhelloXX\r\n0\r\n\r\n",
            b"zz\r\nhello\r\n0\r\n\r\n",
            b"\r\nhello\r\n0\r\n\r\n",
            b"-5\r\nhello\r\n0\r\n\r\n",
            b"11111111111111111\r\nhello\r\n",
            b"5\r\nhello\r\n",
            b"5\r\nhello\r\n0\r\n",
        ] {
            assert_eq!(read_body(malformed, Framing::Chunked, 100), Err(400), "{:?}", String::from_utf8_lossy(malformed));
        }
        // Reste d'un corps non lu : écarté s'il est petit.
        let mut reader = Cursor::new(b"0123456789NEXT".to_vec());
        let mut body = Body::new(&mut reader, Framing::Length(10), 100);
        assert!(!body.is_done() && !body.is_empty());
        assert!(body.drain(64));
        let mut reader = Cursor::new(b"0123456789NEXT".to_vec());
        assert!(!Body::new(&mut reader, Framing::Length(10), 100).drain(4));
    }

    #[test]
    fn continue_is_sent_before_the_first_read() {
        let mut reader = Cursor::new(b"abc".to_vec());
        let mut interim = Vec::new();
        {
            let mut body = Body::new(&mut reader, Framing::Length(3), 10).expect_continue(&mut interim);
            assert!(!body.drain(10), "rien n'a été demandé au client");
        }
        assert!(interim.is_empty());
        let mut reader = Cursor::new(b"abc".to_vec());
        let content = Body::new(&mut reader, Framing::Length(3), 10).expect_continue(&mut interim).read_all().unwrap();
        assert_eq!(content, b"abc");
        assert_eq!(interim, b"HTTP/1.1 100 Continue\r\n\r\n");
    }

    fn respond(request: &str, respond: impl FnOnce(&mut Responder<'_>)) -> (String, bool) {
        let parsed = head(request).unwrap().unwrap();
        let mut out = Vec::new();
        let keep_alive = {
            let mut responder = Responder::new(&mut out, &parsed, true, vec![("Server", "test".to_owned())]);
            respond(&mut responder);
            responder.keep_alive()
        };
        let text = String::from_utf8(out).unwrap();
        // La date varie : elle est retirée de la comparaison.
        let text = text.lines().filter(|line| !line.starts_with("Date: ")).collect::<Vec<_>>().join("\n");
        (text, keep_alive)
    }

    #[test]
    fn responses() {
        let get = "GET / HTTP/1.1\r\nHost: a\r\n\r\n";
        let (text, keep) = respond(get, |r| r.send(Response::text(404, "absent")).unwrap());
        assert_eq!(text, "HTTP/1.1 404 Not Found\nServer: test\nContent-Type: text/plain; charset=utf-8\nContent-Length: 7\n\nabsent");
        assert!(keep);
        let (text, keep) = respond("GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n", |r| {
            r.send(Response::empty(204).with_header("X-A", "b\r\nSet-Cookie: x")).unwrap()
        });
        assert_eq!(text, "HTTP/1.1 204 No Content\nServer: test\nConnection: close\n", "en-tête falsifié écarté");
        assert!(!keep);
        let (text, _) = respond("HEAD / HTTP/1.1\r\nHost: a\r\n\r\n", |r| r.send(Response::text(200, "corps")).unwrap());
        assert_eq!(text, "HTTP/1.1 200 OK\nServer: test\nContent-Type: text/plain; charset=utf-8\nContent-Length: 6\n");
        // Aucune réponse : la connexion ne peut pas être réutilisée.
        assert!(!respond(get, |_| {}).1);
    }

    #[test]
    fn streamed_responses() {
        let get = "GET / HTTP/1.1\r\nHost: a\r\n\r\n";
        // Petit corps : longueur connue.
        let (text, keep) = respond(get, |r| {
            let mut body = r.stream(200, vec![("Content-Type", "text/csv".to_owned())]);
            body.write_all(b"a,b\n").unwrap();
            body.flush().unwrap();
            assert!(!body.is_committed());
            body.finish().unwrap();
        });
        assert_eq!(text, "HTTP/1.1 200 OK\nServer: test\nContent-Type: text/csv\nContent-Length: 4\n\na,b");
        assert!(keep);
        // Grand corps : morceaux.
        let (text, keep) = respond(get, |r| {
            let mut body = r.stream(200, Vec::new());
            for _ in 0..3000 {
                body.write_all(&[b'x'; 50]).unwrap();
            }
            assert!(body.is_committed());
            body.finish().unwrap();
            assert_eq!(r.bytes(), 150_000);
        });
        assert!(text.starts_with("HTTP/1.1 200 OK\nServer: test\nTransfer-Encoding: chunked\n\n"), "{}", &text[..80]);
        assert!(text.ends_with("\n0\n"));
        assert_eq!(text.matches('x').count(), 150_000);
        assert!(keep);
        // Échec avant tout envoi : une réponse d'erreur reste possible.
        let (text, keep) = respond(get, |r| {
            let mut body = r.stream(200, Vec::new());
            body.write_all(b"partiel").unwrap();
            assert!(body.discard());
            r.send(Response::text(500, "échec")).unwrap();
        });
        assert!(text.starts_with("HTTP/1.1 500 Internal Server Error\n"));
        assert!(keep);
        // Échec après le début de l'envoi : la connexion est condamnée.
        let (text, keep) = respond(get, |r| {
            let mut body = r.stream(200, Vec::new());
            body.write_all(&vec![b'x'; 100_000]).unwrap();
            assert!(!body.discard());
        });
        assert!(text.starts_with("HTTP/1.1 200 OK\n") && !text.ends_with("\n0\n"));
        assert!(!keep);
        // HTTP/1.0 : pas de morceaux, fin du corps par fermeture.
        let (text, keep) = respond("GET / HTTP/1.0\r\nConnection: keep-alive\r\n\r\n", |r| {
            let mut body = r.stream(200, Vec::new());
            body.write_all(&vec![b'x'; 100_000]).unwrap();
            body.finish().unwrap();
        });
        assert_eq!(text, format!("HTTP/1.1 200 OK\nServer: test\nConnection: close\n\n{}", "x".repeat(100_000)));
        assert!(!keep);
    }

    #[test]
    fn dates() {
        let at = |seconds: u64| http_date(UNIX_EPOCH + std::time::Duration::from_secs(seconds));
        assert_eq!(at(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(at(784_111_777), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(at(951_782_400), "Tue, 29 Feb 2000 00:00:00 GMT");
        assert_eq!(at(1_794_355_199), "Tue, 10 Nov 2026 23:59:59 GMT");
        assert_eq!(at(4_102_444_800), "Fri, 01 Jan 2100 00:00:00 GMT");
    }

    #[test]
    fn forms_and_percent_decoding() {
        assert_eq!(percent_decode("a%20b+c%C3%A9", false).unwrap(), "a b+cé");
        assert_eq!(percent_decode("a%20b+c", true).unwrap(), "a b c");
        for invalid in ["%", "%2", "%zz", "%+1", "%FF"] {
            assert_eq!(percent_decode(invalid, true).unwrap_err().status, 400, "{invalid}");
        }
        assert_eq!(
            parse_form("query=ASK+%7B%7D&default-graph-uri=http%3A%2F%2Fe%2Fg&&flag&k=a=b").unwrap(),
            [
                ("query".to_owned(), "ASK {}".to_owned()),
                ("default-graph-uri".to_owned(), "http://e/g".to_owned()),
                ("flag".to_owned(), String::new()),
                ("k".to_owned(), "a=b".to_owned()),
            ]
        );
        assert!(parse_form("").unwrap().is_empty());
    }

    #[test]
    fn media_types() {
        let media = MediaType::parse("Text/Turtle; charset=UTF-8; x=\"a;b\\\"c\"").unwrap();
        assert_eq!(media.essence, "text/turtle");
        assert_eq!(media.parameter("charset"), Some("UTF-8"));
        assert_eq!(media.parameter("x"), Some("a;b\"c"));
        assert!(media.is_utf8());
        assert!(!MediaType::parse("application/sparql-query; charset=UTF-16").unwrap().is_utf8());
        assert!(MediaType::parse("application/sparql-query").unwrap().is_utf8());
        for invalid in ["", "text", "/plain", "text/", "te xt/plain"] {
            assert_eq!(MediaType::parse(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn content_negotiation() {
        let offers: [(u8, &[&str]); 3] =
            [(1, &["text/turtle", "application/x-turtle"]), (2, &["application/n-triples"]), (3, &["application/trig"])];
        let pick = |accept: Option<&str>| negotiate(accept, &offers);
        assert_eq!(pick(None), Some(1));
        assert_eq!(pick(Some("")), Some(1));
        assert_eq!(pick(Some("*/*")), Some(1));
        assert_eq!(pick(Some("application/n-triples")), Some(2));
        assert_eq!(pick(Some("application/x-turtle")), Some(1));
        assert_eq!(pick(Some("text/turtle; charset=utf-8")), Some(1));
        assert_eq!(pick(Some("application/*")), Some(2), "préférence du serveur à qualité égale");
        assert_eq!(pick(Some("application/trig, application/n-triples;q=0.9")), Some(3));
        assert_eq!(pick(Some("text/turtle;q=0.1, application/trig;q=0.2, */*;q=0.05")), Some(3));
        assert_eq!(pick(Some("text/*;q=0.8, text/turtle;q=0, application/n-triples;q=0.5")), Some(2), "la plage la plus précise l'emporte");
        assert_eq!(pick(Some("*/*;q=0.1, application/trig")), Some(3));
        assert_eq!(pick(Some("application/rdf+xml, text/html")), None);
        assert_eq!(pick(Some("text/turtle;q=0")), None);
        assert_eq!(pick(Some("text/turtle;q=2, application/trig;q=0.3")), Some(3), "qualité invalide : plage ignorée");
        assert_eq!(pick(Some("n'importe quoi")), None);
    }

    #[test]
    fn multipart_bodies() {
        let body = b"preambule\r\n--XX\r\nContent-Disposition: form-data; name=\"a\"; filename=\"a.ttl\"\r\nContent-Type: text/turtle; charset=utf-8\r\n\r\n<s> <p> 1 .\r\n<s> <p> 2 .\r\n\r\n--XX\r\nContent-Disposition: form-data; name=\"b\"\r\n\r\n\r\n--XX  \r\nContent-Type: application/n-triples\r\n\r\nx\r\n--XX--\r\nepilogue";
        let parts = parse_multipart(body, "XX").unwrap();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].content_type.as_deref(), Some("text/turtle; charset=utf-8"));
        assert_eq!(parts[0].filename.as_deref(), Some("a.ttl"));
        assert_eq!(parts[0].content, b"<s> <p> 1 .\r\n<s> <p> 2 .\r\n");
        assert_eq!((parts[1].content_type.as_deref(), parts[1].filename.as_deref(), parts[1].content), (None, None, &b""[..]));
        assert_eq!(parts[2].content, b"x");
        // Fins de ligne nues, pas de préambule.
        let parts = parse_multipart(b"--XX\nContent-Type: text/turtle\n\nabc\n--XX--", "XX").unwrap();
        assert_eq!(parts[0].content, b"abc");
        assert!(parse_multipart(b"--XX--\r\n", "XX").unwrap().is_empty());
        for malformed in [&b""[..], b"--YY\r\n\r\nabc\r\n--YY--", b"--XX\r\nContent-Type: a/b\r\n\r\nabc", b"--XX\r\nsans deux-points\r\n\r\nabc\r\n--XX--", b"--XXjunk\r\n\r\nabc\r\n--XX--"] {
            assert_eq!(parse_multipart(malformed, "XX").unwrap_err().status, 400, "{:?}", String::from_utf8_lossy(malformed));
        }
        assert!(parse_multipart(b"--\r\n", "").is_err());
    }
}
