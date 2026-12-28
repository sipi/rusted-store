//! Magasins abîmés : ce que l'inférence rend quand un fichier du magasin est altéré.
//!
//! Le stockage reconnaît un fichier altéré — à l'ouverture, ou à la lecture qui tombe
//! dessus — et refuse alors de répondre plutôt que de rendre un résultat incomplet ; la
//! fin d'un journal qu'il ne peut plus lire est abandonnée, comme après une panne. Les
//! triplets déduits ne doivent pas y ouvrir de brèche : calculés, mis à jour ou relus
//! pendant qu'une lecture échoue, ils sont incomplets, et gardés sur disque ils
//! survivraient à la réparation du magasin.
//!
//! Ces scénarios altèrent donc, un à un, les fichiers d'un magasin arrêté brutalement
//! — ses fichiers de fermetures exceptés, qui ont leurs scénarios (`saved.rs`) — et
//! vérifient deux choses :
//!
//! * le magasin abîmé rend, sous inférence, la fermeture de ce qu'il rend sans
//!   inférence, ou une erreur — jamais autre chose ;
//! * il ne laisse derrière lui aucun fichier de fermeture que le magasin réparé
//!   croirait à tort : ses fichiers remis en état, ceux des fermetures laissés tels
//!   que la session abîmée les a laissés, le magasin répond comme s'il n'avait jamais
//!   été abîmé.
//!
//! Le magasin est pris dans trois situations ([`Files`]) : ses fichiers de fermetures
//! en retard sur son journal, à jour, ou absents — la réouverture met alors les
//! fermetures à jour, les relit telles quelles, ou les calcule.

use super::saved::{LIBRARY, Profile, REGIMES, SHELF, copy_of, open_under, saving, try_open_under};
use super::*;
use crate::scenarios::TempDir;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Ce qu'un magasin rend sous chaque régime gardé : tous les graphes, triplet pour
/// triplet, ou le refus.
type Answers = Vec<Result<Vec<String>, String>>;

fn answers(store: &Store) -> Answers {
    REGIMES.iter().map(|&regime| entailed(store, regime)).collect()
}

/// Contenu explicite du magasin, en N-Quads.
fn explicit(store: &Store) -> Result<String, Error> {
    let mut out = Vec::new();
    store.dump(&mut out, RdfFormat::NQuads, None)?;
    Ok(String::from_utf8(out).unwrap())
}

/// Ce que rend, sous chaque régime gardé, un magasin neuf de ce contenu explicite,
/// sous le moteur de référence : il recalcule tout, et ne garde rien.
fn closure_of(content: &str) -> Answers {
    let reference = store_under(EntailmentEngine::Reference, "", StoreOptions::default());
    reference.load_str(content, RdfFormat::NQuads, &LoadOptions::default()).unwrap();
    answers(&reference)
}

fn is_closure_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("closure-"))
}

/// Fichiers du répertoire, triés.
fn files_of(directory: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> =
        std::fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.is_file()).collect();
    found.sort();
    found
}

/// Où en sont les fichiers de fermetures du magasin arrêté.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Files {
    /// Écrits avant les dernières écritures du magasin : la réouverture les relit, puis
    /// met les fermetures à jour de ce que rapporte le journal.
    Behind,
    /// Écrits après elles : la réouverture les relit tels quels — tant que le journal
    /// mène encore jusqu'à eux.
    Current,
    /// Absents : la réouverture calcule les fermetures, et les sauvegarde.
    Absent,
}

fn settings() -> StoreOptions {
    StoreOptions { entailment_engine: engine(), ..StoreOptions::default() }
}

fn closure_files(directory: &Path) -> Vec<PathBuf> {
    files_of(directory).into_iter().filter(|path| is_closure_file(path)).collect()
}

