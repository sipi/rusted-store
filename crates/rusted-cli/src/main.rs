//! `rusted` : ligne de commande de rusted-store.
//!
//! Codes de retour : 0 succès, 1 échec de l'opération, 2 erreur d'usage.

#![forbid(unsafe_code)]

mod bench;

use rusted_io::serializer::QuadWriter;
use rusted_server::{Server, ServerOptions};
use rusted_store::{
    DEFAULT_PREFIXES, Error, GraphName, LoadOptions, NamedNode, QueryForm, QueryOptions, QueryParseError,
    RdfFormat, ResultsFormat, Store, StoreOptions, UpdateOptions, parse_query_within,
};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const USAGE: &str = "\
rusted — magasin de quads RDF 1.2 interrogeable en SPARQL 1.2

Usage : rusted <commande> [options] [arguments]

Commandes :
  load        charge des fichiers RDF dans un magasin
  query       exécute une requête SPARQL
  update      exécute une mise à jour SPARQL
  dump        exporte le contenu d'un magasin
  serve       sert le magasin par HTTP (SPARQL Protocol, Graph Store Protocol)
  convert     convertit un document RDF d'une syntaxe à une autre
  stats       affiche les mesures d'un magasin
  checkpoint  écrit un point de contrôle (abrège la prochaine ouverture)
  bench       mesure les performances sur des données synthétiques
  help        affiche l'aide d'une commande

« rusted help <commande> » détaille les options de chaque commande.
Formats RDF : nt (N-Triples), nq (N-Quads), ttl (Turtle), trig (TriG), rdf (RDF/XML, en lecture seulement).
Formats de résultats : json, xml, csv, tsv.
";

