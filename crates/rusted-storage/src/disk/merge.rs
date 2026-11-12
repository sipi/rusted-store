//! Fusion en flux de niveaux d'index.
//!
//! Les niveaux à fusionner sont lus en parallèle, chacun par ses deux flux triés
//! (ajouts et suppressions), et le résultat est écrit au fil de l'eau dans deux
//! tranches neuves : la mémoire employée ne dépend pas de la taille des niveaux.
//!
//! Pour une clé donnée, les opérations des niveaux alternent (invariant de
//! normalisation, voir [`crate::lsm`]). Le résultat ne dépend donc que de la plus
//! récente et de la plus ancienne : identiques, l'opération est conservée ;
//! différentes, elles s'annulent.

use super::context::DiskContext;
use super::run::{RunFile, RunReader, RunWriter};
use crate::lsm::Key;
use crate::storage::StorageError;
use std::sync::Arc;

/// Source triée de clés : tableau en mémoire ou tranche sur disque.
pub enum Source<'a, const N: usize> {
    Slice(&'a [Key<N>]),
    Run(&'a Arc<RunFile>),
}

/// Les deux flux d'un niveau.
pub struct LevelSource<'a, const N: usize> {
    pub adds: Option<Source<'a, N>>,
    pub dels: Option<Source<'a, N>>,
}

enum Reader<'a, const N: usize> {
    Slice(&'a [Key<N>]),
    Run(RunReader<N>),
}

struct Input<'a, const N: usize> {
    reader: Reader<'a, N>,
    head: Key<N>,
    is_add: bool,
}

impl<'a, const N: usize> Input<'a, N> {
    fn open(source: Source<'a, N>, is_add: bool) -> Result<Option<Self>, StorageError> {
        Ok(match source {
            Source::Slice(slice) => {
                slice.split_first().map(|(head, rest)| Self { reader: Reader::Slice(rest), head: *head, is_add })
            }
            Source::Run(run) => {
                let reader = RunReader::new(run)?;
                reader.peek().map(|head| Self { reader: Reader::Run(reader), head, is_add })
            }
        })
    }

    /// Passe à la clé suivante ; faux si le flux est épuisé.
    #[inline]
    fn advance(&mut self) -> Result<bool, StorageError> {
        match &mut self.reader {
            Reader::Slice(rest) => match rest.split_first() {
                Some((head, tail)) => {
                    self.head = *head;
                    *rest = tail;
                    Ok(true)
                }
                None => Ok(false),
            },
            Reader::Run(reader) => {
                reader.advance()?;
                match reader.peek() {
                    Some(head) => {
                        self.head = head;
                        Ok(true)
                    }
                    None => Ok(false),
                }
            }
        }
    }
}

/// Tranches produites par une fusion : ajouts, suppressions (absentes si vides).
pub type MergedRuns = (Option<Arc<RunFile>>, Option<Arc<RunFile>>);

