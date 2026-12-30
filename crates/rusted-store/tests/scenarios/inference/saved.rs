//! Triplets déduits sauvegardés : ce qu'un magasin durable retrouve à sa réouverture.
//!
//! Sous le moteur incrémental, les triplets déduits d'un magasin durable sont gardés
//! dans des fichiers `closure-*.bin` de son répertoire, et relus après un redémarrage
//! au lieu d'être recalculés. Ces scénarios vérifient que cela ne change jamais une
//! réponse : le magasin rouvert rend ce que rend un magasin qui recalcule tout — après
//! un arrêt, un arrêt brutal, un point de contrôle, un fichier abîmé ou périmé.
//!
//! Sous le moteur de référence (`RUSTED_ENTAILMENT_ENGINE=reference`), rien n'est gardé :
//! les mêmes scénarios vérifient alors qu'aucun fichier n'est écrit ni lu.

use super::*;
use crate::scenarios::TempDir;
use rusted_store::EntailmentActivity;
use std::path::{Path, PathBuf};

/// Régimes dont les fermetures sont gardées d'une requête à l'autre.
pub(super) const REGIMES: [Entailment; 3] = [Entailment::Rdfs, Entailment::RhoDf, Entailment::Rdf];

/// Réglages de stockage d'un magasin durable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Profile {
    /// Ceux de l'exécutable : le journal du magasin retient des milliers d'écritures.
    Standard,
    /// Réglages d'essai : le journal est tronqué à presque chaque écriture — par un point
    /// de contrôle en mode mémoire, par le manifeste en mode disque.
    Tight,
}

fn options() -> StoreOptions {
    StoreOptions { entailment_engine: engine(), ..StoreOptions::default() }
}

pub(super) fn saving() -> bool {
    engine() == EntailmentEngine::Incremental
}

pub(super) fn open_under(profile: Profile, path: &Path, options: StoreOptions) -> Store {
    try_open_under(profile, path, options).expect("ouverture du magasin durable")
}

/// Comme [`open_under`] ; l'ouverture peut échouer (répertoire abîmé).
pub(super) fn try_open_under(profile: Profile, path: &Path, options: StoreOptions) -> Result<Store, Error> {
    match profile {
        Profile::Standard => crate::open_standard(path, options),
        Profile::Tight => crate::open_with(path, StoreOptions { checkpoint_wal_bytes: 200, ..options }),
    }
}

/// Fichiers du répertoire dont le nom commence par `prefix`, triés.
fn files(directory: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(prefix)))
        .collect();
    found.sort();
    found
}

/// Fichiers de fermetures du répertoire.
fn closure_files(directory: &Path) -> Vec<PathBuf> {
    files(directory, "closure-").into_iter().filter(|path| path.extension().is_some_and(|extension| extension == "bin")).collect()
}

/// Copie du répertoire d'un magasin : prise pendant qu'il est ouvert, c'est ce qu'un
/// arrêt brutal du processus laisserait.
pub(super) fn copy_of(directory: &Path, label: &str) -> TempDir {
    let copy = TempDir::new(label);
    for entry in std::fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), copy.0.join(entry.file_name())).unwrap();
        }
    }
    copy
}

/// Ce que l'inférence a coûté : fermetures calculées, mises à jour, abandonnées, relues
/// du disque, écrites sur disque.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Cost {
    pub(super) computed: u64,
    pub(super) updated: u64,
    pub(super) abandoned: u64,
    pub(super) reloaded: u64,
    pub(super) saved: u64,
}

impl Cost {
    pub(super) fn of(store: &Store) -> Cost {
        let EntailmentActivity { computed, updated, abandoned, reloaded, saved } = store.entailment_activity();
        // Sous le moteur arrière, ce qui est établi de zéro pour un graphe dans un état
        // n'est pas une fermeture mais un relevé : il est compté à la même place.
        Cost { computed: computed + store.entailment_proofs().surveyed, updated, abandoned, reloaded, saved }
    }

    fn plus(self, other: Cost) -> Cost {
        Cost {
            computed: self.computed + other.computed,
            updated: self.updated + other.updated,
            abandoned: self.abandoned + other.abandoned,
            reloaded: self.reloaded + other.reloaded,
            saved: self.saved + other.saved,
        }
    }
}

/// Un magasin durable suivi d'une ouverture à l'autre.
struct Durable {
    directory: TempDir,
    profile: Profile,
    options: StoreOptions,
    store: Option<Store>,
    /// Ce que l'inférence a coûté aux ouvertures précédentes.
    past: Cost,
    restarts: usize,
}

impl Durable {
    fn new(label: &str, profile: Profile) -> Durable {
        Durable::with_options(label, profile, options())
    }

    fn with_options(label: &str, profile: Profile, options: StoreOptions) -> Durable {
        let directory = TempDir::new(label);
        let store = open_under(profile, &directory.0, options.clone());
        assert_eq!(store.storage_mode(), crate::MODE);
        Durable { directory, profile, options, store: Some(store), past: Cost::default(), restarts: 0 }
    }

    fn store(&self) -> &Store {
        self.store.as_ref().expect("magasin ouvert")
    }

    fn path(&self) -> &Path {
        &self.directory.0
    }

    /// Ferme le magasin, sans rien écrire de plus — il n'y a pas de fermeture propre :
    /// c'est un arrêt du processus.
    fn stop(&mut self) {
        if let Some(store) = self.store.take() {
            store.health().expect("une lecture de fichier a échoué");
            self.past = self.past.plus(Cost::of(&store));
        }
    }

    fn start(&mut self) {
        assert!(self.store.is_none());
        self.store = Some(open_under(self.profile, &self.directory.0, self.options.clone()));
        self.restarts += 1;
    }

    /// Arrêt, puis réouverture.
    fn restart(&mut self) {
        self.stop();
        self.start();
    }

    /// Arrêt, puis réouverture sous d'autres réglages.
    fn restart_with(&mut self, options: StoreOptions) {
        self.options = options;
        self.restart();
    }

    /// Arrêt brutal : le magasin continue sur une copie de son répertoire prise pendant
    /// qu'il était ouvert.
    fn crash(&mut self) {
        let copy = copy_of(&self.directory.0, "arret-brutal");
        self.stop();
        self.directory = copy;
        self.start();
    }

    /// Coût de l'inférence depuis la création, toutes ouvertures confondues.
    fn cost(&self) -> Cost {
        self.store.as_ref().map_or(self.past, |store| self.past.plus(Cost::of(store)))
    }

    /// Coût de l'inférence depuis la dernière ouverture.
    fn session(&self) -> Cost {
        Cost::of(self.store())
    }
}

impl Drop for Durable {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.stop();
        }
    }
}

/// Magasin de référence : il recalcule tout après chaque écriture, et ne garde rien.
fn reference() -> super::super::Fresh {
    store_under(EntailmentEngine::Reference, "", StoreOptions::default())
}

