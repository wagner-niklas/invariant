//! SQL the way people write it.
//!
//! * A table may be named by its last part when only one table is called so, and names may be
//!   written in any case. The names are completed in the text, so what runs is still exact.
//! * What cannot be understood is explained: where it is, what is wrong, and corrections to
//!   choose from. No model takes part. A correction is worked out from the tables that exist
//!   and, where it changes the shape of the query, checked by planning it.

use crate::hybrid::{HybridEngine, Params};
use anyhow::{Result, anyhow};
use datafusion::common::tree_node::TreeNodeRecursion;
use datafusion::common::utils::datafusion_strsim::normalized_levenshtein;
use datafusion::common::{Column, DataFusionError, SchemaError};
use datafusion::logical_expr::LogicalPlan;
use datafusion::sql::sqlparser::ast::{ObjectName, Query, TableFactor, Visit, Visitor};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use datafusion::sql::sqlparser::tokenizer::{Location, Token, TokenWithSpan, Tokenizer};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{TableRef, dct, inv, rdfs};
use invariant_core::when::{self, When};
use invariant_semantic::mapping;
use invariant_semantic::semantics::column_ref_from_iri;
use serde::Serialize;
use std::collections::{BTreeSet, HashSet};
use std::ops::{ControlFlow, Range};

/// Why a query cannot run, where, and what would help.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Problem {
    pub message: String,
    /// The part of the query this is about, in UTF-16 units as an editor counts.
    pub range: Option<Range<usize>>,
    pub fixes: Vec<Fix>,
}

/// The whole query after one correction.
#[derive(Clone, Debug, Serialize)]
pub struct Fix {
    pub title: String,
    pub query: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Problem {}

impl Problem {
    pub fn new(message: impl Into<String>) -> Self {
        Problem { message: message.into(), ..Default::default() }
    }
    pub fn at(mut self, text: &str, range: Range<usize>) -> Self {
        let units = |to: usize| text.get(..to).unwrap_or(text).encode_utf16().count();
        self.range = Some(units(range.start)..units(range.end));
        self
    }
    /// The same query with one part replaced.
    pub fn fix(mut self, title: impl Into<String>, text: &str, range: Range<usize>, with: &str) -> Self {
        let query = format!("{}{with}{}", &text[..range.start], &text[range.end..]);
        if !self.fixes.iter().any(|f| f.query == query) {
            self.fixes.push(Fix { title: title.into(), query });
        }
        self
    }
}

const RESERVED: &str = " all and any as asc between by case cast check column constraint create cross current_date current_time current_timestamp current_user default desc distinct do drop else end except exists false fetch filter for foreign from full grant group having in inner insert intersect interval into is join leading left like limit natural not null offset on or order outer over partition primary references right select set some table then to trailing true union unique update user using values when where window with year month day hour minute second ";

/// A name as SQL reads it: quoted only where it has to be.
pub fn ident(name: &str) -> String {
    let plain = name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain && !RESERVED.contains(&format!(" {name} ")) { name.to_string() } else { format!("\"{}\"", name.replace('"', "\"\"")) }
}

pub fn table_sql(t: &TableRef) -> String {
    [&t.source, &t.schema, &t.table].map(|p| ident(p)).join(".")
}

/// Names that could be meant, the closest first.
pub fn similar<'a>(name: &str, known: impl IntoIterator<Item = &'a str>, most: usize) -> Vec<&'a str> {
    let plain = |s: &str| s.to_lowercase().replace(['_', ' ', '-'], "");
    let wanted = plain(name);
    let mut found: Vec<(f64, &str)> = known
        .into_iter()
        .map(|k| {
            let p = plain(k);
            let part = wanted.len() > 2 && p.len() > 2 && (p.contains(&wanted) || wanted.contains(&p));
            (normalized_levenshtein(&wanted, &p).max(if part { 0.7 } else { 0.0 }), k)
        })
        .filter(|(score, _)| *score >= 0.6)
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    found.dedup_by(|a, b| a.1 == b.1);
    found.into_iter().take(most).map(|(_, k)| k).collect()
}

/// A query while its names are completed. Places in it can be found again in what was written.
pub(crate) struct Draft {
    written: String,
    pub text: String,
    /// Each change: where it began, how long the text was there and is now.
    changes: Vec<(usize, usize, usize)>,
    /// What has to hold before it runs, see [`crate::paths`].
    pub checks: Vec<crate::paths::Check>,
}