fn help(command: &str) -> Option<&'static str> {
    Some(match command {
        "load" => "\
Usage : rusted load --location <dossier> [options] <fichier>…

Charge des fichiers RDF. Chaque fichier est chargé en une transaction : un fichier
invalide ne modifie pas le magasin. « - » désigne l'entrée standard (avec --format).

  --location <dossier>  dossier du magasin (créé au besoin)
  --format <format>     format des fichiers (par défaut : d'après leur extension)
  --graph <iri>         graphe recevant les triplets (par défaut : le graphe par défaut)
  --base <iri>          IRI de base des références relatives (par défaut : celle du fichier)
  --no-sync             ne force pas l'écriture sur disque à chaque transaction
",
        "query" => "\
Usage : rusted query [options] [<requête>]

Exécute une requête SPARQL et écrit ses résultats sur la sortie standard.

  --location <dossier>      dossier du magasin ; sans cette option, magasin en mémoire
  --data <fichier>          charge ce fichier dans le magasin en mémoire (répétable)
  --file <fichier>          lit la requête dans ce fichier (« - » : entrée standard)
  --results-format <format> json, xml, csv ou tsv pour SELECT et ASK (défaut : tsv) ;
                            nt, ttl, nq ou trig pour CONSTRUCT et DESCRIBE (défaut : ttl)
  --output <fichier>        écrit les résultats dans ce fichier
  --base <iri>              IRI de base de la requête
  --timeout <secondes>      durée maximale d'évaluation
  --memory-limit <octets>   plafond de la mémoire de travail de la requête, analyse
                            comprise (suffixes K, M, G ; par défaut : aucun)
  --allow-network           autorise SERVICE vers des points d'accès http://
",
        "update" => "\
Usage : rusted update [options] [<mise à jour>]

Exécute une mise à jour SPARQL ; toutes ses opérations forment une transaction.

  --location <dossier>     dossier du magasin ; sans cette option, magasin en mémoire
  --data <fichier>         charge ce fichier dans le magasin en mémoire (répétable)
  --file <fichier>         lit la mise à jour dans ce fichier (« - » : entrée standard)
  --dump <fichier>         exporte le magasin dans ce fichier après la mise à jour
  --base <iri>             IRI de base de la mise à jour
  --timeout <secondes>     durée maximale d'évaluation de chaque clause WHERE
  --memory-limit <octets>  plafond de la mémoire de travail de la mise à jour : son
                           analyse, puis chaque clause WHERE et chaque document
                           de LOAD (suffixes K, M, G ; par défaut : aucun)
  --allow-file-load        autorise LOAD <file://…>
  --allow-network          autorise LOAD et SERVICE vers des adresses http://
  --no-sync                ne force pas l'écriture sur disque à chaque transaction
",
        "dump" => "\
Usage : rusted dump --location <dossier> [options]

Exporte le contenu du magasin (par défaut : tout, en N-Quads, sur la sortie standard).

  --location <dossier>  dossier du magasin
  --format <format>     nq, trig, nt ou ttl (par défaut : d'après --output, sinon nq)
  --graph <iri>         n'exporte que ce graphe nommé
  --default-graph       n'exporte que le graphe par défaut
  --output <fichier>    écrit dans ce fichier
",
        "serve" => "\
Usage : rusted serve [options]

Sert le magasin par HTTP : /sparql (requêtes et mises à jour), /query, /update,
/store (Graph Store Protocol). Le serveur ne chiffre ni n'authentifie : placez-le
derrière un frontal pour l'exposer.

  --location <dossier>     dossier du magasin ; sans cette option, magasin en mémoire
  --data <fichier>         charge ce fichier dans le magasin en mémoire (répétable)
  --bind <hôte:port>       adresse d'écoute (défaut : 127.0.0.1:7878)
  --read-only              refuse les écritures
  --timeout <secondes>     durée maximale d'évaluation (défaut : 60 ; 0 : illimitée)
  --memory-limit <octets>  plafond de la mémoire de travail de chaque requête ou
                           mise à jour (suffixes K, M, G ; défaut : 512M ; 0 : aucun)
  --threads <n>            fils d'exécution traitant les connexions
  --max-pending <n>        connexions en attente admises avant de répondre 503
  --max-body-size <octets> taille maximale du corps d'une requête (suffixes K, M, G)
  --cors                   autorise les pages Web d'autres origines
  --log                    écrit une ligne par requête sur la sortie d'erreur
  --allow-file-load        autorise LOAD <file://…>
  --allow-network          autorise LOAD et SERVICE vers des adresses http://
  --no-sync                ne force pas l'écriture sur disque à chaque transaction
",
        "convert" => "\
Usage : rusted convert [options] [<entrée> [<sortie>]]

Convertit un document RDF sans passer par un magasin. Sans argument, lit l'entrée
standard et écrit sur la sortie standard.

  --from <format>  format d'entrée (par défaut : d'après l'extension)
  --to <format>    format de sortie (par défaut : d'après l'extension, sinon nq)
  --base <iri>     IRI de base des références relatives
",
        "stats" => "\
Usage : rusted stats --location <dossier>

Affiche le nombre de triplets, de graphes et de termes, et la mémoire des index.
",
        "checkpoint" => "\
Usage : rusted checkpoint --location <dossier>

Écrit un point de contrôle : le journal des transactions repart de zéro et la
prochaine ouverture n'a plus à le rejouer.
",
        "bench" => bench::HELP,
        _ => return None,
    })
}

/// Échec d'une commande.
pub(crate) enum Failure {
    /// Mauvais usage de la ligne de commande (code de retour 2).
    Usage(String),
    /// Échec de l'opération (code de retour 1).
    Operation(String),
    /// Le lecteur de la sortie s'est retiré (« rusted … | head ») : rien d'anormal.
    OutputClosed,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::Io(error) => error.into(),
            other => Failure::Operation(other.to_string()),
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::BrokenPipe {
            Failure::OutputClosed
        } else {
            Failure::Operation(format!("erreur d'entrée-sortie : {error}"))
        }
    }
}

pub(crate) fn usage<T>(message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Usage(message.into()))
}

pub(crate) fn operation<T>(message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Operation(message.into()))
}

/// Arguments d'une commande.
pub(crate) struct Arguments {
    options: Vec<(String, Option<String>)>,
    pub(crate) positional: Vec<String>,
}