/// Vérifie que le magasin durable rend, sous chaque régime gardé, ce que rend le
/// magasin de référence : tous les graphes, triplet pour triplet, refus compris.
fn assert_answers_alike(durable: &Durable, reference: &Store, context: &str) {
    for regime in REGIMES {
        assert_same(&entailed(durable.store(), regime), &entailed(reference, regime), &format!("{context}, {regime:?}, {:?}", durable.profile));
    }
}

pub(super) const LIBRARY: &str = "ex:Article rdfs:subClassOf ex:Publication . ex:Publication rdfs:subClassOf ex:Document .
ex:publishes rdfs:range ex:Publication ; rdfs:domain ex:Publisher ; rdfs:subPropertyOf ex:produces .
ex:book1 rdf:type ex:Publication . ex:book2 rdf:type ex:Article . ex:MITPress ex:publishes ex:book3 .
ex:book1 ex:title \"Titre\" ; rdf:_1 ex:chapter1 .";

pub(super) const SHELF: &str = "ex:Novel rdfs:subClassOf ex:Publication . ex:book4 rdf:type ex:Novel . ex:Elsevier ex:publishes ex:book5 .";

/// Un magasin, trois graphes : le graphe par défaut et deux graphes nommés.
fn library(durable: &Durable, reference: &Store) {
    for store in [durable.store(), reference] {
        load(store, LIBRARY, None);
        load(store, SHELF, Some("http://example.org/rayon"));
        load(store, "ex:book6 rdf:type ex:Novel .", Some("http://example.org/reserve"));
    }
}

/// Les triplets déduits calculés par une ouverture sont relus du disque par la
/// suivante : rien n'est recalculé, et les réponses sont les mêmes.
#[test]
fn saved_closures_are_read_back_after_a_restart() {
    for profile in [Profile::Standard, Profile::Tight] {
        let mut durable = Durable::new("relecture", profile);
        let reference = reference();
        library(&durable, &reference);
        // Trois graphes complétés par régime, plus la fusion de deux graphes : ex:book6,
        // rangé dans l'un, n'est une publication que par le schéma de l'autre.
        let merged = "SELECT ?s ?c FROM ex:rayon FROM ex:reserve WHERE { ?s rdf:type ?c }";
        let merged_rows = |store: &Store| REGIMES.map(|regime| rows(store, regime, merged));
        let expected = merged_rows(&reference);
        assert!(expected[0].contains(&"ex:book6 ex:Publication".to_owned()), "{expected:?}");
        assert_eq!(count(&reference, Entailment::Rdfs, "GRAPH ex:reserve { ex:book6 rdf:type ex:Publication }"), 0);
        assert_answers_alike(&durable, &reference, "première ouverture");
        assert_eq!(merged_rows(durable.store()), expected);
        let first = durable.session();
        assert_eq!((first.computed, first.reloaded), (12, 0), "{first:?}");
        let kept = closure_files(durable.path());
        if !saving() {
            assert!(kept.is_empty() && first.saved == 0, "le moteur de référence écrit des fichiers : {kept:?}");
        } else {
            assert_eq!((kept.len(), first.saved), (12, 12), "{kept:?}");
        }

        // Arrêt, réouverture : tout est relu, rien n'est recalculé.
        durable.restart();
        assert_answers_alike(&durable, &reference, "deuxième ouverture");
        assert_eq!(merged_rows(durable.store()), expected);
        let second = durable.session();
        if saving() {
            assert_eq!(second, Cost { reloaded: 12, ..Cost::default() }, "{profile:?}");
            let stats = durable.store().entailment_stats();
            assert!(stats.len() == 12 && stats.iter().all(|closure| closure.reloaded && closure.current && closure.updates == 0), "{stats:?}");
            assert_eq!(closure_files(durable.path()), kept);
        } else {
            assert_eq!(second, Cost { computed: 12, ..Cost::default() });
        }

        // Relecture demandée d'avance : la première requête n'attend rien.
        durable.restart();
        assert_eq!(durable.store().reload_entailments(), if saving() { 12 } else { 0 });
        assert_eq!(durable.store().reload_entailments(), 0, "relues deux fois");
        let reloaded = durable.session();
        assert_answers_alike(&durable, &reference, "troisième ouverture");
        assert_eq!(merged_rows(durable.store()), expected);
        if saving() {
            assert_eq!((reloaded, durable.session()), (second, second));
        }
    }
}

/// Entre l'écriture d'un fichier et l'arrêt, le magasin a changé : à la réouverture, la
/// fermeture relue est portée à l'état courant par ce que le journal du magasin
/// rapporte, sans être recalculée.
#[test]
fn a_restart_resumes_from_the_journal_of_the_store() {
    let mut durable = Durable::new("rattrapage", Profile::Standard);
    let reference = reference();
    library(&durable, &reference);
    assert_answers_alike(&durable, &reference, "avant les écritures");
    let kept = closure_files(durable.path());
    let stamps = |paths: &[PathBuf]| paths.iter().map(|path| std::fs::read(path).unwrap()).collect::<Vec<_>>();
    let before = stamps(&kept);
    // Des écritures de toutes sortes, sans requête : les fichiers datent d'avant.
    let writes = [
        "INSERT DATA { ex:book7 rdf:type ex:Article . ex:Springer ex:publishes ex:book8 }",
        "DELETE DATA { ex:book2 rdf:type ex:Article }",
        "INSERT DATA { ex:Document rdfs:subClassOf ex:Thing . GRAPH ex:rayon { ex:book9 rdf:type ex:Novel } }",
        "DELETE DATA { ex:publishes rdfs:range ex:Publication }",
        "INSERT DATA { ex:publishes rdfs:range ex:Document }",
        "DELETE WHERE { GRAPH ex:reserve { ?s ?p ?o } }",
    ];
    for text in writes {
        for store in [durable.store(), &*reference] {
            store.update(&format!("{PREFIXES}{text}")).unwrap();
        }
    }
    assert_eq!(stamps(&kept), before, "une écriture sans requête a touché aux fichiers");
    durable.restart();
    assert_answers_alike(&durable, &reference, "après les écritures");
    let session = durable.session();
    if saving() {
        // Le graphe « reserve », vidé, n'existe plus : ses trois fermetures ne sont pas
        // redemandées. Des neuf autres, six ont changé — celles du graphe par défaut et
        // du graphe « rayon ».
        assert_eq!((session.computed, session.reloaded, session.abandoned), (0, 9, 0), "{session:?}");
        assert_eq!(session.updated, 9, "{session:?}");
        let stats = durable.store().entailment_stats();
        assert!(stats.iter().all(|closure| closure.reloaded && closure.current), "{stats:?}");
    } else {
        assert_eq!((session.computed, session.reloaded), (9, 0), "{session:?}");
    }

    // Les mêmes écritures faites par une ouverture qui ne se sert pas des fichiers : la
    // suivante les rattrape de la même façon.
    durable.restart_with(StoreOptions { entailment_save: false, ..options() });
    for store in [durable.store(), &*reference] {
        store.update(&format!("{PREFIXES}INSERT DATA {{ ex:book10 rdf:type ex:Article }} ; DELETE DATA {{ ex:book7 rdf:type ex:Article }}")).unwrap();
    }
    assert_eq!(count(durable.store(), Entailment::Rdfs, "?x rdf:type ex:Thing"), count(&reference, Entailment::Rdfs, "?x rdf:type ex:Thing"));
    let unsaved = durable.session();
    assert_eq!((unsaved.computed, unsaved.reloaded, unsaved.saved), (1, 0, 0), "{unsaved:?}");
    durable.restart_with(options());
    assert_answers_alike(&durable, &reference, "après une ouverture sans sauvegarde");
    let session = durable.session();
    if saving() {
        assert_eq!((session.computed, session.reloaded), (0, 9), "{session:?}");
    }
}

