//! Empreinte des sources : ce qui distingue une construction du logiciel d'une autre,
//! pour ce qui est des triplets déduits.
//!
//! Un fichier de fermeture ([`crate::saved`]) n'est qu'une copie de ce que le code
//! calcule. Il ne vaut donc que pour le code qui l'a écrit : une règle corrigée, un
//! calcul corrigé, une lecture du magasin corrigée, et le fichier porte des triplets
//! que le code d'aujourd'hui ne déduirait plus — sans qu'aucune somme de contrôle le
//! voie. Le numéro de version du paquet ne suffit pas : il ne change pas d'un commit à
//! l'autre. Chaque fichier porte donc l'empreinte des **sources** dont il dépend, et
//! n'est relu que par une construction qui a la même.
//!
//! Les sources retenues sont celles de `rusted-store` et de toutes les *crates* du dépôt
//! dont elle dépend ([`CRATES`]) : le moteur de règles, la jonction avec SPARQL, le
//! stockage que les fermetures lisent, le modèle et les analyseurs dont viennent les
//! termes, et le dépôt lui-même, qui décide pour quel état un fichier vaut. Choisir
//! parmi elles demanderait de savoir, à chaque modification, si elle peut changer ce
//! qu'une fermeture contient : c'est la discipline que cette empreinte remplace. Le prix
//! est qu'un changement sans rapport — un commentaire, un analyseur — écarte aussi les
//! fichiers : les triplets déduits sont alors recalculés une fois.
//!
//! Ce fichier est compilé deux fois : par le script de construction (`build.rs`), qui
//! calcule l'empreinte et la remet au compilateur (`RUSTED_STORE_SOURCES`) ; et par les
//! essais de la *crate*, qui vérifient le calcul et que l'empreinte compilée est bien
//! celle des sources présentes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Les *crates* dont les sources entrent dans l'empreinte, par le nom de leur
/// répertoire : `rusted-store` et tout ce dont elle dépend dans le dépôt. L'essai
/// `every_dependency_is_fingerprinted` compare cette liste au manifeste de la *crate*
/// et à ceux de ses dépendances.
pub const CRATES: [&str; 6] =
    ["rusted-model", "rusted-io", "rusted-storage", "rusted-inference", "rusted-sparql", "rusted-store"];

/// Répertoires des sources des *crates* de [`CRATES`], d'après le répertoire du
/// manifeste de `rusted-store` : elles sont rangées côte à côte.
pub fn roots(manifest_directory: &Path) -> Vec<(&'static str, PathBuf)> {
    let side_by_side = manifest_directory.parent().unwrap_or(manifest_directory);
    CRATES.iter().map(|&name| (name, side_by_side.join(name).join("src"))).collect()
}

/// Empreinte (FNV-1a, 64 bits) de tous les fichiers des répertoires `roots`, chacun
/// sous le nom qui lui est donné.
///
/// Entrent dans l'empreinte, pour chaque répertoire : son nom ; puis, pour chacun de
/// ses fichiers, sous-répertoires compris, dans l'ordre de leurs chemins : le chemin
/// relatif, la longueur, le contenu. L'ordre dans lequel le système énumère les
/// fichiers n'y change rien ; un fichier ajouté, retiré, renommé, déplacé ou modifié,
/// si.
///
/// Une erreur si un répertoire manque ou ne peut pas être lu : une empreinte partielle
/// laisserait relire des fichiers écrits par un autre code.
pub fn fingerprint(roots: &[(&str, PathBuf)]) -> io::Result<u64> {
    let mut hash = Fnv::new();
    for (name, root) in roots {
        let mut files = Vec::new();
        collect(root, "", &mut files).map_err(|error| io::Error::new(error.kind(), format!("{} : {error}", root.display())))?;
        files.sort();
        hash.text(name);
        hash.number(files.len() as u64);
        for (relative, path) in files {
            let content = fs::read(&path).map_err(|error| io::Error::new(error.kind(), format!("{} : {error}", path.display())))?;
            hash.text(&relative);
            hash.number(content.len() as u64);
            hash.bytes(&content);
        }
    }
    Ok(hash.0)
}

