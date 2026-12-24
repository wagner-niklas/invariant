//! A dot after a column goes on to what the column stands for.
//!
//! ```sql
//! SELECT customer_id.name, ship_country.label, SUM(revenue) FROM orders GROUP BY ALL
//! ```
//!
//! `customer_id` holds the key of a customer, and a published relationship says so. The name is
//! one step away, as it is for `orders:customer_id/customers:name` in SPARQL. So nobody has to
//! write the join: it is written here, into the text of the query, which stays ordinary SQL that
//! can be read. Where no table goes on, the graph does: `.label`, `.entity` and any property are
//! `LABEL`, `ENTITY` and `PROPERTY` of the column.
//!
//! * What is a column in SQL stays one: names of tables come first, and only a column that leads
//!   somewhere starts a path. So nothing that worked changes.
//! * A path never adds or removes rows. The join keeps rows without a partner, and a key that is
//!   there twice ends the query instead of counting a row twice.
//! * The columns a path adds are called like the path, so they never meet a name of the query.

use crate::columns::{is_text, same};
use crate::hybrid::HybridEngine;
use crate::labels::means_something;
use crate::writing::{Draft, Known, Named, Problem, ident, named, range_of, similar};
use datafusion::sql::sqlparser::ast::{Expr, Ident, Query, Select, SelectItem, SetExpr, TableFactor, TableWithJoins, Visit, Visitor};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use invariant_core::graph::Lookup;
use invariant_core::vocab::inv;
use invariant_semantic::mapping;
use invariant_semantic::model::SourceKind;
use invariant_semantic::semantics::column_ref_from_iri;
use std::collections::{BTreeSet, HashSet};
use std::ops::{ControlFlow, Range};

/// A query to run before the main one: any row means that a path would repeat rows.
#[derive(Clone)]
pub(crate) struct Check {
    pub sql: String,
    pub problem: Problem,
}

/// A table in FROM whose columns are known.
struct Owner {
    table: Known,
    columns: Vec<String>,
    qualifier: String,
    /// Its full name.
    name: Vec<String>,
    place: Range<usize>,
    /// The first of its FROM, where a join can simply follow. Others are put in brackets.
    first: bool,
}

/// One SELECT with its FROM.
struct Part {
    /// Where it is in memory while the query is walked through.
    id: *const Select,
    owners: Vec<Owner>,
    /// What else its columns can be qualified with: subqueries and WITH.
    others: Vec<String>,
    /// Where each `*` ends, and whether something follows that belongs to it.
    stars: Vec<(usize, bool)>,
}

/// A table that a path goes through.
struct Step {
    part: usize,
    owner: usize,
    /// The path up to here, which starts the names of its columns.
    path: String,
    alias: String,
    table: Known,
    /// The key as it is compared, its name in the join, and what it has to be the same as.
    key: (String, String),
    from: String,
    fields: BTreeSet<String>,
}

struct Walk<'a> {
    engine: &'a HybridEngine,
    draft: &'a Draft,
    known: Vec<Known>,
    parts: Vec<Part>,
    /// The SELECTs around the current place, the innermost last.
    scope: Vec<usize>,
    /// Paths that are a selected column by themselves, by where they start.
    alone: HashSet<usize>,
    steps: Vec<Step>,
    checks: Vec<Check>,
    edits: Vec<(Range<usize>, String)>,
}

fn is(name: &str, i: &Ident) -> bool {
    name.trim_matches('"').eq_ignore_ascii_case(&i.value)
}

/// The column that is meant: in its own case, or in any when it is not quoted.
fn pick(columns: &[String], i: &Ident) -> Option<String> {
    if let Some(c) = columns.iter().find(|c| **c == i.value) {
        return Some(c.clone());
    }
    let mut fits = columns.iter().filter(|c| i.quote_style.is_none() && c.eq_ignore_ascii_case(&i.value));
    fits.next().filter(|_| fits.next().is_none()).cloned()
}

fn place(text: &str, all: &[Ident]) -> Range<usize> {
    match all {
        [first, .., last] => range_of(text, first.span.start, last.span.end),
        [one] => range_of(text, one.span.start, one.span.end),
        [] => 0..0,
    }
}

