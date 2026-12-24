//! Ends a query of the graph when nobody waits for it. The evaluator looks for that whenever it
//! reads the graph. Patterns that have nothing in common are combined in memory without reading
//! anything, each with each, which can take days. A condition that is always true looks then.

use oxigraph::model::{Literal, NamedNode, Term};
use oxigraph::sparql::{CancellationToken, SparqlEvaluator};
use spargebra::algebra::{Expression, Function, GraphPattern};
use spargebra::{Query, term::Variable};
use std::collections::BTreeSet;

const WAITS: &str = "urn:invariant:somebody-waits";

/// An evaluator that ends with `stop`, for queries that went through [`watched`].
pub fn evaluator(stop: CancellationToken) -> SparqlEvaluator {
    SparqlEvaluator::new().with_cancellation_token(stop.clone()).with_custom_function(NamedNode::new_unchecked(WAITS), move |_| {
        if stop.is_cancelled() {
            // There is no other way out of the evaluator. Nobody waits for what it says.
            std::panic::resume_unwind(Box::new("the query was stopped"));
        }
        Some(Term::from(Literal::from(true)))
    })
}

pub fn watched(mut q: Query) -> Query {
    let (Query::Select { pattern, .. } | Query::Construct { pattern, .. } | Query::Describe { pattern, .. } | Query::Ask { pattern, .. }) = &mut q;
    look_in(pattern);
    q
}

fn look_in(p: &mut GraphPattern) {
    match p {
        GraphPattern::Join { .. } | GraphPattern::Bgp { .. } => {
            let mut apart: Vec<BTreeSet<Variable>> = vec![];
            joined(p, &mut apart);
            // It names a variable of each: one about fewer of them would be asked before they are
            // combined. Those of one group have to be joined first, whatever the order. So the condition is
            // for all of them, and says nothing about how they are joined.
            if apart.len() > 1 {
                let of_each = apart.iter().filter_map(|a| a.first()).map(|v| Expression::Coalesce(vec![v.clone().into(), Literal::from(true).into()])).collect();
                let inner = std::mem::take(p);
                *p = GraphPattern::Filter { expr: Expression::FunctionCall(Function::Custom(spargebra::term::NamedNode::new_unchecked(WAITS)), of_each), inner: Box::new(inner) };
            }
        }
        GraphPattern::LeftJoin { left, right, .. } | GraphPattern::Union { left, right } | GraphPattern::Minus { left, right } => {
            look_in(left);
            look_in(right);
        }
        GraphPattern::Filter { inner, .. }
        | GraphPattern::Graph { inner, .. }
        | GraphPattern::Extend { inner, .. }
        | GraphPattern::OrderBy { inner, .. }
        | GraphPattern::Project { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. }
        | GraphPattern::Group { inner, .. } => look_in(inner),
        _ => {}
    }
}

/// The variables of what is joined here, in groups that have none in common.
fn joined(p: &mut GraphPattern, apart: &mut Vec<BTreeSet<Variable>>) {
    let mut one = |p: &GraphPattern| {
        let mut all = BTreeSet::new();
        p.on_in_scope_variable(|v| {
            all.insert(v.clone());
        });
        if all.is_empty() {
            return;
        }
        apart.retain(|a| {
            let meets = !a.is_disjoint(&all);
            if meets {
                all.extend(a.iter().cloned());
            }
            !meets
        });
        apart.push(all);
    };
    match p {
        GraphPattern::Join { left, right } => {
            joined(left, apart);
            joined(right, apart);
        }
        GraphPattern::Bgp { patterns } => patterns.iter().for_each(|t| one(&GraphPattern::Bgp { patterns: vec![t.clone()] })),
        _ => {
            look_in(p);
            one(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spargebra::SparqlParser;

    fn looks(q: &str) -> usize {
        watched(SparqlParser::new().parse_query(q).unwrap()).to_string().matches(WAITS).count()
    }

    #[test]
    fn only_what_has_nothing_in_common_is_watched() {
        assert_eq!(looks("SELECT * { ?a ?p ?b . ?b ?q ?c GRAPH ?g { ?c ?r ?d } }"), 0);
        assert_eq!(looks("SELECT * { ?a ?p ?b . ?c ?q ?d . ?b ?r ?c }"), 0, "the third one joins them");
        assert_eq!(looks("SELECT * { ?a ?p ?b . ?c ?q ?d }"), 1);
        assert_eq!(looks("SELECT (COUNT(*) AS ?n) { GRAPH ?g { ?a ?p ?b } GRAPH ?h { ?c ?q ?d } GRAPH ?i { ?e ?r ?f } }"), 1);
        assert_eq!(looks("SELECT * { { ?a ?p ?b . ?c ?q ?d } UNION { ?a ?p ?b } }"), 1);
    }
}
