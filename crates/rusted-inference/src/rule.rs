//! Règles d'inférence, comme données.
//!
//! Une règle est une clause de Horn sur des triplets : un corps (des prémisses), une
//! tête (des motifs de triplets). Le moteur ([`crate::engine`]) les applique sans rien
//! savoir de leur sens ; les tables des régimes ([`crate::regime`]) les recopient des
//! normes.

use crate::Term;

/// Nombre maximal de variables d'une règle.
pub const MAX_VARIABLES: usize = 8;

/// Position d'un motif : une variable (numérotée à partir de 0) ou un terme.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Atom {
    Var(u8),
    Const(Term),
}

/// Motif de triplet.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Pattern {
    pub s: Atom,
    pub p: Atom,
    pub o: Atom,
}

impl Pattern {
    pub const fn new(s: Atom, p: Atom, o: Atom) -> Self {
        Pattern { s, p, o }
    }

    /// Les trois positions, dans l'ordre sujet, prédicat, objet.
    pub const fn atoms(&self) -> [Atom; 3] {
        [self.s, self.p, self.o]
    }
}

/// Prémisse d'une règle.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Premise {
    /// Un triplet de l'ensemble correspond au motif.
    Triple(Pattern),
    /// La variable `term`, déjà liée, désigne le terme-triplet `<<( s p o )>>` : ses
    /// composants sont liés aux variables `s`, `p`, `o` (ou comparés à elles).
    TripleTerm { term: u8, s: u8, p: u8, o: u8 },
    /// `term` parcourt les termes qui apparaissent dans la variable `within`, déjà
    /// liée : elle-même et, si c'est un terme-triplet, ses composants à toute profondeur.
    Appears { within: u8, term: u8 },
    /// La variable `literal`, déjà liée, désigne un littéral ; `datatype` parcourt les
    /// types de données reconnus dont l'espace de valeurs contient sa valeur.
    Datatype { literal: u8, datatype: u8 },
    /// La variable, déjà liée, désigne une IRI.
    Iri(u8),
}

/// Règle : si toutes les prémisses tiennent, chaque triplet de la tête est déduit.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Rule {
    /// Nom de la règle dans le texte dont elle est tirée (`rdfs9`, `2b`…).
    pub name: &'static str,
    pub body: Vec<Premise>,
    pub head: Vec<Pattern>,
}

/// Défaut de construction d'une règle.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RuleError {
    /// Numéro de variable au-delà de [`MAX_VARIABLES`].
    TooManyVariables(&'static str),
    /// Une prémisse d'inspection (`TripleTerm`, `Appears`, `Datatype`, `Iri`) porte sur une variable
    /// qu'aucune prémisse antérieure ne lie.
    UnboundInspection(&'static str),
    /// Une variable de la tête ne figure pas dans le corps.
    UnsafeHead(&'static str),
    /// Une constante vaut 0, valeur réservée.
    NullConstant(&'static str),
}

impl std::fmt::Display for RuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RuleError::TooManyVariables(name) => write!(f, "règle {name} : trop de variables"),
            RuleError::UnboundInspection(name) => {
                write!(f, "règle {name} : une prémisse inspecte une variable non liée")
            }
            RuleError::UnsafeHead(name) => {
                write!(f, "règle {name} : une variable de la tête est absente du corps")
            }
            RuleError::NullConstant(name) => write!(f, "règle {name} : constante nulle"),
        }
    }
}

impl std::error::Error for RuleError {}

impl Rule {
    /// Vérifie que la règle est applicable : variables en nombre borné, inspections
    /// portant sur des variables liées, tête sûre. Une règle sûre ne crée aucun terme :
    /// c'est ce qui garantit la terminaison du point fixe.
    pub fn validate(&self) -> Result<(), RuleError> {
        let mut bound = [false; MAX_VARIABLES];
        let index = |variable: u8| -> Result<usize, RuleError> {
            let index = variable as usize;
            if index < MAX_VARIABLES { Ok(index) } else { Err(RuleError::TooManyVariables(self.name)) }
        };
        for premise in &self.body {
            match *premise {
                Premise::Triple(pattern) => {
                    for atom in pattern.atoms() {
                        if let Atom::Var(variable) = atom {
                            bound[index(variable)?] = true;
                        }
                    }
                }
                Premise::TripleTerm { term, s, p, o } => {
                    if !bound[index(term)?] {
                        return Err(RuleError::UnboundInspection(self.name));
                    }
                    for variable in [s, p, o] {
                        bound[index(variable)?] = true;
                    }
                }
                Premise::Appears { within: inspected, term: found }
                | Premise::Datatype { literal: inspected, datatype: found } => {
                    if !bound[index(inspected)?] {
                        return Err(RuleError::UnboundInspection(self.name));
                    }
                    bound[index(found)?] = true;
                }
                Premise::Iri(variable) => {
                    if !bound[index(variable)?] {
                        return Err(RuleError::UnboundInspection(self.name));
                    }
                }
            }
        }
        for pattern in &self.head {
            for atom in pattern.atoms() {
                if let Atom::Var(variable) = atom {
                    if !bound[index(variable)?] {
                        return Err(RuleError::UnsafeHead(self.name));
                    }
                }
            }
        }
        // Le terme 0 est réservé : il signifie « libre » dans les recherches.
        let patterns = self.body.iter().filter_map(|premise| match premise {
            Premise::Triple(pattern) => Some(pattern),
            _ => None,
        });
        if patterns.chain(&self.head).flat_map(|pattern| pattern.atoms()).any(|atom| atom == Atom::Const(0)) {
            return Err(RuleError::NullConstant(self.name));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triple(s: Atom, p: Atom, o: Atom) -> Premise {
        Premise::Triple(Pattern::new(s, p, o))
    }

    #[test]
    fn validation() {
        use Atom::{Const, Var};
        let good = Rule {
            name: "bonne",
            body: vec![triple(Var(0), Const(7), Var(1)), Premise::TripleTerm { term: 1, s: 2, p: 3, o: 4 }],
            head: vec![Pattern::new(Var(2), Const(7), Var(4))],
        };
        assert_eq!(good.validate(), Ok(()));
        let unsafe_head = Rule { name: "tête", body: vec![triple(Var(0), Const(7), Var(1))], head: vec![Pattern::new(Var(2), Const(7), Var(0))] };
        assert_eq!(unsafe_head.validate(), Err(RuleError::UnsafeHead("tête")));
        let unbound = Rule { name: "garde", body: vec![Premise::Iri(0)], head: vec![] };
        assert_eq!(unbound.validate(), Err(RuleError::UnboundInspection("garde")));
        let too_many = Rule { name: "trop", body: vec![triple(Var(8), Const(7), Var(1))], head: vec![] };
        assert_eq!(too_many.validate(), Err(RuleError::TooManyVariables("trop")));
        let null = Rule { name: "nulle", body: vec![triple(Var(0), Const(0), Var(1))], head: vec![] };
        assert_eq!(null.validate(), Err(RuleError::NullConstant("nulle")));
        let appears = Rule {
            name: "apparaît",
            body: vec![triple(Var(0), Const(7), Var(1)), Premise::Appears { within: 1, term: 2 }],
            head: vec![Pattern::new(Var(2), Const(7), Var(0))],
        };
        assert_eq!(appears.validate(), Ok(()));
    }
}
