//! `rusted bench` : mesures de performance reproductibles sur des données synthétiques.
//!
//! Le jeu de données est engendré par un générateur pseudo-aléatoire à graine fixe :
//! deux exécutions avec les mêmes options mesurent exactement le même travail.

use crate::{Arguments, Failure, operation, usage};
use rusted_storage::{DiskStats, GraphSelector};
use rusted_store::{
    DEFAULT_STORAGE_MEMORY, GraphName, Literal, NamedNode, Quad, QueryResults, RdfFormat, StorageMode, Store,
    StoreOptions,
};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) const HELP: &str = "\
Usage : rusted bench [options]

Engendre un jeu de données synthétique, le charge, puis mesure les opérations types :
chargement, recherches dans les index, requêtes SPARQL, transactions, réouverture.
Les objectifs de performance du projet sont rappelés en regard : CP-01 à CP-08 en mode
mémoire, CD-02 à CD-12 en mode disque.

  --triples <n>         taille du jeu de données (défaut : 1 000 000)
  --location <dossier>  dossier (inexistant ou vide) pour les mesures de durabilité ;
                        par défaut, un dossier temporaire, supprimé à la fin
  --keep                conserve le dossier après les mesures
  --quick               réduit le nombre de répétitions de chaque mesure
  --storage <mode>      mode de stockage mesuré : memory (défaut) ou disk. En mode disk,
                        le jeu de données est écrit dans un fichier puis chargé depuis ce
                        fichier, pour que la mémoire du processus soit celle du magasin
  --storage-memory <octets>
                        mode disk : budget mémoire du stockage (défaut : 256M)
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
    let mut out = Vec::with_capacity(persons as usize * 900);
    generate_into(persons, &mut out).expect("écriture en mémoire");
    out
}

/// Écrit le jeu de données dans `sink`, personne après personne.
fn generate_into(persons: u64, sink: &mut impl std::io::Write) -> std::io::Result<()> {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut out = String::with_capacity(1024);
    let cities = (persons / 500).clamp(10, 5000);
    let organisations = (persons / 100).max(10);
    for person in 0..persons {
        out.clear();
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
        sink.write_all(out.as_bytes())?;
    }
    Ok(())
}

/// Ligne de `/proc/self/status` (Linux), en octets.
fn status_bytes(field: &str) -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with(field))?;
    line.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kib| kib << 10)
}

/// Mémoire résidente du processus, en octets (Linux).
fn resident_memory() -> Option<u64> {
    status_bytes("VmRSS:")
}

/// Plus haut de la mémoire résidente du processus depuis son lancement, ou depuis le
/// dernier [`reset_peak`], en octets (Linux).
fn peak_memory() -> Option<u64> {
    status_bytes("VmHWM:")
}

