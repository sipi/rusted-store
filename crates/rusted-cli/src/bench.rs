//! `rusted bench` : mesures de performance reproductibles sur des données synthétiques.
//!
//! Le jeu de données est engendré par un générateur pseudo-aléatoire à graine fixe :
//! deux exécutions avec les mêmes options mesurent exactement le même travail.

use crate::{Arguments, Failure, operation, usage};
use rusted_storage::GraphSelector;
use rusted_store::{GraphName, Literal, NamedNode, Quad, QueryResults, RdfFormat, Store, StoreOptions};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub(crate) const HELP: &str = "\
Usage : rusted bench [options]

Engendre un jeu de données synthétique, le charge, puis mesure les opérations types :
chargement, recherches dans les index, requêtes SPARQL, transactions, réouverture.
Les objectifs de performance du projet (CP-01 à CP-08) sont rappelés en regard.

  --triples <n>         taille du jeu de données (défaut : 1 000 000)
  --location <dossier>  dossier (inexistant ou vide) pour les mesures de durabilité ;
                        par défaut, un dossier temporaire, supprimé à la fin
  --keep                conserve le dossier après les mesures
  --quick               réduit le nombre de répétitions de chaque mesure
";

const NS: &str = "http://bench.example/";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
/// Triplets engendrés par personne.
const TRIPLES_PER_PERSON: u64 = 10;

/// Générateur pseudo-aléatoire (xorshift64*), à graine fixe.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound.max(1)
    }
}

/// Jeu de données : des personnes, leurs attributs, leur ville, leur employeur et
/// leurs connaissances. `persons` personnes, dix triplets chacune.
fn generate(persons: u64) -> Vec<u8> {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut out = String::with_capacity(persons as usize * 900);
    let cities = (persons / 500).clamp(10, 5000);
    let organisations = (persons / 100).max(10);
    for person in 0..persons {
        let subject = format!("<{NS}person/{person}>");
        let _ = writeln!(out, "{subject} <{RDF_TYPE}> <{NS}Person> .");
        let _ = writeln!(out, "{subject} <{NS}name> \"Personne {person}\" .");
        let _ = writeln!(out, "{subject} <{NS}age> \"{}\"^^<{XSD}integer> .", 18 + random.below(70));
        let _ = writeln!(out, "{subject} <{NS}email> \"p{person}@bench.example\" .");
        let _ = writeln!(out, "{subject} <{NS}city> <{NS}city/{}> .", random.below(cities));
        let _ = writeln!(out, "{subject} <{NS}worksFor> <{NS}org/{}> .", random.below(organisations));
        let _ = writeln!(out, "{subject} <{NS}score> \"{}.{:02}\"^^<{XSD}decimal> .", random.below(100), random.below(100));
        // Trois connaissances distinctes, différentes de la personne.
        let mut known = [u64::MAX; 3];
        for slot in 0..3 {
            let mut other = random.below(persons);
            while other == person || known.contains(&other) {
                other = (other + 1) % persons.max(1);
                if persons <= 4 {
                    break;
                }
            }
            known[slot] = other;
            let _ = writeln!(out, "{subject} <{NS}knows> <{NS}person/{other}> .");
        }
    }
    out.into_bytes()
}

/// Mémoire résidente du processus, en octets (Linux).
fn resident_memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kib| kib << 10)
}

fn machine() -> String {
    let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());
    let model = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|info| {
            info.lines()
                .find(|line| line.starts_with("model name"))
                .and_then(|line| line.split_once(':'))
                .map(|(_, model)| model.trim().to_owned())
        })
        .unwrap_or_else(|| "processeur inconnu".to_owned());
    let memory = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|info| {
            info.lines().find(|line| line.starts_with("MemTotal:")).and_then(|line| line.split_whitespace().nth(1)?.parse::<u64>().ok())
        })
        .map_or_else(String::new, |kib| format!(", {:.1} Gio de mémoire", kib as f64 / (1 << 20) as f64));
    format!("{model}, {cores} cœur(s){memory}, {} {}", std::env::consts::OS, std::env::consts::ARCH)
}

fn human(duration: Duration) -> String {
    let nanos = duration.as_nanos() as f64;
    if nanos < 1e3 {
        format!("{nanos:.0} ns")
    } else if nanos < 1e6 {
        format!("{:.1} µs", nanos / 1e3)
    } else if nanos < 1e9 {
        format!("{:.1} ms", nanos / 1e6)
    } else {
        format!("{:.2} s", nanos / 1e9)
    }
}

fn thousands(value: f64) -> String {
    let digits = format!("{:.0}", value);
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(' ');
        }
        out.push(digit);
    }
    out
}

/// Tableau des résultats.
struct Table {
    rows: Vec<[String; 4]>,
}