/// Fichiers de `directory` et de ses sous-répertoires : chemin relatif, où `/` sépare
/// les noms, et chemin d'accès.
fn collect(directory: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let relative = format!("{prefix}{}", entry.file_name().to_string_lossy());
        let path = entry.path();
        // Un lien est suivi : c'est ce que le compilateur lirait.
        if fs::metadata(&path)?.is_dir() {
            collect(&path, &format!("{relative}/"), files)?;
        } else {
            files.push((relative, path));
        }
    }
    Ok(())
}

struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Fnv(0xCBF2_9CE4_8422_2325)
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
        }
    }

    fn number(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    /// Un texte, précédé de sa longueur : deux textes qui se suivent ne se confondent
    /// pas avec deux autres de même concaténation.
    fn text(&mut self, text: &str) {
        self.number(text.len() as u64);
        self.bytes(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Répertoire temporaire supprimé en fin de test.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("rusted-store-sources-{}-{unique}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }

        /// Écrit le fichier `relative`, sous-répertoires compris.
        fn write(&self, relative: &str, content: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn fingerprint(&self) -> u64 {
            fingerprint(&[("a", self.0.join("a")), ("b", self.0.join("b"))]).unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Deux *crates* d'essai, trois fichiers, dont un dans un sous-répertoire.
    fn sample() -> TempDir {
        let tree = TempDir::new();
        tree.write("a/lib.rs", "mod inner;\n");
        tree.write("a/inner/mod.rs", "pub fn f() {}\n");
        tree.write("b/lib.rs", "pub fn g() {}\n");
        tree
    }

    /// La même arborescence donne la même empreinte, quel que soit l'ordre dans lequel
    /// ses fichiers ont été créés ; elle est épinglée, pour que le calcul ne change pas
    /// sans qu'on le sache — toutes les empreintes changeraient avec lui.
    #[test]
    fn the_same_sources_give_the_same_fingerprint() {
        let first = sample();
        let second = TempDir::new();
        second.write("b/lib.rs", "pub fn g() {}\n");
        second.write("a/inner/mod.rs", "pub fn f() {}\n");
        second.write("a/lib.rs", "mod inner;\n");
        assert_eq!(first.fingerprint(), second.fingerprint());
        assert_eq!(first.fingerprint(), 0x3A76_AB3B_4753_8B32);
    }

    /// Tout ce qui change les sources change l'empreinte : un octet, un fichier ajouté
    /// — même vide —, retiré, renommé, déplacé d'une *crate* à l'autre, et le même texte
    /// réparti autrement entre deux fichiers.
    #[test]
    fn any_change_to_the_sources_changes_the_fingerprint() {
        let reference = sample().fingerprint();
        let mut seen = vec![reference];
        let mut changed = |label: &str, change: &dyn Fn(&TempDir)| {
            let tree = sample();
            change(&tree);
            let fingerprint = tree.fingerprint();
            assert!(!seen.contains(&fingerprint), "{label} : empreinte déjà vue");
            seen.push(fingerprint);
        };
        changed("un octet modifié", &|tree| tree.write("a/inner/mod.rs", "pub fn f() {} \n"));
        changed("un commentaire ajouté", &|tree| tree.write("b/lib.rs", "pub fn g() {}\n// rien\n"));
        changed("un fichier vide ajouté", &|tree| tree.write("a/empty.rs", ""));
        changed("un fichier ajouté dans un sous-répertoire", &|tree| tree.write("a/inner/more.rs", "pub fn h() {}\n"));
        changed("un fichier retiré", &|tree| fs::remove_file(tree.0.join("a/inner/mod.rs")).unwrap());
        changed("un fichier renommé", &|tree| fs::rename(tree.0.join("b/lib.rs"), tree.0.join("b/main.rs")).unwrap());
        changed("un fichier déplacé d'une crate à l'autre", &|tree| {
            fs::rename(tree.0.join("a/inner/mod.rs"), tree.0.join("b/mod.rs")).unwrap()
        });
        changed("un fichier sorti de son sous-répertoire", &|tree| {
            fs::rename(tree.0.join("a/inner/mod.rs"), tree.0.join("a/mod.rs")).unwrap()
        });
        changed("le même texte réparti autrement", &|tree| {
            tree.write("a/lib.rs", "mod inner;\npub fn");
            tree.write("a/inner/mod.rs", " f() {}\n");
        });
        changed("deux contenus échangés", &|tree| {
            tree.write("a/lib.rs", "pub fn g() {}\n");
            tree.write("b/lib.rs", "mod inner;\n");
        });
    }

    /// Un répertoire de sources absent est une erreur, qui le nomme : pas d'empreinte
    /// partielle.
    #[test]
    fn missing_sources_are_an_error() {
        let tree = sample();
        fs::remove_dir_all(tree.0.join("b")).unwrap();
        let error = fingerprint(&[("a", tree.0.join("a")), ("b", tree.0.join("b"))]).unwrap_err();
        assert!(error.to_string().contains(&tree.0.join("b").display().to_string()), "{error}");
    }

    /// L'empreinte compilée dans cet exécutable est celle des sources telles qu'elles
    /// sont : le script de construction a bien été rejoué depuis leur dernière
    /// modification, et il lit bien ces répertoires-là.
    #[test]
    fn the_compiled_fingerprint_is_that_of_the_sources() {
        let roots = roots(Path::new(env!("CARGO_MANIFEST_DIR")));
        assert_eq!(roots.len(), CRATES.len());
        let computed = fingerprint(&roots).expect("sources du dépôt");
        assert_eq!(
            format!("{computed:016x}"),
            env!("RUSTED_STORE_SOURCES"),
            "l'empreinte compilée n'est pas celle des sources présentes : le script de construction n'a pas été rejoué"
        );
        assert_eq!(crate::saved::SOURCES, computed);
    }

    /// Dépendances d'un manifeste de *crate* qui sont des *crates* du dépôt.
    fn workspace_dependencies(manifest: &Path) -> Vec<String> {
        let text = fs::read_to_string(manifest).unwrap_or_else(|error| panic!("{} : {error}", manifest.display()));
        let mut dependencies = Vec::new();
        let mut section = String::new();
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                section = line.to_owned();
            } else if section == "[dependencies]" || section == "[build-dependencies]" {
                if let Some((name, _)) = line.split_once('.').or_else(|| line.split_once('=')) {
                    let name = name.trim();
                    if name.starts_with("rusted-") {
                        dependencies.push(name.to_owned());
                    }
                }
            }
        }
        dependencies
    }

    /// La liste des *crates* de l'empreinte est exactement `rusted-store` et tout ce
    /// dont elle dépend dans le dépôt, de proche en proche : une dépendance ajoutée à
    /// l'une d'elles, et qui manquerait à la liste, fait échouer cet essai.
    #[test]
    fn every_dependency_is_fingerprinted() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_owned();
        let mut reached = vec!["rusted-store".to_owned()];
        let mut next = 0;
        while next < reached.len() {
            let manifest = crates.join(&reached[next]).join("Cargo.toml");
            for dependency in workspace_dependencies(&manifest) {
                if !reached.contains(&dependency) {
                    reached.push(dependency);
                }
            }
            next += 1;
        }
        reached.sort();
        let mut listed: Vec<String> = CRATES.iter().map(|&name| name.to_owned()).collect();
        listed.sort();
        assert_eq!(listed, reached);
    }

    /// CI-C4 : le moteur de règles ne connaît ni SPARQL ni le stockage, et le stockage
    /// ne connaît pas l'inférence — leurs manifestes ne nomment que ce qui est sous eux.
    #[test]
    fn the_rule_engine_and_the_storage_ignore_each_other() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_owned();
        assert_eq!(workspace_dependencies(&crates.join("rusted-inference/Cargo.toml")), ["rusted-model", "rusted-io"]);
        assert_eq!(workspace_dependencies(&crates.join("rusted-storage/Cargo.toml")), ["rusted-model"]);
    }
}
