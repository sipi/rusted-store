//! # rusted-server
//!
//! Serveur HTTP de rusted-store, sans dépendance externe :
//!
//! * **SPARQL 1.2 Protocol** — requêtes (`GET`, `POST` formulaire, `POST` direct) et
//!   mises à jour sur `/sparql` ; `/query` et `/update` n'acceptent que l'une ou
//!   l'autre opération ;
//! * **SPARQL 1.2 Graph Store Protocol** sur `/store` (`?default`, `?graph=<iri>`, ou
//!   identification directe `/store/<chemin>`) ;
//! * **description de service** en réponse à un `GET` sans paramètre.
//!
//! ```no_run
//! use rusted_server::{Server, ServerOptions};
//! use rusted_store::Store;
//!
//! let server = Server::bind(Store::new(), "127.0.0.1:7878", ServerOptions::default())?;
//! server.run()?;
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! Le serveur ne chiffre ni n'authentifie : il s'expose derrière un frontal (proxy
//! inverse) qui s'en charge. Les écritures venant d'une autre origine Web sont
//! refusées, sauf option [`ServerOptions::cors`].

#![forbid(unsafe_code)]

pub mod http;
mod routes;

use http::{Body, Framing, HttpError, Responder, Response, Version};
use rusted_store::Store;
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Réglages du serveur.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Refuse les mises à jour et les écritures de graphes (403).
    pub read_only: bool,
    /// Nombre de fils d'exécution traitant les connexions.
    pub threads: usize,
    /// Nombre de connexions acceptées pouvant attendre un fil libre ; au-delà, les
    /// nouvelles connexions reçoivent 503.
    pub max_pending: usize,
    /// Taille maximale du corps d'une requête, en octets.
    pub max_body_bytes: u64,
    /// Taille maximale de la ligne de requête et des en-têtes, en octets.
    pub max_header_bytes: usize,
    /// Durée maximale d'attente de la suite d'une requête en cours de réception.
    pub read_timeout: Duration,
    /// Durée maximale de blocage d'une écriture vers le client.
    pub write_timeout: Duration,
    /// Durée pendant laquelle une connexion persistante peut rester oisive.
    pub idle_timeout: Duration,
    /// Durée maximale d'évaluation d'une requête ou d'une mise à jour (503 au-delà).
    pub query_timeout: Option<Duration>,
    /// Plafond, en octets, de la mémoire de travail d'une requête ou d'une mise à jour ;
    /// voir `rusted_store::QueryOptions::memory_limit`. Une requête dont le texte ou
    /// l'analyse dépasse le plafond reçoit 413 ; celle qui le dépasse ensuite, 503. Le
    /// texte d'une requête n'est d'ailleurs pas lu au-delà de cette taille. Le serveur
    /// évaluant jusqu'à `threads` requêtes à la fois, la mémoire de travail totale peut
    /// atteindre `threads` fois ce plafond. Les envois du Graph Store Protocol n'y
    /// sont pas soumis : ils ne sont bornés que par `max_body_bytes`.
    pub query_memory_limit: Option<u64>,
    /// Autorise les pages Web d'autres origines à interroger le serveur et à lui
    /// envoyer des écritures (en-têtes CORS). Sans cette option, une écriture portant
    /// un en-tête `Origin` étranger est refusée.
    pub cors: bool,
    /// Écrit une ligne par requête sur la sortie d'erreur.
    pub log: bool,
}

impl Default for ServerOptions {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(4, |cores| cores.get());
        Self {
            read_only: false,
            threads: (4 * cores).max(16),
            max_pending: 256,
            max_body_bytes: 1 << 30,
            max_header_bytes: 64 << 10,
            read_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(15),
            query_timeout: Some(Duration::from_secs(60)),
            query_memory_limit: Some(512 << 20),
            cors: false,
            log: false,
        }
    }
}

/// État partagé par les fils du serveur.
pub(crate) struct Shared {
    pub(crate) store: Store,
    pub(crate) options: ServerOptions,
    queue: Mutex<VecDeque<TcpStream>>,
    ready: Condvar,
    stopping: AtomicBool,
}

impl Shared {
    fn pending(&self) -> usize {
        self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).len()
    }

    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }
}

/// Serveur lié à une adresse, pas encore démarré.
pub struct Server {
    listener: TcpListener,
    shared: Arc<Shared>,
}