/// Fusionne des niveaux, donnés **du plus récent au plus ancien**, en deux tranches.
///
/// `keep_dels` dit s'il existe un niveau plus ancien que ceux fusionnés : sinon, les
/// suppressions restantes n'ont plus rien à masquer et ne sont pas écrites.
pub fn merge_to_runs<const N: usize>(
    context: &Arc<DiskContext>,
    levels: Vec<LevelSource<'_, N>>,
    keep_dels: bool,
) -> Result<MergedRuns, StorageError> {
    // Flux non vides, du plus récent au plus ancien. Dans un niveau, ajouts et
    // suppressions sont disjoints : leur ordre relatif est indifférent.
    let mut inputs: Vec<Input<'_, N>> = Vec::with_capacity(levels.len() * 2);
    for level in levels {
        if let Some(source) = level.adds {
            inputs.extend(Input::open(source, true)?);
        }
        if let Some(source) = level.dels {
            inputs.extend(Input::open(source, false)?);
        }
    }
    let mut adds = RunWriter::<N>::new(context);
    let mut dels = RunWriter::<N>::new(context);
    while inputs.len() > 1 {
        // Plus petite clé en tête des flux.
        let mut key = inputs[0].head;
        for input in &inputs[1..] {
            if input.head < key {
                key = input.head;
            }
        }
        // Opérations la plus récente et la plus ancienne sur cette clé ; les flux qui
        // la portent avancent.
        let mut newest = None;
        let mut oldest = false;
        let mut count = 0;
        let mut i = 0;
        while i < inputs.len() {
            if inputs[i].head == key {
                let is_add = inputs[i].is_add;
                debug_assert!(count == 0 || oldest != is_add, "opérations non alternées sur une clé");
                newest.get_or_insert(is_add);
                oldest = is_add;
                count += 1;
                if !inputs[i].advance()? {
                    inputs.remove(i);
                    continue;
                }
            }
            i += 1;
        }
        if newest == Some(oldest) {
            if oldest {
                adds.push(key)?;
            } else if keep_dels {
                dels.push(key)?;
            } else {
                debug_assert!(false, "suppression orpheline au dernier niveau");
            }
        }
    }
    // Un seul flux restant : recopie.
    if let Some(mut input) = inputs.pop() {
        if input.is_add || keep_dels {
            let writer = if input.is_add { &mut adds } else { &mut dels };
            loop {
                writer.push(input.head)?;
                if !input.advance()? {
                    break;
                }
            }
        } else {
            debug_assert!(false, "suppressions orphelines au dernier niveau");
        }
    }
    let adds = adds.finish()?;
    let dels = dels.finish()?;
    Ok((adds, dels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::run::tests::{TempDir, test_context};

    fn write(context: &Arc<DiskContext>, keys: &[Key<2>]) -> Option<Arc<RunFile>> {
        let mut writer = RunWriter::new(context);
        for key in keys {
            writer.push(*key).unwrap();
        }
        writer.finish().unwrap()
    }

    fn read(run: &Option<Arc<RunFile>>) -> Vec<Key<2>> {
        run.as_ref().map(|run| run.read_all().unwrap()).unwrap_or_default()
    }

    fn k(values: &[u64]) -> Vec<Key<2>> {
        values.iter().map(|&v| [v, v * 10]).collect()
    }

    #[test]
    fn merges_memory_and_disk_levels() {
        let directory = TempDir::new("fusion");
        let context = test_context(&directory, 32, 1 << 16);
        // Du plus ancien au plus récent :
        //   niveau C (disque)  : ajoute 1 2 3 4 5 6 7 8
        //   niveau B (disque)  : supprime 2 4 6, ajoute 10 11
        //   niveau A (mémoire) : ajoute 4 12, supprime 1 10
        let c_adds = write(&context, &k(&[1, 2, 3, 4, 5, 6, 7, 8])).unwrap();
        let b_adds = write(&context, &k(&[10, 11])).unwrap();
        let b_dels = write(&context, &k(&[2, 4, 6])).unwrap();
        let (a_adds, a_dels) = (k(&[4, 12]), k(&[1, 10]));
        let levels = || {
            vec![
                LevelSource::<2> { adds: Some(Source::Slice(&a_adds)), dels: Some(Source::Slice(&a_dels)) },
                LevelSource { adds: Some(Source::Run(&b_adds)), dels: Some(Source::Run(&b_dels)) },
                LevelSource { adds: Some(Source::Run(&c_adds)), dels: None },
            ]
        };
        // Fusion des trois niveaux : il ne reste que des ajouts.
        let (adds, dels) = merge_to_runs(&context, levels(), false).unwrap();
        assert_eq!(read(&adds), k(&[3, 4, 5, 7, 8, 11, 12]));
        assert!(dels.is_none());

        // Fusion des deux niveaux récents seulement : les suppressions de clés plus
        // anciennes subsistent, les paires internes s'annulent (10 ajouté puis
        // supprimé ; 4 supprimé puis ajouté).
        let mut two = levels();
        two.pop();
        let (adds, dels) = merge_to_runs(&context, two, true).unwrap();
        assert_eq!(read(&adds), k(&[11, 12]));
        assert_eq!(read(&dels), k(&[1, 2, 6]));

        // Rien à fusionner : aucune tranche.
        let (adds, dels) = merge_to_runs::<2>(&context, Vec::new(), true).unwrap();
        assert!(adds.is_none() && dels.is_none());
        let empty = vec![LevelSource::<2> { adds: Some(Source::Slice(&[])), dels: None }];
        let (adds, dels) = merge_to_runs(&context, empty, true).unwrap();
        assert!(adds.is_none() && dels.is_none());

        // Un seul flux : recopie.
        let single = vec![LevelSource::<2> { adds: Some(Source::Run(&c_adds)), dels: None }];
        let (adds, dels) = merge_to_runs(&context, single, true).unwrap();
        assert_eq!(read(&adds), k(&[1, 2, 3, 4, 5, 6, 7, 8]));
        assert!(dels.is_none());
    }

    #[test]
    fn a_failed_merge_leaves_no_file() {
        let directory = TempDir::new("fusion-echec");
        let context = test_context(&directory, 32, 0);
        let run = write(&context, &k(&(0..100).collect::<Vec<_>>())).unwrap();
        run.mark_live();
        // Altère un bloc du milieu du fichier.
        let path = context.run_path(run.id());
        let mut bytes = std::fs::read(&path).unwrap();
        let middle = bytes.len() / 3;
        bytes[middle] ^= 0xFF;
        std::fs::write(&path, &bytes).unwrap();
        let memory = k(&[1000, 1001]);
        let levels = vec![
            LevelSource::<2> { adds: Some(Source::Slice(&memory)), dels: None },
            LevelSource { adds: Some(Source::Run(&run)), dels: None },
        ];
        let error = merge_to_runs(&context, levels, false).err().expect("la fusion doit échouer").to_string();
        assert!(error.contains("altéré"), "{error}");
        let files: Vec<String> = std::fs::read_dir(&directory.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, [crate::disk::context::run_name(run.id())]);
    }
}