impl Arguments {
    /// `valued` : options suivies d'une valeur ; `flags` : options sans valeur.
    pub(crate) fn parse(raw: &[String], valued: &[&str], flags: &[&str]) -> Result<Self, Failure> {
        let mut arguments = Arguments { options: Vec::new(), positional: Vec::new() };
        let mut index = 0;
        let mut only_positional = false;
        while index < raw.len() {
            let argument = &raw[index];
            index += 1;
            if only_positional || !argument.starts_with("--") || argument == "-" {
                // Un tiret simple suivi d'autre chose n'est pas une option connue.
                if !only_positional && argument.starts_with('-') && argument.len() > 1 {
                    return usage(format!("option inconnue : {argument}"));
                }
                arguments.positional.push(argument.clone());
                continue;
            }
            if argument == "--" {
                only_positional = true;
                continue;
            }
            let (name, inline) = match argument[2..].split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (&argument[2..], None),
            };
            if flags.contains(&name) {
                if inline.is_some() {
                    return usage(format!("l'option --{name} ne prend pas de valeur"));
                }
                arguments.options.push((name.to_owned(), None));
            } else if valued.contains(&name) {
                let value = match inline {
                    Some(value) => value,
                    None => {
                        let Some(value) = raw.get(index) else {
                            return usage(format!("l'option --{name} attend une valeur"));
                        };
                        index += 1;
                        value.clone()
                    }
                };
                arguments.options.push((name.to_owned(), Some(value)));
            } else {
                return usage(format!("option inconnue : --{name}"));
            }
        }
        Ok(arguments)
    }

    pub(crate) fn flag(&self, name: &str) -> bool {
        self.options.iter().any(|(option, _)| option == name)
    }

    /// Valeurs d'une option répétable.
    fn values<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a str> + 'a {
        let name = name.to_owned();
        self.options.iter().filter(move |(option, _)| *option == name).filter_map(|(_, value)| value.as_deref())
    }

    /// Valeur d'une option donnée au plus une fois.
    pub(crate) fn value<'a>(&'a self, name: &str) -> Result<Option<&'a str>, Failure> {
        let mut values = self.values(name);
        let first = values.next();
        if values.next().is_some() {
            return usage(format!("l'option --{name} est donnée plusieurs fois"));
        }
        Ok(first)
    }

    fn required<'a>(&'a self, name: &str) -> Result<&'a str, Failure> {
        match self.value(name)? {
            Some(value) => Ok(value),
            None => usage(format!("l'option --{name} est requise")),
        }
    }

    pub(crate) fn number<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>, Failure> {
        match self.value(name)? {
            None => Ok(None),
            Some(value) => match value.parse() {
                Ok(number) => Ok(Some(number)),
                Err(_) => usage(format!("valeur invalide pour --{name} : {value}")),
            },
        }
    }

    fn no_positional(&self) -> Result<(), Failure> {
        match self.positional.first() {
            Some(argument) => usage(format!("argument inattendu : {argument}")),
            None => Ok(()),
        }
    }
}

fn rdf_format(name: &str) -> Result<RdfFormat, Failure> {
    let format = match name.to_ascii_lowercase().as_str() {
        "nt" | "ntriples" | "n-triples" => Some(RdfFormat::NTriples),
        "nq" | "nquads" | "n-quads" => Some(RdfFormat::NQuads),
        "ttl" | "turtle" => Some(RdfFormat::Turtle),
        "trig" => Some(RdfFormat::TriG),
        "rdf" | "xml" | "rdfxml" | "rdf/xml" => Some(RdfFormat::RdfXml),
        other => RdfFormat::from_media_type(other),
    };
    match format {
        Some(format) => Ok(format),
        None => usage(format!("format RDF inconnu : {name} (nt, nq, ttl, trig ou rdf)")),
    }
}

fn writable(format: RdfFormat) -> Result<RdfFormat, Failure> {
    if format.supports_writing() {
        Ok(format)
    } else {
        usage(format!("le format {} n'est pris en charge qu'en lecture", format.name()))
    }
}

fn format_of(path: &str) -> Result<RdfFormat, Failure> {
    match RdfFormat::from_path(Path::new(path)) {
        Some(format) => Ok(format),
        None => usage(format!("format inconnu pour {path} : précisez-le par une option")),
    }
}

fn named_node(iri: &str) -> Result<NamedNode, Failure> {
    match NamedNode::new(iri) {
        Ok(node) => Ok(node),
        Err(error) => usage(format!("IRI invalide « {iri} » : {error}")),
    }
}

fn timeout(arguments: &Arguments) -> Result<Option<Duration>, Failure> {
    match arguments.number::<f64>("timeout")? {
        None => Ok(None),
        Some(seconds) if seconds == 0.0 => Ok(None),
        Some(seconds) if seconds > 0.0 && seconds.is_finite() => Ok(Some(Duration::from_secs_f64(seconds))),
        Some(_) => usage("valeur invalide pour --timeout"),
    }
}

