//! Mutations pour l'essai des tests (*mutation testing*).
//!
//! Une mutation est une altération délibérée : une règle retirée, une prémisse oubliée,
//! un axiome en moins, un filtre désactivé. Un jeu de tests digne de confiance doit en
//! faire échouer au moins un pour chacune. La campagne est conduite par
//! `scripts/inference-mutations.sh`.
//!
//! Tout ce module est sans effet — et absent du code produit — hors de la
//! fonctionnalité de compilation `mutation`, réservée aux essais. Avec elle, la
//! mutation active est nommée par la variable d'environnement
//! `RUSTED_INFERENCE_MUTATION`.

/// Vrai si la mutation de code `name` est active.
#[cfg(not(feature = "mutation"))]
#[inline(always)]
pub const fn is(_name: &str) -> bool {
    false
}

/// Vrai si la mutation active altère une table de règles.
///
/// Une table altérée peut donner à un graphe une fermeture sans commune mesure avec
/// lui : une tête de règle inversée suffit à ranger toute ressource dans toute classe.
/// Deux cents triplets en ont alors 186 000 déduits (`table:rdfs:head-reverse:rdfs11`),
/// ou une fermeture que le calcul de référence n'a pas établie en vingt-cinq secondes
/// (`table:rdfs:head-reverse:rdfs7`). Les essais qui portent sur des graphes de
/// quelques centaines de triplets, pour mesurer un coût et non pour juger une réponse,
/// ne sont donc pas joués sous une mutation de table : ils n'y apprendraient rien, et
/// n'y finiraient pas.
#[cfg(not(feature = "mutation"))]
#[inline(always)]
pub const fn alters_tables() -> bool {
    false
}

#[cfg(feature = "mutation")]
pub use enabled::*;

#[cfg(feature = "mutation")]
mod enabled {
    use crate::Term;
    use crate::regime::{Regime, Theory};
    use crate::rule::{Atom, Pattern, Premise, Rule};
    use crate::vocab::V;
    use std::sync::OnceLock;

