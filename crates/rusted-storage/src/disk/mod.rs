//! Stockage sur disque à mémoire bornée (« mode disque »).
//!
//! En mode disque, ce qui grossit avec les données vit dans des fichiers et n'est lu
//! qu'à la demande ; la mémoire consacrée au stockage est bornée par un budget.
//!
//! * [`context`] : répertoire, réglages dérivés du budget, verrou de défaillance ;
//! * [`cache`] : cache de blocs à capacité fixe ;
//! * [`io`] : lectures et écritures positionnées ;
//! * [`run`] : tranches triées immuables (fichiers `run-<n>.dat`) ;
//! * [`merge`] : fusion en flux de niveaux d'index ;
//! * [`strings`] : fichier des textes du dictionnaire (`strings.dat`) ;
//! * [`manifest`] : liste durable des fichiers du magasin (`MANIFEST`) ;
//! * [`store`] : ouverture, reprise, journal segmenté, validation.
//!
//! La conception est décrite dans `docs/disque/04-architecture-et-specifications-techniques.md`.

pub mod cache;
pub mod context;
pub mod io;
pub mod manifest;
pub mod merge;
pub mod run;
pub mod store;
pub mod strings;

pub use context::{DiskContext, DiskOptions, Tuning};