/// Plafond de mémoire demandé par `--memory-limit` : `None` si l'option est absente,
/// `Some(None)` pour « aucun plafond » (valeur 0).
fn memory_limit(arguments: &Arguments) -> Result<Option<Option<u64>>, Failure> {
    match arguments.value("memory-limit")? {
        None => Ok(None),
        Some(text) => match byte_size(text) {
            Some(0) => Ok(Some(None)),
            Some(bytes) => Ok(Some(Some(bytes))),
            None => usage(format!("valeur invalide pour --memory-limit : {text}")),
        },
    }
}

/// Ouvre le magasin désigné par `--location`, ou en crée un en mémoire, chargé des
/// fichiers `--data`.
fn open_store(arguments: &Arguments, need_location: bool) -> Result<Store, Failure> {
    let options = StoreOptions {
        sync: !arguments.flag("no-sync"),
        allow_file_load: arguments.flag("allow-file-load"),
        allow_network: arguments.flag("allow-network"),
        ..StoreOptions::default()
    };
    let data: Vec<&str> = arguments.values("data").collect();
    match arguments.value("location")? {
        Some(location) => {
            if !data.is_empty() {
                return usage("--data ne s'emploie pas avec --location : chargez les fichiers par « rusted load »");
            }
            match Store::open_with(location, options) {
                Ok(store) => Ok(store),
                Err(error) => operation(format!("ouverture de {location} impossible : {error}")),
            }
        }
        None if need_location => usage("l'option --location est requise"),
        None => {
            let store = Store::with_options(options);
            for file in data {
                let format = format_of(file)?;
                if let Err(error) = store.load_path_as(file, format, &LoadOptions::default()) {
                    return operation(format!("{file} : {error}"));
                }
            }
            Ok(store)
        }
    }
}

/// Texte d'une requête : argument, fichier (`--file`) ou entrée standard.
fn operation_text(arguments: &Arguments, what: &str) -> Result<String, Failure> {
    match (arguments.value("file")?, arguments.positional.as_slice()) {
        (Some("-"), []) => {
            let mut text = String::new();
            io::stdin().read_to_string(&mut text)?;
            Ok(text)
        }
        (Some(file), []) => match std::fs::read_to_string(file) {
            Ok(text) => Ok(text),
            Err(error) => operation(format!("lecture de {file} impossible : {error}")),
        },
        (None, [text]) => Ok(text.clone()),
        (None, []) => usage(format!("{what} manquante : donnez-la en argument ou par --file")),
        (Some(_), _) => usage(format!("{what} donnée deux fois : en argument et par --file")),
        (None, _) => usage(format!("une seule {what} est attendue (mettez-la entre guillemets)")),
    }
}

/// Sortie : un fichier, ou la sortie standard.
fn output(path: Option<&str>) -> Result<Box<dyn Write + Send>, Failure> {
    Ok(match path {
        Some(path) => match File::create(path) {
            Ok(file) => Box::new(BufWriter::with_capacity(1 << 16, file)),
            Err(error) => return operation(format!("création de {path} impossible : {error}")),
        },
        None => Box::new(BufWriter::with_capacity(1 << 16, io::stdout())),
    })
}

fn load(raw: &[String]) -> Result<(), Failure> {
    let arguments = Arguments::parse(raw, &["location", "format", "graph", "base"], &["no-sync"])?;
    if arguments.positional.is_empty() {
        return usage("aucun fichier à charger");
    }
    let format = arguments.value("format")?.map(rdf_format).transpose()?;
    let graph = arguments.value("graph")?.map(named_node).transpose()?.map(GraphName::NamedNode);
    let options = LoadOptions { base_iri: arguments.value("base")?.map(str::to_owned), graph };
    let store = open_store(&arguments, true)?;
    for file in &arguments.positional {
        let started = Instant::now();
        let report = if file == "-" {
            let Some(format) = format else { return usage("--format est requis pour lire l'entrée standard") };
            store.load_read(BufReader::with_capacity(1 << 16, io::stdin().lock()), format, &options)
        } else {
            let format = match format {
                Some(format) => format,
                None => format_of(file)?,
            };
            store.load_path_as(file, format, &options)
        };
        let report = match report {
            Ok(report) => report,
            Err(error) => return operation(format!("{file} : {error}")),
        };
        let seconds = started.elapsed().as_secs_f64();
        eprintln!(
            "{file} : {} quads lus, {} ajoutés en {seconds:.2} s ({:.0} quads/s)",
            report.read,
            report.added,
            report.read as f64 / seconds.max(1e-9)
        );
    }
    Ok(())
}

