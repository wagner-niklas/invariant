//! A missing value from `SQL_TABLE` joins with nothing, as in SQL.
//!
//! SPARQL has no word for a value that is known to be missing: the variable is unbound, and an
//! unbound variable goes with everything. A sale without a customer would be a sale to each of
//! them, and every sum too high. So a missing value comes with a mark beside it, and wherever
//! another pattern uses the same variable, a row with the mark does not match.

use crate::tables::vars;
use invariant_semantic::oxigraph::model::Variable;
use spargebra::Query;
use spargebra::algebra::{Expression as E, GraphPattern as P};
use std::collections::HashSet;

const MARK: &str = "missing__";

/// The variable that marks a missing value of this one.
pub(crate) fn mark(variable: &str) -> String {
    format!("{MARK}{variable}")
}

/// A mark, and what it is about.
type Mark = (Variable, Variable);

pub(crate) fn join_as_sql(query: &mut Query) {
    let (Query::Select { pattern, .. } | Query::Construct { pattern, .. } | Query::Describe { pattern, .. } | Query::Ask { pattern, .. }) = query;
    let mut any = false;
    crate::tables::each(pattern, &mut |p| any |= matches!(p, P::Values { variables, .. } if variables.iter().any(|v| v.as_str().starts_with(MARK))));
    if any {
        rewrite(pattern);
        hide(pattern);
    }
}

/// Nobody sees the marks.
fn hide(p: &mut P) {
    match p {
        P::Project { variables, .. } => variables.retain(|v| !v.as_str().starts_with(MARK)),
        P::Distinct { inner } | P::Reduced { inner } | P::Slice { inner, .. } | P::OrderBy { inner, .. } => hide(inner),
        _ => {}
    }
}

/// The variables that a group gives to what surrounds it.
fn scope(p: &P) -> HashSet<Variable> {
    match p {
        P::Project { variables, .. } | P::Values { variables, .. } => variables.iter().cloned().collect(),
        P::Group { variables, aggregates, .. } => variables.iter().chain(aggregates.iter().map(|a| &a.0)).cloned().collect(),
        P::Join { left, right } | P::Union { left, right } | P::LeftJoin { left, right, .. } => scope(left).into_iter().chain(scope(right)).collect(),
        P::Minus { left, .. } => scope(left),
        P::Extend { inner, variable, .. } => scope(inner).into_iter().chain([variable.clone()]).collect(),
        P::Filter { inner, .. } | P::OrderBy { inner, .. } | P::Distinct { inner } | P::Reduced { inner } | P::Slice { inner, .. } => scope(inner),
        p => vars(p),
    }
}

fn marks(p: &P) -> Vec<Mark> {
    let mut all: Vec<Mark> = scope(p).into_iter().filter_map(|m| Some((m.clone(), Variable::new_unchecked(m.as_str().strip_prefix(MARK)?)))).collect();
    all.sort();
    all
}

fn unmarked(m: &Variable) -> E {
    E::Not(Box::new(E::Bound(m.clone())))
}

/// The same rows without those that have the mark.
fn without(p: P, m: &Variable) -> P {
    match p {
        P::Values { variables, mut bindings } if variables.contains(m) => {
            let i = variables.iter().position(|v| v == m).expect("it is there");
            bindings.retain(|b| b[i].is_none());
            P::Values { variables, bindings }
        }
        P::Join { left, right } => {
            let side = |p: P| if scope(&p).contains(m) { without(p, m) } else { p };
            P::Join { left: Box::new(side(*left)), right: Box::new(side(*right)) }
        }
        p => P::Filter { expr: unmarked(m), inner: Box::new(p) },
    }
}

fn rewrite(p: &mut P) {
    match p {
        P::Project { inner, variables } | P::Group { inner, variables, .. } => {
            rewrite(inner);
            for (m, v) in marks(inner) {
                if variables.contains(&v) && !variables.contains(&m) {
                    variables.push(m);
                }
            }
        }
        P::Join { left, right } => {
            rewrite(left);
            rewrite(right);
            shared(left, right);
            shared(right, left);
        }
        P::LeftJoin { left, right, expression } => {
            rewrite(left);
            rewrite(right);
            shared(right, left);
            let there = scope(right);
            let known = marks(left);
            if let Some(e) = expression {
                inside(e, &known);
            }
            for (m, _) in known.iter().filter(|(_, v)| there.contains(v)) {
                *expression = Some(match expression.take() {
                    Some(e) => E::And(Box::new(e), Box::new(unmarked(m))),
                    None => unmarked(m),
                });
            }
        }
        P::Minus { left, right } => {
            rewrite(left);
            rewrite(right);
            shared(right, left);
        }
        P::Union { left, right } => {
            rewrite(left);
            rewrite(right);
        }
        P::Filter { expr, inner } => {
            rewrite(inner);
            inside(expr, &marks(inner));
        }
        P::Extend { inner, .. } | P::OrderBy { inner, .. } | P::Distinct { inner } | P::Reduced { inner } | P::Slice { inner, .. } | P::Graph { inner, .. } => rewrite(inner),
        _ => {}
    }
}

/// Leaves out the rows of `p` that miss a value which `other` has a word on.
fn shared(p: &mut P, other: &P) {
    let there = scope(other);
    for (m, _) in marks(p).iter().filter(|(_, v)| there.contains(v)) {
        *p = without(std::mem::take(p), m);
    }
}

/// `EXISTS` compares with the rows around it as well.
fn inside(e: &mut E, known: &[Mark]) {
    match e {
        E::Exists(p) => {
            rewrite(p);
            let there = vars(p);
            for (m, _) in known.iter().filter(|(_, v)| there.contains(v)) {
                let old = std::mem::replace(e, E::Bound(m.clone()));
                *e = E::And(Box::new(unmarked(m)), Box::new(old));
            }
        }
        E::Not(a) => inside(a, known),
        E::And(a, b) | E::Or(a, b) => {
            inside(a, known);
            inside(b, known);
        }
        E::If(a, b, c) => [a, b, c].into_iter().for_each(|x| inside(x, known)),
        _ => {}
    }
}
