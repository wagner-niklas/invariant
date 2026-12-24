//! Hints about a query that would surprise: names nothing uses and spellings it leaves out.

use crate::hybrid::HybridEngine;
use crate::labels::read_as;
use crate::tables::{names, string_end};
use crate::terms::{Terms, UsedTerm};
use crate::writing::{Problem, named_tables, similar};
use datafusion::sql::sqlparser::ast::Value as SqlValue;
use datafusion::sql::sqlparser::ast::{BinaryOperator, Expr, ValueWithSpan, Visit, Visitor};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use invariant_core::graph::Lookup;
use invariant_core::vocab::{dec, rdf};
use invariant_semantic::oxigraph::model::{NamedNodeRef, Term};
use invariant_semantic::rules::label_of;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

impl HybridEngine {
    /// Classes and properties in use. Read once per revision.
    pub fn terms(&self) -> Arc<Terms> {
        let v = self.ks.read();
        let mut kept = self.terms.lock();
        if let Some((_, t)) = kept.as_ref().filter(|(r, _)| *r == v.head) {
            return t.clone();
        }
        let system = format!("{}graph/system/", self.ks.iris.base);
        let (mut classes, mut properties): (HashMap<String, usize>, HashMap<String, usize>) = Default::default();
        for q in v.store.iter().flatten().filter(|q| !q.graph_name.to_string().contains(&system)) {
            if let (true, Term::NamedNode(c)) = (q.predicate.as_ref() == rdf::TYPE, &q.object) {
                *classes.entry(c.as_str().into()).or_default() += 1;
            }
            *properties.entry(q.predicate.into_string()).or_default() += 1;
        }
        let known = self.sparql_prefixes();
        let list = |all: HashMap<String, usize>| {
            let mut all: Vec<UsedTerm> = all.into_iter().map(|(iri, uses)| UsedTerm { term: compact(&known, &iri), iri, uses }).collect();
            all.sort_by(|a, b| b.uses.cmp(&a.uses).then_with(|| a.term.cmp(&b.term)));
            all
        };
        let terms = Arc::new(Terms { classes: list(classes), properties: list(properties) });
        *kept = Some((v.head, terms.clone()));
        terms
    }

    /// The IRI of a column named in a query, when only one table there has it.
    fn column_named(&self, text: &str, qualifier: Option<&str>, name: &str, exact: bool) -> Option<(String, String)> {
        let known = self.known();
        let mut found = vec![];
        for n in named_tables(text) {
            if qualifier.is_some_and(|q| !n.qualifier.trim_matches('"').eq_ignore_ascii_case(q)) {
                continue;
            }
            let Some(k) = known.iter().find(|k| k.is(&n.parts)) else { continue };
            for c in self.columns_of(k) {
                if if exact { c == name } else { c.eq_ignore_ascii_case(name) } {
                    found.push((self.column_iri(k, &c), c));
                }
            }
        }
        if found.len() == 1 { found.pop() } else { None }
    }