    fn active() -> Option<&'static str> {
        static ACTIVE: OnceLock<Option<String>> = OnceLock::new();
        ACTIVE.get_or_init(|| std::env::var("RUSTED_INFERENCE_MUTATION").ok().filter(|name| !name.is_empty())).as_deref()
    }

    /// Vrai si la mutation de code `name` est active.
    pub fn is(name: &str) -> bool {
        active() == Some(name)
    }

    /// Vrai si la mutation active altère une table de règles.
    pub fn alters_tables() -> bool {
        active().is_some_and(|name| name.starts_with("table:"))
    }

    /// Mutations de code : chacune est consultée, par son nom, à l'endroit qu'elle altère.
    pub const CODE_MUTATIONS: &[&str] = &[
        // Moteur.
        "engine:single-round",
        "engine:skip-fixed-sources",
        // Vue : conditions de réponse.
        "view:generalized-triples",
        "view:witnesses",
        "view:absent-never",
        "view:absent-binds-witness",
        "view:absent-membership-as-resource",
        // Cohérence.
        "consistency:value-outside",
        "consistency:disjoint-types",
        "consistency:datatype-as-value",
        "consistency:ill-typed",
        // Test d'entraînement.
        "entail:conclusion-iris",
        "entail:conclusion-membership",
        "entail:conclusion-literals",
        "entail:conclusion-triple-terms",
        "entail:shared-unknowns",
        // Jonction SPARQL.
        "sparql:paths-see-entailed",
        "sparql:describe-entailed",
        "sparql:base-not-hidden",
        "sparql:bound-as-written",
        "sparql:merge-not-closed",
        "sparql:private-not-translated",
        "sparql:store-names-not-translated",
        "sparql:local-names-not-translated",
        "sparql:theory-names-not-kept",
        "sparql:inconsistent-accepted",
        "sparql:update-explicit",
        "sparql:literals-not-canonical",
        "sparql:delta-not-netted",
        "sparql:delta-of-any-graph",
        "sparql:delta-of-one-graph",
        "sparql:delta-ignores-clear",
        "sparql:update-from-inconsistent",
        "sparql:update-with-stale-base",
        "sparql:update-ignores-ill-typed",
        "sparql:update-ignores-contradictions",
        "sparql:update-keeps-membership",
        "sparql:update-keeps-hidden",
        "sparql:pending-ignored",
        "sparql:pending-shared",
        // Jonction avec SPARQL : moteur arrière.
        "sparql:dictionary-read-once",
        "sparql:survey-without-membership",
        "sparql:survey-without-verdict",
        "sparql:survey-any-ill-typed",
        "sparql:whole-with-seed",
        // Dépôt des fermetures.
        "cache:stale",
        "cache:regime-ignored",
        "cache:journal-gap",
        "cache:unknown-changes",
        "cache:journal-trimmed-too-far",
        "cache:journal-start-ignored",
        "cache:base-always-replaced",
        // Maintenance des fermetures.
        "maintain:deletion-not-propagated",
        "maintain:removed-not-rederived",
        "maintain:explicit-kept-derived",
        "maintain:no-proof-search",
        "maintain:circular-proofs",
        "maintain:single-round",
        "maintain:stale-memo",
        "maintain:stated-axiom-lost",
        "maintain:axioms-not-withdrawn",
        "maintain:axioms-not-added",
        // Chaînage arrière.
        "backward:single-pass",
        "backward:facts-concluded",
        "backward:interrupted-kept",
        "backward:whole-ignored",
        "backward:general-not-filtered",
        "backward:nothing-acquired",
        "backward:everything-acquired",
        "backward:forward-order",
        "backward:bare-reads-ordinary",
        // Sauvegarde des fermetures.
        "save:always",
        "save:never",
        "save:not-at-checkpoint",
        "save:lineage-not-checked",
        "save:later-file-replaced",
        "save:key-not-checked",
        "save:sources-not-checked",
        "save:theory-not-checked",
        "save:position-not-checked",
        "save:journal-not-replayed",
        "save:checksum-not-checked",
        "save:after-failed-read",
    ];

    fn regime_name(regime: Regime) -> &'static str {
        regime.name()
    }

    /// Nom d'un terme d'une théorie : mot du vocabulaire, type reconnu ou témoin.
    fn term_name(theory: &Theory, term: Term) -> String {
        if let Some(word) = theory.vocabulary.word(term) {
            return format!("{word:?}");
        }
        if let Some(datatype) = theory.datatype_of(term) {
            return format!("dt.{datatype:?}");
        }
        if let Some(&(datatype, _)) = theory.witnesses.values.iter().find(|&&(_, witness)| witness == term) {
            return format!("w.{datatype:?}");
        }
        if theory.witnesses.membership == Some(term) {
            return "w.membership".to_owned();
        }
        if theory.witnesses.resource == Some(term) {
            return "w.resource".to_owned();
        }
        if theory.witnesses.proposition == Some(term) {
            return "w.proposition".to_owned();
        }
        format!("#{term}")
    }

    fn seed_name(theory: &Theory, triple: [Term; 3]) -> String {
        triple.map(|term| term_name(theory, term)).join("|")
    }

    /// Remplace, dans une règle, un mot du vocabulaire par un mot voisin.
    fn swap_constants(theory: &Theory, rule: &mut Rule) -> bool {
        const PAIRS: [(V, V); 7] = [
            (V::Domain, V::Range),
            (V::SubClassOf, V::SubPropertyOf),
            (V::Class, V::Property),
            (V::Resource, V::Class),
            (V::Type, V::SubClassOf),
            (V::Datatype, V::Class),
            (V::ContainerMembershipProperty, V::Property),
        ];
        let swap = |atom: &mut Atom| -> bool {
            let Atom::Const(term) = *atom else { return false };
            for (a, b) in PAIRS {
                let (a, b) = (theory.vocabulary.get(a), theory.vocabulary.get(b));
                if term == a {
                    *atom = Atom::Const(b);
                    return true;
                }
                if term == b {
                    *atom = Atom::Const(a);
                    return true;
                }
            }
            false
        };
        // Seule la première constante rencontrée est remplacée.
        for premise in &mut rule.body {
            if let Premise::Triple(pattern) = premise {
                for atom in [&mut pattern.s, &mut pattern.p, &mut pattern.o] {
                    if swap(atom) {
                        return true;
                    }
                }
            }
        }
        for pattern in &mut rule.head {
            for atom in [&mut pattern.s, &mut pattern.p, &mut pattern.o] {
                if swap(atom) {
                    return true;
                }
            }
        }
        false
    }

    /// Mutations de table applicables à une théorie, par leur nom.
    pub fn table_mutations(theory: &Theory) -> Vec<String> {
        let regime = regime_name(theory.regime);
        let mut names = Vec::new();
        let mut seen_rules: Vec<&str> = Vec::new();
        for rule in &theory.rules {
            if seen_rules.contains(&rule.name) {
                continue;
            }
            seen_rules.push(rule.name);
            names.push(format!("table:{regime}:rule-drop:{}", rule.name));
            for index in 0..rule.body.len() {
                let mut mutated = rule.clone();
                mutated.body.remove(index);
                if mutated.validate().is_ok() {
                    names.push(format!("table:{regime}:premise-drop:{}:{index}", rule.name));
                }
            }
            if rule.head.len() > 1 {
                for index in 0..rule.head.len() {
                    names.push(format!("table:{regime}:head-drop:{}:{index}", rule.name));
                }
            }
            if swap_constants(theory, &mut rule.clone()) {
                names.push(format!("table:{regime}:constant-swap:{}", rule.name));
            }
            let Pattern { s, o, .. } = rule.head[0];
            if s != o {
                names.push(format!("table:{regime}:head-reverse:{}", rule.name));
            }
        }
        for &seed in &theory.seed {
            names.push(format!("table:{regime}:seed-drop:{}", seed_name(theory, seed)));
        }
        names
    }

    /// Toutes les mutations : de table, pour chaque régime, puis de code.
    pub fn catalogue() -> Vec<String> {
        use crate::datatype::{Datatype, Recognized};
        use crate::graph::TermTable;
        let mut names = Vec::new();
        for regime in [Regime::Rdf, Regime::Rdfs, Regime::RhoDf] {
            // Avec des types numériques, pour que les règles d'inclusion existent.
            let recognized = Recognized::base().with(&[Datatype::Integer, Datatype::Decimal]);
            let mut table = TermTable::new(recognized.clone());
            let theory = Theory::unmutated(regime, &recognized, &mut table);
            names.extend(table_mutations(&theory));
        }
        // Les amorces propres aux types numériques ne valent que quand ils sont reconnus :
        // la campagne les essaie avec les tests qui les reconnaissent.
        names.extend(CODE_MUTATIONS.iter().map(|name| (*name).to_owned()));
        names
    }

    /// Applique à la théorie la mutation de table active, si elle la concerne.
    pub fn apply(theory: &mut Theory) {
        let Some(active) = active() else { return };
        let mut parts = active.split(':');
        if parts.next() != Some("table") || parts.next() != Some(regime_name(theory.regime)) {
            return;
        }
        let (Some(kind), Some(target)) = (parts.next(), parts.next()) else { return };
        let index: Option<usize> = parts.next().and_then(|text| text.parse().ok());
        match kind {
            "rule-drop" => theory.rules.retain(|rule| rule.name != target),
            "seed-drop" => {
                let snapshot = theory.clone();
                theory.seed.retain(|&seed| seed_name(&snapshot, seed) != target);
            }
            _ => {
                let snapshot = theory.clone();
                for rule in theory.rules.iter_mut().filter(|rule| rule.name == target) {
                    match (kind, index) {
                        ("premise-drop", Some(index)) if index < rule.body.len() => {
                            rule.body.remove(index);
                        }
                        ("head-drop", Some(index)) if index < rule.head.len() => {
                            rule.head.remove(index);
                        }
                        ("constant-swap", _) => {
                            swap_constants(&snapshot, rule);
                        }
                        ("head-reverse", _) => {
                            let head = &mut rule.head[0];
                            std::mem::swap(&mut head.s, &mut head.o);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}
