//! `rusted` : ligne de commande de rusted-store.
//!
//! Codes de retour : 0 succès, 1 échec de l'opération, 2 erreur d'usage ; la commande
//! `entail` répond en outre 3 (non entraîné) ou 4 (incohérent).

#![forbid(unsafe_code)]

mod bench;

use rusted_io::serializer::QuadWriter;
use rusted_server::{Server, ServerOptions};
use rusted_store::inference::{Datatype, Recognized, Regime, Verdict, entails};
use rusted_store::{
    DEFAULT_PREFIXES, DEFAULT_STORAGE_MEMORY, Entailment, EntailmentEngine, Error, GraphName, LoadOptions,
    MIN_STORAGE_MEMORY, NamedNode, OnInconsistent, Quad, QueryForm, QueryOptions, QueryParseError, RdfFormat,
    ResultsFormat, StorageMode, Store, StoreOptions, Triple, UpdateOptions, parse_query_within,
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
  entail      dit si un graphe en entraîne un autre, ou si un graphe est cohérent
  convert     convertit un document RDF d'une syntaxe à une autre
  stats       affiche les mesures d'un magasin
  checkpoint  écrit un point de contrôle (abrège la prochaine ouverture)
  optimize    compacte les index d'un magasin en mode disk (accélère les lectures)
  bench       mesure les performances sur des données synthétiques
  help        affiche l'aide d'une commande

« rusted help <commande> » détaille les options de chaque commande.
« rusted help storage » présente les deux modes de stockage : memory et disk.
« rusted help entailment » présente l'inférence : régimes rdf, rdfs, rhodf et d.
Formats RDF : nt (N-Triples), nq (N-Quads), ttl (Turtle), trig (TriG), rdf (RDF/XML, en lecture seulement).
Formats de résultats : json, xml, csv, tsv.
";

/// Options de stockage, communes aux commandes qui ouvrent un dossier.
macro_rules! storage_options_help {
    () => {
        "
Stockage (« rusted help storage ») :
  --storage <mode>           mode d'un dossier neuf : memory (par défaut) ou disk ;
                             un dossier existant garde le sien
  --storage-memory <octets>  mode disk : budget mémoire du stockage (suffixes K, M, G ;
                             défaut : 256M ; minimum : 16M)
"
    };
}

/// Options d'inférence, communes aux commandes qui interrogent un magasin.
macro_rules! entailment_options_help {
    () => {
        "
Inférence (« rusted help entailment ») :
  --entailment <régime>      simple (par défaut), rdf, rdfs, rhodf ou d
  --entailment-memory <octets>
                             plafond de la mémoire des triplets déduits (défaut : 1G)
  --entailment-inconsistent <conduite>
                             face à un graphe incohérent : refuse (par défaut) ou ignore
  --entailment-engine <moteur>
                             incremental (par défaut), reference ou backward
  --entailment-save <on|off> garde les triplets déduits sur disque, dans le dossier du
                             magasin, pour le redémarrage suivant (défaut : on)
"
    };
}

/// Options d'inférence des commandes qui tronquent le journal du magasin : les triplets
/// déduits sauvegardés doivent le traverser.
macro_rules! saved_entailment_options_help {
    () => {
        "
Triplets déduits sauvegardés (« rusted help entailment ») : ils sont relus avant
l'opération et réécrits après, pour rester utilisables au redémarrage suivant.
  --entailment-memory <octets>
                             plafond de la mémoire des triplets déduits (défaut : 1G) ;
                             ceux qui n'y tiennent pas seront recalculés à la première
                             requête qui les demandera
  --entailment-save <on|off> off : ils ne sont ni relus ni réécrits, et seront
                             recalculés (défaut : on)
"
    };
}

const ENTAILMENT_HELP: &str = "\
Inférence

Sans inférence, une requête ne trouve que les triplets écrits dans le graphe. Sous un
régime d'inférence, elle trouve aussi ceux qui en découlent :

  simple  Aucune inférence. C'est le régime par défaut.
  rdf     Inférence RDF : le prédicat d'un triplet est une rdf:Property.
  rdfs    Inférence RDFS (RDF Semantics du W3C) : sous-classes, sous-propriétés,
          domaines, co-domaines, et les triplets axiomatiques du vocabulaire.
  rhodf   Fragment ρdf de RDFS : rdfs:subClassOf, rdfs:subPropertyOf, rdfs:domain,
          rdfs:range et rdf:type, sans triplets axiomatiques ni types de données.
  d       rdfs, plus les types de données xsd numériques et booléen : deux littéraux
          de même valeur sont un même terme, rendu sous sa forme canonique.

Options des commandes query, update, dump et serve :

  --entailment <régime>      Régime des requêtes et des clauses WHERE des mises à jour.
                             Pour serve, c'est le régime par défaut du service ; chaque
                             requête HTTP peut en demander un autre par le paramètre
                             « entailment ».
  --entailment-memory <octets>
                             Plafond de la mémoire des triplets déduits (suffixes K, M,
                             G ; défaut : 1G). Au-delà, la requête échoue. Avec 0, aucune
                             requête sous inférence n'aboutit : c'est la façon d'interdire
                             l'inférence aux clients d'un serveur.
  --entailment-inconsistent <conduite>
                             Un graphe peut être incohérent (un littéral mal formé, une
                             ressource rangée dans deux types de données disjoints).
                             « refuse » (par défaut) : la requête est refusée, avec un
                             message qui désigne la contradiction. « ignore » : elle est
                             évaluée quand même.
  --entailment-engine <moteur>
                             « incremental » (par défaut) : après une modification, les
                             triplets déduits sont mis à jour à partir de ce qu'elle a
                             changé. « reference » : ils sont recalculés de zéro après
                             chaque modification, par l'algorithme le plus simple — les
                             réponses sont les mêmes, plus lentement ; c'est le moyen de
                             comparer les deux. « backward » : aucun triplet déduit n'est
                             gardé, ni en mémoire ni sur disque ; ceux qui répondent à un
                             motif sont prouvés à la demande. Rien à calculer d'avance, à
                             tenir à jour ni à relire ; en échange chaque requête paie ses
                             preuves, et celle qui demande tous les triplets déduits les
                             fait calculer pour elle seule.
  --entailment-save <on|off>
                             « on » (par défaut) : les triplets déduits d'un magasin
                             durable sont sauvegardés dans son dossier, et relus après
                             un redémarrage au lieu d'être recalculés. « off » : rien
                             n'est écrit ni relu. Sans effet sous le moteur
                             « reference », qui ne garde rien.

L'inférence s'applique graphe par graphe : le graphe par défaut et chaque graphe nommé
sont complétés séparément ; plusieurs clauses FROM se fusionnent d'abord. Les chemins de
propriétés *, +, ?, | et ! parcourent les triplets explicites.

Les triplets déduits ne font pas partie des données : ils sont calculés à la première
requête qui les demande, gardés en mémoire, puis tenus à jour au fil des modifications.
Dans un magasin durable (--location), ils sont en outre sauvegardés dans le dossier du
magasin (fichiers closure-*.bin) : à la fin de la requête qui les a calculés, puis à
chaque point de contrôle. Après un redémarrage, ils sont relus au lieu d'être
recalculés — par « rusted serve » avant d'écouter, par les autres commandes à la
première requête qui les demande — et mis à jour de ce que le journal du magasin
rapporte depuis leur écriture. Un fichier abîmé, ou que le journal ne relie plus à
l'état du magasin, est écarté : les triplets déduits sont alors recalculés. Supprimer
ces fichiers ne perd aucune donnée.

  rusted query --location dossier --entailment rdfs 'SELECT ?x { ?x a <http://e/Agent> }'
  rusted dump --location dossier --entailment rdfs --default-graph
  rusted entail --regime rdfs premisses.ttl conclusion.ttl
";

const STORAGE_HELP: &str = "\
Modes de stockage

Un dossier de magasin a l'un de deux modes, fixé à sa création :

  memory  Tout le jeu de données est en mémoire ; le disque porte un journal et des
          points de contrôle, relus en entier à l'ouverture. Le plus rapide, pour
          des données qui tiennent en mémoire. C'est le mode par défaut.
  disk    Les données sont dans des fichiers lus à la demande ; la mémoire du
          stockage est bornée par un budget, et la durée d'ouverture ne dépend pas
          du volume des données. Pour des données plus grandes que la mémoire.

Options des commandes load, query, update, dump, serve, stats, checkpoint, optimize :

  --storage <mode>           Mode d'un dossier neuf : memory ou disk. Un dossier
                             existant garde son mode, reconnu à l'ouverture :
                             l'option est alors inutile, et un autre mode refusé.
  --storage-memory <octets>  Mode disk : budget mémoire du stockage — cache de blocs,
                             index récents, tampons d'écriture (suffixes K, M, G ;
                             défaut : 256M ; minimum : 16M). Il n'est pas enregistré
                             et peut changer d'une ouverture à l'autre. La mémoire de
                             travail des requêtes (--memory-limit) s'y ajoute.