fn query(raw: &[String]) -> Result<(), Failure> {
    let valued = ["location", "data", "file", "results-format", "output", "base", "timeout", "memory-limit"];
    let arguments = Arguments::parse(raw, &valued, &["allow-network"])?;
    let text = operation_text(&arguments, "requête")?;
    let base = arguments.value("base")?.map(str::to_owned);
    let options = QueryOptions {
        base_iri: base,
        timeout: timeout(&arguments)?,
        memory_limit: memory_limit(&arguments)?.flatten(),
        dataset: None,
    };
    // L'analyse est soumise au même plafond de mémoire que l'évaluation.
    let query = match parse_query_within(&text, options.base_iri.as_deref(), options.memory_limit) {
        Ok(query) => query,
        Err(QueryParseError::Syntax(error)) => return operation(format!("requête invalide : {error}")),
        Err(QueryParseError::MemoryLimit) => return Err(Error::from(QueryParseError::MemoryLimit).into()),
    };
    let format = arguments.value("results-format")?;
    let store = open_store(&arguments, false)?;
    let out = output(arguments.value("output")?)?;
    match query.form {
        QueryForm::Select | QueryForm::Ask => {
            let format = match format.map(str::to_ascii_lowercase).as_deref() {
                None | Some("tsv") => ResultsFormat::Tsv,
                Some("json" | "srj") => ResultsFormat::Json,
                Some("xml" | "srx") => ResultsFormat::Xml,
                Some("csv") => ResultsFormat::Csv,
                Some(other) => {
                    return usage(format!(
                        "format {other} inadapté à une requête SELECT ou ASK (json, xml, csv ou tsv)"
                    ));
                }
            };
            store.write_query_results(&query, &options, format, out)?.flush()?;
        }
        QueryForm::Construct(_) | QueryForm::Describe(_) => {
            let format = match format {
                None => RdfFormat::Turtle,
                Some(name) => writable(rdf_format(name)?)?,
            };
            store.write_query_graph(&query, &options, format, out)?;
        }
    }
    Ok(())
}

fn update(raw: &[String]) -> Result<(), Failure> {
    let valued = ["location", "data", "file", "dump", "base", "timeout", "memory-limit"];
    let arguments = Arguments::parse(raw, &valued, &["allow-file-load", "allow-network", "no-sync"])?;
    let text = operation_text(&arguments, "mise à jour")?;
    let dump = arguments.value("dump")?;
    let dump_format = dump.map(format_of).transpose()?.map(writable).transpose()?;
    let options = UpdateOptions {
        base_iri: arguments.value("base")?.map(str::to_owned),
        timeout: timeout(&arguments)?,
        memory_limit: memory_limit(&arguments)?.flatten(),
        dataset: None,
    };
    let store = open_store(&arguments, false)?;
    store.update_with(&text, &options)?;
    if let (Some(path), Some(format)) = (dump, dump_format) {
        store.dump(output(Some(path))?, format, None)?;
    }
    Ok(())
}

fn dump(raw: &[String]) -> Result<(), Failure> {
    let arguments = Arguments::parse(raw, &["location", "format", "graph", "output"], &["default-graph"])?;
    arguments.no_positional()?;
    let path = arguments.value("output")?;
    let format = match (arguments.value("format")?, path) {
        (Some(name), _) => rdf_format(name)?,
        (None, Some(path)) => format_of(path)?,
        (None, None) => RdfFormat::NQuads,
    };
    let format = writable(format)?;
    let graph = match (arguments.value("graph")?, arguments.flag("default-graph")) {
        (Some(_), true) => return usage("--graph et --default-graph s'excluent"),
        (Some(iri), false) => Some(GraphName::NamedNode(named_node(iri)?)),
        (None, true) => Some(GraphName::DefaultGraph),
        (None, false) => None,
    };
    let store = open_store(&arguments, true)?;
    if let Some(GraphName::NamedNode(name)) = &graph {
        if !store.contains_named_graph(name) {
            return operation(format!("le graphe <{}> n'existe pas", name.as_str()));
        }
    }
    store.dump(output(path)?, format, graph.as_ref())?;
    Ok(())
}