/// Une fermeture qu'il a fallu recalculer — aucune mise à jour ne menait de l'ancienne à
/// la nouvelle — remplace aussitôt son fichier : la réouverture suivante la relit, au
/// lieu de buter sur le même obstacle et de la recalculer encore.
#[test]
fn a_recomputed_closure_replaces_its_file() {
    let mut durable = Durable::new("recalcul", Profile::Standard);
    let reference = reference();
    for store in [durable.store(), &*reference] {
        load(store, LIBRARY, None);
    }
    assert_answers_alike(&durable, &reference, "avant");
    let obstacles = [
        // Un terme du vocabulaire RDFS entre au dictionnaire : la base du régime change.
        ("vocabulaire nouveau", "INSERT DATA { ex:book1 rdfs:label \"Livre\" }"),
        // Le graphe est vidé d'un bloc : ce qu'il contenait n'est pas énuméré.
        ("graphe vidé", "CLEAR DEFAULT ; INSERT DATA { ex:Article rdfs:subClassOf ex:Publication . ex:book2 rdf:type ex:Article ; ex:title \"Titre\" }"),
    ];
    for (label, text) in obstacles {
        for store in [durable.store(), &*reference] {
            store.update(&format!("{PREFIXES}{text}")).unwrap();
        }
        let before = durable.session();
        assert_answers_alike(&durable, &reference, label);
        let after = durable.session();
        // Les trois fermetures sont recalculées — et, sous le moteur incrémental, réécrites.
        assert_eq!(after.computed - before.computed, 3, "{label} : {before:?} puis {after:?}");
        assert_eq!(after.saved - before.saved, if saving() { 3 } else { 0 }, "{label} : {before:?} puis {after:?}");
        durable.restart();
        assert_answers_alike(&durable, &reference, label);
        if saving() {
            assert_eq!(durable.session(), Cost { reloaded: 3, ..Cost::default() }, "{label}");
        }
    }
}

/// CA-INF-17 : à travers les écritures de toutes sortes, les arrêts, les arrêts brutaux,
/// les points de contrôle et les compactages, le magasin qui garde ses triplets déduits
/// sur disque rend ce que rend celui qui les recalcule de zéro — sous chaque régime,
/// graphe par graphe, refus compris.
///
/// Rend ce que l'inférence a coûté au magasin durable, toutes ouvertures confondues, le
/// nombre de ses réouvertures, et ce qu'elle a coûté à un magasin témoin qui a reçu les
/// mêmes écritures et les mêmes requêtes sans jamais s'arrêter.
fn reopened_stores_answer_like_recomputing_stores(profile: Profile) -> (Cost, usize, Cost) {
    let mut durable = Durable::new("reprises", profile);
    let reference = reference();
    let steady = store_under(engine(), "", StoreOptions::default());
    for step in 0..WRITES {
        write(durable.store(), step);
        write(&reference, step);
        write(&steady, step);
        // Tantôt les fichiers prennent du retard sur le magasin, tantôt le magasin
        // s'arrête, tantôt son journal est tronqué — avant toute requête.
        match step % 6 {
            0 => {}
            1 => durable.restart(),
            2 => assert!(durable.store().checkpoint().unwrap()),
            3 => durable.crash(),
            4 => durable.store().optimize().unwrap(),
            _ => {
                assert!(durable.store().checkpoint().unwrap());
                durable.restart();
            }
        }
        assert_answers_alike(&durable, &reference, &format!("écriture {step}"));
        for regime in REGIMES {
            assert_same(&entailed(&steady, regime), &entailed(&reference, regime), &format!("écriture {step}, {regime:?}, magasin témoin"));
        }
        // Puis, une fois sur deux, un arrêt sans écriture depuis les dernières requêtes.
        if step % 2 == 1 {
            if step % 4 == 1 { durable.restart() } else { durable.crash() }
            assert_answers_alike(&durable, &reference, &format!("écriture {step}, après un arrêt"));
        }
    }
    assert!(durable.store().is_empty());
    (durable.cost(), durable.restarts, Cost::of(&steady))
}

#[test]
fn reopened_stores_answer_like_recomputing_stores_under_ordinary_settings() {
    let (cost, restarts, steady) = reopened_stores_answer_like_recomputing_stores(Profile::Standard);
    println!("réglages ordinaires : {restarts} réouvertures, {cost:?} ; sans arrêt : {steady:?}");
    assert!(restarts >= 20);
    if saving() {
        // Les réouvertures n'ont fait calculer aucune fermeture de plus : ce qui est
        // recalculé l'est aussi dans le magasin qui ne s'arrête jamais (graphe vidé,
        // vocabulaire nouveau, graphe incohérent). Tout le reste est relu.
        assert_eq!(cost.computed, steady.computed, "{cost:?} ; sans arrêt : {steady:?}");
        assert!(steady.computed >= 20 && cost.reloaded >= 150, "{cost:?} ; sans arrêt : {steady:?}");
    } else {
        // Sous le moteur de référence, rien n'est gardé : chaque réouverture recalcule.
        assert_eq!((cost.reloaded, cost.saved, cost.updated), (0, 0, 0), "{cost:?}");
        assert!(cost.computed > steady.computed + 50, "{cost:?} ; sans arrêt : {steady:?}");
    }
}

#[test]
fn reopened_stores_answer_like_recomputing_stores_under_tight_settings() {
    let (cost, restarts, steady) = reopened_stores_answer_like_recomputing_stores(Profile::Tight);
    println!("réglages d'essai : {restarts} réouvertures, {cost:?} ; sans arrêt : {steady:?}");
    if saving() {
        // Le journal est tronqué sans cesse : les fichiers sont réécrits d'autant, et
        // restent relus. En mode disque, deux fermetures de plus sont calculées : celles
        // d'un graphe supprimé puis recréé, dont le fichier, qu'aucune requête n'avait
        // redemandé depuis la réouverture, n'a pas traversé la troncature suivante.
        assert!(cost.computed <= steady.computed + if crate::scenarios::on_disk() { 2 } else { 0 }, "{cost:?} ; sans arrêt : {steady:?}");
        assert!(cost.reloaded >= 150 && cost.saved > cost.reloaded / 2, "{cost:?}");
    } else {
        assert_eq!((cost.reloaded, cost.saved), (0, 0), "{cost:?}");
    }
}