/// Le répertoire d'un magasin arrêté brutalement : des données versées dans ses
/// fichiers, les fermetures de trois régimes sauvegardées, puis des écritures — ajouts
/// et retraits, schéma compris — que le journal est seul à porter. Rend aussi son
/// contenu explicite.
fn stopped(profile: Profile, files: Files) -> (TempDir, String) {
    let directory = TempDir::new("abime-source");
    let store = open_under(profile, &directory.0, settings());
    load(&store, LIBRARY, None);
    load(&store, SHELF, Some("http://example.org/rayon"));
    store.optimize().unwrap();
    store.checkpoint().unwrap();
    for regime in REGIMES {
        assert!(entailed(&store, regime).is_ok());
    }
    let expected = if saving() { 6 } else { 0 };
    assert_eq!(closure_files(&directory.0).len(), expected, "fichiers de fermetures avant les dernières écritures");
    load(&store, "ex:Thesis rdfs:subClassOf ex:Article . ex:book7 rdf:type ex:Thesis . ex:Springer ex:publishes ex:book8 .", None);
    load(&store, "ex:Novel rdfs:subClassOf ex:Fiction . ex:book9 rdf:type ex:Novel .", Some("http://example.org/rayon"));
    store.update(&format!("{PREFIXES}DELETE DATA {{ ex:book2 rdf:type ex:Article . ex:publishes rdfs:domain ex:Publisher }}")).unwrap();
    let content = explicit(&store).unwrap();
    store.health().unwrap();
    let image = copy_of(&directory.0, "abime-image");
    drop(store);
    if files != Files::Behind {
        for path in closure_files(&image.0) {
            std::fs::remove_file(path).unwrap();
        }
    }
    if files == Files::Current {
        // Une ouverture qui les trouve absents les écrit pour l'état courant.
        let store = open_under(profile, &image.0, settings());
        for regime in REGIMES {
            assert!(entailed(&store, regime).is_ok());
        }
        store.health().unwrap();
        assert_eq!(closure_files(&image.0).len(), expected, "fichiers de fermetures de l'état courant");
        let current = copy_of(&image.0, "abime-image");
        drop(store);
        return (current, content);
    }
    (image, content)
}

/// Une altération d'un fichier.
#[derive(Clone, Copy, Debug)]
enum Damage {
    /// Un bit inversé dans l'octet de ce rang.
    Flip(usize),
    /// Le fichier coupé à cette longueur.
    Cut(usize),
}

/// Altérations essayées sur un fichier de `length` octets : un bit inversé à des rangs
/// répartis du premier au dernier octet, et deux coupes.
fn damages(length: usize) -> Vec<Damage> {
    const SPOTS: usize = 9;
    if length == 0 {
        return Vec::new();
    }
    let mut spots: Vec<usize> = (0..SPOTS).map(|spot| (length - 1) * spot / (SPOTS - 1)).collect();
    spots.dedup();
    let mut damages: Vec<Damage> = spots.into_iter().map(Damage::Flip).collect();
    damages.push(Damage::Cut(length / 2));
    damages.push(Damage::Cut(length - 1));
    damages
}

fn apply(damage: Damage, path: &Path, intact: &[u8]) {
    let damaged = match damage {
        Damage::Flip(at) => {
            let mut copy = intact.to_vec();
            copy[at] ^= 0x04;
            copy
        }
        Damage::Cut(length) => intact[..length].to_vec(),
    };
    std::fs::write(path, damaged).unwrap();
}

/// Ce qu'il est advenu des magasins abîmés.
#[derive(Debug, Default, PartialEq)]
struct Outcomes {
    /// Ouvertures refusées.
    refused_at_opening: usize,
    /// Magasins ouverts dont au moins une réponse sous inférence a été une erreur.
    refused_an_answer: usize,
    /// Magasins ouverts qui ont répondu sous tous les régimes.
    answered: usize,
    /// Parmi les magasins ouverts, ceux dont le contenu explicite n'était plus celui du
    /// magasin intact : la fin de leur journal a été abandonnée.
    shortened: usize,
}