impl Table {
    fn row(&mut self, id: &str, what: &str, measured: String, target: &str) {
        eprintln!("  {id:<6} {what} : {measured}");
        self.rows.push([id.to_owned(), what.to_owned(), measured, target.to_owned()]);
    }

    fn print(&self) {
        println!("| Id | Mesure | Résultat | Objectif |");
        println!("|---|---|---|---|");
        for [id, what, measured, target] in &self.rows {
            println!("| {id} | {what} | {measured} | {target} |");
        }
    }
}

/// Distribution de durées : moyenne, médiane, 99ᵉ centile.
fn distribution(mut samples: Vec<Duration>) -> String {
    samples.sort_unstable();
    let total: Duration = samples.iter().sum();
    let mean = total / samples.len().max(1) as u32;
    let centile = |q: f64| samples[((samples.len() - 1) as f64 * q) as usize];
    format!("moyenne {}, médiane {}, 99ᵉ centile {}", human(mean), human(centile(0.5)), human(centile(0.99)))
}

fn count(store: &Store, query: &str) -> Result<(u64, Duration), Failure> {
    let started = Instant::now();
    let results = store.query(query)?;
    let elapsed = started.elapsed();
    let value = match results {
        QueryResults::Solutions { rows, .. } => rows
            .first()
            .and_then(|row| row.first().cloned().flatten())
            .and_then(|term| match term {
                rusted_store::Term::Literal(literal) => literal.value().parse::<u64>().ok(),
                _ => None,
            })
            .unwrap_or(rows.len() as u64),
        _ => 0,
    };
    Ok((value, elapsed))
}