/// Un point de contrôle ou un compactage tronque le journal du magasin : les fermetures
/// sauvegardées le traversent, même celles que cette ouverture n'a jamais demandées.
#[test]
fn saved_closures_go_through_checkpoints() {
    for profile in [Profile::Standard, Profile::Tight] {
        let mut durable = Durable::new("controle", profile);
        let reference = reference();
        library(&durable, &reference);
        assert_answers_alike(&durable, &reference, "avant");
        // Une ouverture qui n'interroge rien : une écriture, puis un point de contrôle —
        // ce que font « rusted update » puis « rusted checkpoint ».
        durable.restart();
        for store in [durable.store(), &*reference] {
            store.update(&format!("{PREFIXES}INSERT DATA {{ ex:book7 rdf:type ex:Article }}")).unwrap();
        }
        assert!(durable.store().checkpoint().unwrap());
        let maintenance = durable.session();
        durable.restart();
        durable.store().optimize().unwrap();
        let compaction = durable.session();
        durable.restart();
        assert_answers_alike(&durable, &reference, "après");
        let session = durable.session();
        if saving() {
            assert_eq!(maintenance.computed + compaction.computed + session.computed, 0, "{maintenance:?} {compaction:?} {session:?}");
            assert_eq!(session.reloaded, 9, "{profile:?} : {session:?}");
            // Le point de contrôle a relu les neuf fermetures, les a mises à jour — trois
            // d'entre elles ont changé — et les a réécrites.
            assert_eq!((maintenance.reloaded, maintenance.saved), (9, 9), "{profile:?} : {maintenance:?}");
        } else {
            assert_eq!(session.computed, 9);
        }
    }
}

/// Un fichier que le journal du magasin ne relie plus à l'état courant est écarté, et
/// la fermeture recalculée : une ouverture qui ignore les fichiers a écrit, puis tronqué
/// le journal.
#[test]
fn files_the_journal_no_longer_reaches_are_set_aside() {
    let mut durable = Durable::new("perime", Profile::Standard);
    let reference = reference();
    library(&durable, &reference);
    assert_answers_alike(&durable, &reference, "avant");
    let kept = closure_files(durable.path());
    durable.restart_with(StoreOptions { entailment_save: false, ..options() });
    for store in [durable.store(), &*reference] {
        store.update(&format!("{PREFIXES}INSERT DATA {{ ex:book7 rdf:type ex:Article . GRAPH ex:rayon {{ ex:book8 rdf:type ex:Novel }} }}")).unwrap();
    }
    assert!(durable.store().checkpoint().unwrap());
    assert_eq!(durable.session(), Cost::default());
    assert_eq!(closure_files(durable.path()), kept, "une ouverture sans sauvegarde a touché aux fichiers");
    durable.restart_with(options());
    assert_answers_alike(&durable, &reference, "après");
    let session = durable.session();
    if saving() {
        assert_eq!((session.computed, session.reloaded, session.saved), (9, 0, 9), "{session:?}");
        durable.restart();
        assert_answers_alike(&durable, &reference, "après une réouverture de plus");
        assert_eq!(durable.session(), Cost { reloaded: 9, ..Cost::default() });
    }
}

/// Un fichier abîmé, tronqué, étranger ou mal nommé n'est jamais cru : la fermeture est
/// recalculée, et le fichier remplacé.
#[test]
fn damaged_files_are_never_trusted() {
    if !saving() {
        return;
    }
    // Un autre magasin, d'un autre contenu : ses fichiers portent les mêmes noms.
    let mut foreign = Durable::new("etranger", Profile::Standard);
    load(foreign.store(), "ex:Article rdfs:subClassOf ex:Intrus . ex:book2 rdf:type ex:Article . ex:intrus rdf:type ex:Article .", None);
    for regime in REGIMES {
        assert!(entailed(foreign.store(), regime).is_ok());
    }
    foreign.stop();

    let damages: [(&str, &dyn Fn(&Path, &[u8])); 9] = [
        ("vidé", &|path, _| std::fs::write(path, b"").unwrap()),
        ("tronqué de moitié", &|path, bytes| std::fs::write(path, &bytes[..bytes.len() / 2]).unwrap()),
        ("amputé de son dernier octet", &|path, bytes| std::fs::write(path, &bytes[..bytes.len() - 1]).unwrap()),
        ("allongé d'un octet", &|path, bytes| std::fs::write(path, [bytes, &[0u8][..]].concat()).unwrap()),
        ("rempli d'autre chose", &|path, _| std::fs::write(path, b"RSTDCLOS, ou presque : ceci n'est pas une fermeture").unwrap()),
        ("altéré dans son en-tête", &|path, bytes| {
            let mut copy = bytes.to_vec();
            copy[20] ^= 1;
            std::fs::write(path, copy).unwrap();
        }),
        // Le dernier triplet déduit reçoit un autre objet, plus grand : le fichier garde
        // sa forme, seule sa somme de contrôle le trahit.
        ("altéré dans ses triplets", &|path, bytes| {
            let mut copy = bytes.to_vec();
            let object = copy.len() - 4 - 8;
            assert_eq!(copy[object + 3] & 0x40, 0);
            copy[object + 3] |= 0x40;
            std::fs::write(path, copy).unwrap();
        }),
        ("altéré dans sa somme de contrôle", &|path, bytes| {
            let mut copy = bytes.to_vec();
            let at = copy.len() - 1;
            copy[at] ^= 0x80;
            std::fs::write(path, copy).unwrap();
        }),
        ("remplacé par celui d'un autre magasin", &|path, _| {
            std::fs::copy(foreign.path().join(path.file_name().unwrap()), path).unwrap();
        }),
    ];
    let reference = reference();
    let mut durable = Durable::new("abime", Profile::Standard);
    for store in [durable.store(), &*reference] {
        load(store, LIBRARY, None);
    }
    for (label, damage) in damages {
        assert_answers_alike(&durable, &reference, label);
        let kept = closure_files(durable.path());
        assert_eq!(kept.len(), 3, "{label}");
        durable.stop();
        // Restes d'une écriture interrompue : ils disparaissent à la première sauvegarde.
        let leftover = kept[0].with_extension("tmp");
        std::fs::write(&leftover, b"reste").unwrap();
        let intact: Vec<Vec<u8>> = kept.iter().map(|path| std::fs::read(path).unwrap()).collect();
        for (path, bytes) in kept.iter().zip(&intact) {
            damage(path, bytes);
        }
        durable.start();
        assert_answers_alike(&durable, &reference, label);
        let session = durable.session();
        assert_eq!((session.computed, session.reloaded, session.saved), (3, 0, 3), "fichiers {label} : {session:?}");
        assert!(!leftover.exists(), "fichiers {label} : le reste d'écriture est resté");
        // Les fichiers sont redevenus ce qu'ils étaient.
        let rewritten: Vec<Vec<u8>> = kept.iter().map(|path| std::fs::read(path).unwrap()).collect();
        assert_eq!(rewritten, intact, "fichiers {label}");
        durable.restart();
        assert_answers_alike(&durable, &reference, label);
        assert_eq!(durable.session(), Cost { reloaded: 3, ..Cost::default() }, "fichiers {label}");
    }

    // Un fichier rangé sous le nom d'un autre : la fermeture d'un graphe sous le nom de
    // celle d'un autre graphe, du même régime. Le second graphe nomme les termes du
    // premier sans son schéma : les triplets déduits du premier y seraient des réponses.
    for store in [durable.store(), &*reference] {
        load(store, "ex:book2 rdf:type ex:Article . ex:Publication rdfs:label \"publication\" . ex:title rdfs:label \"titre\" .", Some("http://example.org/rayon"));
    }
    assert_answers_alike(&durable, &reference, "deux graphes");
    assert_eq!(count(&reference, Entailment::Rdfs, "ex:book2 rdf:type ex:Publication"), 1);
    assert_eq!(count(&reference, Entailment::Rdfs, "GRAPH ex:rayon { ex:book2 rdf:type ex:Publication }"), 0);
    assert_eq!(count(&reference, Entailment::Rdf, "ex:title rdf:type rdf:Property"), 1);
    assert_eq!(count(&reference, Entailment::Rdf, "GRAPH ex:rayon { ex:title rdf:type rdf:Property }"), 0);
    let before = closure_files(durable.path());
    assert_eq!(before.len(), 6);
    durable.stop();
    let added: Vec<&PathBuf> = before.iter().filter(|path| !closure_files(foreign.path()).iter().any(|other| other.file_name() == path.file_name())).collect();
    let original: Vec<&PathBuf> = before.iter().filter(|path| !added.contains(path)).collect();
    assert_eq!((added.len(), original.len()), (3, 3));
    // Chaque fichier du graphe nommé est remplacé tour à tour par chaque fichier du
    // graphe par défaut : l'un d'eux est du même régime, et ne se distingue de celui
    // qu'il remplace que par le graphe que nomme son en-tête.
    for shift in 0..3 {
        for (index, shelf) in added.iter().enumerate() {
            std::fs::copy(original[(index + shift) % 3], shelf).unwrap();
        }
        durable.start();
        // La première requête de l'ouverture demande les triplets déduits du graphe
        // nommé : aucune passe de sauvegarde n'a encore fait le tri des fichiers.
        assert_eq!(count(durable.store(), Entailment::Rdfs, "GRAPH ex:rayon { ex:book2 rdf:type ex:Publication }"), 0, "décalage {shift}");
        assert_answers_alike(&durable, &reference, "fichiers mal nommés");
        let session = durable.session();
        assert_eq!((session.computed, session.reloaded, session.saved), (3, 3, 3), "décalage {shift} : {session:?}");
        durable.stop();
    }
}