/// Remet le plus haut de la mémoire résidente à sa valeur courante (Linux ; sans effet
/// ailleurs, ou si le système le refuse : le plus haut couvre alors tout le processus).
fn reset_peak() {
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

/// Taille des fichiers d'un dossier, en octets.
fn directory_size(directory: &Path) -> u64 {
    directory.read_dir().map_or(0, |entries| {
        entries.filter_map(|entry| entry.ok()?.metadata().ok()).filter(|meta| meta.is_file()).map(|meta| meta.len()).sum()
    })
}

/// Relève, pendant une opération, la plus grande taille atteinte par un dossier.
struct SizeWatcher {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<u64>,
}

impl SizeWatcher {
    fn start(directory: &Path) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, directory) = (stop.clone(), directory.to_owned());
        let thread = std::thread::spawn(move || {
            let mut largest = 0;
            loop {
                largest = largest.max(directory_size(&directory));
                if flag.load(Ordering::Relaxed) {
                    return largest;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        Self { stop, thread }
    }

    fn stop(self) -> u64 {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().unwrap_or(0)
    }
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

/// Accès élémentaires : instantané, dictionnaire, index, parcours complet. Les mêmes
/// mesures dans les deux modes ; `disk` choisit les objectifs rappelés en regard.
fn accesses(store: &Store, persons: u64, random: &mut Random, table: &mut Table, disk: bool) -> Result<(), Failure> {
    let storage = store.storage();
    let rounds = 1_000_000;
    let started = Instant::now();
    let mut live = 0usize;
    for _ in 0..rounds {
        live += usize::from(storage.snapshot().state().len() > 0);
    }
    table.row(if disk { "—" } else { "CP-05" }, "prise d'un instantané", human(started.elapsed() / rounds), "≤ 1 µs");
    if live != rounds as usize {
        return operation("instantané vide");
    }

    let snapshot = storage.snapshot();
    let (state, dictionary) = (snapshot.state(), snapshot.dictionary());
    let lookups = 200_000u32;
    let names: Vec<String> = (0..lookups).map(|_| format!("{NS}person/{}", random.below(persons))).collect();
    let before = store.storage().disk_stats();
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
    match (before, store.storage().disk_stats()) {
        (Some(before), Some(after)) => {
            // Part des accès aux blocs servis par le cache pendant ces deux mesures.
            let (hits, misses) = (after.cache.hits - before.cache.hits, after.cache.misses - before.cache.misses);
            let served = 100.0 * hits as f64 / (hits + misses).max(1) as f64;
            table.row("—", "premier triplet d'un sujet donné (recherche dans l'index), cache établi", human(seek), "");
            table.row("—", "identifiant d'une IRI (recherche dans le dictionnaire), cache établi", human(resolve), "");
            table.row(
                "—",
                "accès aux blocs servis par le cache pendant ces 400 000 recherches",
                format!("{served:.1} % ({} lectures de fichier)", thousands(misses as f64)),
                "",
            );
        }
        _ => {
            table.row("CP-02", "premier triplet d'un sujet donné (recherche dans l'index)", human(seek), "≤ 2 µs");
            table.row("—", "identifiant d'une IRI (recherche dans le dictionnaire)", human(resolve), "");
        }
    }

    let started = Instant::now();
    let scanned = state.scan(GraphSelector::Default, 0, 0, 0).count();
    let scan = started.elapsed();
    table.row(
        if disk { "CD-07" } else { "CP-04" },
        "parcours de tous les triplets (index)",
        format!("{} triplets/s", thousands(scanned as f64 / scan.as_secs_f64())),
        if disk { "≥ 10 000 000 clés/s" } else { "≥ 20 000 000 triplets/s" },
    );
    let (counted, elapsed) = count(store, "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }")?;
    table.row(
        "—",
        "SELECT (COUNT(*)) { ?s ?p ?o }",
        format!("{} triplets/s ({})", thousands(counted as f64 / elapsed.as_secs_f64()), human(elapsed)),
        "",
    );
    drop(snapshot);
    Ok(())
}

/// Requêtes SPARQL types, les mêmes dans les deux modes.
fn queries(
    store: &Store,
    persons: u64,
    repetitions: usize,
    random: &mut Random,
    table: &mut Table,
    disk: bool,
) -> Result<(), Failure> {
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
    table.row(
        if disk { "CD-05" } else { "CP-03" },
        "requête en étoile de 4 motifs sur un sujet (analyse et évaluation)",
        distribution(samples),
        if disk { "≤ 3 × la durée du mode mémoire" } else { "≤ 1 ms" },
    );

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
        samples.push(count(store, &query)?.1);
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
    Ok(())
}

fn disk_stats(store: &Store) -> Result<DiskStats, Failure> {
    match store.storage().disk_stats() {
        Some(stats) => Ok(stats),
        None => operation("le magasin n'est pas en mode disque"),
    }
}

fn mebibytes(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 20) as f64
}

/// Mode disque : recherches ponctuelles juste après l'ouverture, cache de blocs vide.
/// (Le cache de fichiers du système, lui, peut encore tenir les fichiers que le
/// chargement vient d'écrire : ce sont des lectures de blocs qui sont comptées, non des
/// accès au support.)
fn cold_lookups(store: &Store, persons: u64, random: &mut Random, table: &mut Table) -> Result<(), Failure> {
    let snapshot = store.storage().snapshot();
    let (state, dictionary) = (snapshot.state(), snapshot.dictionary());
    let lookups = 1_000u32;
    let names: Vec<String> = (0..lookups).map(|_| format!("{NS}person/{}", random.below(persons))).collect();
    let first = disk_stats(store)?;
    let started = Instant::now();
    let ids: Vec<u64> = names.iter().filter_map(|name| dictionary.lookup_iri(name)).collect();
    let resolve = started.elapsed() / lookups;
    if ids.len() != lookups as usize {
        return operation("personne absente du dictionnaire");
    }
    let second = disk_stats(store)?;
    let started = Instant::now();
    let mut found = 0u32;
    for &subject in &ids {
        found += u32::from(state.scan(GraphSelector::Default, subject, 0, 0).next().is_some());
    }
    let seek = started.elapsed() / lookups;
    if found != lookups {
        return operation("sujet sans triplet");
    }
    let third = disk_stats(store)?;
    let per_lookup = |before: &DiskStats, after: &DiskStats| (after.io.blocks_read - before.io.blocks_read) as f64 / lookups as f64;
    table.row(
        "CD-06",
        "premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets)",
        format!(
            "{} ; {:.2} bloc(s) lu(s) par recherche, index de {} niveau(x) au plus",
            human(seek),
            per_lookup(&second, &third),
            third.max_levels
        ),
        "≤ 2 blocs lus par niveau sur disque",
    );
    table.row(
        "—",
        "identifiant d'une IRI, cache de blocs vide (1 000 IRI)",
        format!("{} ; {:.2} bloc(s) lu(s) par recherche", human(resolve), per_lookup(&first, &second)),
        "",
    );
    Ok(())
}

/// Mesures du mode disque. Le jeu de données est écrit dans un fichier puis chargé depuis
/// ce fichier : la mémoire du processus est alors celle du magasin et de l'analyse, non
/// celle des données d'entrée. Renvoie la taille du fichier N-Triples, en Mio.
fn run_disk(persons: u64, repetitions: usize, directory: &Path, budget: u64, table: &mut Table) -> Result<f64, Failure> {
    let triples = persons * TRIPLES_PER_PERSON;
    std::fs::create_dir_all(directory)?;
    let data = directory.join("donnees.nt");
    let location = directory.join("magasin");
    {
        let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&data)?);
        generate_into(persons, &mut out)?;
        out.flush()?;
    }
    let megabytes = mebibytes(data.metadata()?.len());
    // Borne annoncée de la mémoire résidente (objectifs CD-01 et CD-02).
    let bound = budget + budget / 4 + (32 << 20);
    let options =
        |sync: bool| StoreOptions { storage: Some(StorageMode::Disk), storage_memory: budget, sync, ..StoreOptions::default() };
    let mut random = Random(0x0123_4567_89AB_CDEF);

    // ----- chargement ----------------------------------------------------------------
    let store = Store::open_with(&location, options(true))?;
    reset_peak();
    let watcher = SizeWatcher::start(&location);
    let started = Instant::now();
    let report = store.load_path(&data, &Default::default());
    let load = started.elapsed();
    let largest = watcher.stop();
    let report = report?;
    if report.added != triples {
        return operation(format!("{} triplets chargés, {triples} attendus", report.added));
    }
    table.row(
        "CD-08",
        "chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers)",
        format!("{} triplets/s ({megabytes:.0} Mio en {})", thousands(triples as f64 / load.as_secs_f64()), human(load)),
        "≥ 100 000 triplets/s (10 millions de triplets, budget de 256 Mio)",
    );
    if let Some(peak) = peak_memory() {
        table.row(
            "CD-02",
            "mémoire résidente au plus haut pendant le chargement",
            format!("{:.0} Mio ({:.2} × le budget)", mebibytes(peak), peak as f64 / budget as f64),
            &format!("≤ 1,25 × budget + 32 Mio = {:.0} Mio, pour des fichiers ≥ 10 × le budget", mebibytes(bound)),
        );
    }
    let started = Instant::now();
    store.checkpoint()?;
    let checkpoint = started.elapsed();
    let stats = disk_stats(&store)?;
    let size = directory_size(&location);
    table.row(
        "CD-09",
        "espace disque après le chargement",
        format!(
            "{:.0} octets par triplet ({:.0} Mio, soit {:.1} × le budget ; {} fichiers d'index, {} niveau(x) au plus)",
            size as f64 / triples as f64,
            mebibytes(size),
            size as f64 / budget as f64,
            stats.run_files,
            stats.max_levels
        ),
        "≤ 110 octets par triplet",
    );
    table.row(
        "CD-09",
        "espace disque au plus haut pendant le chargement (relevé toutes les 50 ms)",
        format!("{:.0} Mio ({:.2} × l'espace après le chargement)", mebibytes(largest), largest as f64 / size.max(1) as f64),
        "≤ 2 × l'espace au repos",
    );
    table.row("—", "point de contrôle après le chargement", human(checkpoint), "");
    drop(store);

    // ----- ouverture, accès, requêtes ---------------------------------------------------
    let started = Instant::now();
    let store = Store::open_with(&location, options(true))?;
    let reopen = started.elapsed();
    if store.len() as u64 != triples {
        return operation(format!("{} triplets après réouverture, {triples} attendus", store.len()));
    }
    table.row("CD-04", "ouverture du magasin, journal vide", human(reopen), "≤ 200 ms, quelle que soit la taille");
    let stats = store.stats();
    let files = disk_stats(&store)?.run_files.max(1);
    table.row(
        "CD-12",
        "mémoire fixe des fichiers d'index ouverts (hors cache)",
        format!("{} octets par fichier ({files} fichiers, {:.1} Kio en tout)", stats.index_bytes / files, stats.index_bytes as f64 / 1024.0),
        "≤ 1 Kio + 128 octets par million de clés, par fichier",
    );
    cold_lookups(&store, persons, &mut random, table)?;
    accesses(&store, persons, &mut random, table, true)?;
    queries(&store, persons, repetitions, &mut random, table, true)?;
    let after = disk_stats(&store)?;
    table.row(
        "—",
        "cache de blocs après ces mesures",
        format!(
            "{:.0} Mio occupés sur {:.0} Mio ; {} blocs lus dans les fichiers depuis l'ouverture",
            mebibytes(after.cache.bytes),
            mebibytes(after.cache.capacity),
            thousands(after.io.blocks_read as f64)
        ),
        "",
    );

    // ----- transactions ----------------------------------------------------------------
    let quad = |index: u64| Quad {
        subject: NamedNode::new_unchecked(format!("{NS}extra/{index}")).into(),
        predicate: NamedNode::new_unchecked(format!("{NS}value")),
        object: Literal::new_simple(index.to_string()).into(),
        graph_name: GraphName::DefaultGraph,
    };
    let synced = 200u64;
    let started = Instant::now();
    for index in 0..synced {
        store.insert(&quad(index))?;
    }
    table.row("CD-10", "transaction d'un triplet, durable (journal synchronisé sur disque)", human(started.elapsed() / synced as u32), "≤ 1 ms");
    drop(store);
    let commits = 5_000u64;
    let relaxed = Store::open_with(&location, options(false))?;
    let started = Instant::now();
    for index in synced..synced + commits {
        relaxed.insert(&quad(index))?;
    }
    table.row("—", "transaction d'un triplet, journalisée sans synchronisation", human(started.elapsed() / commits as u32), "");
    drop(relaxed);
    let started = Instant::now();
    let store = Store::open_with(&location, options(true))?;
    let replay = started.elapsed();
    let total = store.len() as u64;
    if total != triples + synced + commits {
        return operation(format!("{total} triplets après réouverture, {} attendus", triples + synced + commits));
    }
    table.row(
        "—",
        "réouverture après ces 5 200 transactions (rejeu du journal)",
        format!("{} ({} entrées d'index rejouées)", human(replay), thousands(disk_stats(&store)?.volatile_entries as f64)),
        "",
    );
    let started = Instant::now();
    store.optimize()?;
    let optimize = started.elapsed();
    let stats = disk_stats(&store)?;
    drop(store);
    let size = directory_size(&location);
    table.row(
        "—",
        "optimisation (chaque index réécrit en un seul fichier)",
        format!("{} ; ensuite {:.0} octets par triplet, {} fichiers d'index", human(optimize), size as f64 / total as f64, stats.run_files),
        "",
    );
    let started = Instant::now();
    let store = Store::open_with(&location, options(true))?;
    let reopen = started.elapsed();
    if store.len() as u64 != total {
        return operation("contenu différent après l'optimisation");
    }
    table.row("CD-04", "ouverture du magasin après optimisation", human(reopen), "≤ 200 ms, quelle que soit la taille");
    if let Some(peak) = peak_memory() {
        table.row(
            "—",
            "mémoire résidente au plus haut sur l'ensemble des mesures (mémoire de travail des requêtes comprise)",
            format!("{:.0} Mio", mebibytes(peak)),
            "",
        );
    }
    Ok(megabytes)
}

pub(crate) fn run(raw: &[String]) -> Result<(), Failure> {
    let arguments = Arguments::parse(raw, &["triples", "location", "storage", "storage-memory"], &["keep", "quick"])?;
    if let Some(argument) = arguments.positional.first() {
        return usage(format!("argument inattendu : {argument}"));
    }
    let (storage, storage_memory) = crate::storage_options(&arguments)?;
    let disk = storage == Some(StorageMode::Disk);
    if storage_memory.is_some() && !disk {
        return usage("--storage-memory ne s'emploie qu'avec --storage disk");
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
    let mut table = Table { rows: Vec::new() };
    if disk {
        let budget = storage_memory.unwrap_or(DEFAULT_STORAGE_MEMORY);
        let outcome = run_disk(persons, repetitions, &directory, budget, &mut table);
        if temporary || !arguments.flag("keep") {
            let _ = std::fs::remove_dir_all(&directory);
        }
        let megabytes = outcome?;
        println!(
            "Jeu de données : {} triplets ({} personnes), {megabytes:.0} Mio de N-Triples.",
            thousands(triples as f64),
            thousands(persons as f64)
        );
        println!("Mode de stockage : disk, budget mémoire du stockage de {:.0} Mio.", budget as f64 / (1 << 20) as f64);
        println!("Machine : {}.\n", machine());
        table.print();
        return Ok(());
    }
    let data = generate(persons);
    let megabytes = data.len() as f64 / (1 << 20) as f64;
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

    accesses(&store, persons, &mut random, &mut table, false)?;
    queries(&store, persons, repetitions, &mut random, &mut table, false)?;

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