pub(crate) fn run(raw: &[String]) -> Result<(), Failure> {
    let arguments = Arguments::parse(raw, &["triples", "location"], &["keep", "quick"])?;
    if let Some(argument) = arguments.positional.first() {
        return usage(format!("argument inattendu : {argument}"));
    }
    let triples = arguments.number::<u64>("triples")?.unwrap_or(1_000_000);
    if !(1_000..=2_000_000_000).contains(&triples) {
        return usage("--triples doit être compris entre 1 000 et 2 000 000 000");
    }
    let repetitions = if arguments.flag("quick") { 200 } else { 2000 };
    let persons = triples / TRIPLES_PER_PERSON;
    let triples = persons * TRIPLES_PER_PERSON;
    let (directory, temporary) = match arguments.value("location")? {
        Some(location) => (PathBuf::from(location), false),
        None => (std::env::temp_dir().join(format!("rusted-bench-{}", std::process::id())), true),
    };
    if directory.read_dir().is_ok_and(|mut entries| entries.next().is_some()) {
        return usage(format!("le dossier {} n'est pas vide", directory.display()));
    }
    if cfg!(debug_assertions) {
        eprintln!("attention : exécutable non optimisé, les mesures ne sont pas significatives (cargo run --release)");
    }

    eprintln!("machine : {}", machine());
    eprintln!("génération de {} triplets…", thousands(triples as f64));
    let data = generate(persons);
    let megabytes = data.len() as f64 / (1 << 20) as f64;
    let mut table = Table { rows: Vec::new() };
    let mut random = Random(0x0123_4567_89AB_CDEF);

    // ----- chargement en mémoire ---------------------------------------------------
    let before = resident_memory();
    let store = Store::new();
    let started = Instant::now();
    let report = store.load_read(data.as_slice(), RdfFormat::NTriples, &Default::default())?;
    let load = started.elapsed();
    if report.added != triples {
        return operation(format!("{} triplets chargés, {triples} attendus", report.added));
    }
    table.row(
        "CP-01",
        "chargement N-Triples en mémoire (analyse, dictionnaire, index)",
        format!("{} triplets/s ({megabytes:.0} Mio en {})", thousands(triples as f64 / load.as_secs_f64()), human(load)),
        "≥ 300 000 triplets/s",
    );
    let stats = store.stats();
    table.row(
        "CP-07",
        "mémoire des index du graphe par défaut",
        format!("{:.1} octets par triplet", stats.index_bytes as f64 / triples as f64),
        "≤ 80 octets par triplet",
    );
    if let (Some(before), Some(after)) = (before, resident_memory()) {
        table.row(
            "—",
            "mémoire résidente du magasin (index et dictionnaire)",
            format!("{:.0} octets par triplet ({:.0} Mio)", after.saturating_sub(before) as f64 / triples as f64, after.saturating_sub(before) as f64 / (1 << 20) as f64),
            "",
        );
    }

    // ----- accès élémentaires --------------------------------------------------------
    let storage = store.storage();
    let rounds = 1_000_000;
    let started = Instant::now();
    let mut live = 0usize;
    for _ in 0..rounds {
        live += usize::from(storage.snapshot().state().len() > 0);
    }
    table.row("CP-05", "prise d'un instantané", human(started.elapsed() / rounds), "≤ 1 µs");
    if live != rounds as usize {
        return operation("instantané vide");
    }

    let snapshot = storage.snapshot();
    let (state, dictionary) = (snapshot.state(), snapshot.dictionary());
    let lookups = 200_000u32;
    let names: Vec<String> = (0..lookups).map(|_| format!("{NS}person/{}", random.below(persons))).collect();
    let started = Instant::now();
    let ids: Vec<u64> = names.iter().filter_map(|name| dictionary.lookup_iri(name)).collect();
    let resolve = started.elapsed() / lookups;
    if ids.len() != lookups as usize {
        return operation("personne absente du dictionnaire");
    }
    let started = Instant::now();
    let mut found = 0u32;
    for &subject in &ids {
        found += u32::from(state.scan(GraphSelector::Default, subject, 0, 0).next().is_some());
    }
    let seek = started.elapsed() / lookups;
    if found != lookups {
        return operation("sujet sans triplet");
    }
    table.row("CP-02", "premier triplet d'un sujet donné (recherche dans l'index)", human(seek), "≤ 2 µs");
    table.row("—", "identifiant d'une IRI (recherche dans le dictionnaire)", human(resolve), "");

    let started = Instant::now();
    let scanned = state.scan(GraphSelector::Default, 0, 0, 0).count();
    let scan = started.elapsed();
    table.row(
        "CP-04",
        "parcours de tous les triplets (index)",
        format!("{} triplets/s", thousands(scanned as f64 / scan.as_secs_f64())),
        "≥ 20 000 000 triplets/s",
    );
    let (counted, elapsed) = count(&store, "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }")?;
    table.row(
        "—",
        "SELECT (COUNT(*)) { ?s ?p ?o }",
        format!("{} triplets/s ({})", thousands(counted as f64 / elapsed.as_secs_f64()), human(elapsed)),
        "",
    );
    drop(snapshot);

    // ----- requêtes ------------------------------------------------------------------
    let prefix = format!("PREFIX : <{NS}> ");
    let mut samples = Vec::with_capacity(repetitions);
    for _ in 0..repetitions {
        let person = random.below(persons);
        let query = format!(
            "{prefix}SELECT ?name ?age ?city ?org WHERE {{ <{NS}person/{person}> :name ?name ; :age ?age ; :city ?city ; :worksFor ?org }}"
        );
        let started = Instant::now();
        let results = store.query(&query)?;
        samples.push(started.elapsed());
        if !matches!(&results, QueryResults::Solutions { rows, .. } if rows.len() == 1) {
            return operation("requête en étoile : une solution attendue");
        }
    }
    table.row("CP-03", "requête en étoile de 4 motifs sur un sujet (analyse et évaluation)", distribution(samples), "≤ 1 ms");

    let mut samples = Vec::with_capacity(repetitions);
    for _ in 0..repetitions {
        let person = random.below(persons);
        let query = format!(
            "{prefix}SELECT ?friend ?name ?city WHERE {{ <{NS}person/{person}> :knows ?friend . ?friend :name ?name ; :city ?city }}"
        );
        let started = Instant::now();
        store.query(&query)?;
        samples.push(started.elapsed());
    }
    table.row("—", "jointure : connaissances d'une personne, nom et ville", distribution(samples), "");

    let mut samples = Vec::with_capacity(repetitions / 10);
    for _ in 0..repetitions / 10 {
        let person = random.below(persons);
        let query = format!("{prefix}SELECT (COUNT(DISTINCT ?x) AS ?n) WHERE {{ <{NS}person/{person}> :knows/:knows/:knows ?x }}");
        samples.push(count(&store, &query)?.1);
    }
    table.row("—", "chemin :knows/:knows/:knows depuis une personne", distribution(samples), "");

    let mut samples = Vec::with_capacity(repetitions / 10);
    for _ in 0..repetitions / 10 {
        let organisation = random.below((persons / 100).max(10));
        let query = format!(
            "{prefix}SELECT ?p ?name WHERE {{ ?p :worksFor <{NS}org/{organisation}> ; :name ?name OPTIONAL {{ ?p :age ?age }} FILTER(?age >= 40) }} ORDER BY ?name LIMIT 20"
        );
        let started = Instant::now();
        store.query(&query)?;
        samples.push(started.elapsed());
    }
    table.row("—", "employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT", distribution(samples), "");

    for (what, query) in [
        ("filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80))", format!("{prefix}SELECT (COUNT(?p) AS ?n) WHERE {{ ?p :age ?age FILTER(?age > 80) }}")),
        (
            "agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY)",
            format!("{prefix}SELECT ?city (COUNT(?p) AS ?n) WHERE {{ ?p :city ?city }} GROUP BY ?city ORDER BY DESC(?n) LIMIT 10"),
        ),
        (
            "tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10)",
            format!("{prefix}SELECT ?p ?score WHERE {{ ?p :score ?score }} ORDER BY DESC(?score) LIMIT 10"),
        ),
        (
            "jointure de deux motifs sur tout le graphe (collègues qui se connaissent)",
            format!("{prefix}SELECT (COUNT(*) AS ?n) WHERE {{ ?a :knows ?b . ?a :worksFor ?org . ?b :worksFor ?org }}"),
        ),
    ] {
        let started = Instant::now();
        store.query(&query)?;
        let elapsed = started.elapsed();
        table.row("—", what, format!("{} ({} personnes/s)", human(elapsed), thousands(persons as f64 / elapsed.as_secs_f64())), "");
    }

    // ----- transactions --------------------------------------------------------------
    let quad = |index: u64| Quad {
        subject: NamedNode::new_unchecked(format!("{NS}extra/{index}")).into(),
        predicate: NamedNode::new_unchecked(format!("{NS}value")),
        object: Literal::new_simple(index.to_string()).into(),
        graph_name: GraphName::DefaultGraph,
    };
    let commits = 5_000u64;
    let started = Instant::now();
    for index in 0..commits {
        store.insert(&quad(index))?;
    }
    let loaded = started.elapsed() / commits as u32;
    let empty = Store::new();
    let started = Instant::now();
    for index in 0..commits {
        empty.insert(&quad(index))?;
    }
    let fresh = started.elapsed() / commits as u32;
    table.row(
        "CP-06",
        "transaction d'un triplet, en mémoire",
        format!("{} sur le magasin chargé, {} sur un magasin vide", human(loaded), human(fresh)),
        "≤ 100 µs, quelle que soit la taille",
    );
    drop(empty);
    drop(store);

    // ----- durabilité ----------------------------------------------------------------
    let mut durable = || -> Result<(), Failure> {
        let store = Store::open(&directory)?;
        let started = Instant::now();
        store.load_read(data.as_slice(), RdfFormat::NTriples, &Default::default())?;
        let load = started.elapsed();
        table.row(
            "—",
            "chargement N-Triples dans un magasin durable",
            format!("{} triplets/s ({})", thousands(triples as f64 / load.as_secs_f64()), human(load)),
            "",
        );
        let synced = 200u64;
        let started = Instant::now();
        for index in 0..synced {
            store.insert(&quad(index))?;
        }
        table.row("—", "transaction d'un triplet, durable (journal synchronisé sur disque)", human(started.elapsed() / synced as u32), "");
        drop(store);
        let relaxed = Store::open_with(&directory, StoreOptions { sync: false, ..Default::default() })?;
        let started = Instant::now();
        for index in synced..synced + commits {
            relaxed.insert(&quad(index))?;
        }
        table.row("—", "transaction d'un triplet, journalisée sans synchronisation", human(started.elapsed() / commits as u32), "");
        // Réouverture avec journal à rejouer, puis après point de contrôle.
        drop(relaxed);
        let started = Instant::now();
        let store = Store::open(&directory)?;
        let replay = started.elapsed();
        let total = store.len() as u64;
        if total != triples + synced + commits {
            return operation(format!("{total} triplets après réouverture, {} attendus", triples + synced + commits));
        }
        let started = Instant::now();
        store.checkpoint()?;
        let checkpoint = started.elapsed();
        drop(store);
        let size: u64 = directory.read_dir()?.filter_map(|entry| entry.ok()?.metadata().ok()).map(|meta| meta.len()).sum();
        let started = Instant::now();
        let store = Store::open(&directory)?;
        let reopen = started.elapsed();
        if store.len() as u64 != total {
            return operation("contenu différent après le point de contrôle");
        }
        table.row("—", "réouverture avec rejeu d'un journal de 5 200 transactions", human(replay), "");
        table.row("—", "écriture d'un point de contrôle", format!("{} ({:.0} octets par triplet sur disque)", human(checkpoint), size as f64 / total as f64), "");
        table.row(
            "CP-08",
            "réouverture d'un magasin durable (après point de contrôle)",
            format!("{} ({:.2} s pour 10 millions de triplets)", human(reopen), reopen.as_secs_f64() * 1e7 / total as f64),
            "de l'ordre de 1 s pour 10 millions",
        );
        Ok(())
    };
    let outcome = durable();
    if temporary || !arguments.flag("keep") {
        let _ = std::fs::remove_dir_all(&directory);
    }
    outcome?;

    println!("Jeu de données : {} triplets ({} personnes), {megabytes:.0} Mio de N-Triples.", thousands(triples as f64), thousands(persons as f64));
    println!("Machine : {}.\n", machine());
    table.print();
    Ok(())
}