Un magasin sans dossier (sans --location) est toujours en mémoire.

Changer de mode : exporter, puis charger dans un dossier neuf.

  rusted dump --location ancien --output donnees.nq
  rusted load --location neuf --storage disk donnees.nq

« rusted stats » affiche le mode d'un dossier. « rusted optimize » réécrit chaque
index d'un magasin en mode disk en un seul fichier.
";

fn help(command: &str) -> Option<&'static str> {
    Some(match command {
        "storage" => STORAGE_HELP,
        "entailment" => ENTAILMENT_HELP,
        "entail" => concat!("\
Usage : rusted entail [--regime <régime>] [--recognize <iri>]… <prémisses> <conclusion>
        rusted entail --location <dossier> --entailment <régime> --check [--graph <iri>]

Première forme : dit si le graphe du fichier <prémisses> entraîne celui du fichier
<conclusion>. Les nœuds anonymes de la conclusion sont existentiels.

  --regime <régime>   simple, rdf, rdfs (par défaut) ou rhodf
  --recognize <iri>   type de données reconnu en plus de ceux du régime (répétable) :
                      types xsd numériques, xsd:boolean, rdf:JSON, rdf:XMLLiteral

Seconde forme : dit si un graphe du magasin est cohérent sous un régime d'inférence.

  --location <dossier>  dossier du magasin
  --check               vérifie la cohérence
  --graph <iri>         graphe nommé à vérifier (par défaut : le graphe par défaut)

Codes de retour : 0 — entraîné, ou cohérent ; 3 — non entraîné ; 4 — prémisses (ou
graphe) incohérentes : elles entraînent tout ; 1 — échec ; 2 — mauvais usage.
", entailment_options_help!(), storage_options_help!()),
        "load" => concat!("\
Usage : rusted load --location <dossier> [options] <fichier>…

Charge des fichiers RDF. Chaque fichier est chargé en une transaction : un fichier
invalide ne modifie pas le magasin. « - » désigne l'entrée standard (avec --format).

  --location <dossier>  dossier du magasin (créé au besoin)
  --format <format>     format des fichiers (par défaut : d'après leur extension)
  --graph <iri>         graphe recevant les triplets (par défaut : le graphe par défaut)
  --base <iri>          IRI de base des références relatives (par défaut : celle du fichier)
  --no-sync             ne force pas l'écriture sur disque à chaque transaction
", storage_options_help!()),
        "query" => concat!("\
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
  --entailment-stats        affiche, sur la sortie d'erreur, le coût de l'inférence :
                            triplets déduits, tours, durée, mémoire
", entailment_options_help!(), storage_options_help!()),
        "update" => concat!("\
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
", entailment_options_help!(), storage_options_help!()),
        "dump" => concat!("\
Usage : rusted dump --location <dossier> [options]

Exporte le contenu du magasin (par défaut : tout, en N-Quads, sur la sortie standard).

  --location <dossier>  dossier du magasin
  --format <format>     nq, trig, nt ou ttl (par défaut : d'après --output, sinon nq)
  --graph <iri>         n'exporte que ce graphe nommé
  --default-graph       n'exporte que le graphe par défaut
  --output <fichier>    écrit dans ce fichier

Avec --entailment, l'export contient aussi les triplets déduits de chaque graphe.
", entailment_options_help!(), storage_options_help!()),
        "serve" => concat!("\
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
", entailment_options_help!(), storage_options_help!()),
        "convert" => "\
Usage : rusted convert [options] [<entrée> [<sortie>]]

Convertit un document RDF sans passer par un magasin. Sans argument, lit l'entrée
standard et écrit sur la sortie standard.

  --from <format>  format d'entrée (par défaut : d'après l'extension)
  --to <format>    format de sortie (par défaut : d'après l'extension, sinon nq)
  --base <iri>     IRI de base des références relatives
",
        "stats" => concat!("\
Usage : rusted stats --location <dossier> [options]

Affiche le mode de stockage, le nombre de triplets, de graphes et de termes, et la
mémoire des index. En mode disk s'y ajoutent la taille des fichiers, le nombre de
fichiers d'index et de niveaux, le budget mémoire et l'occupation du cache.
", storage_options_help!()),
        "checkpoint" => concat!("\
Usage : rusted checkpoint --location <dossier> [options]

Écrit un point de contrôle : le journal des transactions repart de zéro et la
prochaine ouverture n'a plus à le rejouer. En mode disk, tout ce que seul le journal
protégeait est écrit dans les fichiers d'index.
", saved_entailment_options_help!(), storage_options_help!()),
        "optimize" => concat!("\
Usage : rusted optimize --location <dossier> [options]

Compacte un magasin en mode disk : chaque index est réécrit en un seul fichier, ce
qui accélère les lectures. L'opération lit et écrit toutes les données ; le temps de
la réécriture, elle demande autant d'espace disque libre qu'elles en occupent.

Sans objet pour un magasin en mode memory, dont les index sont reconstruits à chaque
ouverture : la commande le signale et ne fait rien.
", saved_entailment_options_help!(), storage_options_help!()),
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
    /// Réponse négative d'une commande qui pose une question (code de retour donné).
    Answer(u8),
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

/// Options de stockage que toute commande ouvrant un dossier accepte.
const STORAGE_OPTIONS: [&str; 2] = ["storage", "storage-memory"];

/// Options d'inférence des commandes qui interrogent un magasin.
const ENTAILMENT_OPTIONS: [&str; 5] =
    ["entailment", "entailment-memory", "entailment-inconsistent", "entailment-engine", "entailment-save"];

/// Options à valeur d'une commande qui interroge un magasin : les siennes, celles de
/// l'inférence, celles du stockage.
fn with_query_options<'a>(own: &[&'a str]) -> Vec<&'a str> {
    own.iter().copied().chain(ENTAILMENT_OPTIONS).chain(STORAGE_OPTIONS).collect()
}

/// Régime d'inférence nommé par une option.
fn entailment_named(option: &str, name: &str) -> Result<Entailment, Failure> {
    match Entailment::parse(name) {
        Some(regime) => Ok(regime),
        None => usage(format!("valeur invalide pour --{option} : {name} (simple, rdf, rdfs, rhodf ou d)")),
    }
}

/// Réglages d'inférence demandés.
struct EntailmentSettings {
    /// `--entailment`.
    regime: Option<Entailment>,
    /// `--entailment-memory`.
    memory: Option<u64>,
    /// `--entailment-inconsistent`.
    inconsistent: Option<OnInconsistent>,
    /// `--entailment-engine`.
    engine: Option<EntailmentEngine>,
    /// `--entailment-save`.
    save: Option<bool>,
}

/// Réglages d'inférence demandés : chacun vaut `None` si son option est absente.
fn entailment_options(arguments: &Arguments) -> Result<EntailmentSettings, Failure> {
    let regime = arguments.value("entailment")?.map(|name| entailment_named("entailment", name)).transpose()?;
    let memory = match arguments.value("entailment-memory")? {
        None => None,
        Some(text) => match byte_size(text) {
            Some(bytes) => Some(bytes),
            None => return usage(format!("valeur invalide pour --entailment-memory : {text}")),
        },
    };
    let inconsistent = match arguments.value("entailment-inconsistent")? {
        None => None,
        Some("refuse") => Some(OnInconsistent::Refuse),
        Some("ignore") => Some(OnInconsistent::Ignore),
        Some(other) => return usage(format!("valeur invalide pour --entailment-inconsistent : {other} (refuse ou ignore)")),
    };
    let engine = match arguments.value("entailment-engine")? {
        None => None,
        Some(name) => match EntailmentEngine::parse(name) {
            Some(engine) => Some(engine),
            None => return usage(format!("valeur invalide pour --entailment-engine : {name} (incremental, reference ou backward)")),
        },
    };
    let save = match arguments.value("entailment-save")? {
        None => None,
        Some("on") => Some(true),
        Some("off") => Some(false),
        Some(other) => return usage(format!("valeur invalide pour --entailment-save : {other} (on ou off)")),
    };
    Ok(EntailmentSettings { regime, memory, inconsistent, engine, save })
}

/// Options à valeur d'une commande : les siennes, puis celles du stockage.
fn with_storage_options<'a>(own: &[&'a str]) -> Vec<&'a str> {
    own.iter().copied().chain(STORAGE_OPTIONS).collect()
}

/// Mode de stockage (`--storage`) et budget mémoire du mode disque
/// (`--storage-memory`) demandés.
fn storage_options(arguments: &Arguments) -> Result<(Option<StorageMode>, Option<u64>), Failure> {
    let mode = match arguments.value("storage")? {
        None => None,
        Some(name) => match StorageMode::from_name(name) {
            Some(mode) => Some(mode),
            None => return usage(format!("valeur invalide pour --storage : {name} (memory ou disk)")),
        },
    };
    let memory = match arguments.value("storage-memory")? {
        None => None,
        Some(text) => match byte_size(text) {
            Some(bytes) if bytes >= MIN_STORAGE_MEMORY => Some(bytes),
            Some(_) => {
                return usage(format!(
                    "--storage-memory doit valoir au moins {}M : {text}",
                    MIN_STORAGE_MEMORY >> 20
                ));
            }
            None => return usage(format!("valeur invalide pour --storage-memory : {text}")),
        },
    };
    Ok((mode, memory))
}

/// Ouvre le magasin désigné par `--location`, ou en crée un en mémoire, chargé des
/// fichiers `--data`.
fn open_store(arguments: &Arguments, need_location: bool) -> Result<Store, Failure> {
    let (storage, storage_memory) = storage_options(arguments)?;
    let entailment = entailment_options(arguments)?;
    let defaults = StoreOptions::default();
    let options = StoreOptions {
        sync: !arguments.flag("no-sync"),
        allow_file_load: arguments.flag("allow-file-load"),
        allow_network: arguments.flag("allow-network"),
        storage,
        storage_memory: storage_memory.unwrap_or(DEFAULT_STORAGE_MEMORY),
        entailment: entailment.regime.unwrap_or(defaults.entailment),
        entailment_memory: entailment.memory.unwrap_or(defaults.entailment_memory),
        entailment_inconsistent: entailment.inconsistent.unwrap_or(defaults.entailment_inconsistent),
        entailment_engine: entailment.engine.unwrap_or(defaults.entailment_engine),
        entailment_save: entailment.save.unwrap_or(defaults.entailment_save),
        ..defaults
    };
    let data: Vec<&str> = arguments.values("data").collect();
    match arguments.value("location")? {
        Some(location) => {
            if !data.is_empty() {
                return usage("--data ne s'emploie pas avec --location : chargez les fichiers par « rusted load »");
            }
            match Store::open_with(location, options) {
                Ok(store) => {
                    if storage_memory.is_some() && store.storage_mode() == StorageMode::Memory {
                        eprintln!(
                            "rusted : --storage-memory est sans effet, le magasin {location} est en mode memory \
                             (tout son contenu est en mémoire)"
                        );
                    }
                    Ok(store)
                }
                Err(error) => operation(format!("ouverture de {location} impossible : {error}")),
            }
        }
        None if need_location => usage("l'option --location est requise"),
        None => {
            // Sans dossier, le magasin est en mémoire : le mode disque n'a pas de sens.
            if storage == Some(StorageMode::Disk) {
                return usage("--storage disk exige --location : sans dossier, le magasin est en mémoire");
            }
            if storage_memory.is_some() {
                return usage("--storage-memory ne concerne que le mode disk, qui exige --location");
            }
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
    let arguments = Arguments::parse(raw, &with_storage_options(&["location", "format", "graph", "base"]), &["no-sync"])?;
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
    if let Some(disk) = store.stats().disk {
        eprintln!(
            "stockage : {} écrits, {} lus dans les fichiers, {} sur disque",
            mebibytes(disk.io.bytes_written),
            mebibytes(disk.io.bytes_read),
            mebibytes(disk.file_bytes)
        );
    }
    Ok(())
}

/// Taille lisible, en mébioctets.
fn mebibytes(bytes: u64) -> String {
    format!("{:.1} Mio", bytes as f64 / (1 << 20) as f64)
}

fn query(raw: &[String]) -> Result<(), Failure> {
    let valued =
        with_query_options(&["location", "data", "file", "results-format", "output", "base", "timeout", "memory-limit"]);
    let arguments = Arguments::parse(raw, &valued, &["allow-network", "entailment-stats"])?;
    let text = operation_text(&arguments, "requête")?;
    let base = arguments.value("base")?.map(str::to_owned);
    let options = QueryOptions {
        base_iri: base,
        timeout: timeout(&arguments)?,
        memory_limit: memory_limit(&arguments)?.flatten(),
        ..QueryOptions::default()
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
    if arguments.flag("entailment-stats") {
        for stats in store.entailment_stats() {
            let graphs: Vec<String> = stats.graphs.iter().map(ToString::to_string).collect();
            let graphs = if graphs.is_empty() { "un graphe vide".to_owned() } else { graphs.join(" + ").replace("DEFAULT", "le graphe par défaut") };
            if stats.proved {
                // Moteur arrière : pas de fermeture, le relevé du graphe.
                eprintln!(
                    "inférence {} sur {graphs} : aucun triplet déduit gardé, preuves à la demande ; relevé en {:.6} s, {}",
                    stats.regime,
                    stats.duration.as_secs_f64(),
                    mebibytes(stats.bytes)
                );
                continue;
            }
            // Une fermeture relue du disque n'a rien calculé : ni tours, ni point fixe.
            let cost = if stats.reloaded {
                format!("relus du disque en {:.3} s", stats.duration.as_secs_f64())
            } else {
                format!("{} tours, {:.3} s", stats.rounds, stats.duration.as_secs_f64())
            };
            eprintln!(
                "inférence {} sur {graphs} : {} triplets déduits, plus {} de la base du régime ; {}, {}",
                stats.regime,
                stats.derived,
                stats.base,
                cost,
                mebibytes(stats.bytes)
            );
        }
        let proofs = store.entailment_proofs();
        if proofs.surveyed > 0 {
            let plural = |count: u64| if count > 1 { "s" } else { "" };
            eprintln!(
                "moteur arrière : {} motif{} prouvé{} à la demande, {} fermeture{} calculée{} pour la requête",
                proofs.proved,
                plural(proofs.proved),
                plural(proofs.proved),
                proofs.escalated,
                plural(proofs.escalated),
                plural(proofs.escalated)
            );
        }
    }
    Ok(())
}

fn update(raw: &[String]) -> Result<(), Failure> {
    let valued = with_query_options(&["location", "data", "file", "dump", "base", "timeout", "memory-limit"]);
    let arguments = Arguments::parse(raw, &valued, &["allow-file-load", "allow-network", "no-sync"])?;
    let text = operation_text(&arguments, "mise à jour")?;
    let dump = arguments.value("dump")?;
    let dump_format = dump.map(format_of).transpose()?.map(writable).transpose()?;
    let options = UpdateOptions {
        base_iri: arguments.value("base")?.map(str::to_owned),
        timeout: timeout(&arguments)?,
        memory_limit: memory_limit(&arguments)?.flatten(),
        ..UpdateOptions::default()
    };
    let store = open_store(&arguments, false)?;
    store.update_with(&text, &options)?;
    if let (Some(path), Some(format)) = (dump, dump_format) {
        store.dump(output(Some(path))?, format, None)?;
    }
    Ok(())
}

fn dump(raw: &[String]) -> Result<(), Failure> {
    let arguments =
        Arguments::parse(raw, &with_query_options(&["location", "format", "graph", "output"]), &["default-graph"])?;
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
    // Sous un régime d'inférence, l'export contient aussi les triplets déduits.
    store.dump_entailed(output(path)?, format, graph.as_ref(), store.options().entailment)?;
    Ok(())
}

/// Lit un fichier RDF comme un graphe : les triplets de son graphe par défaut.
fn read_graph(path: &str) -> Result<Vec<Triple>, Failure> {
    let format = format_of(path)?;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => return operation(format!("lecture de {path} impossible : {error}")),
    };
    match rusted_io::parse_to_vec(format, &text, None) {
        Ok(quads) => Ok(quads.into_iter().filter(|quad| quad.graph_name.is_default_graph()).map(Quad::into_triple).collect()),
        Err(error) => operation(format!("{path} : {error}")),
    }
}

/// Code de retour : le premier graphe n'entraîne pas le second.
const NOT_ENTAILED: u8 = 3;
/// Code de retour : graphe incohérent.
const INCONSISTENT: u8 = 4;

fn entail(raw: &[String]) -> Result<(), Failure> {
    let valued = with_query_options(&["location", "graph", "regime", "recognize"]);
    let arguments = Arguments::parse(raw, &valued, &["check"])?;
    if arguments.flag("check") {
        // Cohérence d'un graphe du magasin.
        arguments.no_positional()?;
        let graph = match arguments.value("graph")? {
            Some(iri) => GraphName::NamedNode(named_node(iri)?),
            None => GraphName::DefaultGraph,
        };
        let store = open_store(&arguments, true)?;
        let regime = store.options().entailment;
        if regime == Entailment::Simple {
            return usage("--check demande un régime d'inférence : --entailment rdf, rdfs ou d");
        }
        return match store.check_consistency(&graph, regime)? {
            None => {
                println!("cohérent");
                Ok(())
            }
            Some(message) => {
                println!("incohérent : {message}");
                Err(Failure::Answer(INCONSISTENT))
            }
        };
    }
    let [premises, conclusion] = arguments.positional.as_slice() else {
        return usage("deux fichiers sont attendus : les prémisses, puis la conclusion");
    };
    let regime = match arguments.value("regime")? {
        None => Regime::Rdfs,
        Some(name) => match entailment_named("regime", name)? {
            Entailment::D => return usage("--regime d n'existe pas ici : employez --regime rdfs et --recognize"),
            other => other.regime(),
        },
    };
    let mut recognized = Vec::new();
    for iri in arguments.values("recognize") {
        match Datatype::from_iri(iri) {
            Some(datatype) => recognized.push(datatype),
            None => return usage(format!("type de données inconnu de l'inférence : {iri}")),
        }
    }
    let verdict = entails(&read_graph(premises)?, &read_graph(conclusion)?, regime, &Recognized::of(&recognized));
    match verdict {
        Verdict::Entailed => {
            println!("entraîné");
            Ok(())
        }
        Verdict::NotEntailed => {
            println!("non entraîné");
            Err(Failure::Answer(NOT_ENTAILED))
        }
        Verdict::Inconsistent(message) => {
            println!("prémisses incohérentes : {message}");
            Err(Failure::Answer(INCONSISTENT))
        }
    }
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
    let valued = with_query_options(&[
        "location",
        "data",
        "bind",
        "timeout",
        "memory-limit",
        "threads",
        "max-pending",
        "max-body-size",
    ]);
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
    // Les triplets déduits sauvegardés sont relus avant d'écouter : la première requête
    // sous inférence n'attend pas leur lecture.
    let reloading = Instant::now();
    let reloaded = store.reload_entailments();
    let reloading = reloading.elapsed();
    let reloaded_triples: usize = store.entailment_stats().iter().map(|closure| closure.derived).sum();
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
        match (stats.persistent, stats.disk) {
            (false, _) => "magasin en mémoire".to_owned(),
            (true, None) => "magasin durable en mode memory".to_owned(),
            (true, Some(disk)) => {
                format!("magasin durable en mode disk (budget du stockage : {})", mebibytes(disk.memory_budget))
            }
        },
        if options.read_only { ", lecture seule" } else { "" },
    );
    if reloaded > 0 {
        let plural = if reloaded > 1 { "s" } else { "" };
        eprintln!(
            "triplets déduits relus du disque : {reloaded_triples}, pour {reloaded} graphe{plural} complété{plural}, en {:.3} s",
            reloading.as_secs_f64()
        );
    }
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
    let arguments = Arguments::parse(raw, &with_storage_options(&["location"]), &[])?;
    arguments.no_positional()?;
    arguments.required("location")?;
    let stats = open_store(&arguments, true)?.stats();
    let quads = stats.default_graph_triples + stats.named_graph_quads;
    // Un volume rapporté au nombre de quads n'a de sens que s'il y en a.
    let per_quad = |bytes: u64| match quads {
        0 => String::new(),
        _ => format!(" ({:.0} octets par quad)", bytes as f64 / quads as f64),
    };
    let mut report = format!(
        "mode de stockage              : {}\n\
         triplets du graphe par défaut : {}\nquads des graphes nommés      : {}\ngraphes nommés                : {}\n\
         chaînes du dictionnaire       : {}\ntermes-triplets               : {}\n\
         mémoire des index             : {:.1} Mio{}\n",
        stats.storage.name(),
        stats.default_graph_triples,
        stats.named_graph_quads,
        stats.named_graphs,
        stats.strings,
        stats.triple_terms,
        stats.index_bytes as f64 / (1 << 20) as f64,
        per_quad(stats.index_bytes as u64)
    );
    if let Some(disk) = stats.disk {
        report.push_str(&format!(
            "fichiers de données           : {}{}\n\
             fichiers d'index              : {} ({} niveau{} au plus par index)\n\
             entrées tenues par le journal : {}\n\
             budget mémoire du stockage    : {}\n\
             cache de blocs                : {} occupés sur {}\n",
            mebibytes(disk.file_bytes),
            per_quad(disk.file_bytes),
            disk.run_files,
            disk.max_levels,
            if disk.max_levels > 1 { "x" } else { "" },
            disk.volatile_entries,
            mebibytes(disk.memory_budget),
            mebibytes(disk.cache.bytes),
            mebibytes(disk.cache.capacity),
        ));
    }
    io::stdout().write_all(report.as_bytes())?;
    Ok(())
}

/// Options à valeur des commandes qui tronquent le journal du magasin.
const MAINTENANCE_OPTIONS: [&str; 3] = ["location", "entailment-memory", "entailment-save"];

/// Dit ce qu'une opération qui tronque le journal a fait des triplets déduits
/// sauvegardés : ceux qu'elle a relus, ceux qu'elle a réécrits.
fn report_saved_entailments(store: &Store) {
    let activity = store.entailment_activity();
    if activity.reloaded == 0 && activity.saved == 0 {
        return;
    }
    let plural = |count: u64| if count > 1 { "s" } else { "" };
    eprintln!(
        "triplets déduits sauvegardés : {} graphe{} complété{} relu{}, {} réécrit{}",
        activity.reloaded,
        plural(activity.reloaded),
        plural(activity.reloaded),
        plural(activity.reloaded),
        activity.saved,
        plural(activity.saved),
    );
}

fn checkpoint(raw: &[String]) -> Result<(), Failure> {
    let arguments = Arguments::parse(raw, &with_storage_options(&MAINTENANCE_OPTIONS), &[])?;
    arguments.no_positional()?;
    arguments.required("location")?;
    let store = open_store(&arguments, true)?;
    let started = Instant::now();
    store.checkpoint()?;
    eprintln!("point de contrôle écrit en {:.2} s", started.elapsed().as_secs_f64());
    report_saved_entailments(&store);
    Ok(())
}

fn optimize(raw: &[String]) -> Result<(), Failure> {
    let arguments = Arguments::parse(raw, &with_storage_options(&MAINTENANCE_OPTIONS), &[])?;
    arguments.no_positional()?;
    arguments.required("location")?;
    let store = open_store(&arguments, true)?;
    let Some(before) = store.stats().disk else {
        eprintln!("magasin en mode memory : ses index sont reconstruits à chaque ouverture, rien à compacter");
        return Ok(());
    };
    let started = Instant::now();
    store.optimize()?;
    let after = store.stats().disk.unwrap_or(before);
    eprintln!(
        "index compactés en {:.2} s : {} fichiers d'index au lieu de {}, {} sur disque au lieu de {}",
        started.elapsed().as_secs_f64(),
        after.run_files,
        before.run_files,
        mebibytes(after.file_bytes),
        mebibytes(before.file_bytes)
    );
    report_saved_entailments(&store);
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
        "entail" => entail(rest),
        "convert" => convert(rest),
        "stats" => stats(rest),
        "checkpoint" => checkpoint(rest),
        "optimize" => optimize(rest),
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
        Err(Failure::Answer(code)) => ExitCode::from(code),
    }
}