impl Draft {
    pub fn new(sql: &str) -> Self {
        let mut d = Draft { written: sql.to_string(), text: sql.to_string(), changes: vec![], checks: vec![] };
        d.read_times();
        d
    }
    /// `orders VERSION AS OF 3` and `orders TIMESTAMP AS OF '2026-12-01'`, also with FOR before it,
    /// become a name with the state in it (see [`when`]). It goes on being called `orders`.
    fn read_times(&mut self) {
        let all = tokens(&self.text);
        let mut found = vec![];
        for i in 1..all.len() {
            let kind = &all[i].0;
            if !is_word(kind, &["version", "timestamp", "system_version", "system_time"])
                || !all.get(i + 1).is_some_and(|t| is_word(&t.0, &["as"]))
                || !all.get(i + 2).is_some_and(|t| is_word(&t.0, &["of"]))
            {
                continue;
            }
            // TIMESTAMP AS OF TIMESTAMP '...' says it twice.
            let value = if all.get(i + 3).is_some_and(|t| is_word(&t.0, &["timestamp", "date"])) { i + 4 } else { i + 3 };
            let when = match all.get(value).map(|t| &t.0) {
                Some(Token::Number(n, _)) if is_word(kind, &["version", "system_version"]) => n.parse().ok().map(When::Version),
                Some(Token::SingleQuotedString(s)) if is_word(kind, &["timestamp", "system_time"]) => When::time(s),
                _ => None,
            };
            let name = if is_word(&all[i - 1].0, &["for"]) { i.checked_sub(2) } else { Some(i - 1) };
            let (Some(when), Some((Token::Word(w), at))) = (when, name.and_then(|n| all.get(n))) else { continue };
            let table = if w.quote_style.is_some() { w.value.clone() } else { w.value.to_lowercase() };
            let named = matches!(all.get(value + 1), Some((Token::Word(w), _)) if w.quote_style.is_some() || w.value.eq_ignore_ascii_case("as") || !RESERVED.contains(&format!(" {} ", w.value.to_lowercase())));
            let own = if named { String::new() } else { format!(" AS {}", ident(&table)) };
            found.push((at.start..all[value].1.end, format!("{}{own}", ident(&when.of(&table)))));
        }
        for (range, with) in found.into_iter().rev() {
            self.replace(range, &with);
        }
    }
    pub(crate) fn replace(&mut self, range: Range<usize>, with: &str) {
        self.changes.push((range.start, range.len(), with.len()));
        self.text.replace_range(range, with);
    }
    fn before(&self, range: &Range<usize>) -> Range<usize> {
        let back = |mut at: usize, end: bool| {
            for (start, old, new) in self.changes.iter().rev() {
                if at >= start + new && (at > *start || *new == 0) {
                    at = at - new + old;
                } else if at > *start {
                    at = if end { start + old } else { *start };
                }
            }
            at.min(self.written.len())
        };
        let start = back(range.start, false);
        start..back(range.end, true).max(start)
    }
    pub(crate) fn problem(&self, message: impl Into<String>, range: Option<&Range<usize>>) -> Problem {
        let p = Problem::new(message);
        match range {
            Some(r) => p.at(&self.written, self.before(r)),
            None => p,
        }
    }
    pub(crate) fn fix(&self, p: Problem, title: impl Into<String>, range: &Range<usize>, with: &str) -> Problem {
        p.fix(title, &self.written, self.before(range), with)
    }
}

fn offset(text: &str, line: u64, column: u64) -> usize {
    let mut start = 0;
    for _ in 1..line.max(1) {
        start = text[start..].find('\n').map_or(text.len(), |n| start + n + 1);
    }
    text[start..].char_indices().nth(column.saturating_sub(1) as usize).map_or(text.len(), |(n, _)| start + n)
}

pub(crate) fn range_of(text: &str, start: Location, end: Location) -> Range<usize> {
    let from = offset(text, start.line, start.column);
    from..offset(text, end.line, end.column).max(from)
}

/// The words and signs of a query with their places, without blanks and comments.
fn tokens(text: &str) -> Vec<(Token, Range<usize>)> {
    let all: Vec<TokenWithSpan> = Tokenizer::new(&GenericDialect {}, text).tokenize_with_location().unwrap_or_default();
    all.into_iter()
        .filter(|t| !matches!(t.token, Token::Whitespace(_) | Token::EOF))
        .map(|t| {
            let r = range_of(text, t.span.start, t.span.end);
            (t.token, r)
        })
        .collect()
}