/// Une panne du système peut emporter la fin du journal sans emporter le fichier d'une
/// fermeture, écrit après elle : le fichier désigne alors un état que le magasin n'a
/// plus. Il n'est pas cru — ni à la réouverture, ni quand le journal, reparti d'avant,
/// repasse par la même longueur avec d'autres écritures.
#[test]
fn a_file_ahead_of_the_journal_is_not_trusted() {
    for same_length in [false, true] {
        let mut durable = Durable::new("panne", Profile::Standard);
        let reference = reference();
        for store in [durable.store(), &*reference] {
            load(store, LIBRARY, None);
        }
        let journal = files(durable.path(), "wal-").pop().expect("journal du magasin");
        let before = std::fs::metadata(&journal).unwrap().len();
        // Une écriture, puis les requêtes : les fichiers valent pour l'état d'après.
        durable.store().update(&format!("{PREFIXES}INSERT DATA {{ ex:perdu1 rdf:type ex:Article }}")).unwrap();
        for regime in REGIMES {
            assert!(count(durable.store(), regime, "ex:perdu1 rdf:type ?c") >= 1);
        }
        assert_eq!(files(durable.path(), "wal-").pop(), Some(journal.clone()), "le journal a changé de fichier");
        let after = std::fs::metadata(&journal).unwrap().len();
        assert!(after > before);
        durable.stop();
        // La panne : le journal perd sa dernière transaction, les fichiers restent.
        std::fs::OpenOptions::new().write(true).open(&journal).unwrap().set_len(before).unwrap();
        durable.start();
        assert!(!rows(durable.store(), Entailment::Simple, "SELECT ?c WHERE { ex:book1 rdf:type ?c }").is_empty());
        assert!(rows(durable.store(), Entailment::Simple, "SELECT ?c WHERE { ex:perdu1 rdf:type ?c }").is_empty());
        if same_length {
            // Une autre écriture, de même longueur : le journal retrouve la position que
            // portent les fichiers, avec un autre contenu.
            for store in [durable.store(), &*reference] {
                store.update(&format!("{PREFIXES}INSERT DATA {{ ex:autre1 rdf:type ex:Article }}")).unwrap();
            }
            assert_eq!(std::fs::metadata(&journal).unwrap().len(), after);
        }
        assert_answers_alike(&durable, &reference, "après la panne");
        for regime in REGIMES {
            assert_eq!(count(durable.store(), regime, "ex:perdu1 rdf:type ex:Article"), 0, "{regime:?}");
            assert_eq!(count(durable.store(), regime, "ex:perdu1 rdf:type ex:Publication"), 0, "{regime:?}");
        }
        let session = durable.session();
        if saving() {
            assert_eq!((session.computed, session.reloaded, session.saved), (3, 0, 3), "{session:?}");
            durable.restart();
            assert_answers_alike(&durable, &reference, "après la panne et une réouverture");
            assert_eq!(durable.session(), Cost { reloaded: 3, ..Cost::default() });
        }
    }
}