/// Taille en octets, avec suffixe facultatif K, M ou G.
fn byte_size(text: &str) -> Option<u64> {
    let (digits, factor) = match text.to_ascii_uppercase().as_str() {
        value if value.ends_with('K') => (&text[..text.len() - 1], 1u64 << 10),
        value if value.ends_with('M') => (&text[..text.len() - 1], 1 << 20),
        value if value.ends_with('G') => (&text[..text.len() - 1], 1 << 30),
        _ => (text, 1),
    };
    digits.parse::<u64>().ok()?.checked_mul(factor)
}

fn serve(raw: &[String]) -> Result<(), Failure> {
    let valued = ["location", "data", "bind", "timeout", "memory-limit", "threads", "max-pending", "max-body-size"];
    let flags = ["read-only", "cors", "log", "allow-file-load", "allow-network", "no-sync"];
    let arguments = Arguments::parse(raw, &valued, &flags)?;
    arguments.no_positional()?;
    let mut options = ServerOptions {
        read_only: arguments.flag("read-only"),
        cors: arguments.flag("cors"),
        log: arguments.flag("log"),
        ..ServerOptions::default()
    };
    if arguments.value("timeout")?.is_some() {
        options.query_timeout = timeout(&arguments)?;
    }
    if let Some(limit) = memory_limit(&arguments)? {
        options.query_memory_limit = limit;
    }
    if let Some(threads) = arguments.number::<usize>("threads")? {
        if threads == 0 {
            return usage("--threads doit valoir au moins 1");
        }
        options.threads = threads;
    }
    if let Some(pending) = arguments.number::<usize>("max-pending")? {
        options.max_pending = pending;
    }
    if let Some(size) = arguments.value("max-body-size")? {
        match byte_size(size) {
            Some(bytes) => options.max_body_bytes = bytes,
            None => return usage(format!("valeur invalide pour --max-body-size : {size}")),
        }
    }
    let bind = arguments.value("bind")?.unwrap_or("127.0.0.1:7878");
    let store = open_store(&arguments, false)?;
    let stats = store.stats();
    let server = match Server::bind(store, bind, options.clone()) {
        Ok(server) => server,
        Err(error) => return operation(format!("écoute sur {bind} impossible : {error}")),
    };
    let address = server.local_addr()?;
    eprintln!(
        "rusted-store {} : {} quads, {} graphes nommés, {}{}",
        env!("CARGO_PKG_VERSION"),
        stats.default_graph_triples + stats.named_graph_quads,
        stats.named_graphs,
        if stats.persistent { "magasin durable" } else { "magasin en mémoire" },
        if options.read_only { ", lecture seule" } else { "" },
    );
    eprintln!("écoute sur http://{address}/ — points d'accès : /sparql, /query, /update, /store");
    server.run()?;
    Ok(())
}

