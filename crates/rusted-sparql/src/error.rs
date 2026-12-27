//! Erreurs d'évaluation des requêtes et des mises à jour.

use rusted_io::SyntaxError;
use std::fmt;

/// Erreur d'exécution d'une requête ou d'une mise à jour SPARQL.
///
/// Les erreurs d'expression (comparaison de types incompatibles, variable non liée…)
/// n'en font pas partie : conformément à la spécification, elles éliminent la solution
/// concernée ou laissent une variable non liée.
#[derive(Debug)]
pub enum EvalError {
    /// Requête syntaxiquement invalide.
    Syntax(SyntaxError),
    /// Fonctionnalité non prise en charge (fonction d'extension inconnue, `SERVICE`
    /// sans gestionnaire…).
    Unsupported(String),
    /// Échec d'une opération de mise à jour (graphe déjà présent ou absent, chargement
    /// impossible…).
    Update(String),
    /// Échec d'un appel `SERVICE`.
    Service(String),
    /// Délai d'exécution dépassé.
    Timeout,
    /// Plafond de mémoire de travail dépassé : la requête elle-même, sa planification,
    /// ses résultats intermédiaires (tables, tri, regroupement, termes calculés), la
    /// réponse d'un `SERVICE` ou le document d'un `LOAD`.
    MemoryLimit,
    /// Le graphe interrogé est incohérent sous le régime d'inférence demandé : la
    /// requête est refusée. Le message désigne la contradiction.
    Inconsistent(String),
    /// Plafond de mémoire des triplets déduits dépassé.
    EntailmentMemory,
    /// Erreur d'entrée-sortie pendant l'écriture des résultats.
    Io(std::io::Error),
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvalError::Syntax(e) => write!(f, "erreur de syntaxe : {e}"),
            EvalError::Unsupported(m) => write!(f, "non pris en charge : {m}"),
            EvalError::Update(m) => write!(f, "mise à jour impossible : {m}"),
            EvalError::Service(m) => write!(f, "échec de SERVICE : {m}"),
            EvalError::Timeout => f.write_str("délai d'exécution dépassé"),
            EvalError::MemoryLimit => f.write_str("plafond de mémoire de la requête dépassé"),
            EvalError::Inconsistent(m) => write!(f, "requête refusée, le graphe interrogé est incohérent : {m}"),
            EvalError::EntailmentMemory => {
                f.write_str("plafond de mémoire de l'inférence dépassé : les triplets déduits n'y tiennent pas")
            }
            EvalError::Io(e) => write!(f, "erreur d'entrée-sortie : {e}"),
        }
    }
}

impl std::error::Error for EvalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            EvalError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<SyntaxError> for EvalError {
    fn from(e: SyntaxError) -> Self {
        EvalError::Syntax(e)
    }
}

impl From<std::io::Error> for EvalError {
    fn from(e: std::io::Error) -> Self {
        EvalError::Io(e)
    }
}