fn damaged_stores_answer_right_or_not_at_all(profile: Profile, files: Files) -> Outcomes {
    let options = settings;
    let (image, content) = stopped(profile, files);
    let intact: Vec<(PathBuf, Vec<u8>)> = files_of(&image.0)
        .into_iter()
        .filter(|path| !is_closure_file(path))
        .map(|path| {
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect();
    // Fermeture attendue d'un contenu explicite : la plupart des magasins abîmés ont
    // celui du magasin intact.
    let mut expected: HashMap<String, Answers> = HashMap::new();
    expected.insert(content.clone(), closure_of(&content));
    for answer in &expected[&content] {
        assert!(answer.is_ok(), "le graphe d'essai est cohérent : {answer:?}");
    }

    // Témoin : sans altération, le magasin rouvert répond juste — en relisant ses
    // fermetures quand elles sont gardées, en les mettant à jour si elles sont en
    // retard, en les calculant si leurs fichiers manquent.
    {
        let copy = copy_of(&image.0, "abime-temoin");
        let store = open_under(profile, &copy.0, options());
        assert_eq!(answers(&store), expected[&content], "magasin intact, {profile:?}, {files:?}");
        if saving() && profile == Profile::Standard {
            let activity = store.entailment_activity();
            let work = (activity.reloaded, activity.updated, activity.computed);
            let wanted = match files {
                Files::Behind => (6, 6, 0),
                Files::Current => (6, 0, 0),
                Files::Absent => (0, 0, 6),
            };
            assert_eq!(work, wanted, "magasin intact, {files:?} : fermetures relues, mises à jour, calculées");
        }
        store.health().unwrap();
    }

    let mut outcomes = Outcomes::default();
    for (path, bytes) in &intact {
        let name = path.file_name().unwrap().to_owned();
        for damage in damages(bytes.len()) {
            let context = format!("{} : {damage:?}, {profile:?}, {files:?}", name.to_string_lossy());
            let copy = copy_of(&image.0, "abime");
            apply(damage, &copy.0.join(&name), bytes);
            let store = match try_open_under(profile, &copy.0, options()) {
                Ok(store) => store,
                Err(_) => {
                    outcomes.refused_at_opening += 1;
                    continue;
                }
            };
            // Les réponses sous inférence d'abord : rien ne les a précédées.
            let given = answers(&store);
            // Ce qu'elles doivent être : la fermeture de ce que le magasin rend sans
            // inférence. S'il ne peut plus le rendre, c'est qu'un fichier d'index est
            // altéré : son contenu est celui du magasin intact.
            let held = explicit(&store).unwrap_or_else(|_| content.clone());
            if held != content {
                outcomes.shortened += 1;
            }
            let wanted = expected.entry(held.clone()).or_insert_with(|| closure_of(&held));
            for ((regime, given), wanted) in REGIMES.iter().zip(&given).zip(wanted.iter()) {
                if given.is_ok() {
                    assert_same(given, wanted, &format!("{context}, {regime:?} : réponse du magasin abîmé"));
                }
            }
            if given.iter().all(Result::is_ok) {
                outcomes.answered += 1;
            } else {
                outcomes.refused_an_answer += 1;
            }
            // Le magasin abîmé a pu écrire des fichiers de fermetures. Ses propres
            // fichiers remis en état — ceux qu'il a créés retirés —, le magasin réparé
            // ne doit en croire aucun à tort.
            drop(store);
            for path in files_of(&copy.0) {
                if !is_closure_file(&path) {
                    std::fs::remove_file(path).unwrap();
                }
            }
            for (path, bytes) in &intact {
                std::fs::write(copy.0.join(path.file_name().unwrap()), bytes).unwrap();
            }
            let repaired = open_under(profile, &copy.0, options());
            let given = answers(&repaired);
            for ((regime, given), wanted) in REGIMES.iter().zip(&given).zip(&expected[&content]) {
                assert_same(given, wanted, &format!("{context}, {regime:?} : réponse du magasin réparé"));
            }
            repaired.health().unwrap();
        }
    }
    outcomes
}

/// Les trois situations des fichiers de fermetures ; sous le moteur de référence, qui
/// n'en écrit pas, elles n'en font qu'une.
fn situations() -> &'static [Files] {
    if saving() { &[Files::Behind, Files::Current, Files::Absent] } else { &[Files::Behind] }
}

/// Sous les réglages de l'exécutable : les dernières écritures ne sont que dans le
/// journal.
#[test]
fn damaged_stores_answer_right_or_not_at_all_under_ordinary_settings() {
    for &files in situations() {
        let outcomes = damaged_stores_answer_right_or_not_at_all(Profile::Standard, files);
        // L'essai n'est pas vide : des magasins abîmés ont refusé, d'autres ont répondu,
        // d'autres encore ont perdu la fin de leur journal.
        assert!(outcomes.refused_at_opening + outcomes.refused_an_answer > 0, "{files:?} : {outcomes:?}");
        assert!(outcomes.answered > 0, "{files:?} : {outcomes:?}");
        assert!(outcomes.shortened > 0, "{files:?}, aucune fin de journal abandonnée : {outcomes:?}");
        if on_disk() {
            assert!(outcomes.refused_an_answer > 0, "{files:?}, aucune lecture en échec pendant une requête : {outcomes:?}");
        }
    }
}

/// Sous les réglages d'essai : le journal est tronqué à presque chaque écriture, et les
/// données sont dans les fichiers du magasin.
#[test]
fn damaged_stores_answer_right_or_not_at_all_under_tight_settings() {
    for &files in situations() {
        let outcomes = damaged_stores_answer_right_or_not_at_all(Profile::Tight, files);
        assert!(outcomes.refused_at_opening + outcomes.refused_an_answer > 0, "{files:?} : {outcomes:?}");
        assert!(outcomes.answered > 0, "{files:?} : {outcomes:?}");
    }
}

fn on_disk() -> bool {
    crate::MODE == rusted_store::StorageMode::Disk
}
