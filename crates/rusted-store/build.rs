//! Calcule l'empreinte des sources dont dépend ce qu'un fichier de fermeture contient,
//! et la remet au compilateur : `env!("RUSTED_STORE_SOURCES")`, seize chiffres
//! hexadécimaux. Le calcul et sa raison d'être sont dans `src/sources.rs`.
//!
//! Le script est rejoué dès qu'un fichier de l'un de ces répertoires change. Il lit les
//! sources des *crates* voisines là où le dépôt les range, à côté de celle-ci : si elles
//! n'y sont pas — la *crate* construite hors du dépôt —, la construction échoue plutôt
//! que de produire une empreinte qui ne les couvrirait pas.

#[path = "src/sources.rs"]
mod sources;

use std::path::PathBuf;

fn main() {
    let manifest_directory = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let roots = sources::roots(&manifest_directory);
    println!("cargo::rerun-if-changed=build.rs");
    for (_, root) in &roots {
        println!("cargo::rerun-if-changed={}", root.display());
    }
    match sources::fingerprint(&roots) {
        Ok(fingerprint) => println!("cargo::rustc-env=RUSTED_STORE_SOURCES={fingerprint:016x}"),
        Err(error) => {
            eprintln!("empreinte des sources de rusted-store : {error}");
            eprintln!("(les sources de {} sont attendues côte à côte, comme dans le dépôt)", sources::CRATES.join(", "));
            std::process::exit(1);
        }
    }
}