/// Names written `$name`, in the order they appear. In SPARQL `$x` and `?x` are one variable;
/// it asks for a value when it is only written with `$`.
pub fn params_of(language: &str, text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut i = 0;
    let name = |from: usize| -> String { text[from..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect() };
    let mut plain = HashSet::new();
    while let Some(c) = text[i..].chars().next() {
        match c {
            '\'' | '"' => {
                let end = crate::tables::string_end(text, i);
                // The other language, written inside this one.
                let (table, other) = if language == "sql" { ("SPARQL_TABLE", "sparql") } else { ("SQL_TABLE", "sql") };
                let before = text[..i].trim_end().strip_suffix('(').map(str::trim_end);
                if before.is_some_and(|b| b.len() >= table.len() && b.is_char_boundary(b.len() - table.len()) && b[b.len() - table.len()..].eq_ignore_ascii_case(table)) {
                    for n in params_of(other, text[i..end].trim_matches(c)) {
                        if !out.contains(&n) {
                            out.push(n);
                        }
                    }
                }
                i = end;
                continue;
            }
            '$' => {
                let n = name(i + 1);
                if n.starts_with(|c: char| c.is_alphabetic() || c == '_') && !out.contains(&n) {
                    out.push(n);
                }
            }
            '?' if language == "sparql" => {
                plain.insert(name(i + 1));
            }
            '#' if language == "sparql" => {
                i += text[i..].find('\n').unwrap_or(text.len() - i);
                continue;
            }
            '-' if language == "sql" && text[i..].starts_with("--") => {
                i += text[i..].find('\n').unwrap_or(text.len() - i);
                continue;
            }
            '<' if language == "sparql" => {
                if let Some(n) = text[i + 1..].find(|c: char| c == '>' || c.is_whitespace()).filter(|n| text[i + 1 + n..].starts_with('>')) {
                    i += n + 2;
                    continue;
                }
            }
            _ => {}
        }
        i += c.len_utf8();
    }
    out.retain(|n| !plain.contains(n));
    out
}

fn is_word(t: &Token, words: &[&str]) -> bool {
    matches!(t, Token::Word(w) if w.quote_style.is_none() && words.iter().any(|k| w.value.eq_ignore_ascii_case(k)))
}

/// A table or view that can be queried.
#[derive(Clone, Debug, PartialEq)]
pub enum Known {
    Table(TableRef),
    View(String),
}

impl Known {
    pub fn sql(&self) -> String {
        match self {
            Known::Table(t) => table_sql(t),
            Known::View(v) => format!("views.{}", ident(v)),
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Known::Table(t) => &t.table,
            Known::View(v) => v,
        }
    }
    /// Whether this is its full name as the engine reads it.
    pub fn is(&self, parts: &[String]) -> bool {
        let paths = self.paths();
        paths[0] == parts || matches!(self, Known::View(_)) && paths[1] == parts
    }
    /// The ways to write it in full. Databricks people write catalog.schema.table.
    fn paths(&self) -> Vec<Vec<&str>> {
        match self {
            Known::Table(t) => vec![vec![&t.source, &t.schema, &t.table], vec![&t.source, &t.catalog, &t.schema, &t.table]],
            Known::View(v) => vec![vec!["views", v], vec!["invariant", "views", v]],
        }
    }
}

/// A table named in FROM or JOIN.
pub struct Named {
    /// Its name without the state that is meant.
    pub parts: Vec<String>,
    pub when: Option<When>,
    pub range: Range<usize>,
    /// How its columns are qualified, and where the table with its alias ends.
    pub qualifier: String,
    pub end: usize,
}

/// The table that a part of FROM names, if it names one.
pub(crate) fn named(text: &str, t: &TableFactor) -> Option<Named> {
    let TableFactor::Table { name: ObjectName(parts), alias, args: None, .. } = t else { return None };
    let idents = parts.iter().map(|p| p.as_ident()).collect::<Option<Vec<_>>>()?;
    let (first, last) = (idents.first()?, idents.last()?);
    let range = range_of(text, first.span.start, last.span.end);
    let end = alias.as_ref().map_or(range.end, |a| range_of(text, a.name.span.start, a.name.span.end).end);
    let read = |i: &datafusion::sql::sqlparser::ast::Ident| if i.quote_style.is_some() { i.value.clone() } else { i.value.to_lowercase() };
    let qualifier = alias.as_ref().map_or_else(|| ident(&read(last)), |a| ident(&read(&a.name)));
    let mut parts: Vec<String> = idents.into_iter().map(read).collect();
    let mut time = None;
    if let Some(last) = parts.last_mut() {
        let (table, when) = when::split(last);
        (time, *last) = (when, table.to_string());
    }
    Some(Named { qualifier, parts, when: time, range, end })
}

pub fn named_tables(text: &str) -> Vec<Named> {
    struct Find<'a> {
        text: &'a str,
        found: Vec<Named>,
        with: HashSet<String>,
    }
    impl Visitor for Find<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
            self.with.extend(q.with.iter().flat_map(|w| &w.cte_tables).map(|c| c.alias.name.value.to_lowercase()));
            ControlFlow::Continue(())
        }
        fn pre_visit_table_factor(&mut self, t: &TableFactor) -> ControlFlow<()> {
            self.found.extend(named(self.text, t));
            ControlFlow::Continue(())
        }
    }
    let Ok(statements) = Parser::parse_sql(&GenericDialect {}, text) else { return vec![] };
    let mut find = Find { text, found: vec![], with: HashSet::new() };
    let _ = statements.visit(&mut find);
    let Find { mut found, with, .. } = find;
    found.retain(|n| !(n.parts.len() == 1 && with.contains(&n.parts[0].to_lowercase())));
    found
}

/// What other databases call a function that is named differently here.
const FUNCTIONS: &[(&str, &str)] = &[
    ("ifnull", "coalesce"),
    ("isnull", "coalesce"),
    ("len", "length"),
    ("getdate", "now"),
    ("sysdate", "now"),
    ("current_datetime", "now"),
    ("charindex", "strpos"),
    ("locate", "strpos"),
    ("ucase", "upper"),
    ("lcase", "lower"),
    ("group_concat", "string_agg"),
    ("listagg", "string_agg"),
    ("substring_index", "split_part"),
    ("countif", "count_if"),
    ("any", "any_value"),
    ("rand", "random"),
    ("dateadd", "date_add"),
    ("datetrunc", "date_trunc"),
    ("datepart", "date_part"),
    ("date_format", "to_char"),
    ("meaning", "label"),
];

const KEYWORDS: &[&str] = &[
    "SELECT", "DISTINCT", "FROM", "WHERE", "GROUP", "ORDER", "BY", "HAVING", "LIMIT", "JOIN", "LEFT", "RIGHT", "INNER", "ON", "AS", "AND", "OR", "BETWEEN", "LIKE", "UNION", "WITH", "CASE", "WHEN",
    "THEN", "ELSE", "END",
];