impl Server {
    /// Lie le serveur à `address` (`"127.0.0.1:7878"`, `"[::1]:0"`…).
    pub fn bind(store: Store, address: impl ToSocketAddrs, options: ServerOptions) -> io::Result<Server> {
        let listener = TcpListener::bind(address)?;
        let options = ServerOptions { threads: options.threads.max(1), ..options };
        let shared =
            Arc::new(Shared { store, options, queue: Mutex::new(VecDeque::new()), ready: Condvar::new(), stopping: AtomicBool::new(false) });
        Ok(Server { listener, shared })
    }

    /// Adresse d'écoute (utile après une liaison au port 0).
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Sert les requêtes ; ne rend la main qu'en cas d'échec du démarrage.
    pub fn run(self) -> io::Result<()> {
        self.spawn()?.join();
        Ok(())
    }

    /// Démarre le serveur dans des fils d'arrière-plan.
    pub fn spawn(self) -> io::Result<ServerHandle> {
        let address = self.listener.local_addr()?;
        let mut threads = Vec::with_capacity(self.shared.options.threads + 1);
        for index in 0..self.shared.options.threads {
            let shared = Arc::clone(&self.shared);
            threads.push(
                std::thread::Builder::new()
                    .name(format!("rusted-http-{index}"))
                    .stack_size(1 << 20)
                    .spawn(move || worker(&shared))?,
            );
        }
        let shared = Arc::clone(&self.shared);
        let listener = self.listener;
        threads.push(std::thread::Builder::new().name("rusted-http-accept".to_owned()).spawn(move || accept(&listener, &shared))?);
        Ok(ServerHandle { address, shared: self.shared, threads })
    }
}