/// Une fermeture qui ne tient pas dans le budget mémoire n'est pas relue — la requête
/// échoue comme elle échouerait au calcul — et son fichier attend un budget suffisant.
#[test]
fn closures_over_budget_stay_on_disk() {
    if !saving() {
        return;
    }
    let mut durable = Durable::new("budget", Profile::Standard);
    let data: String = (0..2000).map(|i| format!("ex:s{i} ex:p ex:o{i} .\n")).collect();
    load(durable.store(), &format!("ex:p rdfs:domain ex:C .\n{data}"), None);
    let members = "?x rdf:type ex:C";
    assert_eq!(count(durable.store(), Entailment::RhoDf, members), 2000);
    let (used, _) = durable.store().entailment_memory();
    let kept = closure_files(durable.path());
    assert_eq!(kept.len(), 1);
    let bytes = std::fs::read(&kept[0]).unwrap();

    durable.restart_with(StoreOptions { entailment_memory: used / 2, ..options() });
    let outcome = durable.store().query_with(&format!("{PREFIXES}SELECT * WHERE {{ {members} }}"), &under(Entailment::RhoDf));
    assert!(matches!(outcome, Err(Error::Evaluation(EvalError::EntailmentMemory))), "{outcome:?}");
    assert_eq!(durable.store().reload_entailments(), 0);
    // (Seule la base du régime, quelques triplets, reste en mémoire.)
    assert!(durable.store().entailment_memory().0 < used / 100, "{:?}", durable.store().entailment_memory());
    let session = durable.session();
    assert_eq!((session.reloaded, session.saved), (0, 0), "{session:?}");
    assert_eq!(std::fs::read(&kept[0]).unwrap(), bytes, "le fichier d'une fermeture trop grosse a été touché");

    durable.restart_with(options());
    assert_eq!(count(durable.store(), Entailment::RhoDf, members), 2000);
    assert_eq!(durable.session(), Cost { reloaded: 1, ..Cost::default() });
    assert_eq!(durable.store().entailment_memory().0, used);
}

/// Un graphe incohérent le reste après un redémarrage : la requête est refusée avec le
/// même message, sans recalcul ; une fois le graphe réparé, la fermeture est recalculée.
#[test]
fn inconsistent_graphs_stay_refused_after_a_restart() {
    let mut durable = Durable::new("incoherent", Profile::Standard);
    load(durable.store(), "ex:C rdfs:subClassOf ex:D . ex:a rdf:type ex:C . ex:r rdfs:range rdf:langString . ex:d ex:r \"texte\" .", None);
    let members = format!("{PREFIXES}SELECT ?x WHERE {{ ?x rdf:type ex:D }}");
    let refusal = |store: &Store| match store.query_with(&members, &under(Entailment::Rdfs)) {
        Err(Error::Evaluation(EvalError::Inconsistent(message))) => message,
        other => panic!("refus attendu, obtenu {other:?}"),
    };
    let message = refusal(durable.store());
    durable.restart();
    assert_eq!(refusal(durable.store()), message);
    let session = durable.session();
    if saving() {
        assert_eq!(session, Cost { reloaded: 1, ..Cost::default() });
    }
    // À qui le demande, les réponses sont rendues quand même — celles de la fermeture relue.
    let anyway = QueryOptions { entailment_inconsistent: Some(OnInconsistent::Ignore), ..under(Entailment::Rdfs) };
    assert_eq!(rows_with(durable.store(), &anyway, "SELECT ?x WHERE { ?x rdf:type ex:D }"), ["ex:a"]);
    // Le graphe est réparé, puis le magasin s'arrête : la fermeture relue, celle d'un
    // graphe incohérent, ne se met pas à jour ; elle est recalculée.
    durable.store().update(&format!("{PREFIXES}DELETE DATA {{ ex:r rdfs:range rdf:langString }}")).unwrap();
    durable.restart();
    assert_eq!(rows(durable.store(), Entailment::Rdfs, "SELECT ?x WHERE { ?x rdf:type ex:D }"), ["ex:a"]);
    let session = durable.session();
    assert_eq!((session.computed, session.reloaded), (1, 0), "{session:?}");
    durable.restart();
    assert_eq!(rows(durable.store(), Entailment::Rdfs, "SELECT ?x WHERE { ?x rdf:type ex:D }"), ["ex:a"]);
    if saving() {
        assert_eq!(durable.session(), Cost { reloaded: 1, ..Cost::default() });
    }
}

/// Les fichiers désignent les termes par leurs identifiants : ils doivent valoir d'une
/// ouverture à l'autre, même quand une transaction abandonnée en a créé entre-temps que
/// le magasin n'a jamais publiés.
#[test]
fn identifiers_in_files_survive_abandoned_transactions() {
    for profile in [Profile::Standard, Profile::Tight] {
        let mut durable = Durable::new("identifiants", profile);
        let reference = reference();
        library(&durable, &reference);
        assert_answers_alike(&durable, &reference, "avant");
        for round in 0..3 {
            // Une mise à jour refusée à sa dernière opération : ses termes sont nouveaux.
            for store in [durable.store(), &*reference] {
                let refused = store.update(&format!(
                    "{PREFIXES}INSERT DATA {{ ex:fantome{round} ex:hante{round} ex:manoir{round} , \"spectre {round}\" }} ; LOAD <file:///absent.ttl>"
                ));
                assert!(refused.is_err());
            }
            // Puis des termes nouveaux, publiés ceux-là, que les triplets déduits citent.
            for store in [durable.store(), &*reference] {
                store
                    .update(&format!(
                        "{PREFIXES}INSERT DATA {{ ex:Essai{round} rdfs:subClassOf ex:Article . ex:livre{round} rdf:type ex:Essai{round} ; ex:title \"Essai {round}\" }}"
                    ))
                    .unwrap();
            }
            assert_answers_alike(&durable, &reference, &format!("tour {round}"));
            assert_eq!(count(durable.store(), Entailment::Rdfs, &format!("ex:livre{round} rdf:type ex:Document")), 1);
            if round % 2 == 0 { durable.restart() } else { durable.crash() }
            assert_answers_alike(&durable, &reference, &format!("tour {round}, après l'arrêt"));
            assert_eq!(count(durable.store(), Entailment::Rdfs, &format!("ex:livre{round} rdf:type ex:Document")), 1);
            assert_eq!(count(durable.store(), Entailment::Rdfs, &format!("ex:fantome{round} ex:hante{round} ?o")), 0);
            let session = durable.session();
            if saving() {
                assert_eq!((session.computed, session.reloaded), (0, 9), "tour {round}, {profile:?} : {session:?}");
            }
        }
    }
}

