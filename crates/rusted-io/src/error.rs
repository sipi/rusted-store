//! Erreur de syntaxe commune à tous les analyseurs.

use std::fmt;

/// Erreur de syntaxe localisée (ligne et colonne à partir de 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl SyntaxError {
    pub fn new(line: usize, column: usize, message: impl Into<String>) -> Self {
        Self { line, column, message: message.into() }
    }

    /// Construit l'erreur à partir d'un décalage en octets dans `input`.
    pub fn at(input: &str, offset: usize, message: impl Into<String>) -> Self {
        let (line, column) = crate::chars::line_column(input, offset);
        Self { line, column, message: message.into() }
    }
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ligne {}, colonne {} : {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for SyntaxError {}