fn convert(raw: &[String]) -> Result<(), Failure> {
    let arguments = Arguments::parse(raw, &["from", "to", "base"], &[])?;
    let (input, target) = match arguments.positional.as_slice() {
        [] => (None, None),
        [input] => (Some(input.as_str()), None),
        [input, target] => (Some(input.as_str()), Some(target.as_str())),
        _ => return usage("au plus deux arguments : l'entrée et la sortie"),
    };
    let input = input.filter(|input| *input != "-");
    let target = target.filter(|target| *target != "-");
    let from = match (arguments.value("from")?, input) {
        (Some(name), _) => rdf_format(name)?,
        (None, Some(path)) => format_of(path)?,
        (None, None) => return usage("--from est requis pour lire l'entrée standard"),
    };
    let to = match (arguments.value("to")?, target) {
        (Some(name), _) => rdf_format(name)?,
        (None, Some(path)) => format_of(path)?,
        (None, None) => RdfFormat::NQuads,
    };
    let to = writable(to)?;
    let (text, base) = match input {
        Some(path) => {
            let text = match std::fs::read_to_string(path) {
                Ok(text) => text,
                Err(error) => return operation(format!("lecture de {path} impossible : {error}")),
            };
            (text, rusted_store::remote::file_iri(Path::new(path)))
        }
        None => {
            let mut text = String::new();
            io::stdin().read_to_string(&mut text)?;
            (text, None)
        }
    };
    let base = arguments.value("base")?.map(str::to_owned).or(base);
    let prefixes: Vec<(String, String)> =
        DEFAULT_PREFIXES.iter().map(|(prefix, namespace)| ((*prefix).to_owned(), (*namespace).to_owned())).collect();
    let mut writer = QuadWriter::new(output(target)?, to, &prefixes);
    let mut failure: Option<Failure> = None;
    let parsed = rusted_io::parse_str(from, &text, base.as_deref(), &mut |quad| {
        if failure.is_some() {
            return;
        }
        if quad.graph_name != GraphName::DefaultGraph && !to.supports_named_graphs() {
            failure = Some(Failure::Operation(format!(
                "le document contient des graphes nommés, que le format {} ne représente pas",
                to.name()
            )));
            return;
        }
        if let Err(error) = writer.write_quad(&quad) {
            failure = Some(error.into());
        }
    });
    if let Some(failure) = failure {
        return Err(failure);
    }
    if let Err(error) = parsed {
        return operation(format!("{} : {error}", input.unwrap_or("entrée standard")));
    }
    writer.finish()?.flush()?;
    Ok(())
}

fn stats(raw: &[String]) -> Result<(), Failure> {
    let arguments = Arguments::parse(raw, &["location"], &[])?;
    arguments.no_positional()?;
    arguments.required("location")?;
    let stats = open_store(&arguments, true)?.stats();
    let quads = stats.default_graph_triples + stats.named_graph_quads;
    let report = format!(
        "triplets du graphe par défaut : {}\nquads des graphes nommés      : {}\ngraphes nommés                : {}\n\
         chaînes du dictionnaire       : {}\ntermes-triplets               : {}\n\
         mémoire des index             : {:.1} Mio ({:.0} octets par quad)\n",
        stats.default_graph_triples,
        stats.named_graph_quads,
        stats.named_graphs,
        stats.strings,
        stats.triple_terms,
        stats.index_bytes as f64 / (1 << 20) as f64,
        stats.index_bytes as f64 / quads.max(1) as f64
    );
    io::stdout().write_all(report.as_bytes())?;
    Ok(())
}

fn checkpoint(raw: &[String]) -> Result<(), Failure> {
    let arguments = Arguments::parse(raw, &["location"], &[])?;
    arguments.no_positional()?;
    arguments.required("location")?;
    let store = open_store(&arguments, true)?;
    let started = Instant::now();
    store.checkpoint()?;
    eprintln!("point de contrôle écrit en {:.2} s", started.elapsed().as_secs_f64());
    Ok(())
}

fn run(arguments: &[String]) -> Result<(), Failure> {
    let Some(command) = arguments.first() else {
        eprint!("{USAGE}");
        return Err(Failure::Usage("commande manquante".to_owned()));
    };
    let rest = &arguments[1..];
    if rest.iter().take_while(|argument| *argument != "--").any(|argument| argument == "--help" || argument == "-h") {
        if let Some(text) = help(command) {
            print!("{text}");
            return Ok(());
        }
    }
    match command.as_str() {
        "load" => load(rest),
        "query" => query(rest),
        "update" => update(rest),
        "dump" => dump(rest),
        "serve" => serve(rest),
        "convert" => convert(rest),
        "stats" => stats(rest),
        "checkpoint" => checkpoint(rest),
        "bench" => bench::run(rest),
        "help" | "--help" | "-h" => {
            match rest.first() {
                None => print!("{USAGE}"),
                Some(topic) => match help(topic) {
                    Some(text) => print!("{text}"),
                    None => return usage(format!("commande inconnue : {topic}")),
                },
            }
            Ok(())
        }
        "--version" | "-V" | "version" => {
            println!("rusted {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => usage(format!("commande inconnue : {other}")),
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(()) | Err(Failure::OutputClosed) => ExitCode::SUCCESS,
        Err(Failure::Operation(message)) => {
            eprintln!("rusted : {message}");
            ExitCode::from(1)
        }
        Err(Failure::Usage(message)) => {
            eprintln!("rusted : {message}\nEssayez « rusted help ».");
            ExitCode::from(2)
        }
    }
}