/// Where a GROUP BY belongs in the outermost query, or where the one that is there has its
/// columns. Nothing for a UNION, whose parts each have their own.
fn group_place(text: &str) -> Option<(Range<usize>, bool)> {
    let (mut depth, mut from, mut group) = (0, false, None);
    let all = tokens(text);
    for (i, (t, _)) in all.iter().enumerate() {
        match t {
            Token::LParen => depth += 1,
            Token::RParen => depth -= 1,
            _ if depth > 0 => {}
            t if is_word(t, &["union", "except", "intersect"]) => return None,
            t if is_word(t, &["from"]) => from = true,
            t if from && is_word(t, &["group"]) => group = all.get(i + 1).map(|b| b.1.end),
            t if from && (is_word(t, &["having", "qualify", "window", "order", "limit", "offset", "fetch"]) || matches!(t, Token::SemiColon)) => {
                let end = all[i - 1].1.end;
                return Some((group.map_or(end..end, |g| g..end), group.is_some()));
            }
            _ => {}
        }
    }
    let end = all.last()?.1.end;
    from.then(|| (group.map_or(end..end, |g| g..end), group.is_some()))
}

fn data_error(e: &anyhow::Error) -> Option<&DataFusionError> {
    let mut e = e.downcast_ref::<DataFusionError>()?;
    while let DataFusionError::Collection(all) = e {
        e = all.first()?;
    }
    Some(e)
}

/// What the library says, without the names of its own parts.
fn plain(message: &str) -> String {
    let mut m = message.trim();
    for start in [
        "Error during planning: ",
        "Schema error: ",
        "SQL error: ",
        "SQL syntax error: ",
        "sql parser error: ",
        "External error: ",
        "Execution error: ",
        "This feature is not implemented: ",
        "type_coercion\ncaused by\n",
        "Diagnostic error: ",
    ]
    .iter()
    .cycle()
    .take(20)
    {
        m = m.strip_prefix(start).unwrap_or(m).trim_start();
    }
    m.to_string()
}

fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => a.clone(),
        [a @ .., b] => format!("{} and {b}", a.join(", ")),
    }
}

impl HybridEngine {
    /// Every selected table and published view.
    pub fn known(&self) -> Vec<Known> {
        let mut all: Vec<Known> = self
            .sources
            .read()
            .iter()
            .flat_map(|(id, (_, schemas))| {
                schemas.iter().flat_map(move |(k, tables)| {
                    let (catalog, schema) = k.split_once('\u{1f}').unwrap_or(("", k));
                    tables.iter().map(move |t| Known::Table(TableRef::new(id, catalog, schema, t)))
                })
            })
            .collect();
        let v = self.ks.read();
        all.extend(invariant_semantic::views::list(v.store, &self.ks.iris).into_iter().map(|v| Known::View(v.name)));
        all
    }

    /// Completes the names of tables. Fails when a name fits none or several.
    pub(crate) fn complete_tables(&self, draft: &mut Draft) -> Result<(), Problem> {
        let mut named = named_tables(&draft.text);
        // From the end, so that places before it stay right.
        named.sort_by_key(|n| std::cmp::Reverse(n.range.start));
        if named.is_empty() {
            return Ok(());
        }
        let known = self.known();
        for n in named {
            if n.parts.iter().any(|p| p == "information_schema") || known.iter().any(|k| k.is(&n.parts) && (n.when.is_none() || matches!(k, Known::Table(_)))) {
                continue;
            }
            let fits = |k: &&Known, exact: bool| {
                k.paths().iter().any(|p| p.len() >= n.parts.len() && p[p.len() - n.parts.len()..].iter().zip(&n.parts).all(|(a, b)| if exact { a == b } else { a.eq_ignore_ascii_case(b) }))
            };
            let mut found: Vec<&Known> = known.iter().filter(|k| fits(k, false)).collect();
            if found.len() > 1 && found.iter().any(|k| fits(k, true)) {
                found.retain(|k| fits(k, true));
            }
            let name = n.parts.join(".");
            let sql = |k: &Known| match (k, n.when) {
                (Known::Table(t), Some(w)) => table_sql(&TableRef { table: w.of(&t.table), ..t.clone() }),
                _ => k.sql(),
            };
            match found.as_slice() {
                [Known::View(v)] if n.when.is_some() => return Err(draft.problem(format!("views.{v} is a view and has no earlier states. Name the state at the tables inside it."), Some(&n.range))),
                [one] => draft.replace(n.range, &sql(one)),
                [] => {
                    let last = n.parts.last().map(String::as_str).unwrap_or_default();
                    let close = similar(last, known.iter().map(Known::name), 3);
                    let message =
                        if known.is_empty() { format!("There is no table called {name}. Connect a source and select its tables first.") } else { format!("There is no table or view called {name}.") };
                    let mut p = draft.problem(message, Some(&n.range));
                    for k in close.iter().flat_map(|c| known.iter().filter(move |k| k.name() == *c)).take(4) {
                        p = draft.fix(p, format!("Use {}", sql(k)), &n.range, &sql(k));
                    }
                    return Err(p);
                }
                many => {
                    let mut p = draft.problem(format!("{name} could be {} tables. Say which one.", many.len()), Some(&n.range));
                    for k in many.iter().take(6) {
                        p = draft.fix(p, format!("Use {}", sql(k)), &n.range, &sql(k));
                    }
                    return Err(p);
                }
            }
        }
        Ok(())
    }

