//! Tests de la ligne de commande : l'exécutable `rusted` est lancé pour de bon.

use rusted_store::remote::http_request;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const DATA: &str = "@prefix : <http://example.org/> .\n@prefix foaf: <http://xmlns.com/foaf/0.1/> .\n\
:alice a foaf:Person ; foaf:name \"Alice\" ; foaf:knows :bob .\n:bob a foaf:Person ; foaf:name \"Bob\"@en .\n";

/// Dossier de travail propre à un test, supprimé à la fin.
struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!("rusted-cli-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("data.ttl"), DATA).unwrap();
        Self(path)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }

    fn run(&self, arguments: &[&str]) -> Output {
        self.run_with_input(arguments, "")
    }

    fn run_with_input(&self, arguments: &[&str], input: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rusted"))
            .args(arguments)
            .current_dir(&self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        child.wait_with_output().unwrap()
    }

    /// Exécute une commande qui doit réussir ; renvoie sa sortie standard.
    fn ok(&self, arguments: &[&str]) -> String {
        let output = self.run(arguments);
        assert!(output.status.success(), "{arguments:?} : {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    /// Exécute une commande qui doit échouer avec ce code ; renvoie sa sortie d'erreur.
    fn fails(&self, arguments: &[&str], code: i32) -> String {
        let output = self.run(arguments);
        assert_eq!(output.status.code(), Some(code), "{arguments:?} : {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stderr).unwrap()
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn load_query_update_dump() {
    let work = Workspace::new();
    let output = work.run(&["load", "--location", "store", "data.ttl"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("5 quads lus, 5 ajoutés"));
    work.ok(&["load", "--location", "store", "--graph", "http://example.org/g", "--format", "turtle", "data.ttl"]);
    // Le magasin est durable : chaque commande le rouvre.
    let names = "PREFIX foaf: <http://xmlns.com/foaf/0.1/> SELECT ?n WHERE { ?p foaf:name ?n } ORDER BY ?n";
    assert_eq!(work.ok(&["query", "--location", "store", names]), "?n\n\"Alice\"\n\"Bob\"@en\n");
    assert_eq!(work.ok(&["query", "--location", "store", "--results-format", "csv", names]), "n\r\nAlice\r\nBob\r\n");
    assert_eq!(work.ok(&["query", "--location", "store", "--results-format=json", "ASK { ?s ?p ?o }"]).trim(), r#"{"head":{},"boolean":true}"#);
    assert!(work.ok(&["query", "--location", "store", "--results-format", "xml", "ASK { ?s ?p ?o }"]).contains("<boolean>true</boolean>"));
    // Graphes.
    let construct = "CONSTRUCT { ?s <http://example.org/label> ?n } WHERE { ?s <http://xmlns.com/foaf/0.1/name> ?n }";
    assert_eq!(work.ok(&["query", "--location", "store", "--results-format", "nt", construct]).lines().count(), 2);
    assert!(work.ok(&["query", "--location", "store", construct]).starts_with("@prefix"));
    work.ok(&["query", "--location", "store", "--output", "names.tsv", names]);
    assert_eq!(std::fs::read_to_string(work.path("names.tsv")).unwrap().lines().count(), 3);

    // Mise à jour, puis export.
    assert_eq!(work.ok(&["update", "--location", "store", "INSERT DATA { <http://example.org/carol> <http://xmlns.com/foaf/0.1/name> \"Carol\" }"]), "");
    let dump = work.ok(&["dump", "--location", "store"]);
    assert_eq!(dump.lines().count(), 11);
    assert_eq!(dump.lines().filter(|line| line.ends_with("<http://example.org/g> .")).count(), 5);
    assert_eq!(work.ok(&["dump", "--location", "store", "--graph", "http://example.org/g", "--format", "nt"]).lines().count(), 5);
    assert_eq!(work.ok(&["dump", "--location", "store", "--default-graph", "--format", "nt"]).lines().count(), 6);
    work.ok(&["dump", "--location", "store", "--output", "copy.trig"]);
    // Le fichier exporté se recharge à l'identique.
    work.ok(&["load", "--location", "copy", "copy.trig"]);
    assert_eq!(work.ok(&["dump", "--location", "copy"]), dump);

    // Administration.
    let stats = work.ok(&["stats", "--location", "store"]);
    assert!(stats.contains("triplets du graphe par défaut : 6") && stats.contains("graphes nommés                : 1"), "{stats}");
    work.ok(&["checkpoint", "--location", "store"]);
    assert!(Path::new(&work.path("store/checkpoint.bin")).exists());
    assert_eq!(work.ok(&["dump", "--location", "store"]), dump);
}

#[test]
fn in_memory_stores_and_standard_input() {
    let work = Workspace::new();
    let count = "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }";
    assert_eq!(work.ok(&["query", "--data", "data.ttl", "--results-format", "csv", count]), "n\r\n5\r\n");
    assert_eq!(work.ok(&["query", "--data", "data.ttl", "--data", "data.ttl", "--results-format", "csv", count]), "n\r\n5\r\n");
    assert_eq!(work.ok(&["query", "--results-format", "csv", "SELECT (1 + 1 AS ?two) WHERE {}"]), "two\r\n2\r\n");
    // Requête lue dans un fichier ou sur l'entrée standard.
    std::fs::write(work.path("count.rq"), count).unwrap();
    assert_eq!(work.ok(&["query", "--data", "data.ttl", "--file", "count.rq", "--results-format", "csv"]), "n\r\n5\r\n");
    let output = work.run_with_input(&["query", "--data", "data.ttl", "--file", "-", "--results-format", "csv"], count);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "n\r\n5\r\n");
    // Mise à jour d'un magasin en mémoire, exportée dans un fichier.
    work.ok(&["update", "--data", "data.ttl", "--dump", "after.nq", "DELETE WHERE { ?s <http://xmlns.com/foaf/0.1/knows> ?o }"]);
    assert_eq!(std::fs::read_to_string(work.path("after.nq")).unwrap().lines().count(), 4);
    // Chargement depuis l'entrée standard.
    let output = work.run_with_input(&["load", "--location", "store", "--format", "nt", "-"], "<http://e/s> <http://e/p> \"v\" .\n");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(work.ok(&["dump", "--location", "store"]), "<http://e/s> <http://e/p> \"v\" .\n");
    // LOAD d'un fichier : seulement sur autorisation.
    let load = format!("LOAD <file://{}>", work.path("data.ttl"));
    assert!(work.fails(&["update", &load], 1).contains("LOAD"));
    work.ok(&["update", "--allow-file-load", "--dump", "loaded.nq", &load]);
    assert_eq!(std::fs::read_to_string(work.path("loaded.nq")).unwrap().lines().count(), 5);
}

#[test]
fn conversions() {
    let work = Workspace::new();
    let triples = work.ok(&["convert", "data.ttl"]);
    assert_eq!(triples.lines().count(), 5);
    assert!(triples.contains("<http://example.org/bob> <http://xmlns.com/foaf/0.1/name> \"Bob\"@en ."));
    work.ok(&["convert", "data.ttl", "data.nt"]);
    assert_eq!(std::fs::read_to_string(work.path("data.nt")).unwrap(), triples);
    assert!(work.ok(&["convert", "--to", "trig", "data.nt"]).contains("a <http://xmlns.com/foaf/0.1/Person>"));
    let output = work.run_with_input(&["convert", "--from", "ttl", "--to", "nt"], DATA);
    assert_eq!(String::from_utf8_lossy(&output.stdout), triples);
    // RDF/XML se lit mais ne s'écrit pas.
    let rdf_xml = "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:e=\"http://e/\"><rdf:Description rdf:about=\"http://e/s\"><e:p>v</e:p></rdf:Description></rdf:RDF>";
    std::fs::write(work.path("data.rdf"), rdf_xml).unwrap();
    assert_eq!(work.ok(&["convert", "data.rdf"]), "<http://e/s> <http://e/p> \"v\" .\n");
    assert!(work.fails(&["convert", "--to", "rdf", "data.ttl"], 2).contains("lecture"));
    // Les références relatives se résolvent par rapport au fichier, ou à --base.
    std::fs::write(work.path("relative.ttl"), "<a> <b> <c> .").unwrap();
    assert!(work.ok(&["convert", "relative.ttl"]).starts_with("<file://"));
    assert_eq!(work.ok(&["convert", "--base", "http://e/", "relative.ttl"]), "<http://e/a> <http://e/b> <http://e/c> .\n");
    // Des graphes nommés ne tiennent pas dans un format de triplets.
    std::fs::write(work.path("quads.nq"), "<http://e/s> <http://e/p> <http://e/o> <http://e/g> .\n").unwrap();
    assert!(work.fails(&["convert", "--to", "ttl", "quads.nq"], 1).contains("graphes nommés"));
    assert!(work.ok(&["convert", "--to", "trig", "quads.nq"]).contains("<http://e/g> {"));
    // Document invalide.
    std::fs::write(work.path("broken.ttl"), "<a> <b> .").unwrap();
    assert!(work.fails(&["convert", "broken.ttl"], 1).contains("ligne 1"));
}

#[test]
fn usage_and_operation_errors() {
    let work = Workspace::new();
    // Aide et version.
    assert!(work.ok(&["help"]).contains("Commandes :"));
    assert!(work.ok(&["--help"]).contains("Commandes :"));
    for command in ["load", "query", "update", "dump", "serve", "convert", "stats", "checkpoint", "optimize", "bench"] {
        assert!(work.ok(&["help", command]).starts_with("Usage : rusted "), "{command}");
        assert!(work.ok(&[command, "--help"]).starts_with("Usage : rusted "), "{command}");
        // Toute commande qui ouvre un dossier accepte les options de stockage ; le banc
        // de mesure aussi, qui mesure l'un ou l'autre mode.
        let takes_storage_options = command != "convert";
        assert_eq!(work.ok(&["help", command]).contains("--storage-memory <octets>"), takes_storage_options, "{command}");
    }
    assert!(work.ok(&["help", "storage"]).contains("rusted load --location neuf --storage disk"));
    assert!(work.ok(&["--version"]).starts_with("rusted "));
    // Erreurs d'usage : code 2.
    assert!(work.fails(&[], 2).contains("Commandes :"));
    for arguments in [
        &["frobnicate"][..],
        &["help", "frobnicate"],
        &["query", "--bogus", "ASK {}"],
        &["query", "-x", "ASK {}"],
        &["query"],
        &["query", "ASK {}", "ASK {}"],
        &["query", "--file", "q.rq", "ASK {}"],
        &["query", "--results-format", "ttl", "ASK {}"],
        &["query", "--results-format", "png", "CONSTRUCT WHERE { ?s ?p ?o }"],
        &["query", "--results-format", "rdf", "CONSTRUCT WHERE { ?s ?p ?o }"],
        &["query", "--timeout", "bientôt", "ASK {}"],
        &["query", "--timeout"],
        &["query", "--memory-limit", "beaucoup", "ASK {}"],
        &["query", "--memory-limit", "12T", "ASK {}"],
        &["update", "--memory-limit", "-1", "INSERT DATA {}"],
        &["serve", "--memory-limit", "1.5G"],
        &["query", "--location", "a", "--location", "b", "ASK {}"],
        &["query", "--location", "a", "--data", "data.ttl", "ASK {}"],
        &["query", "--data", "data.unknown", "ASK {}"],
        &["load", "data.ttl"],
        &["load", "--location", "store"],
        &["load", "--location", "store", "--graph", "pas une iri", "data.ttl"],
        &["load", "--location", "store", "--format", "docx", "data.ttl"],
        &["load", "--location", "store", "-"],
        &["dump"],
        &["dump", "--location", "store", "--format", "rdf"],
        &["dump", "--location", "store", "--graph", "http://e/g", "--default-graph"],
        &["dump", "--location", "store", "extra"],
        &["stats"],
        &["checkpoint"],
        &["optimize"],
        &["optimize", "--location", "store", "extra"],
        &["load", "--location", "store", "--storage", "tape", "data.ttl"],
        &["load", "--location", "store", "--storage", "disk", "--storage", "disk", "data.ttl"],
        &["load", "--location", "store", "--storage", "disk", "--storage-memory", "beaucoup", "data.ttl"],
        &["load", "--location", "store", "--storage", "disk", "--storage-memory", "8M", "data.ttl"],
        &["load", "--location", "store", "--storage-memory", "0", "data.ttl"],
        &["query", "--storage", "disk", "ASK {}"],
        &["query", "--data", "data.ttl", "--storage", "disk", "ASK {}"],
        &["query", "--storage-memory", "64M", "ASK {}"],
        &["serve", "--storage", "disk"],
        &["serve", "--threads", "0"],
        &["serve", "--max-body-size", "beaucoup"],
        &["serve", "--read-only=oui"],
        &["convert"],
        &["convert", "a.ttl", "b.nt", "c.nt"],
        &["bench", "--triples", "12"],
        &["bench", "--storage", "tape"],
        &["bench", "--storage-memory", "64M"],
        &["bench", "--storage", "memory", "--storage-memory", "64M"],
        &["bench", "--storage", "disk", "--storage-memory", "8M"],
    ] {
        let message = work.fails(arguments, 2);
        assert!(message.starts_with("rusted : ") && message.contains("rusted help"), "{arguments:?} : {message}");
    }
    // Échecs de l'opération : code 1, message sur la sortie d'erreur, rien sur la sortie standard.
    for arguments in [
        &["query", "SELECT * WHERE {"][..],
        &["query", "--file", "absent.rq"],
        &["query", "--data", "absent.ttl", "ASK {}"],
        &["update", "INSERT DATA { <a> <b> }"],
        &["update", "CREATE GRAPH <http://e/g> ; CREATE GRAPH <http://e/g>"],
        &["load", "--location", "store", "absent.ttl"],
        &["convert", "absent.ttl"],
        &["dump", "--location", "store", "--graph", "http://example.org/absent"],
        &["serve", "--bind", "256.0.0.1:1"],
    ] {
        let output = work.run(arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?} : {}", String::from_utf8_lossy(&output.stderr));
        assert!(output.stdout.is_empty(), "{arguments:?}");
        assert!(String::from_utf8_lossy(&output.stderr).starts_with("rusted : "), "{arguments:?}");
    }
    // Un fichier invalide ne modifie pas le magasin ; le délai d'évaluation s'applique.
    std::fs::write(work.path("broken.nt"), "<http://e/s> <http://e/p> \"v\" .\nn'importe quoi\n").unwrap();
    assert!(work.fails(&["load", "--location", "store", "data.ttl", "broken.nt"], 1).contains("ligne 2"));
    assert_eq!(work.ok(&["dump", "--location", "store"]).lines().count(), 5, "le premier fichier, valide, est chargé");
    let block: String = (0..3000).map(|i| format!("{i} ")).collect();
    let slow = format!("SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?a {{ {block} }} VALUES ?b {{ {block} }} VALUES ?c {{ {block} }} }}");
    assert!(work.fails(&["query", "--timeout", "0.2", &slow], 1).contains("délai"));
    // Le plafond de mémoire aussi. La requête elle-même y compte (ici 6 000 valeurs :
    // moins de 2 Mio) : sous 8 Mio, le tri de 9 millions de lignes ne tient pas, alors
    // que le décompte des mêmes lignes ne demande rien de plus.
    let pairs = format!("WHERE {{ VALUES ?a {{ {block} }} VALUES ?b {{ {block} }} }}");
    let sorted = format!("SELECT ?a ?b {pairs} ORDER BY ?b ?a");
    assert!(work.fails(&["query", "--memory-limit", "8M", &sorted], 1).contains("plafond de mémoire"));
    let counted = format!("SELECT (COUNT(*) AS ?n) {pairs}");
    assert!(work.ok(&["query", "--memory-limit", "8M", "--results-format", "csv", &counted]).contains("9000000"));
    let inserted = format!("INSERT {{ <http://e/s> <http://e/p> ?b }} {pairs}");
    assert!(work.fails(&["update", "--memory-limit", "8M", &inserted], 1).contains("plafond de mémoire"));
    // Un plafond plus petit que la requête la refuse dès l'analyse, avant toute évaluation.
    assert!(work.fails(&["query", "--memory-limit", "64K", &counted], 1).contains("plafond de mémoire"));
    assert!(work.fails(&["update", "--memory-limit", "64K", &inserted], 1).contains("plafond de mémoire"));
    // Une erreur de syntaxe reste une erreur de syntaxe, quel que soit le plafond.
    assert!(work.fails(&["query", "--memory-limit", "8M", "SELECT * WHERE { ?s ?p }"], 1).contains("ligne 1"));
    assert_eq!(work.ok(&["update", "--memory-limit", "0", "INSERT DATA { <http://e/s> <http://e/p> 1 }"]), "");
    // Un magasin déjà ouvert par un autre processus est verrouillé.
    let mut server = spawn_server(&work, &["--location", "store"]);
    assert!(work.fails(&["stats", "--location", "store"], 1).contains("store"));
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    assert!(work.ok(&["stats", "--location", "store"]).contains("triplets du graphe par défaut : 5"));
}

struct RunningServer {
    child: std::process::Child,
    url: String,
}

/// Le serveur est arrêté avec le test, même si une assertion échoue en chemin.
impl Drop for RunningServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Lance `rusted serve` sur un port libre et attend qu'il annonce son adresse.
fn spawn_server(work: &Workspace, arguments: &[&str]) -> RunningServer {
    spawn_server_with_banner(work, arguments).0
}

/// Comme [`spawn_server`] ; rend aussi ce que le serveur a écrit avant d'annoncer son adresse.
fn spawn_server_with_banner(work: &Workspace, arguments: &[&str]) -> (RunningServer, Vec<String>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rusted"));
    command.args(["serve", "--bind", "127.0.0.1:0"]).args(arguments);
    await_server(work, command)
}

/// Lance `command`, qui exécute `rusted serve`, et attend que le serveur annonce son adresse.
fn await_server(work: &Workspace, mut command: Command) -> (RunningServer, Vec<String>) {
    let mut child =
        command.current_dir(&work.0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let mut banner = Vec::new();
    let url = loop {
        let line = lines.next().expect("le serveur s'est arrêté sans annoncer son adresse").unwrap();
        if let Some(rest) = line.strip_prefix("écoute sur ") {
            break rest.split('/').take(3).collect::<Vec<_>>().join("/");
        }
        banner.push(line);
    };
    // La sortie d'erreur continue d'être lue, pour que le serveur n'y bloque jamais.
    std::thread::spawn(move || lines.for_each(drop));
    (RunningServer { child, url }, banner)
}

#[test]
fn serving_over_http() {
    let work = Workspace::new();
    let mut server = spawn_server(&work, &["--data", "data.ttl", "--log"]);
    let ask = http_request("GET", &format!("{}/sparql?query=ASK%20%7B%20%3Fs%20%3Fp%20%3Fo%20%7D", server.url), &[], None).unwrap();
    assert_eq!((ask.status, String::from_utf8_lossy(&ask.body).trim()), (200, r#"{"head":{},"boolean":true}"#));
    let update = http_request(
        "POST",
        &format!("{}/update", server.url),
        &[("Content-Type", "application/sparql-update")],
        Some(b"INSERT DATA { <http://e/s> <http://e/p> 1 }"),
    )
    .unwrap();
    assert_eq!(update.status, 204);
    let dump = http_request("GET", &format!("{}/store?default", server.url), &[("Accept", "application/n-triples")], None).unwrap();
    assert_eq!(String::from_utf8_lossy(&dump.body).lines().count(), 6);
    server.child.kill().unwrap();
    server.child.wait().unwrap();

    // Lecture seule ; plafond de mémoire par requête.
    let mut server = spawn_server(
        &work,
        &["--data", "data.ttl", "--read-only", "--timeout", "5", "--memory-limit", "1M", "--threads", "2", "--max-body-size", "1M"],
    );
    let refused = http_request("POST", &format!("{}/update", server.url), &[("Content-Type", "application/sparql-update")], Some(b"CLEAR ALL")).unwrap();
    assert_eq!(refused.status, 403);
    let block: String = (0..300).map(|i| format!("{i} ")).collect();
    let post = |query: String| {
        http_request(
            "POST",
            &format!("{}/sparql", server.url),
            &[("Content-Type", "application/sparql-query"), ("Accept", "text/csv")],
            Some(query.as_bytes()),
        )
        .unwrap()
    };
    let sorted = post(format!("SELECT ?a ?b WHERE {{ VALUES ?a {{ {block} }} VALUES ?b {{ {block} }} }} ORDER BY ?b ?a"));
    assert_eq!(sorted.status, 503);
    assert!(String::from_utf8_lossy(&sorted.body).contains("plafond de mémoire"));
    let counted = post(format!("SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?a {{ {block} }} VALUES ?b {{ {block} }} }}"));
    assert_eq!((counted.status, String::from_utf8_lossy(&counted.body).trim()), (200, "n\r\n90000"));
    // Une requête dont le texte et l'arbre dépassent à eux seuls le plafond est refusée
    // à l'analyse : 413, et non 503.
    let wide: String = (0..6000).map(|i| format!("{i} ")).collect();
    let oversized = post(format!("SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?a {{ {wide} }} }}"));
    assert_eq!(oversized.status, 413, "{}", String::from_utf8_lossy(&oversized.body));
    assert!(String::from_utf8_lossy(&oversized.body).contains("plafond de mémoire"));
    server.child.kill().unwrap();
    server.child.wait().unwrap();

    // Magasin durable : ce qui est écrit par HTTP est retrouvé par la ligne de commande,
    // même si le serveur est arrêté sans ménagement.
    let mut server = spawn_server(&work, &["--location", "store"]);
    let put = http_request(
        "PUT",
        &format!("{}/store?graph=http%3A%2F%2Fe%2Fg", server.url),
        &[("Content-Type", "text/turtle")],
        Some(DATA.as_bytes()),
    )
    .unwrap();
    assert_eq!(put.status, 201);
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    assert_eq!(work.ok(&["dump", "--location", "store"]).lines().count(), 5);
}

/// Commande qui exécute `rusted` sous une taille de fichier limitée à `blocks` blocs — de
/// 512 octets pour un interpréteur POSIX, de 1 024 pour d'autres. Le signal que le système
/// envoie au dépassement est ignoré : l'écriture qui dépasse échoue alors par une erreur,
/// comme sur un disque plein, après que le système en a écrit le début.
#[cfg(target_os = "linux")]
fn rusted_under_file_size_limit(blocks: u32) -> Command {
    let script = format!("trap '' XFSZ; ulimit -c 0; ulimit -f {blocks} && exec \"$0\" \"$@\"");
    let mut command = Command::new("sh");
    command.args(["-c", &script, env!("CARGO_BIN_EXE_rusted")]);
    command
}

/// De vraies erreurs d'écriture, en mode mémoire. Le serveur tourne sous une taille de
/// fichier limitée : la mise à jour qui ferait dépasser cette taille au journal est
/// refusée, et elle seule — le journal retrouve sa longueur, le magasin répond toujours,
/// la mise à jour suivante est acquittée, et le magasin rouvert après un arrêt sans
/// ménagement contient ce qui a été acquitté. De même pour un point de contrôle trop
/// grand, que ce soit celui d'une transaction trop grosse pour le journal ou celui que
/// demande `rusted checkpoint` : il échoue, ne laisse rien, et le suivant aboutit.
#[cfg(target_os = "linux")]
#[test]
fn a_write_error_fails_the_write_alone() {
    const COUNT: &str = "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }";
    let work = Workspace::new();
    work.ok(&["load", "--location", "store", "data.ttl"]);
    // Fichiers du magasin, et taille de chacun.
    let files = || -> Vec<(String, u64)> {
        let mut files: Vec<(String, u64)> = std::fs::read_dir(work.0.join("store"))
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.metadata().unwrap().len()))
            .collect();
        files.sort();
        files
    };
    // Mise à jour de `side`² triplets sur 2 × `side` termes : son enregistrement du journal
    // pèse 24 octets par triplet, ses chaînes presque rien.
    let product = |name: &str, side: usize| -> String {
        let subjects: String = (0..side).map(|i| format!("<http://e/{name}{i}> ")).collect();
        let objects: String = (0..side).map(|i| format!("{i} ")).collect();
        format!("INSERT {{ ?a <http://e/{name}> ?b }} WHERE {{ VALUES ?a {{ {subjects}}} VALUES ?b {{ {objects}}} }}")
    };

    // Le journal : 128 Kio au plus (256 Kio si les blocs en font 1 024).
    let mut command = rusted_under_file_size_limit(256);
    command.args(["serve", "--bind", "127.0.0.1:0", "--location", "store"]);
    let (mut server, _) = await_server(&work, command);
    let post = |path: &str, media_type: &str, body: &str| {
        let response = http_request(
            "POST",
            &format!("{}/{path}", server.url),
            &[("Content-Type", media_type), ("Accept", "text/csv")],
            Some(body.as_bytes()),
        )
        .unwrap();
        (response.status, String::from_utf8_lossy(&response.body).into_owned())
    };
    let before = files();
    // 22 500 triplets : un enregistrement de 540 ko, dont le système écrit le début.
    let (status, message) = post("update", "application/sparql-update", &product("a", 150));
    assert_eq!(status, 500, "{message}");
    assert!(message.contains("erreur d'entrée-sortie"), "{message}");
    assert_eq!(files(), before, "le journal n'a pas retrouvé sa longueur");
    assert_eq!(post("sparql", "application/sparql-query", COUNT), (200, "n\r\n5\r\n".to_owned()));
    // La mise à jour suivante est acquittée, et son enregistrement suit le dernier valide.
    assert_eq!(post("update", "application/sparql-update", "INSERT DATA { <http://e/s> <http://e/p> 1 }").0, 204);
    assert_eq!(post("sparql", "application/sparql-query", COUNT), (200, "n\r\n6\r\n".to_owned()));
    // Une seconde fois : le refus ne tient pas à un état laissé par le premier.
    assert_eq!(post("update", "application/sparql-update", &product("b", 150)).0, 500);
    assert_eq!(post("update", "application/sparql-update", "INSERT DATA { <http://e/s> <http://e/p> 2 }").0, 204);
    // 1 102 500 triplets, plus de 2²⁰ : la transaction ne passe pas par le journal, elle
    // est validée par un point de contrôle — qui dépasse la limite, lui aussi. Son fichier
    // inachevé ne reste pas : sur un disque plein, il tiendrait la place des écritures
    // suivantes.
    let before = files();
    let (status, message) = post("update", "application/sparql-update", &product("d", 1050));
    assert_eq!(status, 500, "{message}");
    assert!(message.contains("erreur d'entrée-sortie"), "{message}");
    assert_eq!(files(), before, "le point de contrôle refusé a laissé un fichier");
    assert_eq!(post("update", "application/sparql-update", "INSERT DATA { <http://e/s> <http://e/p> 3 }").0, 204);
    assert_eq!(post("sparql", "application/sparql-query", COUNT), (200, "n\r\n8\r\n".to_owned()));
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    let count = || work.ok(&["query", "--location", "store", "--results-format", "csv", COUNT]);
    assert_eq!(count(), "n\r\n8\r\n");

    // Le point de contrôle : 3 600 triplets de plus, soit un fichier de 90 ko, sous une
    // limite de 8 Kio (16 Kio si les blocs en font 1 024). Le journal, lui, est court.
    work.ok(&["update", "--location", "store", &product("c", 60)]);
    work.ok(&["checkpoint", "--location", "store"]);
    work.ok(&["update", "--location", "store", "INSERT DATA { <http://e/s> <http://e/p> 4 }"]);
    let before = files();
    // Le point de contrôle en place, que le suivant égalera, dépasse la limite.
    assert!(before.iter().any(|(name, size)| name == "checkpoint.bin" && *size > 64 << 10), "{before:?}");
    let output =
        rusted_under_file_size_limit(16).args(["checkpoint", "--location", "store"]).current_dir(&work.0).output().unwrap();
    let message = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{message}");
    assert!(message.contains("erreur d'entrée-sortie"), "{message}");
    // Ni fichier inachevé, ni fichier changé ; et le magasin s'ouvre comme avant.
    assert_eq!(files(), before);
    assert_eq!(count(), "n\r\n3609\r\n");
    work.ok(&["checkpoint", "--location", "store"]);
    assert_ne!(files(), before);
    assert_eq!(count(), "n\r\n3609\r\n");
}

/// Lignes triées d'un export.
fn sorted_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_unstable();
    lines
}

#[test]
fn disk_storage_mode() {
    let work = Workspace::new();
    // Les mêmes commandes sur deux dossiers : l'un en mode disque, l'autre en mémoire.
    let output = work.run(&["load", "--location", "disk", "--storage", "disk", "--storage-memory", "16M", "data.ttl"]);
    let log = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{log}");
    assert!(log.contains("5 quads lus, 5 ajoutés") && log.contains("stockage : "), "{log}");
    work.ok(&["load", "--location", "plain", "data.ttl"]);
    assert!(Path::new(&work.path("disk/MANIFEST")).exists() && !Path::new(&work.path("disk/checkpoint.bin")).exists());
    assert!(!Path::new(&work.path("plain/MANIFEST")).exists());
    // Le mode n'a plus à être répété : il est reconnu.
    for store in ["disk", "plain"] {
        work.ok(&["load", "--location", store, "--graph", "http://example.org/g", "--format", "turtle", "data.ttl"]);
        work.ok(&["update", "--location", store, "INSERT DATA { <http://example.org/carol> <http://xmlns.com/foaf/0.1/name> \"Carol\" } ; CREATE GRAPH <http://example.org/vide>"]);
    }
    let names = "PREFIX foaf: <http://xmlns.com/foaf/0.1/> SELECT ?g ?n WHERE { { ?p foaf:name ?n } UNION { GRAPH ?g { ?p foaf:name ?n } } } ORDER BY ?g ?n";
    let expected = work.ok(&["query", "--location", "plain", names]);
    assert_eq!(expected.lines().count(), 6);
    assert_eq!(work.ok(&["query", "--location", "disk", names]), expected);
    assert_eq!(work.ok(&["query", "--location", "disk", "--storage", "disk", "--storage-memory", "64M", names]), expected);
    let dump = work.ok(&["dump", "--location", "plain"]);
    assert_eq!(dump.lines().count(), 11);
    assert_eq!(sorted_lines(&work.ok(&["dump", "--location", "disk"])), sorted_lines(&dump));
    for arguments in [&["--graph", "http://example.org/g", "--format", "nt"][..], &["--default-graph", "--format", "ttl"]] {
        let export = |store: &str| work.ok(&[&["dump", "--location", store][..], arguments].concat());
        assert_eq!(sorted_lines(&export("disk")), sorted_lines(&export("plain")), "{arguments:?}");
    }
    // Mesures : le mode, et en mode disque les fichiers, les niveaux, le budget, le cache.
    let stats = work.ok(&["stats", "--location", "disk"]);
    for expected in [
        "mode de stockage              : disk",
        "triplets du graphe par défaut : 6",
        "graphes nommés                : 2",
        "fichiers de données           : ",
        "fichiers d'index              : ",
        "entrées tenues par le journal : ",
        "budget mémoire du stockage    : 256.0 Mio",
        "cache de blocs                : ",
    ] {
        assert!(stats.contains(expected), "{expected} : {stats}");
    }
    assert!(work.ok(&["stats", "--location", "disk", "--storage-memory", "32M"]).contains("budget mémoire du stockage    : 32.0 Mio"));
    let stats = work.ok(&["stats", "--location", "plain"]);
    assert!(stats.contains("mode de stockage              : memory") && !stats.contains("budget"), "{stats}");
    // Point de contrôle et compactage : le contenu ne change pas.
    work.ok(&["checkpoint", "--location", "disk"]);
    assert!(work.ok(&["stats", "--location", "disk"]).contains("entrées tenues par le journal : 0"));
    let output = work.run(&["optimize", "--location", "disk"]);
    assert!(output.status.success() && String::from_utf8_lossy(&output.stderr).contains("index compactés"));
    assert_eq!(sorted_lines(&work.ok(&["dump", "--location", "disk"])), sorted_lines(&dump));
    let output = work.run(&["optimize", "--location", "plain"]);
    assert!(output.status.success() && String::from_utf8_lossy(&output.stderr).contains("rien à compacter"));

    // Un mode qui n'est pas celui du dossier est refusé : le message nomme le mode
    // trouvé et la marche à suivre. Le dossier n'en souffre pas.
    let refusal = work.fails(&["stats", "--location", "disk", "--storage", "memory"], 1);
    assert!(refusal.contains("mode disque") && refusal.contains("rusted dump") && refusal.contains("--storage memory"), "{refusal}");
    let refusal = work.fails(&["update", "--location", "plain", "--storage", "disk", "CLEAR ALL"], 1);
    assert!(refusal.contains("mode mémoire") && refusal.contains("rusted dump") && refusal.contains("--storage disk"), "{refusal}");
    assert_eq!(sorted_lines(&work.ok(&["dump", "--location", "disk"])), sorted_lines(&dump));
    assert_eq!(work.ok(&["dump", "--location", "plain"]), dump);
    // Un budget donné à un magasin en mémoire est signalé comme sans effet.
    let output = work.run(&["stats", "--location", "plain", "--storage-memory", "32M"]);
    assert!(output.status.success() && String::from_utf8_lossy(&output.stderr).contains("sans effet"));
    // Un budget refusé ne crée rien.
    assert!(work.fails(&["load", "--location", "petit", "--storage", "disk", "--storage-memory", "1M", "data.ttl"], 2).contains("16M"));
    assert!(!Path::new(&work.path("petit")).exists());

    // Conversion d'un mode à l'autre : export, puis chargement dans un dossier neuf.
    work.ok(&["dump", "--location", "plain", "--output", "plain.nq"]);
    work.ok(&["load", "--location", "converted", "--storage", "disk", "plain.nq"]);
    assert!(work.ok(&["stats", "--location", "converted"]).contains("mode de stockage              : disk"));
    work.ok(&["dump", "--location", "converted", "--output", "converted.nq"]);
    work.ok(&["load", "--location", "back", "--storage", "memory", "converted.nq"]);
    assert_eq!(work.ok(&["dump", "--location", "back"]).lines().count(), 11);
    assert_eq!(work.ok(&["query", "--location", "converted", names]), expected);
    assert_eq!(work.ok(&["query", "--location", "back", names]), expected);

    // Un fichier invalide ne modifie pas un magasin en mode disque.
    std::fs::write(work.path("broken.nt"), "<http://e/s> <http://e/p> \"v\" .\nn'importe quoi\n").unwrap();
    assert!(work.fails(&["load", "--location", "disk", "broken.nt"], 1).contains("ligne 2"));
    assert_eq!(sorted_lines(&work.ok(&["dump", "--location", "disk"])), sorted_lines(&dump));

    // Le serveur : ce qui est écrit par HTTP est retrouvé par la ligne de commande, même
    // si le serveur est arrêté sans ménagement ; un dossier ouvert est verrouillé.
    let mut server = spawn_server(&work, &["--location", "disk", "--storage-memory", "16M", "--no-sync"]);
    let ask = http_request("GET", &format!("{}/sparql?query=ASK%20%7B%20%3Fs%20%3Fp%20%3Fo%20%7D", server.url), &[], None).unwrap();
    assert_eq!((ask.status, String::from_utf8_lossy(&ask.body).trim()), (200, r#"{"head":{},"boolean":true}"#));
    let put = http_request(
        "PUT",
        &format!("{}/store?graph=http%3A%2F%2Fe%2Fg", server.url),
        &[("Content-Type", "text/turtle")],
        Some(DATA.as_bytes()),
    )
    .unwrap();
    assert_eq!(put.status, 201);
    let update = http_request(
        "POST",
        &format!("{}/update", server.url),
        &[("Content-Type", "application/sparql-update")],
        Some(b"DROP GRAPH <http://example.org/g> ; INSERT DATA { <http://e/s> <http://e/p> 1 }"),
    )
    .unwrap();
    assert_eq!(update.status, 204);
    let export = http_request("GET", &format!("{}/store?graph=http%3A%2F%2Fe%2Fg", server.url), &[("Accept", "application/n-triples")], None).unwrap();
    assert_eq!((export.status, String::from_utf8_lossy(&export.body).lines().count()), (200, 5));
    assert!(work.fails(&["stats", "--location", "disk"], 1).contains("déjà ouvert"));
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    // 11 quads, moins les 5 du graphe supprimé, plus les 5 du graphe écrit et 1 triplet.
    assert_eq!(work.ok(&["dump", "--location", "disk"]).lines().count(), 12);
}

#[test]
fn benchmark_runs() {
    let work = Workspace::new();
    let report = work.ok(&["bench", "--triples", "20000", "--quick"]);
    assert!(report.contains("| Id | Mesure | Résultat | Objectif |"), "{report}");
    for id in ["CP-01", "CP-02", "CP-03", "CP-04", "CP-05", "CP-06", "CP-07", "CP-08"] {
        assert!(report.contains(&format!("| {id} |")), "{id} manque : {report}");
    }
    assert!(report.contains("20 000 triplets"));
    // Le dossier de mesure doit être vide.
    std::fs::create_dir_all(work.path("occupied")).unwrap();
    std::fs::write(work.path("occupied/file"), "x").unwrap();
    assert!(work.fails(&["bench", "--triples", "20000", "--location", "occupied"], 2).contains("vide"));
    work.ok(&["bench", "--triples", "20000", "--quick", "--location", "kept", "--keep"]);
    assert!(Path::new(&work.path("kept/checkpoint.bin")).exists());
    // Le mode explicite est le mode par défaut.
    let explicit = work.ok(&["bench", "--triples", "20000", "--quick", "--storage", "memory"]);
    assert!(explicit.contains("| CP-01 |") && !explicit.contains("| CD-08 |"), "{explicit}");
}

#[test]
fn benchmark_runs_in_disk_mode() {
    let work = Workspace::new();
    let report = work.ok(&["bench", "--triples", "20000", "--quick", "--storage", "disk", "--storage-memory", "16M"]);
    assert!(report.contains("| Id | Mesure | Résultat | Objectif |"), "{report}");
    assert!(report.contains("Mode de stockage : disk, budget mémoire du stockage de 16 Mio."), "{report}");
    for id in ["CD-02", "CD-04", "CD-05", "CD-06", "CD-07", "CD-08", "CD-09", "CD-10", "CD-12"] {
        assert!(report.contains(&format!("| {id} |")), "{id} manque : {report}");
    }
    assert!(!report.contains("| CP-01 |"), "{report}");
    assert!(report.contains("20 000 triplets"));
    // Les données engendrées et le magasin restent dans le dossier demandé.
    work.ok(&["bench", "--triples", "20000", "--quick", "--storage", "disk", "--location", "kept", "--keep"]);
    assert!(Path::new(&work.path("kept/donnees.nt")).exists());
    assert!(Path::new(&work.path("kept/magasin/MANIFEST")).exists());
    // Le magasin laissé est un magasin en mode disque ordinaire : 20 000 triplets et les 5 200 des transactions.
    let stats = work.ok(&["stats", "--location", "kept/magasin"]);
    assert!(stats.contains("mode de stockage") && stats.contains("disk"), "{stats}");
    assert!(stats.contains("25200"), "{stats}");
}

/// Le mode disque dans un processus confiné à 32 Mio d'espace d'adressage, sous un
/// budget de 16 Mio : 600 000 triplets — une cinquantaine de mébioctets de fichiers —
/// sont chargés, comptés, copiés dans un graphe nommé, puis ce graphe est supprimé.
/// Le mode mémoire ne peut pas même les charger dans cet espace ; et `COPY` n'y
/// tiendrait pas davantage s'il gardait en mémoire le graphe qu'il copie (un million
/// d'emplacements de 24 octets, une fois le vecteur agrandi).
///
/// `MALLOC_ARENA_MAX=1` : voir [`confined_query`].
#[cfg(target_os = "linux")]
#[test]
fn disk_mode_fits_a_confined_process() {
    const SUBJECTS: usize = 60_000;
    let work = Workspace::new();
    let mut data = String::with_capacity(64 << 20);
    for i in 0..SUBJECTS {
        let subject = format!("<http://example.org/s/{i}>");
        data.push_str(&format!("{subject} <http://example.org/nom> \"sujet numéro {i}\" .\n"));
        data.push_str(&format!("{subject} <http://example.org/rang> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n", i % 1000));
        for k in 0..8 {
            let other = (i * 7919 + k * 104_729) % SUBJECTS;
            data.push_str(&format!("{subject} <http://example.org/p{k}> <http://example.org/s/{other}> .\n"));
        }
    }
    std::fs::write(work.path("grand.nt"), data).unwrap();
    let confined = |arguments: &[&str]| -> Output {
        Command::new("sh")
            .args(["-c", "ulimit -c 0; ulimit -v 32768 && exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_rusted")])
            .args(arguments)
            .env("MALLOC_ARENA_MAX", "1")
            .current_dir(&work.0)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let ok = |arguments: &[&str]| -> String {
        let output = confined(arguments);
        assert!(output.status.success(), "{arguments:?} : {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    // Témoin : dans cet espace, le mode mémoire ne peut pas charger ces données.
    let output = confined(&["load", "--location", "memoire", "grand.nt"]);
    assert!(!output.status.success(), "le confinement est sans effet");

    ok(&["load", "--location", "disque", "--storage", "disk", "--storage-memory", "16M", "grand.nt"]);
    let count = |pattern: &str| -> String {
        let query = format!("SELECT (COUNT(*) AS ?n) WHERE {{ {pattern} }}");
        ok(&["query", "--location", "disque", "--storage-memory", "16M", &query])
    };
    let update = |update: &str| ok(&["update", "--location", "disque", "--storage-memory", "16M", update]);
    assert!(count("?s ?p ?o").contains("\"600000\""));
    update("COPY DEFAULT TO <http://example.org/copie>");
    assert!(count("GRAPH <http://example.org/copie> { ?s ?p ?o }").contains("\"600000\""));
    assert!(count("GRAPH ?g { <http://example.org/s/59999> ?p ?o }").contains("\"10\""));
    assert!(count("?s ?p ?o").contains("\"600000\""));
    update("DROP GRAPH <http://example.org/copie>");
    let stats = ok(&["stats", "--location", "disque", "--storage-memory", "16M"]);
    assert!(stats.contains("triplets du graphe par défaut : 600000"), "{stats}");
    assert!(stats.contains("quads des graphes nommés      : 0"), "{stats}");
    assert!(stats.contains("graphes nommés                : 0"), "{stats}");
}

/// Requête de quelques lignes dont le résultat double de taille à chaque `BIND`.
#[cfg(target_os = "linux")]
fn doubling(steps: usize, tail: &str) -> String {
    let mut query = String::from("SELECT ?r WHERE { BIND(\"aaaaaaaa\" AS ?v0) ");
    for step in 1..=steps {
        query.push_str(&format!("BIND(CONCAT(?v{}, ?v{}) AS ?v{step}) ", step - 1, step - 1));
    }
    query.push_str(&format!("BIND({} AS ?r) }}", tail.replace("?last", &format!("?v{steps}"))));
    query
}

/// Requête de `variables` variables et de `branches` branches d'union : sa taille croît
/// comme la somme des deux nombres, la mémoire de sa planification comme leur produit.
#[cfg(target_os = "linux")]
fn wide_unions(variables: usize, branches: usize) -> String {
    let header: String = (0..variables).map(|i| format!("?v{i} ")).collect();
    let last = variables - 1;
    let branch = format!("{{ ?v{last} <http://e/p> 1 }}");
    format!(
        "SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ({header}) {{ }} {} }}",
        vec![branch; branches].join(" UNION ")
    )
}

/// Exécute `rusted query` sur `query`, sous le plafond de mémoire `limit`, dans un
/// processus limité à 64 Mio d'espace d'adressage.
///
/// `MALLOC_ARENA_MAX=1` : dans un espace d'adressage aussi étroit, l'allocateur de la
/// glibc ne peut pas créer la zone propre à un fil d'exécution secondaire (elle
/// réserve 64 Mio d'adresses) et sert alors chacune de ses allocations par une
/// projection distincte d'au moins une page — une requête évaluée dans un fil dédié
/// y occuperait cent fois sa mémoire. Une seule zone, partagée, rend la limite du
/// système significative.
#[cfg(target_os = "linux")]
fn confined_query(work: &Workspace, options: &[&str], limit: &str, query: &str) -> Output {
    std::fs::write(work.path("query.rq"), query).unwrap();
    Command::new("sh")
        .args(["-c", "ulimit -c 0; ulimit -v 65536 && exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_rusted")])
        .args(["query", "--memory-limit", limit, "--timeout", "60", "--file", "query.rq"])
        .args(options)
        .env("MALLOC_ARENA_MAX", "1")
        .current_dir(&work.0)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Point d'accès factice : répond `body` à toute requête HTTP, et rend son adresse.
#[cfg(target_os = "linux")]
fn canned_endpoint(media_type: &'static str, body: String) -> String {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/sparql", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // Lit la requête entière (en-têtes, puis corps annoncé) avant de répondre.
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let Ok(read) = stream.read(&mut buffer) else { break };
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                let Some(head_end) = request.windows(4).position(|window| window == b"\r\n\r\n") else { continue };
                let head = String::from_utf8_lossy(&request[..head_end]).to_ascii_lowercase();
                let length = head
                    .split("\r\n")
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |value| value.trim().parse::<usize>().unwrap());
                if request.len() >= head_end + 4 + length {
                    break;
                }
            }
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {media_type}\r\nContent-Length: {}\r\n\r\n", body.len());
            // Le client peut cesser de lire une réponse qu'il juge trop longue.
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body.as_bytes()));
        }
    });
    url
}

/// Les réponses d'un service distant sont décodées sous le plafond de mémoire, quelle
/// que soit leur forme : des réponses de quelques centaines de kilooctets, dont le
/// décodage naïf demanderait des centaines de mégaoctets ou des gigaoctets, échouent
/// proprement dans un processus limité à 64 Mio d'espace d'adressage.
#[cfg(target_os = "linux")]
#[test]
fn service_responses_are_decoded_under_the_memory_limit() {
    const JSON: &str = "application/sparql-results+json";
    const XML: &str = "application/sparql-results+xml";
    let work = Workspace::new();
    let call = |limit: &str, endpoint: &str| {
        let query = format!("SELECT (COUNT(*) AS ?n) WHERE {{ SERVICE <{endpoint}> {{ ?s ?p ?o }} }}");
        confined_query(&work, &["--allow-network", "--results-format", "csv"], limit, &query)
    };
    let names: Vec<String> = (0..10_000).map(|i| format!("\"v{i}\"")).collect();
    let zeros = vec!["0"; 400_000].join(",");
    let elements = "<k/>".repeat(500_000);
    let bombs = [
        // 10 000 variables déclarées et 50 000 solutions vides : chaque solution décodée
        // est un vecteur de 10 000 cases (28 Go en tout pour 250 Ko de texte).
        (JSON, format!(r#"{{"head":{{"vars":[{}]}},"results":{{"bindings":[{}]}}}}"#, names.join(","), vec!["{}"; 50_000].join(","))),
        // Un terme alourdi d'un membre inutile de 400 000 valeurs.
        (
            JSON,
            format!(
                r#"{{"head":{{"vars":["x"]}},"results":{{"bindings":[{{"x":{{"type":"uri","value":"http://e/x","junk":[{zeros}]}}}}]}}}}"#
            ),
        ),
        // XML : une solution alourdie de 500 000 éléments de quatre octets, qui en
        // occupent près de deux cents chacun (100 Mo d'arbre pour 2 Mo de texte).
        (
            XML,
            format!(
                "<sparql xmlns='http://www.w3.org/2005/sparql-results#'><head><variable name='x'/></head><results>\
                 <result><binding name='x'><uri>http://e/x</uri><j>{elements}</j></binding></result>\
                 </results></sparql>"
            ),
        ),
        // XML : les mêmes éléments hors de toute solution, que l'arbre du document retient.
        (
            XML,
            format!(
                "<sparql xmlns='http://www.w3.org/2005/sparql-results#'><head><variable name='x'/></head>\
                 <results><j>{elements}</j></results></sparql>"
            ),
        ),
        // Solutions ordinaires, mais trop nombreuses pour le plafond.
        (
            JSON,
            format!(
                r#"{{"head":{{"vars":["x"]}},"results":{{"bindings":[{}]}}}}"#,
                vec![r#"{"x":{"type":"literal","value":"une valeur ordinaire"}}"#; 100_000].join(",")
            ),
        ),
    ];
    let endpoints: Vec<String> = bombs.into_iter().map(|(media_type, body)| canned_endpoint(media_type, body)).collect();
    for (index, endpoint) in endpoints.iter().enumerate() {
        let output = call("16M", endpoint);
        let message = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "réponse n° {index} : {message}");
        assert!(message.contains("plafond de mémoire"), "réponse n° {index} : {message}");
    }
    // Témoins : sans plafond, les réponses qui amplifient épuisent l'espace d'adressage.
    for index in [0, 2, 3] {
        let output = call("0", &endpoints[index]);
        assert_ne!(output.status.code(), Some(1), "réponse n° {index} : {}", String::from_utf8_lossy(&output.stderr));
        assert!(!output.status.success(), "réponse n° {index}");
    }
    // Témoin : dans le même processus confiné, une réponse ordinaire est décodée.
    let ordinary = canned_endpoint(
        JSON,
        format!(
            r#"{{"head":{{"vars":["x"]}},"results":{{"bindings":[{}]}}}}"#,
            vec![r#"{"x":{"type":"literal","value":"une valeur ordinaire"}}"#; 1_000].join(",")
        ),
    );
    let output = call("16M", &ordinary);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "n\r\n1000");
}

/// Le plafond de mémoire borne la mémoire réellement demandée au système, pas seulement
/// un compteur : sous un plafond de 16 Mio, des requêtes qui voudraient des gigaoctets
/// échouent proprement dans un processus limité à 64 Mio d'espace d'adressage. Sans
/// plafond, le même processus meurt d'une allocation refusée — ce qui montre que la
/// limite du système est effective et que ces requêtes demandent bien cette mémoire.
#[cfg(target_os = "linux")]
#[test]
fn the_memory_limit_bounds_real_allocations() {
    let work = Workspace::new();
    let confined = |limit: &str, query: &str| confined_query(&work, &[], limit, query);
    let bombs = [
        doubling(40, "STRLEN(?last)"),
        doubling(17, "STRLEN(REPLACE(?last, \"a\", ?last))"),
        doubling(17, "STRLEN(REPLACE(?last, STR(\"a\"), ?last))"),
        doubling(19, "STRLEN(ENCODE_FOR_URI(?last))"),
        doubling(19, "STRLEN(UCASE(?last))"),
        doubling(19, "STRLEN(LCASE(?last))"),
        doubling(19, "STRLEN(CONCAT(?last, ?last, ?last, ?last))"),
        doubling(19, "STRLEN(CONCAT(?last, ?last, ?last, ?last, ?last, ?last, ?last, ?last))"),
        // Huit fois un texte de 4 Mio, concaténés par un agrégat.
        "SELECT (STRLEN(GROUP_CONCAT(?v19; separator=\"\")) AS ?n) WHERE { VALUES ?i { 1 2 3 4 5 6 7 8 } ".to_owned()
            + &doubling(19, "?last")["SELECT ?r WHERE { ".len()..],
        // Analyse : un préfixe de 100 Ko employé 20 000 fois (270 Ko de texte, 2 Go une
        // fois les noms développés).
        format!(
            "PREFIX p: <http://example.org/{}/> SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?x {{ {} }} }}",
            "a".repeat(100_000),
            "p:x ".repeat(20_000)
        ),
        // Analyse : deux millions de valeurs d'un chiffre (4 Mo de texte, des centaines de
        // mégaoctets d'unités lexicales et de termes).
        format!("SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?x {{ {} }} }}", "1 ".repeat(2_000_000)),
        // Analyse, puis pile : 20 000 variables et 3 000 branches d'union, que leur
        // évaluation exigerait d'exécuter dans un fil doté d'une pile de 12 Mio.
        wide_unions(20_000, 3_000),
    ];
    for bomb in &bombs {
        let output = confined("16M", bomb);
        let message = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{message}\n{bomb}");
        assert!(message.contains("plafond de mémoire"), "{message}\n{bomb}");
    }
    // Planification : sous 32 Mio, cette requête de 48 000 variables et 2 100 branches
    // est analysée (elle coûte moins que le plafond), mais les ensembles de variables
    // que le planificateur attache à chaque branche — leur taille croît comme le produit
    // des deux nombres — n'y tiennent pas, ni dans l'espace d'adressage.
    let planned = wide_unions(48_000, 2_100);
    let own = rusted_store::parse_query(&planned, None).unwrap().complexity.bytes;
    assert!(own < 30 << 20, "coût propre de la requête : {own} octets");
    let output = confined("32M", &planned);
    let message = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{message}");
    assert!(message.contains("plafond de mémoire"), "{message}");
    let output = confined("0", &planned);
    assert!(!output.status.success() && output.status.code() != Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    // Témoin : sans plafond, la première requête épuise l'espace d'adressage.
    let output = confined("0", &bombs[0]);
    assert_ne!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success());
    // Témoin : dans le même processus confiné, une requête ordinaire aboutit.
    let output = confined("16M", &doubling(10, "STRLEN(?last)"));
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("8192"));
}

/// Inférence : options `--entailment…` des commandes query, update et dump ; commande
/// `entail` et ses codes de retour.
#[test]
fn entailment() {
    let work = Workspace::new();
    let prefixes = "@prefix : <http://example.org/> .\n@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
                    @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";
    std::fs::write(
        work.path("livres.ttl"),
        format!("{prefixes}:Article rdfs:subClassOf :Publication . :b1 a :Publication . :b2 a :Article .\n"),
    )
    .unwrap();
    let query = "SELECT ?x WHERE { ?x a <http://example.org/Publication> }";
    let rows = |output: String| output.lines().count() - 1;

    // Requêtes : sans inférence par défaut.
    assert_eq!(rows(work.ok(&["query", "--data", "livres.ttl", query])), 1);
    assert_eq!(rows(work.ok(&["query", "--data", "livres.ttl", "--entailment", "rdfs", query])), 2);
    assert_eq!(rows(work.ok(&["query", "--data", "livres.ttl", "--entailment=rhodf", query])), 2);
    assert_eq!(rows(work.ok(&["query", "--data", "livres.ttl", "--entailment", "rdf", query])), 1);
    assert!(work.fails(&["query", "--data", "livres.ttl", "--entailment", "owl", query], 2).contains("--entailment"));
    assert!(work.fails(&["query", "--data", "livres.ttl", "--entailment-memory", "beaucoup", query], 2).contains("--entailment-memory"));
    assert!(work.fails(&["query", "--data", "livres.ttl", "--entailment-inconsistent", "peut-être", query], 2).contains("refuse ou ignore"));
    // Plafond de mémoire des triplets déduits.
    let capped = work.fails(&["query", "--data", "livres.ttl", "--entailment", "rdfs", "--entailment-memory", "1K", query], 1);
    assert!(capped.contains("plafond de mémoire de l'inférence"), "{capped}");
    // Les trois moteurs d'inférence rendent les mêmes réponses.
    let everything = "SELECT ?s ?p ?o WHERE { ?s ?p ?o } ORDER BY ?s ?p ?o";
    let under = |engine: &str| work.ok(&["query", "--data", "livres.ttl", "--entailment", "rdfs", "--entailment-engine", engine, everything]);
    let incremental = under("incremental");
    assert!(incremental.lines().count() > 100);
    assert_eq!(under("reference"), incremental);
    assert_eq!(under("backward"), incremental);
    assert_eq!(work.ok(&["query", "--data", "livres.ttl", "--entailment", "rdfs", everything]), incremental);
    let unknown = work.fails(&["query", "--data", "livres.ttl", "--entailment-engine", "magique", query], 2);
    assert!(unknown.contains("incremental, reference ou backward"), "{unknown}");
    // Le moteur arrière dit ce qu'il a fait : un motif sélectif est prouvé, sans
    // fermeture ; tous les triplets la demandent, pour la requête.
    let told = |text: &str| -> String {
        let output = work.run(&["query", "--data", "livres.ttl", "--entailment", "rdfs", "--entailment-engine", "backward", "--entailment-stats", text]);
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    let selective = told(query);
    assert!(selective.contains("aucun triplet déduit gardé, preuves à la demande") && !selective.contains(" tours, "), "{selective}");
    assert!(selective.contains("moteur arrière : 1 motif prouvé à la demande, 0 fermeture calculée pour la requête"), "{selective}");
    assert!(told(everything).contains(", 1 fermeture calculée pour la requête"));

    // Magasin durable : mise à jour sous inférence, export avec et sans triplets déduits.
    work.ok(&["load", "--location", "store", "livres.ttl"]);
    let update = "INSERT { ?x <http://example.org/listed> true } WHERE { ?x a <http://example.org/Publication> }";
    work.ok(&["update", "--location", "store", "--entailment", "rdfs", update]);
    assert_eq!(rows(work.ok(&["query", "--location", "store", "SELECT ?x WHERE { ?x <http://example.org/listed> true }"])), 2);
    let explicit = work.ok(&["dump", "--location", "store"]);
    assert_eq!(explicit.lines().count(), 5);
    let entailed = work.ok(&["dump", "--location", "store", "--entailment", "rdfs"]);
    assert!(entailed.lines().count() > 100);
    assert!(entailed.contains("<http://example.org/b2> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.org/Publication> ."));
    for line in explicit.lines() {
        assert!(entailed.contains(line), "{line}");
    }
    let rho = work.ok(&["dump", "--location", "store", "--entailment", "rhodf", "--default-graph", "--format", "nt"]);
    assert!(rho.lines().count() > 5 && rho.lines().count() < 30, "{rho}");

    // Cohérence d'un graphe du magasin.
    assert_eq!(work.ok(&["entail", "--location", "store", "--entailment", "rdfs", "--check"]).trim(), "cohérent");
    assert!(work.fails(&["entail", "--location", "store", "--check"], 2).contains("régime"));
    work.ok(&["update", "--location", "store", "PREFIX : <http://example.org/> PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#> \
        INSERT DATA { :p rdfs:range <http://www.w3.org/1999/02/22-rdf-syntax-ns#langString> . :a :p \"x\" }"]);
    let output = work.run(&["entail", "--location", "store", "--entailment", "rdfs", "--check"]);
    assert_eq!(output.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&output.stdout).contains("incohérent"), "{output:?}");
    // Une requête sur ce graphe est refusée ; --entailment-inconsistent ignore la laisse passer.
    let refused = work.fails(&["query", "--location", "store", "--entailment", "rdfs", query], 1);
    assert!(refused.contains("incohérent") && refused.contains("langString"), "{refused}");
    assert_eq!(rows(work.ok(&["query", "--location", "store", "--entailment", "rdfs", "--entailment-inconsistent", "ignore", query])), 2);
    assert_eq!(rows(work.ok(&["query", "--location", "store", query])), 1);

    // « S entraîne E » entre deux fichiers.
    std::fs::write(work.path("oui.ttl"), format!("{prefixes}:b2 a :Publication . _:x rdfs:subClassOf :Publication .\n")).unwrap();
    std::fs::write(work.path("non.ttl"), format!("{prefixes}:b1 a :Article .\n")).unwrap();
    std::fs::write(work.path("absurde.ttl"), format!("{prefixes}:p rdfs:range rdf:langString . :a :p \"x\" .\n")).unwrap();
    std::fs::write(work.path("dix.ttl"), format!("{prefixes}:a :p \"010\"^^xsd:integer .\n")).unwrap();
    std::fs::write(work.path("dix-canonique.ttl"), format!("{prefixes}:a :p \"10\"^^xsd:integer .\n")).unwrap();
    assert_eq!(work.ok(&["entail", "livres.ttl", "oui.ttl"]).trim(), "entraîné");
    let verdict = |arguments: &[&str]| {
        let output = work.run(arguments);
        (output.status.code(), String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    assert_eq!(verdict(&["entail", "livres.ttl", "non.ttl"]), (Some(3), "non entraîné".to_owned()));
    assert_eq!(verdict(&["entail", "--regime", "simple", "livres.ttl", "oui.ttl"]).0, Some(3));
    assert_eq!(verdict(&["entail", "--regime", "rdf", "livres.ttl", "oui.ttl"]).0, Some(3));
    assert_eq!(verdict(&["entail", "--regime", "rhodf", "livres.ttl", "oui.ttl"]).0, Some(0));
    let (code, message) = verdict(&["entail", "absurde.ttl", "non.ttl"]);
    assert_eq!(code, Some(4));
    assert!(message.starts_with("prémisses incohérentes") && message.contains("langString"), "{message}");
    assert_eq!(verdict(&["entail", "--regime", "rhodf", "absurde.ttl", "non.ttl"]).0, Some(3));
    // Types de données reconnus à la demande.
    assert_eq!(verdict(&["entail", "dix.ttl", "dix-canonique.ttl"]).0, Some(3));
    let integer = "http://www.w3.org/2001/XMLSchema#integer";
    assert_eq!(verdict(&["entail", "--recognize", integer, "dix.ttl", "dix-canonique.ttl"]).0, Some(0));
    assert_eq!(verdict(&["entail", "--regime", "simple", "--recognize", integer, "dix.ttl", "dix-canonique.ttl"]).0, Some(0));
    // Mauvais usages.
    assert!(work.fails(&["entail", "livres.ttl"], 2).contains("deux fichiers"));
    assert!(work.fails(&["entail", "--recognize", "http://example.org/dt", "livres.ttl", "oui.ttl"], 2).contains("inconnu"));
    assert!(work.fails(&["entail", "--regime", "d", "livres.ttl", "oui.ttl"], 2).contains("--recognize"));
    assert!(work.fails(&["entail", "livres.ttl", "absent.ttl"], 1).contains("absent.ttl"));
    // L'aide présente l'inférence.
    assert!(work.ok(&["help", "entailment"]).contains("rhodf"));
    assert!(work.ok(&["help", "entailment"]).contains("--entailment-engine"));
    assert!(work.ok(&["update", "--help"]).contains("--entailment-engine"));
    assert!(work.ok(&["help", "entail"]).contains("--recognize"));
    assert!(work.ok(&["query", "--help"]).contains("--entailment"));
    assert!(work.ok(&["help"]).contains("entail "));
}

/// Inférence : dans un magasin durable, les triplets déduits sont sauvegardés dans le
/// dossier du magasin ; les commandes suivantes les relisent au lieu de les recalculer,
/// et les points de contrôle les réécrivent — dans les deux modes de stockage.
#[test]
fn entailment_save() {
    let work = Workspace::new();
    let prefixes = "@prefix : <http://example.org/> .\n@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n";
    std::fs::write(
        work.path("livres.ttl"),
        format!("{prefixes}:Article rdfs:subClassOf :Publication . :b1 a :Publication . :b2 a :Article .\n"),
    )
    .unwrap();
    let query = "SELECT ?x WHERE { ?x a <http://example.org/Publication> }";
    for mode in ["memory", "disk"] {
        let store = format!("store-{mode}");
        work.ok(&["load", "--location", &store, "--storage", mode, "livres.ttl"]);
        // Fichiers de triplets déduits du dossier du magasin.
        let closures = || -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(work.path(&store))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("closure-"))
                .collect();
            names.sort();
            names
        };
        // Une requête sous RDFS : le nombre de ses lignes, et ce que --entailment-stats
        // dit de la provenance des triplets déduits.
        let ask = |options: &[&str]| -> (usize, String) {
            let mut arguments = vec!["query", "--location", &store, "--entailment", "rdfs", "--entailment-stats"];
            arguments.extend_from_slice(options);
            arguments.push(query);
            let output = work.run(&arguments);
            let stats = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(output.status.success(), "{mode} : {stats}");
            (String::from_utf8_lossy(&output.stdout).lines().count() - 1, stats)
        };
        let computed = |stats: &str| stats.contains(" tours, ") && !stats.contains("relus du disque");
        let reloaded = |stats: &str| stats.contains("relus du disque en ") && !stats.contains(" tours, ");

        // Sans inférence, ou avec --entailment-save off : rien n'est écrit.
        work.ok(&["query", "--location", &store, query]);
        let (rows, stats) = ask(&["--entailment-save", "off"]);
        assert!(rows == 2 && computed(&stats), "{mode} : {stats}");
        assert_eq!(closures(), Vec::<String>::new(), "{mode}");
        // La première requête sous inférence calcule, puis écrit ; la suivante relit.
        let (rows, stats) = ask(&[]);
        assert!(rows == 2 && computed(&stats), "{mode} : {stats}");
        assert_eq!(closures(), ["closure-99b48319f7c73c61.bin"], "{mode}");
        let (rows, stats) = ask(&[]);
        assert!(rows == 2 && reloaded(&stats), "{mode} : {stats}");
        // Le moteur de référence, et --entailment-save off, ne relisent pas.
        assert!(computed(&ask(&["--entailment-engine", "reference"]).1), "{mode}");
        // Le moteur arrière ne lit pas le fichier, et n'y touche pas : il prouve.
        let (rows, stats) = ask(&["--entailment-engine", "backward"]);
        assert!(rows == 2 && stats.contains("preuves à la demande") && !computed(&stats) && !reloaded(&stats), "{mode} : {stats}");
        assert_eq!(closures(), ["closure-99b48319f7c73c61.bin"], "{mode}");
        assert!(computed(&ask(&["--entailment-save", "off"]).1), "{mode}");
        // Une écriture par une commande qui ignore l'inférence : le journal du magasin
        // dit à la requête suivante ce qui a changé depuis le fichier.
        work.ok(&["update", "--location", &store, "INSERT DATA { <http://example.org/b3> a <http://example.org/Article> }"]);
        let (rows, stats) = ask(&[]);
        assert!(rows == 3 && reloaded(&stats), "{mode} : {stats}");

        // Un point de contrôle tronque le journal : il relit les triplets déduits, puis
        // les réécrit pour l'état qu'il laisse.
        let checkpoint = work.run(&["checkpoint", "--location", &store]);
        let report = String::from_utf8_lossy(&checkpoint.stderr).into_owned();
        assert!(checkpoint.status.success(), "{mode} : {report}");
        assert!(report.contains("triplets déduits sauvegardés : 1 graphe complété relu, 1 réécrit"), "{mode} : {report}");
        let (rows, stats) = ask(&[]);
        assert!(rows == 3 && reloaded(&stats), "{mode} : {stats}");
        if mode == "disk" {
            let optimize = work.run(&["optimize", "--location", &store, "--entailment-memory", "64M"]);
            let report = String::from_utf8_lossy(&optimize.stderr).into_owned();
            assert!(optimize.status.success() && report.contains("1 graphe complété relu"), "{report}");
            assert!(reloaded(&ask(&[]).1));
        }
        // Sans la relecture — sauvegarde désactivée, ou plafond de mémoire trop bas —, le
        // fichier ne traverse pas le point de contrôle : les triplets déduits sont
        // recalculés, et sauvegardés à nouveau.
        for options in [["--entailment-save", "off"], ["--entailment-memory", "1K"]] {
            let checkpoint = work.run(&[&["checkpoint", "--location", &store], &options[..]].concat());
            let report = String::from_utf8_lossy(&checkpoint.stderr).into_owned();
            assert!(checkpoint.status.success() && !report.contains("triplets déduits"), "{mode} {options:?} : {report}");
            let (rows, stats) = ask(&[]);
            assert!(rows == 3 && computed(&stats), "{mode} {options:?} : {stats}");
            assert!(reloaded(&ask(&[]).1), "{mode} {options:?}");
        }

        // Un fichier abîmé est écarté : les triplets déduits sont recalculés.
        let path = work.path(&format!("{store}/closure-99b48319f7c73c61.bin"));
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 9;
        bytes[last] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        let (rows, stats) = ask(&[]);
        assert!(rows == 3 && computed(&stats), "{mode} : {stats}");
        assert!(reloaded(&ask(&[]).1), "{mode}");

        // Le serveur relit les triplets déduits avant d'écouter, et le dit.
        let (mut server, banner) = spawn_server_with_banner(&work, &["--location", &store, "--entailment", "rdfs"]);
        let announced = banner.iter().find(|line| line.starts_with("triplets déduits relus du disque : "));
        assert!(announced.is_some_and(|line| line.contains(", pour 1 graphe complété, en ")), "{mode} : {banner:?}");
        let url = format!("{}/sparql?query={}", server.url, "SELECT%20%3Fx%20WHERE%20%7B%20%3Fx%20a%20%3Chttp%3A%2F%2Fexample.org%2FPublication%3E%20%7D");
        let answer = http_request("GET", &url, &[("Accept", "text/csv")], None).unwrap();
        assert_eq!((answer.status, String::from_utf8_lossy(&answer.body).lines().count()), (200, 4), "{mode}");
        server.child.kill().unwrap();
        server.child.wait().unwrap();
        // Sans fichier à relire, il n'en dit rien.
        let (mut server, banner) = spawn_server_with_banner(&work, &["--location", &store, "--entailment", "rdfs", "--entailment-save", "off"]);
        assert!(banner.iter().all(|line| !line.contains("triplets déduits")), "{mode} : {banner:?}");
        server.child.kill().unwrap();
        server.child.wait().unwrap();
    }
    // Mauvais usage ; aide.
    assert!(work.fails(&["query", "--location", "store-memory", "--entailment-save", "peut-être", query], 2).contains("on ou off"));
    let help = work.ok(&["help", "entailment"]);
    assert!(help.contains("--entailment-save <on|off>") && help.contains("closure-*.bin"), "{help}");
    for command in ["query", "update", "dump", "serve", "checkpoint", "optimize"] {
        assert!(work.ok(&[command, "--help"]).contains("--entailment-save"), "{command}");
    }
    assert!(work.ok(&["checkpoint", "--help"]).contains("--entailment-memory"));
}