    /// Conditions on raw values that miss rows, because the same thing is also written in
    /// another way.
    pub fn sql_notes(&self, sql: &str) -> Vec<Problem> {
        struct Conditions(Vec<(Vec<datafusion::sql::sqlparser::ast::Ident>, Vec<ValueWithSpan>, bool)>);
        impl Visitor for Conditions {
            type Break = ();
            fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
                let column = |e: &Expr| match e {
                    Expr::Identifier(i) => Some(vec![i.clone()]),
                    Expr::CompoundIdentifier(all) => Some(all.clone()),
                    _ => None,
                };
                let value = |e: &Expr| match e {
                    Expr::Value(v) if matches!(v.value, SqlValue::SingleQuotedString(_)) => Some(v.clone()),
                    _ => None,
                };
                match e {
                    Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => {
                        if let (Some(c), Some(v)) = (column(left), value(right)) {
                            self.0.push((c, vec![v], false));
                        }
                    }
                    Expr::InList { expr, list, negated: false } => {
                        if let (Some(c), Some(v)) = (column(expr), list.iter().map(value).collect::<Option<Vec<_>>>()) {
                            self.0.push((c, v, true));
                        }
                    }
                    _ => {}
                }
                ControlFlow::Continue(())
            }
        }
        let Ok(statements) = Parser::parse_sql(&GenericDialect {}, sql) else { return vec![] };
        // Names are read as they are in the full query; places are those of what was written.
        let Ok(full) = self.completed(sql) else { return vec![] };
        let mut all = Conditions(vec![]);
        let _ = statements.visit(&mut all);
        let mut out = vec![];
        for (names, values, list) in all.0 {
            let Some(last) = names.last() else { continue };
            let qualifier = names.len().checked_sub(2).map(|i| names[i].value.clone());
            let Some((iri, column)) = self.column_named(&full, qualifier.as_deref(), &last.value, last.quote_style.is_some()) else { continue };
            let texts: Vec<String> = values.iter().filter_map(|v| if let SqlValue::SingleQuotedString(s) = &v.value { Some(s.clone()) } else { None }).collect();
            let Some((message, labels)) = self.spelled(&iri, &column, &texts) else { continue };
            let (Some(first), Some(end)) = (names.first(), values.last()) else { continue };
            let from = crate::writing::range_of(sql, first.span.start, last.span.end);
            let whole = from.start..crate::writing::range_of(sql, end.span.start, end.span.end).end;
            let quoted: Vec<String> = labels.iter().map(|l| format!("'{}'", l.replace('\'', "''"))).collect();
            let with = if list { format!("LABEL({}) IN ({}", &sql[from.clone()], quoted.join(", ")) } else { format!("LABEL({}) = {}", &sql[from.clone()], quoted.join("")) };
            let p = Problem::new(message).at(sql, whole.clone());
            out.push(if labels.is_empty() { p } else { p.fix(format!("Compare with LABEL({})", last.value), sql, whole, &with) });
        }
        out
    }

    /// Says so when rows with other spellings of these values are left out. Returns the labels
    /// that cover them all.
    fn spelled(&self, column_iri: &str, column: &str, values: &[String]) -> Option<(String, Vec<String>)> {
        let v = self.ks.read();
        let all = read_as(v.store, column_iri);
        if all.is_empty() {
            return None;
        }
        let mut label: HashMap<&str, String> = HashMap::new();
        for (_, e) in &all {
            label.entry(e).or_insert_with(|| label_of(v.store, e));
        }
        let (mut labels, mut said): (Vec<String>, Vec<String>) = (vec![], vec![]);
        for value in values {
            let spellings = |entity: &str| -> Vec<&str> { all.iter().filter(|(_, e)| e == entity).map(|(raw, _)| raw.as_str()).filter(|r| r != value).collect() };
            let some = |s: &[&str]| {
                let more = s.len().saturating_sub(3);
                format!("{}{}", s.iter().take(3).copied().collect::<Vec<_>>().join(", "), if more > 0 { format!(" and {more} more") } else { String::new() })
            };
            if let Some((_, e)) = all.iter().find(|(raw, _)| raw == value) {
                let others = spellings(e);
                labels.push(label[e.as_str()].clone());
                if !others.is_empty() {
                    said.push(format!("{value} is one of {} spellings of {} in {column}. Rows with {} are left out.", others.len() + 1, label[e.as_str()], some(&others)));
                }
            } else if let Some((e, l)) = label.iter().find(|(_, l)| l.eq_ignore_ascii_case(value)) {
                said.push(format!("{column} has no value {value}. {l} is written {} there.", some(&spellings(e))));
                labels.push(l.clone());
            } else {
                // Not known when the values were last read; only a likely slip is worth a word.
                let close = similar(value, all.iter().map(|(raw, _)| raw.as_str()).chain(label.values().map(String::as_str)), 1);
                if let Some(c) = close.first() {
                    return Some((format!("{column} had no value {value} when its values were last read. There is {c}."), vec![]));
                }
                return None;
            }
        }
        labels.dedup();
        (!said.is_empty()).then(|| (said.join(" "), labels))
    }

    /// Terms that nothing published uses, and values that miss other spellings.
    pub fn sparql_notes(&self, text: &str) -> Vec<Problem> {
        let known = self.sparql_prefixes();
        let all = names(text);
        let declared: HashSet<&str> = all.iter().filter(|n| n.is_declared()).map(|n| n.prefix.as_str()).collect();
        let terms = self.terms();
        let mut out: Vec<Problem> = vec![];
        let mut told = HashSet::new();
        for n in all.iter().filter(|n| !declared.contains(n.prefix.as_str())) {
            let Some((_, ns)) = known.iter().find(|(p, _)| *p == n.prefix) else {
                self.value_note(text, n, &mut out);
                continue;
            };
            let iri = format!("{ns}{}", n.local);
            if n.local.is_empty() || n.prefix == "xsd" || text[n.range.end..].trim_start().starts_with('(') || !told.insert(iri.clone()) {
                continue;
            }
            let v = self.ks.read();
            let node = NamedNodeRef::new_unchecked(&iri);
            if v.store.known(&iri)
                || v.store.quads_for_pattern(None, Some(node), None, None).next().is_some()
                || v.store.quads_for_pattern(None, None, Some(node.into()), None).next().is_some()
                || v.store.contains_named_graph(node).unwrap_or(false)
            {
                continue;
            }
            let written = &text[n.range.clone()];
            let mut p = Problem::new(format!("Nothing published uses {written}, so this finds nothing.")).at(text, n.range.clone());
            let same: Vec<&str> = terms.properties.iter().chain(&terms.classes).filter_map(|t| t.term.strip_prefix(&format!("{}:", n.prefix))).collect();
            for c in similar(&n.local, same, 2) {
                p = p.fix(format!("Use {}:{c}", n.prefix), text, n.range.clone(), &format!("{}:{c}", n.prefix));
            }
            out.push(p);
        }
        out
    }

    /// `shipments:country "DE"`, where the same country is also written in another way.
    fn value_note(&self, text: &str, n: &crate::tables::Name, out: &mut Vec<Problem>) {
        let rest = text[n.range.end..].trim_start();
        let start = text.len() - rest.len();
        if n.local.is_empty() || !rest.starts_with(['"', '\'']) || rest.starts_with("\"\"") || rest.starts_with("''") {
            return;
        }
        let end = string_end(text, start);
        let known = self.known();
        let Ok(k) = self.table_of_prefix(text, n, &known, &[]) else { return };
        let wanted = dec(&n.local);
        let Some(column) = self.columns_of(k).into_iter().find(|c| c.eq_ignore_ascii_case(&wanted)) else { return };
        let iri = self.column_iri(k, &column);
        let value = text[start + 1..end.max(start + 2) - 1].to_string();
        let Some((message, labels)) = self.spelled(&iri, &column, &[value]) else { return };
        let mut p = Problem::new(message).at(text, start..end);
        let v = self.ks.read();
        if let Some(entity) = labels.first().and_then(|l| read_as(v.store, &iri).into_iter().map(|(_, e)| e).find(|e| label_of(v.store, e) == *l)) {
            p = p.fix(format!("Look for {} in any spelling", labels[0]), text, start..end, &format!("<{entity}>"));
        }
        out.push(p);
    }
}

/// An IRI with a prefix, when one fits.
fn compact(known: &[(String, String)], iri: &str) -> String {
    known
        .iter()
        .filter_map(|(p, ns)| Some((p, iri.strip_prefix(ns.as_str())?)))
        .find(|(_, local)| !local.is_empty() && local.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-')))
        .map_or_else(|| format!("<{iri}>"), |(p, local)| format!("{p}:{local}"))
}