    /// Writes a column in its own case after planning did not find it. False when that is not
    /// what is wrong.
    pub(crate) fn repair(&self, draft: &mut Draft, e: &anyhow::Error) -> bool {
        let Some((field, valid, range)) = not_found(&draft.text, e) else { return false };
        let same_table = |v: &Column| field.relation.as_ref().is_none_or(|r| v.relation.as_ref().is_some_and(|t| t.table().eq_ignore_ascii_case(r.table())));
        let mut fits: Vec<&Column> = valid.iter().filter(|v| v.name.eq_ignore_ascii_case(&field.name) && same_table(v)).collect();
        if fits.iter().any(|v| v.name == field.name) {
            fits.retain(|v| v.name == field.name);
        }
        let names: BTreeSet<&str> = fits.iter().map(|v| v.name.as_str()).collect();
        let new = match (fits.first(), names.len()) {
            (Some(right), 1) => match (&field.relation, &right.relation) {
                (Some(_), Some(t)) => format!("{}.{}", ident(t.table()), ident(&right.name)),
                _ => ident(&right.name),
            },
            (None, _) => match self.outer(&draft.text, &field) {
                Some(new) => new,
                None => return false,
            },
            _ => return false,
        };
        let places = match range {
            Some(r) => vec![r],
            // Some clauses do not say where they are; the name does.
            None => {
                tokens(&draft.text).into_iter().rev().filter(|(t, _)| matches!(t, Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case(&field.name))).map(|(_, r)| r).collect()
            }
        };
        let mut changed = false;
        for r in places {
            if draft.text[r.clone()] != new {
                draft.replace(r, &new);
                changed = true;
            }
        }
        changed
    }

    /// A column that a subquery reads from the query around it, which planning does not list.
    fn outer(&self, text: &str, field: &Column) -> Option<String> {
        let known = self.known();
        let mut found = BTreeSet::new();
        for n in named_tables(text) {
            let plain = n.qualifier.trim_matches('"').to_string();
            if field.relation.as_ref().is_some_and(|r| !r.table().eq_ignore_ascii_case(&plain)) {
                continue;
            }
            let columns = known.iter().find(|k| k.is(&n.parts)).map(|k| self.columns_of(k)).unwrap_or_default();
            found.extend(columns.into_iter().filter(|c| c.eq_ignore_ascii_case(&field.name)).map(|c| if field.relation.is_some() { format!("{}.{}", n.qualifier, ident(&c)) } else { ident(&c) }));
        }
        found.pop_first().filter(|_| found.is_empty())
    }

    /// The published columns of a table or view.
    pub(crate) fn columns_of(&self, k: &Known) -> Vec<String> {
        let v = self.ks.read();
        match k {
            Known::Table(t) => {
                let mut all: Vec<(i64, String)> = v
                    .store
                    .subjects(dct::IS_PART_OF, self.ks.iris.table(t).as_str())
                    .iter()
                    .filter_map(|c| Some((v.store.text(c, inv::ORDINAL).and_then(|n| n.parse().ok()).unwrap_or(0), v.store.text(c, rdfs::LABEL)?)))
                    .collect();
                all.sort();
                all.into_iter().map(|(_, c)| c).collect()
            }
            Known::View(name) => {
                invariant_semantic::views::list(v.store, &self.ks.iris).into_iter().find(|x| x.name == *name).map(|x| x.columns.into_iter().map(|c| c.name).collect()).unwrap_or_default()
            }
        }
    }

    /// Says what is wrong with a query in words that help, with corrections to choose from.
    pub(crate) async fn explain(&self, draft: &Draft, e: anyhow::Error, params: &Params) -> anyhow::Error {
        let e = match e.downcast::<Problem>() {
            Ok(p) => return p.into(),
            Err(e) => e,
        };
        let problem = if let Some((field, valid, range)) = not_found(&draft.text, &e) {
            self.unknown_column(draft, &field, &valid, range)
        } else {
            let Some(d) = data_error(&e) else { return e };
            let range = d
                .diagnostic()
                .and_then(|d| d.span)
                .map(|s| range_of(&draft.text, Location { line: s.start.line, column: s.start.column }, Location { line: s.end.line, column: s.end.column }))
                .filter(|r| !r.is_empty());
            let message = plain(&d.to_string());
            if message.contains("GROUP BY clause") || message.contains("must be part of an aggregate") {
                self.not_grouped(draft, range, params).await
            } else if let Some(name) = message.strip_prefix("Invalid function '").and_then(|m| m.split('\'').next()) {
                unknown_function(draft, name, &message)
            } else if let Some(name) = message.strip_prefix("Ambiguous reference to unqualified field ") {
                self.ambiguous(draft, name.trim())
            } else {
                draft.problem(message, range.as_ref())
            }
        };
        problem.into()
    }

