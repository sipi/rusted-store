//! Affiche le catalogue des mutations, une par ligne (voir `rusted_inference::mutation`).

fn main() {
    for name in rusted_inference::mutation::catalogue() {
        println!("{name}");
    }
}
