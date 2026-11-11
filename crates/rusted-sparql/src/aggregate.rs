//! Regroupement et agrégats (SPARQL 1.2, § 18.5 : « Group », « Aggregation »).
//!
//! Les solutions du motif sont réparties en groupes d'après les valeurs des clés ;
//! chaque groupe accumule ses agrégats au fil de l'eau, sans conserver les solutions.
//! Une fois le motif épuisé, chaque groupe devient une solution portant les clés et
//! les valeurs des agrégats.

use crate::algebra::{AggregateFunction, Arithmetic};
use crate::error::EvalError;
use crate::eval::{Cx, Emit, Evaluator, Reservation, Row, SelectState, Trail, cost};
use crate::expr::{Num, arithmetic};
use crate::plan::{AggPlan, GroupPlan, SelectPlan};
use rusted_storage::hash::{FastMap, FastSet};
use rusted_storage::id::{self, Id};
use std::cmp::Ordering;

enum Accumulator {
    /// `COUNT(*)`.
    CountAll(u64),
    /// `COUNT(DISTINCT *)` : solutions distinctes sur les variables du motif.
    CountDistinctAll(FastSet<Box<[Id]>>),
    Count(u64),
    Sum(Num),
    Avg(Num, u64),
    Min(Id),
    Max(Id),
    Sample(Id),
    GroupConcat { text: String, count: u64 },
}

struct AggregateState {
    accumulator: Accumulator,
    /// Valeurs déjà vues, pour `DISTINCT`.
    distinct: Option<FastSet<Id>>,
    /// Vrai si l'agrégat est en erreur : sa variable restera non liée.
    failed: bool,
}

impl AggregateState {
    fn new(plan: &AggPlan) -> Self {
        let accumulator = match (&plan.function, &plan.expr) {
            (AggregateFunction::Count, None) if plan.distinct => Accumulator::CountDistinctAll(FastSet::default()),
            (AggregateFunction::Count, None) => Accumulator::CountAll(0),
            (AggregateFunction::Count, Some(_)) => Accumulator::Count(0),
            (AggregateFunction::Sum, _) => Accumulator::Sum(Num::Int(0)),
            (AggregateFunction::Avg, _) => Accumulator::Avg(Num::Int(0), 0),
            (AggregateFunction::Min, _) => Accumulator::Min(id::NONE),
            (AggregateFunction::Max, _) => Accumulator::Max(id::NONE),
            (AggregateFunction::Sample, _) => Accumulator::Sample(id::NONE),
            (AggregateFunction::GroupConcat { .. }, _) => Accumulator::GroupConcat { text: String::new(), count: 0 },
        };
        Self {
            accumulator,
            distinct: (plan.distinct && plan.expr.is_some()).then(FastSet::default),
            failed: false,
        }
    }

    /// Ajoute une valeur à l'agrégat ; `memory` compte ce qu'il conserve (valeurs
    /// distinctes, texte concaténé).
    fn add(
        &mut self,
        evaluator: &Evaluator<'_>,
        plan: &AggPlan,
        value: Id,
        memory: &mut Reservation,
    ) -> Result<(), EvalError> {
        if self.failed {
            return Ok(());
        }
        if value == id::NONE {
            // Une erreur d'expression est ignorée par COUNT et SAMPLE ; elle rend les
            // autres agrégats indéfinis.
            if !matches!(self.accumulator, Accumulator::Count(_) | Accumulator::Sample(_)) {
                self.failed = true;
            }
            return Ok(());
        }
        if let Some(seen) = &mut self.distinct {
            if !seen.insert(value) {
                return Ok(());
            }
            // La première valeur fait allouer la table.
            memory.grow(if seen.len() == 1 { cost::SMALL_SET } else { cost::ID_SET_ENTRY })?;
        }
        match &mut self.accumulator {
            Accumulator::CountAll(_) | Accumulator::CountDistinctAll(_) => {}
            Accumulator::Count(count) => *count += 1,
            Accumulator::Sum(total) => {
                match evaluator.numeric(value).and_then(|n| arithmetic(Arithmetic::Add, *total, n)) {
                    Some(sum) => *total = sum,
                    None => self.failed = true,
                }
            }
            Accumulator::Avg(total, count) => {
                match evaluator.numeric(value).and_then(|n| arithmetic(Arithmetic::Add, *total, n)) {
                    Some(sum) => {
                        *total = sum;
                        *count += 1;
                    }
                    None => self.failed = true,
                }
            }
            Accumulator::Min(best) => {
                if *best == id::NONE || evaluator.order_cmp(value, *best) == Ordering::Less {
                    *best = value;
                }
            }
            Accumulator::Max(best) => {
                if *best == id::NONE || evaluator.order_cmp(value, *best) == Ordering::Greater {
                    *best = value;
                }
            }
            Accumulator::Sample(sample) => {
                if *sample == id::NONE {
                    *sample = value;
                }
            }
            Accumulator::GroupConcat { text, count } => {
                // Comme la plupart des moteurs, on concatène STR(valeur) : les IRI et
                // les littéraux de tout type sont acceptés.
                let part = if id::is_iri(value) {
                    Some(evaluator.dict.payload_str(value))
                } else {
                    evaluator.dict.lexical(value)
                };
                match part {
                    Some(part) => {
                        let separator = match &plan.function {
                            AggregateFunction::GroupConcat { separator } if *count > 0 => separator.as_str(),
                            _ => "",
                        };
                        // Marge de croissance du texte comprise.
                        memory.grow((separator.len() + part.len()) * 2)?;
                        text.push_str(separator);
                        text.push_str(&part);
                        *count += 1;
                    }
                    None => self.failed = true,
                }
            }
        }
        Ok(())
    }