    fn unknown_column(&self, draft: &Draft, field: &Column, valid: &[Column], range: Option<Range<usize>>) -> Problem {
        let quoted = range.as_ref().is_some_and(|r| draft.text[r.clone()].starts_with('"'));
        let within: Vec<&Column> = match &field.relation {
            Some(r) => valid.iter().filter(|v| v.relation.as_ref().is_some_and(|t| t.table().eq_ignore_ascii_case(r.table()))).collect(),
            None => valid.iter().collect(),
        };
        let mut tables: Vec<String> = within.iter().filter_map(|v| v.relation.as_ref().map(|t| t.table().to_string())).collect();
        tables.dedup();
        let named = named_tables(&draft.text);
        if let Some(c) = self.closed(&field.name, &named.iter().filter_map(|n| n.parts.last().cloned()).collect::<Vec<_>>()) {
            return draft.problem(format!("{c} holds a secret, which this sign-in may not read. An administrator can change who may read the column under Data, Names."), range.as_ref());
        }
        let mut p = draft.problem(
            match &field.relation {
                Some(r) if within.is_empty() => format!("{r} is not one of the tables of this query."),
                _ if tables.is_empty() => format!("There is no column {}.", field.name),
                _ => format!("There is no column {} in {}.", field.name, list(&tables)),
            },
            range.as_ref(),
        );
        let Some(range) = range else { return p };
        if quoted && field.relation.is_none() {
            p = draft.fix(p, "Read it as text, in single quotes", &range, &format!("'{}'", field.name.replace('\'', "''")));
        }
        for name in similar(&field.name, within.iter().map(|v| v.name.as_str()), 3) {
            let with = match &field.relation {
                Some(r) => format!("{}.{}", ident(r.table()), ident(name)),
                None => ident(name),
            };
            p = draft.fix(p, format!("Use {name}"), &range, &with);
        }
        // A related table may have it.
        if field.relation.is_none() && !quoted {
            for path in self.paths_to(&named, &field.name).into_iter().take(3) {
                p = draft.fix(p, format!("Use {path}"), &range, &path);
            }
            for (after, table, on) in self.joins_with(&named, &field.name).into_iter().take(2) {
                let end = after..after;
                p = draft.fix(p, format!("Join {}, which has it", table.table), &end, &format!("\nJOIN {} ON {on}", table_sql(&table)));
            }
        }
        p
    }

    /// Tables that are related to those of a query and have a column of this name: where the
    /// join belongs, the table and the condition.
    fn joins_with(&self, named: &[Named], column: &str) -> Vec<(usize, TableRef, String)> {
        let known = self.known();
        let iris = &self.ks.iris;
        let v = self.ks.read();
        let mut out: Vec<(usize, TableRef, String)> = vec![];
        for n in named {
            let Some(Known::Table(t)) = known.iter().find(|k| k.is(&n.parts)) else { continue };
            // The other table, with the columns that have to be the same: theirs and ours.
            let mut near: Vec<(TableRef, Vec<(String, String)>)> = invariant_semantic::joins::list(v.store, iris, Some(t))
                .into_iter()
                .map(|j| if j.from == *t { (j.to, j.pairs.into_iter().map(|(a, b)| (b, a)).collect()) } else { (j.from, j.pairs) })
                .collect();
            for own in v.store.subjects(dct::IS_PART_OF, iris.table(t).as_str()) {
                let Some(mine) = column_ref_from_iri(iris, &own) else { continue };
                near.extend(
                    mapping::targets(v.store, &own)
                        .into_iter()
                        .chain(mapping::referrers(v.store, &own))
                        .filter_map(|other| column_ref_from_iri(iris, &other))
                        .map(|c| (c.table, vec![(c.column, mine.column.clone())])),
                );
            }
            for (table, on) in near {
                if table != *t
                    && known.contains(&Known::Table(table.clone()))
                    && self.columns_of(&Known::Table(table.clone())).iter().any(|c| c.eq_ignore_ascii_case(column))
                    && !out.iter().any(|(_, x, _)| *x == table)
                    && !named.iter().any(|n| n.parts.last() == Some(&table.table))
                {
                    let on = on.iter().map(|(theirs, mine)| format!("{}.{} = {}.{}", ident(&table.table), ident(theirs), n.qualifier, ident(mine))).collect::<Vec<_>>().join(" AND ");
                    out.push((n.end, table, on));
                }
            }
        }
        out
    }

    fn ambiguous(&self, draft: &Draft, name: &str) -> Problem {
        let name = name.trim_matches('"');
        let words = tokens(&draft.text);
        // The first use that says no table, and is not an alias.
        let place = words.iter().enumerate().find(|(i, (t, _))| {
            matches!(t, Token::Word(w) if w.value.eq_ignore_ascii_case(name))
                && (*i == 0 || !matches!(words[i - 1].0, Token::Period) && !is_word(&words[i - 1].0, &["as"]))
                && !matches!(words.get(i + 1), Some((Token::Period, _)))
        });
        let range = place.map(|(_, (_, r))| r.clone());
        let mut p = draft.problem(format!("Several tables here have a column {name}. Say which one."), range.as_ref());
        let known = self.known();
        for n in named_tables(&draft.text) {
            let Some(k) = known.iter().find(|k| k.is(&n.parts)) else { continue };
            if let (Some(r), true) = (&range, self.columns_of(k).iter().any(|c| c == name)) {
                p = draft.fix(p, format!("Use {}.{name}", n.qualifier), r, &format!("{}.{}", n.qualifier, ident(name)));
            }
        }
        p
    }