/// Serveur en cours d'exécution ; l'abandonner l'arrête.
pub struct ServerHandle {
    address: SocketAddr,
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl ServerHandle {
    /// Adresse d'écoute.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Attend la fin du serveur (qui ne survient qu'après [`ServerHandle::stop`]).
    pub fn join(mut self) {
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }

    /// Arrête le serveur : les requêtes en cours se terminent, les connexions oisives
    /// sont fermées.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if self.threads.is_empty() {
            return;
        }
        // Le drapeau change sous le verrou de la file. Un fil de traitement le lit sous ce
        // même verrou, qu'il ne rend qu'en se mettant en attente : sans cela, l'arrêt
        // pouvait s'intercaler entre sa lecture et son attente, le réveil était perdu et
        // `join`, plus bas, ne revenait jamais.
        {
            let _queue = self.shared.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            self.shared.stopping.store(true, Ordering::Relaxed);
        }
        self.shared.ready.notify_all();
        // Débloque l'attente d'une connexion.
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_secs(1));
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Accepte les connexions et les confie aux fils de traitement.
fn accept(listener: &TcpListener, shared: &Shared) {
    for stream in listener.incoming() {
        if shared.stopping() {
            break;
        }
        match stream {
            Ok(stream) => {
                let mut queue = shared.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if queue.len() >= shared.options.max_pending {
                    drop(queue);
                    refuse(stream);
                } else {
                    queue.push_back(stream);
                    drop(queue);
                    shared.ready.notify_one();
                }
            }
            // Erreur passagère (descripteurs épuisés, connexion avortée) : on patiente.
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// Répond 503 à une connexion que le serveur, saturé, ne peut pas servir.
fn refuse(mut stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let _ = stream.write_all(
        b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
    );
}

fn worker(shared: &Shared) {
    loop {
        let stream = {
            let mut queue = shared.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            loop {
                if shared.stopping() {
                    return;
                }
                match queue.pop_front() {
                    Some(stream) => break stream,
                    None => queue = shared.ready.wait(queue).unwrap_or_else(|poisoned| poisoned.into_inner()),
                }
            }
        };
        // Une erreur de programmation dans le traitement d'une requête ne doit pas
        // coûter un fil au serveur.
        let _ = catch_unwind(AssertUnwindSafe(|| serve(shared, &stream)));
    }
}

/// Intervalle auquel une connexion oisive vérifie si elle doit céder sa place.
const IDLE_POLL: Duration = Duration::from_millis(200);
/// Reste de corps non lu que le serveur accepte d'écarter pour garder une connexion.
const DRAIN_LIMIT: u64 = 64 << 10;

/// Attend le premier octet d'une requête ; `false` si la connexion doit être fermée.
fn wait_for_request(shared: &Shared, stream: &TcpStream, reader: &mut BufReader<&TcpStream>, first: bool) -> bool {
    if !reader.buffer().is_empty() {
        return true;
    }
    let started = Instant::now();
    let limit = if first { shared.options.read_timeout } else { shared.options.idle_timeout };
    loop {
        let remaining = limit.saturating_sub(started.elapsed());
        if remaining.is_zero() || shared.stopping() {
            return false;
        }
        let _ = stream.set_read_timeout(Some(remaining.min(IDLE_POLL)));
        match reader.fill_buf() {
            Ok(buffer) => return !buffer.is_empty(),
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                // Des connexions attendent un fil : une connexion oisive cède sa place
                // (une connexion neuve a une seconde pour envoyer sa requête).
                if shared.pending() > 0 && (!first || started.elapsed() >= Duration::from_secs(1)) {
                    return false;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
}

/// Sert les requêtes d'une connexion, l'une après l'autre.
fn serve(shared: &Shared, stream: &TcpStream) {
    let options = &shared.options;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(options.write_timeout));
    let peer = stream.peer_addr().map_or_else(|_| "-".to_owned(), |peer| peer.ip().to_string());
    let mut reader = BufReader::with_capacity(16 << 10, stream);
    let mut first = true;
    loop {
        if !wait_for_request(shared, stream, &mut reader, first) {
            return;
        }
        first = false;
        let _ = stream.set_read_timeout(Some(options.read_timeout));
        let started = Instant::now();
        let head = match http::read_head(&mut reader, options.max_header_bytes) {
            Ok(Some(head)) => head,
            Ok(None) => return,
            Err(error) => return reject(shared, stream, &peer, error),
        };
        let framing = match http::framing(&head) {
            Ok(Framing::Length(length)) if length > options.max_body_bytes => {
                return reject(shared, stream, &peer, HttpError::new(413, "corps de requête trop volumineux"));
            }
            Ok(framing) => framing,
            Err(error) => return reject(shared, stream, &peer, error),
        };
        let expectation = head.header("expect").map(str::to_ascii_lowercase);
        if expectation.as_deref().is_some_and(|expectation| expectation != "100-continue") {
            return reject(shared, stream, &peer, HttpError::new(417, "attente (Expect) non prise en charge"));
        }
        let (mut interim, mut output) = (stream, stream);
        let mut body = Body::new(&mut reader, framing, options.max_body_bytes);
        if expectation.is_some() && head.version == Version::Http11 {
            body = body.expect_continue(&mut interim);
        }
        // Sous charge, la connexion est rendue après la réponse.
        let keep_alive = !shared.stopping() && shared.pending() == 0;
        let mut responder = Responder::new(&mut output, &head, keep_alive, routes::common_headers(shared, &head));
        let outcome = catch_unwind(AssertUnwindSafe(|| routes::handle(shared, &head, &mut body, &mut responder)));
        if outcome.is_err() {
            responder.close();
        }
        if responder.status().is_none() {
            let _ = responder.send(Response::text(500, "erreur interne du serveur"));
        }
        let reusable = responder.keep_alive() && body.drain(DRAIN_LIMIT);
        let unread = !body.is_done();
        if options.log {
            eprintln!(
                "{peer} \"{} {}\" {} {} {:.1}ms",
                head.method,
                head.path,
                responder.status().unwrap_or(0),
                responder.bytes(),
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
        if !reusable {
            if unread {
                linger(stream, &mut reader);
            }
            return;
        }
    }
}

/// Durée et volume pendant lesquels le serveur continue de lire une requête à laquelle
/// il a déjà répondu.
const LINGER: Duration = Duration::from_secs(2);
const LINGER_BYTES: u64 = 16 << 20;

/// Ferme une connexion dont la requête n'a pas été lue en entier. Fermer d'emblée
/// ferait perdre la réponse au client encore occupé à envoyer : le serveur cesse
/// d'écrire, puis écarte un moment ce qui arrive.
fn linger(stream: &TcpStream, reader: &mut BufReader<&TcpStream>) {
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(IDLE_POLL));
    let started = Instant::now();
    let mut discarded = 0u64;
    while started.elapsed() < LINGER && discarded < LINGER_BYTES {
        match reader.fill_buf() {
            Ok([]) => return,
            Ok(buffer) => {
                let length = buffer.len();
                discarded += length as u64;
                reader.consume(length);
            }
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => {}
            Err(_) => return,
        }
    }
}

/// Répond à une requête qui n'a pas pu être lue, puis abandonne la connexion.
fn reject(shared: &Shared, mut stream: &TcpStream, peer: &str, error: HttpError) {
    if shared.options.log {
        eprintln!("{peer} \"-\" {} 0 ({})", error.status, error.message);
    }
    let body = format!("{}\n", error.message);
    let _ = write!(
        stream,
        "HTTP/1.1 {} {}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        error.status,
        http::reason(error.status),
        body.len()
    );
    let _ = stream.flush();
}