/// Rien n'est écrit pour qui ne demande rien : sans inférence, sous le régime D — dont
/// les fermetures sont propres à chaque requête —, ou quand la sauvegarde est désactivée.
#[test]
fn nothing_is_written_unless_closures_are_kept() {
    let mut durable = Durable::new("rien", Profile::Standard);
    load(durable.store(), LIBRARY, None);
    let listing = |durable: &Durable| {
        let mut names: Vec<String> =
            std::fs::read_dir(durable.path()).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    };
    let before = listing(&durable);
    let publications = "SELECT ?x WHERE { ?x rdf:type ex:Publication }";
    assert_eq!(rows(durable.store(), Entailment::Simple, publications), ["ex:book1"]);
    assert_eq!(rows(durable.store(), Entailment::D, publications).len(), 3);
    durable.store().update(&format!("{PREFIXES}INSERT DATA {{ ex:book7 rdf:type ex:Article }}")).unwrap();
    assert!(durable.store().checkpoint().unwrap());
    durable.store().optimize().unwrap();
    assert_eq!(rows(durable.store(), Entailment::D, publications).len(), 4);
    assert!(closure_files(durable.path()).is_empty(), "{:?}", listing(&durable));
    assert_eq!(durable.session().saved, 0);
    assert_eq!(durable.store().reload_entailments(), 0);
    // (Les fichiers du magasin, eux, ont pu changer : seuls ceux des fermetures comptent.)
    assert!(before.iter().all(|name| !name.starts_with("closure-")));
    // Un graphe que la requête est seule à nommer : le magasin ne le connaît pas, et ce
    // qui s'en déduit — les triplets du régime — ne vaut que pour elle.
    let elsewhere = "SELECT ?x FROM ex:ailleurs WHERE { ?x rdf:type rdf:Property }";
    let computed = durable.session().computed;
    assert!(rows(durable.store(), Entailment::Rdfs, elsewhere).contains(&"rdf:type".to_owned()));
    assert_eq!(durable.session().computed, computed + 1, "{:?}", durable.session());
    assert!(closure_files(durable.path()).is_empty(), "{:?}", listing(&durable));
    assert_eq!(durable.session().saved, 0);

    // Sauvegarde désactivée : ni écrit, ni lu.
    durable.restart_with(StoreOptions { entailment_save: false, ..options() });
    assert_eq!(rows(durable.store(), Entailment::Rdfs, publications).len(), 4);
    assert!(closure_files(durable.path()).is_empty());
    durable.restart_with(options());
    assert_eq!(rows(durable.store(), Entailment::Rdfs, publications).len(), 4);
    assert_eq!(closure_files(durable.path()).len(), usize::from(saving()));
    durable.restart_with(StoreOptions { entailment_save: false, ..options() });
    assert_eq!(rows(durable.store(), Entailment::Rdfs, publications).len(), 4);
    assert_eq!(durable.session(), Cost { computed: 1, ..Cost::default() });
    assert_eq!(durable.store().reload_entailments(), 0);
}

/// EF-INF-ARR-04 : sous le moteur arrière, il n'y a rien à sauvegarder ni à relire. Un
/// magasin durable n'écrit aucun fichier de triplets déduits, ne lit pas ceux qu'un autre
/// moteur y a laissés, et répond après chaque redémarrage — arrêt brutal compris — sans
/// rien recalculer : ce que rend la référence.
#[test]
fn the_backward_engine_writes_and_reads_no_file() {
    let backward = StoreOptions { entailment_engine: EntailmentEngine::Backward, ..StoreOptions::default() };
    let incremental = StoreOptions { entailment_engine: EntailmentEngine::Incremental, ..StoreOptions::default() };
    for profile in [Profile::Standard, Profile::Tight] {
        let mut durable = Durable::with_options("moteur-arriere", profile, backward.clone());
        let reference = reference();
        library(&durable, &reference);
        let publications = "SELECT ?x WHERE { ?x rdf:type ex:Publication }";
        let check = |durable: &Durable, context: &str| {
            for regime in [Entailment::Rdfs, Entailment::RhoDf, Entailment::Rdf] {
                for query in [publications, "SELECT ?x ?c WHERE { ?x rdf:type ?c }", "SELECT ?p ?o WHERE { ex:book2 ?p ?o }"] {
                    assert_eq!(rows(durable.store(), regime, query), rows(&reference, regime, query), "{profile:?}, {context}, {regime:?} : {query}");
                }
            }
            assert!(closure_files(durable.path()).is_empty(), "{profile:?}, {context} : {:?}", closure_files(durable.path()));
            assert_eq!(durable.store().entailment_activity(), EntailmentActivity::default(), "{profile:?}, {context}");
        };
        check(&durable, "première ouverture");
        // Écritures, point de contrôle, compactage, arrêts : toujours aucun fichier.
        for (rank, change) in ["INSERT DATA { ex:book8 a ex:Article }", "DELETE DATA { ex:Article rdfs:subClassOf ex:Publication }"].iter().enumerate() {
            for store in [durable.store(), &*reference] {
                store.update(&format!("{PREFIXES}{change}")).unwrap();
            }
            check(&durable, change);
            durable.store().checkpoint().unwrap();
            durable.store().optimize().unwrap();
            if rank == 0 { durable.restart() } else { durable.crash() }
            assert_eq!(durable.store().reload_entailments(), 0);
            check(&durable, "après redémarrage");
        }
        // Un autre moteur a servi ce magasin, et y a laissé ses fichiers : le moteur
        // arrière ne les lit pas, et n'y touche pas.
        durable.restart_with(incremental.clone());
        assert_eq!(rows(durable.store(), Entailment::Rdfs, publications), rows(&reference, Entailment::Rdfs, publications));
        let left = closure_files(durable.path());
        assert_eq!(left.len(), 1, "{:?}", closure_files(durable.path()));
        let content = std::fs::read(&left[0]).unwrap();
        durable.restart_with(backward.clone());
        assert_eq!(durable.store().reload_entailments(), 0);
        for store in [durable.store(), &*reference] {
            store.update(&format!("{PREFIXES}INSERT DATA {{ ex:book9 a ex:Publication }}")).unwrap();
        }
        assert_eq!(rows(durable.store(), Entailment::Rdfs, publications), rows(&reference, Entailment::Rdfs, publications));
        assert_eq!(durable.store().entailment_activity(), EntailmentActivity::default());
        assert_eq!(closure_files(durable.path()), left);
        assert_eq!(std::fs::read(&left[0]).unwrap(), content);
    }
}

