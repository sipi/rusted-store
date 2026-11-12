//! Exécutable du harnais : `rusted-testsuite [options] <rdf|sparql|all>`.

#![forbid(unsafe_code)]

use rusted_testsuite::manifest::TestFiles;
use rusted_testsuite::report::{Outcome, Report};
use rusted_testsuite::{default_test_root, rdf_tests, sparql_tests};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
Usage : rusted-testsuite [options] <rdf|sparql|all>

Options :
  --root <dir>       clone local de w3c/rdf-tests (défaut : testsuite-data/rdf-tests)
  --storage <mode>   mode de stockage des magasins des tests : memory (défaut) ou disk.
                     En mode disk, chaque magasin est créé dans un répertoire
                     temporaire, réglé pour que ses données passent par les fichiers,
                     puis fermé et rouvert avant d'être interrogé ou comparé.
  --filter <texte>   n'exécute que les tests dont l'identifiant contient <texte>
  --report <fichier> écrit la synthèse au format Markdown
  --verbose          affiche le détail de chaque échec
  --list-skipped     affiche les tests ignorés
  --by-approval      affiche le décompte par statut d'approbation des tests
";

fn main() -> ExitCode {
    let mut root: Option<PathBuf> = None;
    let mut filter: Option<String> = None;
    let mut report_path: Option<PathBuf> = None;
    let mut verbose = false;
    let mut list_skipped = false;
    let mut by_approval = false;
    let mut command: Option<String> = None;
    let mut disk = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => root = args.next().map(PathBuf::from),
            "--storage" => match args.next().as_deref() {
                Some("memory") => disk = false,
                Some("disk") => disk = true,
                other => {
                    eprintln!("valeur invalide pour --storage : {} (memory ou disk)\n{USAGE}", other.unwrap_or(""));
                    return ExitCode::from(2);
                }
            },
            "--filter" => filter = args.next(),
            "--report" => report_path = args.next().map(PathBuf::from),
            "--verbose" | "-v" => verbose = true,
            "--list-skipped" => list_skipped = true,
            "--by-approval" => by_approval = true,
            "--help" | "-h" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other if command.is_none() && !other.starts_with('-') => command = Some(arg),
            other => {
                eprintln!("argument inconnu : {other}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(command) = command else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let root = root.unwrap_or_else(default_test_root);
    if !root.is_dir() {
        eprintln!(
            "suites de tests introuvables dans {} ; exécuter scripts/fetch-w3c-tests.sh",
            root.display()
        );
        return ExitCode::from(2);
    }
    let files = if disk {
        match TestFiles::on_disk(root) {
            Ok(files) => files,
            Err(e) => {
                eprintln!("erreur : {e}");
                return ExitCode::from(2);
            }
        }
    } else {
        TestFiles::new(root)
    };
    let mut report = Report::default();
    let result = match command.as_str() {
        "rdf" => rdf_tests::run_all(&files, filter.as_deref()).map(|r| report.extend(r)),
        "sparql" => sparql_tests::run_all(&files, filter.as_deref()).map(|r| report.extend(r)),
        "all" => rdf_tests::run_all(&files, filter.as_deref()).and_then(|rdf| {
            report.extend(rdf);
            sparql_tests::run_all(&files, filter.as_deref()).map(|r| report.extend(r))
        }),
        other => Err(format!("commande inconnue : {other}")),
    };
    if let Err(e) = result {
        eprintln!("erreur : {e}");
        return ExitCode::from(2);
    }
    for r in report.failures() {
        let Outcome::Fail(reason) = &r.outcome else { continue };
        if verbose {
            println!("ÉCHEC {} [{}]\n      {}", r.id, r.kind, reason);
        } else {
            let short: String = reason.lines().next().unwrap_or("").chars().take(150).collect();
            println!("ÉCHEC {} [{}] {}", r.id, r.kind, short);
        }
    }
    if list_skipped {
        for r in report.skipped() {
            if let Outcome::Skip(reason) = &r.outcome {
                println!("IGNORÉ {} [{}] {}", r.id, r.kind, reason);
            }
        }
    }
    print!("{}", report.summary());
    if files.stores().is_on_disk() {
        println!(
            "\nmode de stockage : disk — {} magasins créés dans des fichiers, fermés et rouverts avant lecture",
            files.stores().created_on_disk()
        );
    }
    if by_approval {
        println!("\nstatut d'approbation      réussis  échecs ignorés");
        for (status, counts) in report.by_approval() {
            println!("{status:<24} {:>8} {:>7} {:>7}", counts.passed, counts.failed, counts.skipped);
        }
    }
    if let Some(path) = report_path {
        if let Err(e) = std::fs::write(&path, report.to_markdown()) {
            eprintln!("écriture de {} impossible : {e}", path.display());
            return ExitCode::from(2);
        }
    }
    if report.totals().failed == 0 { ExitCode::SUCCESS } else { ExitCode::from(1) }
}