impl Visitor for Walk<'_> {
    type Break = Problem;

    /// ORDER BY stands outside its SELECT and reads the same tables.
    fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<Problem> {
        if let SetExpr::Select(s) = q.body.as_ref() {
            self.enter(s)
        }
        ControlFlow::Continue(())
    }
    fn post_visit_query(&mut self, q: &Query) -> ControlFlow<Problem> {
        if matches!(q.body.as_ref(), SetExpr::Select(_)) {
            self.scope.pop();
        }
        ControlFlow::Continue(())
    }
    fn pre_visit_select(&mut self, s: &Select) -> ControlFlow<Problem> {
        self.enter(s);
        ControlFlow::Continue(())
    }
    fn post_visit_select(&mut self, _: &Select) -> ControlFlow<Problem> {
        self.scope.pop();
        ControlFlow::Continue(())
    }
    fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<Problem> {
        let Expr::CompoundIdentifier(all) = e else { return ControlFlow::Continue(()) };
        match self.path(all) {
            Ok(Some(new)) => {
                self.edits.push((place(&self.draft.text, all), new));
                ControlFlow::Continue(())
            }
            Ok(None) => ControlFlow::Continue(()),
            Err(p) => ControlFlow::Break(p),
        }
    }
}

impl Walk<'_> {
    fn enter(&mut self, s: &Select) {
        let id: *const Select = s;
        let at = self.parts.iter().position(|p| p.id == id).unwrap_or_else(|| {
            let mut part = Part { id, owners: vec![], others: vec![], stars: vec![] };
            s.from.iter().for_each(|t| self.tables(t, &mut part));
            for item in &s.projection {
                match item {
                    SelectItem::Wildcard(o) => {
                        let span = o.wildcard_token.0.span;
                        let more = o.opt_exclude.is_some() || o.opt_except.is_some() || o.opt_ilike.is_some() || o.opt_replace.is_some() || o.opt_rename.is_some();
                        part.stars.push((range_of(&self.draft.text, span.start, span.end).end, more));
                    }
                    SelectItem::UnnamedExpr(Expr::CompoundIdentifier(all)) => {
                        self.alone.insert(place(&self.draft.text, all).start);
                    }
                    _ => {}
                }
            }
            self.parts.push(part);
            self.parts.len() - 1
        });
        self.scope.push(at);
    }

    fn tables(&self, t: &TableWithJoins, part: &mut Part) {
        for (n, f) in std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation)).enumerate() {
            if let TableFactor::NestedJoin { table_with_joins, alias: None } = f {
                self.tables(table_with_joins, part);
                continue;
            }
            // With new names for its columns, or only some of its rows, it is not the table any more.
            let whole = matches!(f, TableFactor::Table { alias, sample: None, version: None, .. } if alias.as_ref().is_none_or(|a| a.columns.is_empty()));
            let table = named(&self.draft.text, f).filter(|_| whole);
            match table.and_then(|n| Some((self.known.iter().find(|k| k.is(&n.parts))?.clone(), n))) {
                Some((table, named)) => {
                    part.owners.push(Owner { columns: self.engine.columns_of(&table), table, qualifier: named.qualifier, name: named.parts, place: named.range.start..named.end, first: n == 0 })
                }
                None => part.others.extend(match f {
                    TableFactor::Table { alias: Some(a), .. } | TableFactor::Derived { alias: Some(a), .. } | TableFactor::NestedJoin { alias: Some(a), .. } => Some(a.name.value.clone()),
                    TableFactor::Table { name, .. } => name.0.last().and_then(|p| p.as_ident()).map(|i| i.value.clone()),
                    _ => None,
                }),
            }
        }
    }

    fn problem(&self, message: String, all: &[Ident]) -> Problem {
        self.draft.problem(message, Some(&place(&self.draft.text, all)))
    }

    /// The table and column a path starts from, and how many of its names that takes. Nothing
    /// when these names are a column as SQL has it.
    fn start(&self, all: &[Ident]) -> Result<Option<(usize, usize, String, usize)>, Problem> {
        for &p in self.scope.iter().rev() {
            let part = &self.parts[p];
            // `schema.table.column` is no path, also where a column is called like the schema.
            let before = &all[..all.len() - 1];
            let named = |o: &Owner| o.name.len() >= before.len() && o.name[o.name.len() - before.len()..].iter().zip(before).all(|(n, i)| is(n, i));
            if part.others.iter().any(|q| is(q, &all[0])) || part.owners.iter().any(named) {
                return Ok(None);
            }
            if let Some(o) = part.owners.iter().position(|o| is(&o.qualifier, &all[0])) {
                return Ok(all.get(1).filter(|_| all.len() > 2).and_then(|i| pick(&part.owners[o].columns, i)).map(|c| (p, o, c, 2)));
            }
            let found: Vec<(usize, String)> = part.owners.iter().enumerate().filter_map(|(n, o)| Some((n, pick(&o.columns, &all[0])?))).collect();
            match &found[..] {
                [] => {}
                [(o, c)] => return Ok(Some((p, *o, c.clone(), 1))),
                many => {
                    let mut problem = self.problem(format!("Several tables here have a column {}. Say which one.", all[0].value), all);
                    let at = place(&self.draft.text, all);
                    for (o, _) in many {
                        let q = &part.owners[*o].qualifier;
                        problem = self.draft.fix(problem, format!("Use {q}.{}", all[0].value), &at, &format!("{q}.{}", &self.draft.text[at.clone()]));
                    }
                    return Err(problem);
                }
            }
        }
        Ok(None)
    }

    /// What a path stands for in SQL. Nothing when it is no path.
    fn path(&mut self, all: &[Ident]) -> Result<Option<String>, Problem> {
        let Some((part, owner, mut column, used)) = self.start(all)? else { return Ok(None) };
        let o = &self.parts[part].owners[owner];
        let mut table = o.table.clone();
        let mut sql = format!("{}.{}", o.qualifier, ident(&column));
        let qualifier = o.qualifier.trim_matches('"').to_string();
        // With its table only where the same path could start in two.
        let shared = self.parts[part].owners.iter().filter(|o| o.columns.contains(&column)).count() > 1;
        let mut path = if shared { format!("{qualifier}.{column}") } else { column.clone() };
        let mut way = format!("{qualifier}.{column}");
        for (n, next) in all.iter().enumerate().skip(used) {
            let iri = self.engine.column_iri(&table, &column);
            let to = self.leads_to(&iri);
            let mut found: Vec<(Known, String, bool, String)> = to.iter().filter_map(|(k, key, near)| Some((k.clone(), key.clone(), *near, pick(&self.engine.columns_of(k), next)?))).collect();
            if found.len() > 1 {
                return Err(self
                    .problem(format!("{column} leads to {}, and each has a column {}. Join the one you mean.", found.iter().map(|f| f.0.name()).collect::<Vec<_>>().join(" and "), next.value), all));
            }
            if let Some((next_table, key, near, field)) = found.pop() {
                sql = self.step((part, owner), (&path, &way), (&table, &column, &sql), (&next_table, &key, near), &field);
                (path, way) = (format!("{path}.{field}"), format!("{way}.{field}"));
                (table, column) = (next_table, field);
                continue;
            }
            // What the column of a view repeats is only known when the view is planned.
            let means = matches!(table, Known::View(_)) || means_something(self.engine.ks.read().store, &iri);
            if n + 1 == all.len() && means {
                let call = match next.value.to_lowercase().as_str() {
                    word @ ("label" | "entity") => format!("{}({sql})", word.to_uppercase()),
                    _ => format!("PROPERTY({sql}, '{}')", next.value.replace('\'', "''")),
                };
                let name = ident(&format!("{path}.{}", next.value));
                return Ok(Some(if self.alone.contains(&place(&self.draft.text, all).start) { format!("{call} AS {name}") } else { call }));
            }
            // A column with fields of its own.
            let nested = |t: String| ["struct", "row", "record", "map", "json", "object", "variant", "list", "array", "["].iter().any(|k| t.to_lowercase().contains(k));
            if to.is_empty() && !means && n == used && self.engine.ks.read().store.text(&iri, inv::DATA_TYPE).is_none_or(nested) {
                return Ok(None);
            }
            return Err(self.nowhere(all, n, &column, &to, means));
        }
        Ok(Some(sql))
    }

    fn nowhere(&self, all: &[Ident], n: usize, column: &str, to: &[(Known, String, bool)], means: bool) -> Problem {
        let next = &all[n];
        let mut p = self.problem(
            match to {
                [] if means => format!("{column} leads to an entry of the graph, and what is known about it has no further columns."),
                [] => format!("{column} leads nowhere yet, so there is no {} behind it. Confirm its relationship to another table under Knowledge, or switch on matching for its values.", next.value),
                to => format!("{column} leads to {}, which has no column {}.", to.iter().map(|t| t.0.name()).collect::<Vec<_>>().join(" and "), next.value),
            },
            all,
        );
        let at = place(&self.draft.text, &all[n..=n]);
        let columns: Vec<String> = to.iter().flat_map(|t| self.engine.columns_of(&t.0)).collect();
        for c in similar(&next.value, columns.iter().map(String::as_str), 3) {
            p = self.draft.fix(p, format!("Use {c}"), &at, &ident(c));
        }
        p
    }

    /// The tables a column refers to: the key there, and whether it may be written differently.
    fn leads_to(&self, iri: &str) -> Vec<(Known, String, bool)> {
        let v = self.engine.ks.read();
        let padded = mapping::padded_targets(v.store, iri);
        let to = mapping::targets(v.store, iri);
        to.into_iter()
            .filter_map(|t| {
                let c = column_ref_from_iri(&self.engine.ks.iris, &t)?;
                let k = Known::Table(c.table);
                self.known.contains(&k).then(|| (k, c.column, padded.contains(&t)))
            })
            .collect()
    }

    /// Goes through one table and returns the column there.
    fn step(&mut self, (part, owner): (usize, usize), (path, way): (&str, &str), (table, column, sql): (&Known, &str, &str), (to, key, padded): (&Known, &str, bool), field: &str) -> String {
        let name = format!("{path}.{field}");
        if let Some(s) = self.steps.iter_mut().find(|s| s.part == part && s.owner == owner && s.path == path && s.table == *to) {
            s.fields.insert(field.into());
            return format!("{}.{}", ident(&s.alias), ident(&name));
        }
        let kind = |k: &Known, c: &str| self.engine.ks.read().store.text(&self.engine.column_iri(k, c), inv::DATA_TYPE).is_some_and(|t| is_text(&t));
        let source = |k: &Known| if let Known::Table(t) = k { Some(t.source.clone()) } else { None };
        let (from, compared) = same((sql, kind(table, column)), (&ident(key), kind(to, key)), !padded && source(table) == source(to));
        let plain = compared == ident(key);
        if !(plain && self.is_kept_unique(to, key)) {
            let said = format!("{} has several rows with one {key}, so {path} does not say which one is meant.", to.name());
            let sql = format!("SELECT 1 FROM (SELECT {compared} AS k FROM {}) AS t WHERE k IS NOT NULL GROUP BY k HAVING COUNT(*) > 1 LIMIT 1", to.sql());
            if !self.checks.iter().any(|c| c.sql == sql) {
                self.checks.push(Check { sql, problem: Problem::new(said) });
            }
        }
        let key = (compared, format!("{path}.{key}{}", if plain { "" } else { " as compared" }));
        self.steps.push(Step { part, owner, path: path.into(), alias: way.into(), table: to.clone(), key, from, fields: BTreeSet::from([field.to_string()]) });
        format!("{}.{}", ident(way), ident(&name))
    }

    /// Whether the database itself refuses a second row with this key. Files and warehouses only
    /// say what their key is.
    fn is_kept_unique(&self, k: &Known, key: &str) -> bool {
        let Known::Table(t) = k else { return false };
        if !self.engine.source(&t.source).is_some_and(|s| matches!(s.config().kind, SourceKind::Postgres | SourceKind::MySql | SourceKind::SqlServer | SourceKind::Sqlite)) {
            return false;
        }
        let v = self.engine.ks.read();
        let keys: Vec<String> = self.engine.columns_of(k).into_iter().filter(|c| v.store.text(&self.engine.column_iri(k, c), inv::PRIMARY_KEY).as_deref() == Some("true")).collect();
        keys == [key]
    }

    /// Writes the joins, and keeps what they add out of every `*`.
    fn joins(&mut self) -> Result<(), Problem> {
        for (p, part) in self.parts.iter().enumerate() {
            let mut added: Vec<String> = vec![];
            for (o, owner) in part.owners.iter().enumerate() {
                let mut text = String::new();
                for s in self.steps.iter().filter(|s| (s.part, s.owner) == (p, o)) {
                    let mut columns = vec![format!("{} AS {}", s.key.0, ident(&s.key.1))];
                    added.push(ident(&s.key.1));
                    for name in s.fields.iter().map(|f| (f, format!("{}.{f}", s.path))).filter(|(_, n)| *n != s.key.1).map(|(f, n)| (ident(f), ident(&n))) {
                        columns.push(format!("{} AS {}", name.0, name.1));
                        added.push(name.1);
                    }
                    text += &format!("\nLEFT JOIN (SELECT {} FROM {}) AS {alias} ON {} = {alias}.{}", columns.join(", "), s.table.sql(), s.from, ident(&s.key.1), alias = ident(&s.alias));
                }
                if text.is_empty() {
                    continue;
                }
                if !owner.first {
                    self.edits.push((owner.place.start..owner.place.start, "(".into()));
                    text.push(')');
                }
                self.edits.push((owner.place.end..owner.place.end, text));
            }
            for (end, more) in part.stars.iter().filter(|_| !added.is_empty()) {
                if *more {
                    return Err(self.draft.problem("Name the columns here: a path does not go together with * and what follows it.", Some(&(end - 1..*end))));
                }
                self.edits.push((*end..*end, format!(" EXCLUDE ({})", added.join(", "))));
            }
        }
        Ok(())
    }
}