/// CI-C3 : l'inférence n'écrit rien dans les données — ni triplet déduit, ni terme dans
/// le dictionnaire. Deux copies d'un même magasin durable sont rouvertes ; l'une n'est
/// interrogée que sans inférence, l'autre l'est sous tous les régimes, par les mêmes
/// requêtes. Les fichiers du magasin restent les mêmes dans les deux, octet pour octet :
/// pendant qu'ils servent, après un point de contrôle — qui écrit ce que la mémoire
/// tient, dictionnaire compris —, et une fois fermés. Seuls les fichiers de fermetures,
/// rangés à côté, les distinguent.
#[test]
fn entailment_writes_nothing_into_the_store() {
    // Fichiers du magasin — tous, sauf ceux des fermetures — et leur contenu.
    fn store_files(directory: &Path) -> Vec<(String, Vec<u8>)> {
        let mut found: Vec<(String, Vec<u8>)> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().unwrap().is_file())
            .map(|entry| (entry.file_name().to_string_lossy().into_owned(), std::fs::read(entry.path()).unwrap()))
            .filter(|(name, _)| !name.starts_with("closure-"))
            .collect();
        found.sort();
        found
    }
    fn assert_same_files(plain: &Path, entailed: &Path, context: &str) {
        let (plain, entailed) = (store_files(plain), store_files(entailed));
        let names = |files: &[(String, Vec<u8>)]| files.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&entailed), names(&plain), "{context} : fichiers du magasin");
        for ((name, entailed), (_, plain)) in entailed.iter().zip(&plain) {
            assert!(entailed == plain, "{context} : {name} diffère ({} octets contre {})", entailed.len(), plain.len());
        }
        assert!(!plain.is_empty(), "{context} : aucun fichier comparé");
    }
    // Des requêtes qui nomment du vocabulaire et des termes que le magasin ne connaît pas.
    const QUERIES: [&str; 6] = [
        "SELECT ?x WHERE { ?x rdf:type ex:Publication }",
        "SELECT ?p WHERE { ?p rdf:type rdf:Property }",
        "SELECT ?t WHERE { ex:inconnu rdf:type ?t }",
        "SELECT ?c WHERE { rdfs:Datatype rdfs:subClassOf ?c }",
        "SELECT ?x WHERE { GRAPH ex:rayon { ?x rdf:type ?c . ?c rdfs:subClassOf rdfs:Container } }",
        "SELECT ?p WHERE { ?p rdf:type rdfs:ContainerMembershipProperty }",
    ];
    for profile in [Profile::Standard, Profile::Tight] {
        let source = TempDir::new("donnees-source");
        {
            let store = open_under(profile, &source.0, options());
            load(&store, LIBRARY, None);
            load(&store, SHELF, Some("http://example.org/rayon"));
            store.optimize().unwrap();
            load(&store, "ex:Thesis rdfs:subClassOf ex:Article . ex:book7 rdf:type ex:Thesis . ex:shelf rdf:_3 ex:book7 .", None);
        }
        let (plain, entailed_copy) = (copy_of(&source.0, "donnees-simples"), copy_of(&source.0, "donnees-inference"));
        let without = open_under(profile, &plain.0, options());
        let with = open_under(profile, &entailed_copy.0, options());
        for regime in [Entailment::Rdfs, Entailment::RhoDf, Entailment::Rdf, Entailment::D] {
            let mut inferred = 0;
            for query in QUERIES {
                let explicit = rows(&without, Entailment::Simple, query);
                inferred += usize::from(rows(&with, regime, query) != explicit);
            }
            assert!(inferred >= 1, "{regime:?} : aucune réponse ne doit rien à l'inférence");
            let explicit = entailed(&without, Entailment::Simple).unwrap();
            if regime != Entailment::D {
                assert!(entailed(&with, regime).unwrap().len() > explicit.len(), "{regime:?} : rien de déduit");
            }
            assert_eq!(entailed(&with, Entailment::Simple).unwrap(), explicit);
        }
        with.reload_entailments();
        without.reload_entailments();
        // L'inférence a bien travaillé, et écrit à côté des données quand elle garde.
        assert!(Cost::of(&with).computed + Cost::of(&with).reloaded >= 6, "{:?}", Cost::of(&with));
        assert_eq!(Cost::of(&without), Cost::default());
        assert_eq!(closure_files(&entailed_copy.0).len(), if saving() { 6 } else { 0 }, "{profile:?}");
        assert!(closure_files(&plain.0).is_empty());
        assert_same_files(&plain.0, &entailed_copy.0, &format!("{profile:?}, magasins ouverts"));
        assert_eq!((with.len(), with.stats().strings), (without.len(), without.stats().strings), "{profile:?}");
        // Un point de contrôle écrit ce que la mémoire tient : le dictionnaire n'a rien reçu.
        without.checkpoint().unwrap();
        with.checkpoint().unwrap();
        assert_same_files(&plain.0, &entailed_copy.0, &format!("{profile:?}, après un point de contrôle"));
        without.health().unwrap();
        with.health().unwrap();
        drop((without, with));
        assert_same_files(&plain.0, &entailed_copy.0, &format!("{profile:?}, magasins fermés"));
    }
}

/// Des lecteurs interrogent pendant qu'un écrivain modifie le graphe et demande des
/// points de contrôle : chaque réponse est celle d'un état que le magasin a eu, et ce
/// qui reste sur disque à la fin vaut pour le dernier.
#[test]
fn closures_are_saved_while_readers_and_a_writer_work() {
    for profile in [Profile::Standard, Profile::Tight] {
        let mut durable = Durable::new("concurrence", profile);
        load(durable.store(), "ex:C rdfs:subClassOf ex:D . ex:p rdfs:domain ex:C . ex:a0 rdf:type ex:C ; ex:n 0 .", None);
        let query = "SELECT ?x ?n WHERE { ?x rdf:type ex:D ; ex:n ?n }";
        assert_eq!(rows(durable.store(), Entailment::Rdfs, query), ["ex:a0 \"0\"^^xsd:integer"]);
        let done = AtomicBool::new(false);
        let rounds = 80;
        std::thread::scope(|scope| {
            for _ in 0..3 {
                let (store, done) = (durable.store(), &done);
                scope.spawn(move || {
                    let mut last = 0;
                    let mut finished = false;
                    while !finished {
                        finished = done.load(Ordering::Acquire);
                        for regime in [Entailment::Rdfs, Entailment::RhoDf] {
                            let answers = rows(store, regime, query);
                            assert_eq!(answers.len(), 1, "{regime:?} : {answers:?}");
                            let (member, number) = answers[0].split_once(' ').unwrap();
                            let number: usize = number.trim_start_matches('"').split('"').next().unwrap().parse().unwrap();
                            assert_eq!(member, format!("ex:a{number}"));
                            assert!(number >= last, "{number} après {last}");
                            last = number;
                        }
                    }
                    assert_eq!(last, rounds);
                });
            }
            let (store, done) = (durable.store(), &done);
            scope.spawn(move || {
                struct Done<'a>(&'a AtomicBool);
                impl Drop for Done<'_> {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::Release);
                    }
                }
                let _done = Done(done);
                for round in 1..=rounds {
                    let previous = round - 1;
                    let membership = if round % 2 == 0 { format!("ex:a{round} rdf:type ex:C") } else { format!("ex:a{round} ex:p ex:o") };
                    store
                        .update(&format!(
                            "{PREFIXES}DELETE {{ ex:a{previous} ?p ?o }} WHERE {{ ex:a{previous} ?p ?o }} ;
                             INSERT DATA {{ {membership} . ex:a{round} ex:n {round} }}"
                        ))
                        .unwrap();
                    match round % 10 {
                        3 => assert!(store.checkpoint().unwrap()),
                        7 => store.optimize().unwrap(),
                        _ => {}
                    }
                }
            });
        });
        let expected = format!("ex:a{rounds} \"{rounds}\"^^xsd:integer");
        let at_the_end = REGIMES.map(|regime| entailed(durable.store(), regime));
        durable.restart();
        for regime in [Entailment::Rdfs, Entailment::RhoDf] {
            assert_eq!(rows(durable.store(), regime, query), [expected.clone()], "{regime:?}, {profile:?}");
        }
        for (regime, expected) in REGIMES.into_iter().zip(&at_the_end) {
            assert_same(&entailed(durable.store(), regime), expected, &format!("après l'arrêt, {regime:?}, {profile:?}"));
        }
        let session = durable.session();
        if saving() {
            assert_eq!((session.computed, session.reloaded), (0, 3), "{profile:?} : {session:?}");
        }
    }
}