    fn finish(self, evaluator: &Evaluator<'_>) -> Id {
        if self.failed {
            return id::NONE;
        }
        match self.accumulator {
            Accumulator::CountAll(count) | Accumulator::Count(count) => evaluator.dict.integer(count as i64),
            Accumulator::CountDistinctAll(seen) => evaluator.dict.integer(seen.len() as i64),
            Accumulator::Sum(total) => evaluator.num_id(total),
            Accumulator::Avg(_, 0) => evaluator.dict.integer(0),
            Accumulator::Avg(total, count) => {
                match arithmetic(Arithmetic::Divide, total, Num::Int(count as i64)) {
                    Some(average) => evaluator.num_id(average),
                    None => id::NONE,
                }
            }
            Accumulator::Min(value) | Accumulator::Max(value) | Accumulator::Sample(value) => value,
            Accumulator::GroupConcat { text, .. } => evaluator.dict.simple_literal(&text),
        }
    }
}

struct Group {
    keys: Box<[Id]>,
    states: Vec<AggregateState>,
}

impl Evaluator<'_> {
    /// Évalue le motif d'un `SELECT` avec regroupement, puis traite chaque groupe
    /// comme une solution.
    pub(crate) fn grouped(
        &self,
        plan: &SelectPlan,
        group: &GroupPlan,
        row: &mut Row,
        cx: Cx<'_>,
        st: &mut SelectState,
        emit: Emit<'_>,
    ) -> Result<bool, EvalError> {
        let new_states = || group.aggregates.iter().map(|(_, agg)| AggregateState::new(agg)).collect::<Vec<_>>();
        let mut groups: Vec<Group> = Vec::new();
        let mut index: FastMap<Box<[Id]>, usize> = FastMap::default();
        let mut key_buffer: Vec<Id> = Vec::with_capacity(group.keys.len());
        // Mémoire d'un groupe : ses clés (un bloc dans le groupe, un autre dans
        // l'index), le bloc de ses agrégats et sa case dans la table de l'index. Sa
        // place dans le vecteur des groupes est comptée avec la capacité de celui-ci.
        let group_bytes = 2 * cost::heap_block(group.keys.len() * std::mem::size_of::<Id>())
            + cost::heap_block(group.aggregates.len() * std::mem::size_of::<AggregateState>())
            + cost::table_entry(std::mem::size_of::<(Box<[Id]>, usize)>());
        let mut groups_charged = 0usize;
        let memory = &mut st.group_memory;
        self.eval(&plan.pattern, row, cx, &mut |row| {
            key_buffer.clear();
            for (slot, expr) in &group.keys {
                key_buffer.push(match expr {
                    Some(expr) => self.expr(expr, row, cx)?,
                    None => row[*slot],
                });
            }
            let position = if group.keys.is_empty() {
                if groups.is_empty() {
                    memory.grow(group_bytes)?;
                    groups.push(Group { keys: Box::default(), states: new_states() });
                    memory.track_capacity(&mut groups_charged, groups.capacity(), std::mem::size_of::<Group>())?;
                }
                0
            } else {
                match index.get(key_buffer.as_slice()) {
                    Some(&position) => position,
                    None => {
                        memory.grow(group_bytes)?;
                        let keys: Box<[Id]> = key_buffer.as_slice().into();
                        index.insert(keys.clone(), groups.len());
                        groups.push(Group { keys, states: new_states() });
                        memory.track_capacity(&mut groups_charged, groups.capacity(), std::mem::size_of::<Group>())?;
                        groups.len() - 1
                    }
                }
            };
            for (state, (_, agg)) in groups[position].states.iter_mut().zip(&group.aggregates) {
                match &agg.expr {
                    Some(expr) => {
                        let value = self.expr(expr, row, cx)?;
                        state.add(self, agg, value, memory)?;
                    }
                    None => match &mut state.accumulator {
                        Accumulator::CountAll(count) => *count += 1,
                        Accumulator::CountDistinctAll(seen) => {
                            if seen.insert(group.pattern_slots.iter().map(|&slot| row[slot]).collect()) {
                                let table = if seen.len() == 1 { cost::SMALL_SET } else { 0 };
                                memory.grow(table + cost::row_set_entry(group.pattern_slots.len()))?;
                            }
                        }
                        _ => {}
                    },
                }
            }
            Ok(true)
        })?;
        drop(index);
        // Sans clé de regroupement, un motif sans solution forme tout de même un groupe
        // (vide), sur lequel `COUNT` vaut 0.
        if groups.is_empty() && group.keys.is_empty() {
            groups.push(Group { keys: Box::default(), states: new_states() });
        }
        for Group { keys, states } in groups {
            let mut trail = Trail::new();
            for ((slot, _), &key) in group.keys.iter().zip(keys.iter()) {
                trail.set(row, *slot, key);
            }
            for ((slot, _), state) in group.aggregates.iter().zip(states) {
                let value = state.finish(self);
                trail.set(row, *slot, value);
            }
            let result = self.select_row(plan, row, cx, st, &mut *emit);
            trail.restore(row);
            if !result? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