    async fn not_grouped(&self, draft: &Draft, range: Option<Range<usize>>, params: &Params) -> Problem {
        let what = range.as_ref().map_or("A selected column".into(), |r| draft.text[r.clone()].to_string());
        let p = draft.problem(format!("{what} has a value for every row, but the query adds rows up. Group by it, or use it inside a function such as MAX."), range.as_ref());
        let Some((place, has)) = group_place(&draft.text) else { return p };
        let (title, with) = if has { ("Group by every selected column", " ALL") } else { ("Add GROUP BY for the selected columns", "\nGROUP BY ALL") };
        let fixed = draft.fix(p.clone(), title, &place, with);
        // The mistake may be in a part of the query this does not touch.
        match fixed.fixes.last() {
            Some(f) if self.plans(&f.query, params).await => fixed,
            _ => p,
        }
    }
}

/// The column planning did not find, those it knows, and its place.
fn not_found(text: &str, e: &anyhow::Error) -> Option<(Column, Vec<Column>, Option<Range<usize>>)> {
    let e = data_error(e)?;
    let DataFusionError::SchemaError(s, _) = e.find_root() else { return None };
    let SchemaError::FieldNotFound { field, valid_fields } = s.as_ref() else { return None };
    let span = e.diagnostic().and_then(|d| d.span).or_else(|| field.spans.first());
    let range = span.map(|s| range_of(text, Location { line: s.start.line, column: s.start.column }, Location { line: s.end.line, column: s.end.column }));
    // A calculation of a metric is put in from its own text; its places are not in this one.
    let range = range.filter(|r| text[r.clone()].trim_matches(['"', '`']).to_lowercase().ends_with(&field.name.to_lowercase()));
    Some((field.as_ref().clone(), valid_fields.clone(), range))
}

fn unknown_function(draft: &Draft, name: &str, message: &str) -> Problem {
    let words = tokens(&draft.text);
    let range = words.iter().zip(words.iter().skip(1)).find(|((t, _), (next, _))| is_word(t, &[name]) && matches!(next, Token::LParen)).map(|((_, r), _)| r.clone());
    let suggested = message.split("Did you mean '").nth(1).and_then(|m| m.split('\'').next());
    let other = FUNCTIONS.iter().find(|(a, _)| a.eq_ignore_ascii_case(name)).map(|(_, b)| *b);
    let mut p = draft.problem(format!("There is no function {}.", name.to_uppercase()), range.as_ref());
    if let (Some(r), Some(new)) = (range, other.or(suggested.filter(|s| normalized_levenshtein(s, &name.to_lowercase()) >= 0.5))) {
        p = draft.fix(p, format!("Use {}", new.to_uppercase()), &r, &new.to_uppercase());
    }
    p
}

/// What is wrong with a text that is not SQL yet. Corrections are kept when they make it SQL.
/// How a problem starts when nothing is wrong yet but the text goes on.
pub const UNFINISHED: &str = "The query ends too early";

pub(crate) fn syntax_problem(text: &str, message: &str) -> Problem {
    let message = plain(message);
    let (what, place) = message
        .rsplit_once(" at Line: ")
        .map_or((message.as_str(), None), |(m, at)| (m, at.split_once(", Column: ").and_then(|(l, c)| Some((l.trim().parse::<u64>().ok()?, c.trim().parse::<u64>().ok()?)))));
    if what.to_lowercase().contains("unterminated string") {
        let start = place.map_or(0, |(l, c)| offset(text, l, c));
        let p = Problem::new(format!("{UNFINISHED}: a text in quotes is not closed.")).at(text, start..text.trim_end().len().max(start));
        let end = text.trim_end().len();
        return if crate::sources::assert_read_only_sql(&format!("{text}'")).is_ok() { p.fix("Close the quote", text, end..text.len(), "'") } else { p };
    }
    let all = tokens(text);
    let ended = what.contains("found: EOF");
    let at = place.map(|(l, c)| offset(text, l, c)).unwrap_or(text.trim_end().len());
    let here = if ended { None } else { all.iter().position(|(_, r)| r.start <= at && at < r.end.max(r.start + 1)) };
    let range = here.map_or_else(
        || {
            let end = text.trim_end().len();
            end.saturating_sub(1).min(at)..end
        },
        |i| all[i].1.clone(),
    );
    let found = here.map(|i| text[all[i].1.clone()].to_string());
    let expected = what.strip_prefix("Expected: ").and_then(|w| w.split(", found").next());
    let mut p = Problem::new(match (expected, &found) {
        (Some("end of statement"), Some(f)) => format!("This is not understood from {f} on."),
        (Some(e), Some(f)) => format!("Expected {e} before {f}."),
        (Some(e), None) if ended => format!("{UNFINISHED}: expected {e}."),
        _ if text.trim().is_empty() => "Write a query first.".into(),
        _ => what.to_string(),
    });
    if text.is_char_boundary(range.start) && text.is_char_boundary(range.end) {
        p = p.at(text, range);
    }
    let works = |q: &str| crate::sources::assert_read_only_sql(q).is_ok();
    let mut offer = |title: String, r: Range<usize>, with: &str| {
        let q = format!("{}{with}{}", &text[..r.start], &text[r.end..]);
        if works(&q) && p.fixes.len() < 3 {
            p = std::mem::take(&mut p).fix(title, text, r, with);
        }
    };
    let near = here.unwrap_or(all.len());
    for i in [near, near.wrapping_sub(1), near.wrapping_sub(2)] {
        let Some((t, r)) = all.get(i) else { continue };
        if matches!(t, Token::Comma) {
            offer("Remove the comma".into(), r.clone(), "");
        }
        if let Token::Word(w) = t
            && w.quote_style.is_none()
        {
            let upper = w.value.to_uppercase();
            if ["ORDER", "GROUP"].contains(&upper.as_str()) && !all.get(i + 1).is_some_and(|(t, _)| is_word(t, &["by"])) {
                offer(format!("Add BY after {}", w.value), r.end..r.end, " BY");
            } else if KEYWORDS.contains(&upper.as_str()) {
                continue;
            }
            if let Some(k) = KEYWORDS
                .iter()
                .filter(|k| (upper.len() > 2 && normalized_levenshtein(k, &upper) >= 0.6) || same_letters(k, &upper))
                .max_by(|a, b| normalized_levenshtein(a, &upper).total_cmp(&normalized_levenshtein(b, &upper)))
            {
                offer(format!("Write {k} instead of {}", w.value), r.clone(), k);
            }
        }
    }
    if let Some((_, r)) = here.and_then(|i| all.get(i)).filter(|(t, _)| !is_word(t, KEYWORDS)) {
        offer(format!("Put a comma before {}", &text[r.clone()]), r.start..r.start, ", ");
    }
    let open = all
        .iter()
        .map(|(t, _)| match t {
            Token::LParen => 1,
            Token::RParen => -1,
            _ => 0,
        })
        .sum::<i32>();
    if open > 0 {
        let end = text.trim_end().len();
        offer("Close the bracket".into(), end..end, &")".repeat(open as usize));
    }
    p
}