impl HybridEngine {
    /// Paths from the tables of a query to a column of this name, one step away.
    pub(crate) fn paths_to(&self, tables: &[Named], column: &str) -> Vec<String> {
        let known = self.known();
        let v = self.ks.read();
        let mut out = vec![];
        for n in tables {
            let Some(k) = known.iter().find(|k| k.is(&n.parts)) else { continue };
            for own in self.columns_of(k) {
                for to in mapping::targets(v.store, &self.column_iri(k, &own)) {
                    let Some(t) = column_ref_from_iri(&self.ks.iris, &to).map(|c| Known::Table(c.table)).filter(|t| known.contains(t)) else { continue };
                    let Some(c) = self.columns_of(&t).into_iter().find(|c| c.eq_ignore_ascii_case(column)) else { continue };
                    out.push(if tables.len() > 1 { format!("{}.{}.{}", n.qualifier, ident(&own), ident(&c)) } else { format!("{}.{}", ident(&own), ident(&c)) });
                }
            }
        }
        out
    }

    /// Writes every path of a query as SQL.
    pub(crate) fn follow(&self, draft: &mut Draft) -> Result<(), Problem> {
        let Ok(statements) = Parser::parse_sql(&GenericDialect {}, &draft.text) else { return Ok(()) };
        let mut walk = Walk { engine: self, draft, known: self.known(), parts: vec![], scope: vec![], alone: HashSet::new(), steps: vec![], checks: vec![], edits: vec![] };
        if let ControlFlow::Break(p) = statements.visit(&mut walk) {
            return Err(p);
        }
        walk.joins()?;
        let Walk { mut edits, checks, .. } = walk;
        // From the end, so that places before it stay right.
        edits.sort_by_key(|e| std::cmp::Reverse(e.0.start));
        edits.into_iter().for_each(|(at, with)| draft.replace(at, &with));
        draft.checks.extend(checks);
        Ok(())
    }
}