fn same_letters(a: &str, b: &str) -> bool {
    let sorted = |s: &str| {
        let mut c: Vec<char> = s.chars().collect();
        c.sort_unstable();
        c
    };
    a.len() > 2 && sorted(a) == sorted(b)
}

/// Finds what planning leaves open and only running would tell: a parameter without a value and
/// an unknown column in ORDER BY.
pub(crate) fn complete(plan: &LogicalPlan) -> Result<()> {
    if let Some(name) = plan.get_parameter_names()?.into_iter().min() {
        return Err(Problem::new(format!("{name} has no value yet. Fill it in below the query.")).into());
    }
    plan.apply_with_subqueries(|node| {
        if let LogicalPlan::Sort(s) = node {
            let known = s.input.schema();
            if let Some(c) = s.expr.iter().flat_map(|e| e.expr.column_refs()).find(|c| !known.has_column(c)) {
                return Err(DataFusionError::SchemaError(Box::new(SchemaError::FieldNotFound { field: Box::new(c.clone()), valid_fields: known.columns() }), Box::new(None)));
            }
        }
        Ok(TreeNodeRecursion::Continue)
    })
    .map_err(planning)?;
    Ok(())
}

/// An error of planning, kept as it is so that it can be explained.
pub(crate) fn planning(e: DataFusionError) -> anyhow::Error {
    anyhow!(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_places_again_after_changes() {
        let mut d = Draft::new("SELECT Name FROM Orders WHERE x = 1");
        d.replace(17..23, "erp.sales.orders");
        d.replace(7..11, "\"Name\"");
        let x = d.text.find("x = 1").unwrap();
        assert_eq!(&d.written[d.before(&(x..x + 1))], "x");
        let table = d.text.find("erp").unwrap();
        assert_eq!(&d.written[d.before(&(table..table + 16))], "Orders");
        assert_eq!(&d.written[d.before(&(7..13))], "Name");
        let end = d.text.len();
        assert_eq!(d.before(&(end..end)), 35..35);
    }

    #[test]
    fn corrects_what_is_not_sql() {
        for (wrong, right) in [
            ("SELECT a FROM t WHERE b IN (1, 2) AND", ""),
            ("SELECT a FROM t ORDER BY a, LIMIT 3", "SELECT a FROM t ORDER BY a LIMIT 3"),
            ("SELCT a FROM t", "SELECT a FROM t"),
            ("SELECT a FROM t WEHRE a = 1", "SELECT a FROM t WHERE a = 1"),
            ("SELECT a FROM t GROPU BY a", "SELECT a FROM t GROUP BY a"),
            ("SELECT COUNT(a FROM t", ""),
            ("SELECT a FROM t WHERE b IN (1, 2", "SELECT a FROM t WHERE b IN (1, 2)"),
        ] {
            let Err(e) = crate::sources::assert_read_only_sql(wrong) else { panic!("{wrong} is accepted") };
            let p = syntax_problem(wrong, &e.to_string());
            assert!(p.range.is_some(), "{wrong}: {p:?}");
            assert_eq!(p.fixes.first().map_or("", |f| f.query.as_str()), right, "{p:?}");
        }
    }

    #[test]
    fn knows_where_grouping_belongs() {
        let sql = "SELECT a, (SELECT 1 FROM x GROUP BY y) FROM t WHERE a > 1 ORDER BY a";
        let (r, has) = group_place(sql).unwrap();
        assert!(!has && sql[..r.start].ends_with("a > 1"));
        let sql = "SELECT a, b, SUM(c) FROM t GROUP BY a LIMIT 3";
        let (r, has) = group_place(sql).unwrap();
        assert_eq!((&sql[r], has), (" a", true));
        assert!(group_place("SELECT a FROM t UNION SELECT b FROM u").is_none());
    }
}
