//! SPARQL over live tables.
//!
//! The name of a table is a prefix, its columns are properties and its rows are resources, as in
//! the W3C Direct Mapping: `?s shipments:status "delayed" ; shipments:weight ?kg`. The IRIs are
//! the ones the graph uses for the same tables and columns.
//!
//! The query is not run row by row. Every group of patterns about tables becomes one SQL query
//! with its conditions, joins, limit and, where possible, its aggregates; the answer takes the
//! place of the patterns as `VALUES`, and Oxigraph evaluates the rest. What is sent to SQL never
//! changes the answer, only how many rows are read:
//!
//! * A condition is taken out of the SPARQL query only when SQL decides it in the same way.
//! * `GROUP BY` over tables and graph together is counted per value first and summed after the
//!   join, which gives the same numbers.
//!
//! A variable is what its place in the query says. As the subject of a pattern about another
//! table it is a row there, reached through the published relationship. As the subject of a
//! pattern about the graph it is the dictionary entry a value denotes, so
//! `?s shipments:country/skos:prefLabel ?name` reads the name. Otherwise it is the raw value.

use crate::hybrid::{HybridEngine, Params};
use crate::sources::SourceCall;
use crate::writing::{Known, Problem, ident, similar};
use anyhow::{Result, bail};
use datafusion::arrow::datatypes::DataType;
use futures::FutureExt;
use futures::future::BoxFuture;
use invariant_core::graph::Lookup;
use invariant_core::vocab::{self, ColumnRef, dec, enc, inv, rdf};
use invariant_semantic::mapping;
use invariant_semantic::oxigraph::model::{Literal, NamedNode, Term, Triple, Variable};
use serde_json::Value;
use spargebra::algebra::{AggregateExpression as Agg, AggregateFunction as AggFn, Expression as E, Function, GraphPattern as P, OrderExpression, PropertyPathExpression as Path};
use spargebra::term::{GroundTerm, NamedNodePattern, TermPattern, TriplePattern};
use spargebra::{Query, SparqlParser};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;

mod algebra;
mod emit;
mod patterns;
use algebra::count;
use algebra::count_expression;
use algebra::count_step;
use algebra::count_triple;
pub(crate) use algebra::each;
use algebra::fingerprint;
use algebra::flatten;
use algebra::ground;
use algebra::iris_compared;
use algebra::join;
use algebra::name_blanks;
use algebra::path_iris;
use algebra::pattern_iri;
use algebra::variable;
pub(crate) use algebra::vars;
use emit::as_class;

/// Values taken from the graph to narrow what is read from a source.
const PUSHED_VALUES: usize = 1000;

type Vars = HashMap<Variable, usize>;

/// A name such as `shipments:status` in the text of a query.
pub struct Name {
    pub range: Range<usize>,
    pub prefix: String,
    pub local: String,
    /// It is declared here: `PREFIX shipments: <…>`.
    declared: bool,
}

impl Name {
    pub fn is_declared(&self) -> bool {
        self.declared
    }
}

/// Every prefixed name, outside strings, IRIs and comments.
pub fn names(q: &str) -> Vec<Name> {
    let mut out: Vec<Name> = vec![];
    let mut word = String::new();
    let mut i = 0;
    let name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    while let Some(c) = q[i..].chars().next() {
        match c {
            '#' => i += q[i..].find('\n').unwrap_or(q.len() - i),
            '<' => match q[i + 1..].find(|c: char| c == '>' || c.is_whitespace()) {
                Some(n) if q[i + 1 + n..].starts_with('>') => i += n + 2,
                _ => i += 1,
            },
            '"' | '\'' => i = string_end(q, i),
            '?' | '$' | '@' => {
                i += 1;
                i += q[i..].find(|c: char| !name(c)).unwrap_or(q.len() - i);
            }
            '_' if q[i..].starts_with("_:") => {
                i += 2;
                i += q[i..].find(|c: char| !name(c)).unwrap_or(q.len() - i);
            }
            c if c.is_alphabetic() || c == '_' || c == ':' => {
                let start = i;
                i += q[i..].find(|c: char| !(name(c) || c == '.')).unwrap_or(q.len() - i);
                if !q[i..].starts_with(':') {
                    word = q[start..i].to_uppercase();
                    continue;
                }
                let prefix = q[start..i].to_string();
                i += 1;
                let from = i;
                while let Some(c) = q[i..].chars().next() {
                    if name(c) || matches!(c, '.' | ':' | '%') {
                        i += c.len_utf8();
                    } else if c == '\\' && i + 1 < q.len() {
                        i += 1 + q[i + 1..].chars().next().map_or(0, char::len_utf8);
                    } else {
                        break;
                    }
                }
                i = from + q[from..i].trim_end_matches('.').len();
                out.push(Name { range: start..i, prefix, local: q[from..i].replace('\\', ""), declared: word == "PREFIX" });
                word.clear();
            }
            c => i += c.len_utf8(),
        }
    }
    out
}

pub fn string_end(q: &str, start: usize) -> usize {
    let quote = &q[start..start + 1];
    let long = quote.repeat(3);
    let end = if q[start..].starts_with(&long) { long.as_str() } else { quote };
    let mut i = start + end.len();
    while i < q.len() && !q[i..].starts_with(end) {
        i += if q[i..].starts_with('\\') { 1 } else { 0 };
        i += q[i..].chars().next().map_or(0, char::len_utf8);
    }
    (i + end.len()).min(q.len())
}

/// The names a table can be used by as a prefix, the shortest first.
pub fn prefixes(k: &Known) -> Vec<String> {
    let plain = |parts: &[&str]| parts.join("_").chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect::<String>();
    match k {
        Known::Table(t) => vec![plain(&[&t.table]), plain(&[&t.schema, &t.table]), plain(&[&t.source, &t.schema, &t.table])],
        Known::View(v) => vec![plain(&[v]), plain(&["views", v])],
    }
}

/// How the values of a column compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Text,
    Integer,
    Decimal,
    Double,
    Boolean,
    Date,
    Time,
}

impl Class {
    fn of(arrow: &str) -> Class {
        match arrow {
            t if t.starts_with("Int") && !t.starts_with("Interval") || t.starts_with("UInt") => Class::Integer,
            t if t.starts_with("Decimal") => Class::Decimal,
            t if t.starts_with("Float") => Class::Double,
            "Boolean" => Class::Boolean,
            "Date32" | "Date64" => Class::Date,
            t if t.starts_with("Timestamp") => Class::Time,
            _ => Class::Text,
        }
    }
    fn number(self) -> bool {
        matches!(self, Class::Integer | Class::Decimal | Class::Double)
    }
    fn compares(self, other: Class) -> bool {
        self == other || self.number() && other.number()
    }
    fn words(self) -> &'static str {
        match self {
            Class::Text => "text",
            Class::Integer | Class::Decimal | Class::Double => "a number",
            Class::Boolean => "true or false",
            Class::Date => "a date",
            Class::Time => "a date with a time",
        }
    }
    /// A value as SPARQL writes it, to show how it should be compared.
    fn written(self, value: &str) -> Option<String> {
        let date = value.get(..10).and_then(|d| d.parse::<chrono::NaiveDate>().ok());
        match self {
            Class::Text => Some(format!("\"{value}\"")),
            Class::Integer | Class::Decimal | Class::Double => value.parse::<f64>().is_ok().then(|| value.to_string()),
            Class::Boolean => matches!(value, "true" | "false").then(|| value.to_string()),
            Class::Date => date.map(|d| format!("\"{d}\"^^xsd:date")),
            Class::Time => date.map(|d| format!("\"{}\"^^xsd:dateTime", if value.len() > 10 { value.to_string() } else { format!("{d}T00:00:00") })),
        }
    }
    fn term(self, v: &Value) -> Option<Literal> {
        let text = match v {
            Value::Null => return None,
            Value::String(s) => s.clone(),
            Value::Number(n) if self == Class::Decimal => n.as_f64().map_or_else(|| n.to_string(), |f| f.to_string()),
            v => v.to_string(),
        };
        let kind = match self {
            Class::Text => return Some(Literal::new_simple_literal(text)),
            Class::Integer => "integer",
            Class::Decimal => "decimal",
            Class::Double => "double",
            Class::Boolean => "boolean",
            Class::Date => "date",
            Class::Time => "dateTime",
        };
        Some(Literal::new_typed_literal(text, vocab::nn(&format!("{}{kind}", vocab::XSD))))
    }
}

fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// A literal as SQL. Nothing when it is not written as its type asks.
fn literal(l: &Literal) -> Option<(String, Class)> {
    let v = l.value();
    if l.language().is_some() {
        return None;
    }
    Some(match l.datatype().as_str().strip_prefix(vocab::XSD)? {
        "string" => (quoted(v), Class::Text),
        "integer" | "int" | "long" | "short" | "nonNegativeInteger" | "positiveInteger" => (v.parse::<i64>().ok()?.to_string(), Class::Integer),
        "decimal" => {
            v.parse::<f64>().ok().filter(|_| v.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.')))?;
            (v.to_string(), Class::Decimal)
        }
        "double" | "float" => (format!("CAST('{}' AS DOUBLE)", v.parse::<f64>().ok()?), Class::Double),
        "boolean" => (matches!(v, "true" | "1").to_string(), Class::Boolean),
        "date" => (format!("DATE '{}'", v.parse::<chrono::NaiveDate>().ok()?), Class::Date),
        "dateTime" => (format!("TIMESTAMP '{}'", v.parse::<chrono::NaiveDateTime>().ok()?.format("%Y-%m-%d %H:%M:%S%.f")), Class::Time),
        _ => return None,
    })
}

/// What a variable is in SQL.
#[derive(Clone, Debug)]
struct Bind {
    is: Is,
    /// The tables it needs.
    at: Vec<usize>,
    /// It may have no value, because of OPTIONAL.
    optional: bool,
}

#[derive(Clone, Debug)]
enum Is {
    Value(String, Class),
    Entity(String),
    /// A row: the IRI of its table and the columns of its key.
    Row(Known, Vec<(String, String)>),
}

#[derive(Clone, Debug)]
struct Alias {
    table: Known,
    row: Variable,
    /// The condition of a LEFT JOIN.
    left: Option<String>,
}

/// The patterns about tables of one group, as parts of SQL.
#[derive(Clone, Debug, Default)]
struct World {
    aliases: Vec<Alias>,
    equal: Vec<(Vec<usize>, String)>,
    wheres: Vec<(Vec<usize>, String)>,
    binds: BTreeMap<String, Bind>,
    /// Aliases that belong into one query, by their first one.
    together: Vec<usize>,
}

impl World {
    fn root(&self, mut a: usize) -> usize {
        while self.together[a] != a {
            a = self.together[a];
        }
        a
    }
    fn join(&mut self, all: &[usize]) {
        for w in all.windows(2) {
            let (a, b) = (self.root(w[0]), self.root(w[1]));
            self.together[a.max(b)] = a.min(b);
        }
    }
    fn bind(&self, v: &Variable) -> Option<&Bind> {
        self.binds.get(v.as_str())
    }
    fn where_(&mut self, at: Vec<usize>, sql: String) {
        self.join(&at);
        self.wheres.push((at, sql));
    }
    fn alias(&mut self, table: Known, row: Variable) -> usize {
        self.aliases.push(Alias { table, row, left: None });
        self.together.push(self.together.len());
        self.aliases.len() - 1
    }
    fn of_row(&self, v: &Variable) -> Option<usize> {
        self.aliases.iter().position(|a| a.row == *v)
    }
    fn roots(&self) -> BTreeSet<usize> {
        (0..self.aliases.len()).map(|a| self.root(a)).collect()
    }
}

/// What the patterns of a group become.
#[derive(Default)]
struct Chain {
    parts: Vec<P>,
    steps: Vec<Step>,
}

#[derive(Clone)]
enum Step {
    Filter(E),
    Extend(Variable, E),
    Optional(P, Option<E>),
    Minus(P),
}

#[derive(Clone)]
enum Mode {
    Rows,
    /// Repeated rows do not matter.
    Distinct,
    /// Only so many rows, in this order.
    First(Vec<OrderExpression>, usize),
}

/// Where a variable gets its value elsewhere in the query.
#[derive(Clone, Debug, PartialEq)]
enum Role {
    Row(Known),
    Node,
}

pub(crate) struct Tables<'a> {
    engine: &'a HybridEngine,
    text: &'a str,
    known: HashMap<String, Known>,
    /// Where a term is written.
    places: HashMap<String, Range<usize>>,
    roles: HashMap<Variable, Role>,
    mentions: Vars,
    /// How often a variable is the subject of a pattern about a table.
    rows: Vars,
    columns: HashMap<String, Vec<(String, Class)>>,
    fresh: usize,
    check: bool,
    /// What the columns that were read hold.
    classes: HashMap<Variable, Class>,
    pub sql: Vec<String>,
    pub calls: Vec<SourceCall>,
}

/// The query as text with full IRIs for the names of tables, and the places of these names.
#[derive(Default)]
pub(crate) struct Expanded {
    pub text: String,
    places: HashMap<String, Range<usize>>,
}

impl HybridEngine {
    pub fn known_iri(&self, k: &Known) -> String {
        match k {
            Known::Table(t) => self.ks.iris.table(t),
            Known::View(v) => self.ks.iris.view(v),
        }
        .into_string()
    }
    pub fn column_iri(&self, k: &Known, column: &str) -> String {
        match k {
            Known::Table(t) => self.ks.iris.column(&ColumnRef::new(t.clone(), column)),
            Known::View(v) => self.ks.iris.view_column(v, column),
        }
        .into_string()
    }

    /// Prefixes that need no declaration.
    pub fn sparql_prefixes(&self) -> Vec<(String, String)> {
        let base = &self.ks.iris.base;
        let own = [("ent", "entity/"), ("graph", "graph/"), ("concept", "concept/")].map(|(p, n)| (p.to_string(), format!("{base}{n}")));
        vocab::PREFIXES.iter().map(|(p, n)| (p.to_string(), n.to_string())).chain(own).collect()
    }

    pub(crate) fn parser(&self) -> SparqlParser {
        self.sparql_prefixes().into_iter().fold(SparqlParser::new(), |p, (name, iri)| p.clone().with_prefix(name, iri).unwrap_or(p))
    }

    /// Checks how a query is written and reads the names of tables in it. `text` is the query,
    /// `hidden` the same with every `SQL_TABLE(…)` blanked out.
    pub(crate) fn expand(&self, text: &str, hidden: &str) -> Result<Option<Expanded>, Problem> {
        let all = names(hidden);
        let reserved = self.sparql_prefixes();
        let declared: HashSet<&str> = all.iter().filter(|n| n.declared).map(|n| n.prefix.as_str()).chain(reserved.iter().map(|p| p.0.as_str())).collect();
        let open: Vec<&Name> = all.iter().filter(|n| !declared.contains(n.prefix.as_str())).collect();
        let parser = open.iter().fold(self.parser(), |p, n| p.clone().with_prefix(n.prefix.clone(), "urn:x:").unwrap_or(p));
        parser.parse_query(hidden).map_err(|e| syntax(text, &e.to_string()))?;
        if open.is_empty() {
            return Ok(None);
        }
        let known = self.known();
        let mut found: HashMap<&str, &Known> = HashMap::new();
        let mut out = Expanded { text: text.to_string(), places: HashMap::new() };
        for n in open.iter().rev() {
            let table = match found.get(n.prefix.as_str()) {
                Some(t) => *t,
                None => {
                    let t = self.table_of_prefix(text, n, &known, &reserved)?;
                    found.insert(&n.prefix, t);
                    t
                }
            };
            let iri = if n.local.is_empty() {
                self.known_iri(table)
            } else {
                let columns = self.columns_of(table);
                let wanted = dec(&n.local);
                let Some(c) = columns.iter().find(|c| **c == wanted).or_else(|| columns.iter().find(|c| c.eq_ignore_ascii_case(&wanted))) else {
                    let mut p = Problem::new(format!("{} has no column {wanted}.", table.name())).at(text, n.range.clone());
                    for c in similar(&wanted, columns.iter().map(String::as_str), 3) {
                        p = p.fix(format!("Use {c}"), text, n.range.clone(), &format!("{}:{}", n.prefix, enc(c)));
                    }
                    if p.fixes.is_empty() {
                        p.message += &format!(" It has {}.", columns.iter().take(12).cloned().collect::<Vec<_>>().join(", "));
                    }
                    return Err(p);
                };
                self.column_iri(table, c)
            };
            out.text.replace_range(n.range.clone(), &format!("<{iri}>"));
            out.places.insert(iri, n.range.clone());
        }
        Ok(Some(out))
    }

    pub(crate) fn table_of_prefix<'k>(&self, text: &str, n: &Name, known: &'k [Known], reserved: &[(String, String)]) -> Result<&'k Known, Problem> {
        for depth in 0..3 {
            let fits =
                |exact: bool| -> Vec<&'k Known> { known.iter().filter(|k| prefixes(k).get(depth).is_some_and(|p| if exact { *p == n.prefix } else { p.eq_ignore_ascii_case(&n.prefix) })).collect() };
            let found = Some(fits(true)).filter(|f| !f.is_empty()).unwrap_or_else(|| fits(false));
            match found.as_slice() {
                [] => {}
                [one] => return Ok(one),
                many => {
                    let mut p = Problem::new(format!("{} could be {} tables. Say which one.", n.prefix, many.len())).at(text, n.range.clone());
                    for k in many.iter().take(6) {
                        let unique = prefixes(k).into_iter().find(|x| known.iter().filter(|o| prefixes(o).contains(x)).count() == 1).unwrap_or_default();
                        p = p.fix(format!("Use {}", k.sql()), text, n.range.clone(), &format!("{unique}:{}", n.local));
                    }
                    return Err(p);
                }
            }
        }
        let mut p = Problem::new(format!("{}: is not a table, a view or a known prefix.", n.prefix)).at(text, n.range.clone());
        let tables: Vec<String> = known.iter().map(|k| prefixes(k).remove(0)).collect();
        for c in similar(&n.prefix, tables.iter().map(String::as_str).chain(reserved.iter().map(|r| r.0.as_str())), 3) {
            p = p.fix(format!("Use {c}:"), text, n.range.clone(), &format!("{c}:{}", n.local));
        }
        Err(p)
    }
}

/// A syntax error in words, with its place.
fn syntax(text: &str, message: &str) -> Problem {
    let place = message.strip_prefix("error at ").and_then(|m| m.split_once(": "));
    let Some((at, expected)) = place.and_then(|(at, rest)| Some((at.split_once(':')?, rest))) else { return Problem::new(message) };
    let (Ok(line), Ok(column)) = (at.0.parse::<usize>(), at.1.parse::<usize>()) else { return Problem::new(message) };
    let start: usize = text.split_inclusive('\n').take(line - 1).map(str::len).sum();
    let from = text[start..].char_indices().nth(column - 1).map_or(text.len(), |(n, _)| start + n);
    let from = from + text[from..].len() - text[from..].trim_start().len();
    let rest = &text[from..];
    let len = rest.find(|c: char| c.is_whitespace() || matches!(c, '{' | '}' | '(' | ')' | ';' | ',')).unwrap_or(rest.len()).max(rest.chars().next().map_or(0, char::len_utf8));
    let word = &rest[..len];
    let opened = text.matches('{').count() as i64 - text.matches('}').count() as i64;
    let says = expected.strip_prefix("expected ").unwrap_or(expected);
    if rest.is_empty() {
        let last = text.trim_end().char_indices().last().map_or(0, |(n, _)| n);
        let mut p = Problem::new(if opened > 0 { "The query ends too early: a } is missing." } else { "The query ends too early." }).at(text, last..text.trim_end().len());
        if opened > 0 {
            p = p.fix("Close it with }", text, text.trim_end().len()..text.len(), &format!("\n{}", "}".repeat(opened as usize)));
        }
        return p;
    }
    let mut p = Problem::new(if says.len() < 60 && !says.contains("one of") && !says.contains('[') {
        format!("{word} is not understood here: {says}.")
    } else {
        format!("This is not understood from {word} on.")
    })
    .at(text, from..from + len);
    let words = ["SELECT", "DISTINCT", "WHERE", "OPTIONAL", "FILTER", "UNION", "GROUP", "ORDER", "BY", "HAVING", "LIMIT", "OFFSET", "BIND", "VALUES", "ASK", "CONSTRUCT", "PREFIX", "MINUS"];
    // The word before may be the wrong one: `ORDR BY` is only noticed at BY.
    let before = text[..from].trim_end();
    let mut near: Vec<_> = std::iter::once(from..from + len).collect();
    let mut end = before.len();
    for _ in 0..2 {
        let to = before[..end].trim_end_matches(|c: char| !c.is_alphabetic()).len();
        let start = before[..to].rfind(|c: char| !c.is_alphabetic()).map_or(0, |n| n + before[n..].chars().next().map_or(1, char::len_utf8));
        near.push(start..to);
        end = start;
    }
    for r in near {
        let w = &text[r.clone()];
        let upper = w.to_uppercase();
        let alone = text[..r.start].chars().next_back().is_none_or(|c| c.is_whitespace() || matches!(c, '}' | ')' | '.'));
        if alone && p.fixes.is_empty() && w.len() > 2 && w.chars().all(char::is_alphabetic) && !words.contains(&upper.as_str()) {
            for right in similar(&upper, words, 1) {
                p.message = format!("{w} is not understood.");
                p = p.at(text, r.clone()).fix(format!("Write {right} instead of {w}"), text, r.clone(), right);
            }
        }
    }
    if p.fixes.is_empty() && (word.starts_with(['?', '$']) || word.contains(':')) && !before.ends_with(['.', ';', ',', '{', '}', '(']) {
        p = p.fix(format!("Put a . before {word}"), text, before.len()..from, " . ");
    }
    p
}

impl<'a> Tables<'a> {
    /// What each variable of the answer holds, also when there is no row to see it from.
    pub fn types(&self, query: &Query) -> HashMap<String, DataType> {
        let mut known = self.classes.clone();
        let mut made: Vec<P> = vec![];
        if let Query::Select { pattern, .. } = query {
            each(pattern, &mut |p| {
                if matches!(p, P::Extend { .. } | P::Group { .. }) {
                    made.push(p.clone())
                }
            });
        }
        // What is inside comes first.
        for p in made.iter().rev() {
            match p {
                P::Extend { variable, expression, .. } => {
                    if let Some(c) = class_of(expression, &known) {
                        known.entry(variable.clone()).or_insert(c);
                    }
                }
                P::Group { aggregates, .. } => {
                    for (v, a) in aggregates {
                        let c = match a {
                            Agg::CountSolutions { .. } | Agg::FunctionCall { name: AggFn::Count, .. } => Some(Class::Integer),
                            Agg::FunctionCall { name: AggFn::Avg, .. } => Some(Class::Double),
                            Agg::FunctionCall { name: AggFn::Sum | AggFn::Min | AggFn::Max | AggFn::Sample, expr, .. } => class_of(expr, &known),
                            _ => Some(Class::Text),
                        };
                        if let Some(c) = c {
                            known.insert(v.clone(), c);
                        }
                    }
                }
                _ => {}
            }
        }
        known
            .into_iter()
            .map(|(v, c)| {
                (
                    v.as_str().to_string(),
                    match c {
                        Class::Integer => DataType::Int64,
                        Class::Decimal | Class::Double => DataType::Float64,
                        Class::Boolean => DataType::Boolean,
                        Class::Text | Class::Date | Class::Time => DataType::Utf8,
                    },
                )
            })
            .collect()
    }

    /// The query with live rows in place of its patterns about tables. `None` when there are none.
    pub async fn read(engine: &'a HybridEngine, text: &'a str, expanded: Expanded, bound: &str, check: bool) -> Result<Option<(Query, Self)>> {
        let mut query = engine.parser().parse_query(bound).map_err(|e| anyhow::anyhow!("SPARQL syntax error: {e}"))?;
        crate::nulls::join_as_sql(&mut query);
        let known = engine.known().into_iter().map(|k| (engine.known_iri(&k), k)).collect();
        let mut t = Tables {
            engine,
            text,
            known,
            places: expanded.places,
            roles: HashMap::new(),
            mentions: Vars::new(),
            rows: Vars::new(),
            columns: HashMap::new(),
            fresh: 0,
            check,
            classes: HashMap::new(),
            sql: vec![],
            calls: vec![],
        };
        let (pattern, ask) = match &mut query {
            Query::Select { pattern, .. } | Query::Describe { pattern, .. } => (pattern, false),
            Query::Construct { pattern, template, .. } => {
                template.iter().for_each(|x| count_triple(x, &mut t.mentions));
                (pattern, false)
            }
            Query::Ask { pattern, .. } => (pattern, true),
        };
        name_blanks(pattern);
        t.look(pattern)?;
        if t.rows.is_empty() {
            return Ok(None);
        }
        count(pattern, &mut t.mentions);
        let old = std::mem::take(pattern);
        *pattern = if ask { t.chain(old, Mode::First(vec![], 1)).await? } else { t.rewrite(old).await? };
        Ok(Some((query, t)))
    }

    /// The table and column a property stands for.
    fn column_of(&self, p: &NamedNodePattern) -> Option<(Known, String)> {
        let NamedNodePattern::NamedNode(n) = p else { return None };
        let (table, column) = n.as_str().rsplit_once('/')?;
        let k = self.known.get(table).or_else(|| self.known.get(table.strip_suffix("/column")?))?;
        Some((k.clone(), dec(column)))
    }

    /// The table when a pattern says `?s a shipments:`.
    fn class_of(&self, t: &TriplePattern) -> Option<Known> {
        match (&t.predicate, &t.object) {
            (NamedNodePattern::NamedNode(p), TermPattern::NamedNode(o)) if p.as_ref() == rdf::TYPE => self.known.get(o.as_str()).cloned(),
            _ => None,
        }
    }

    fn table_of(&self, t: &TriplePattern) -> Option<Known> {
        self.column_of(&t.predicate).map(|c| c.0).or_else(|| self.class_of(t))
    }

    fn place(&self, p: Problem, iri: &str) -> Problem {
        match self.places.get(iri) {
            Some(r) => p.at(self.text, r.clone()),
            None => p,
        }
    }
}

#[derive(Default)]
struct Plan {
    world: World,
    /// Patterns about the graph, and groups with patterns of their own.
    rest: Vec<P>,
    kept: Vec<Step>,
    /// Variables of the patterns that SQL answers, and how often they are used there.
    own: Vars,
    rows: Vars,
    constants: HashMap<Variable, GroundTerm>,
}

/// What a calculation gives, from what goes in.
fn class_of(e: &E, known: &HashMap<Variable, Class>) -> Option<Class> {
    let of = |e: &E| class_of(e, known);
    match e {
        E::Variable(v) => known.get(v).copied(),
        E::Literal(l) => literal(l).map(|l| l.1),
        E::Add(a, b) | E::Subtract(a, b) | E::Multiply(a, b) => Some(if of(a) == Some(Class::Integer) && of(b) == Some(Class::Integer) { Class::Integer } else { Class::Double }),
        E::Divide(..) => Some(Class::Double),
        E::UnaryPlus(a) | E::UnaryMinus(a) => of(a),
        E::Or(..) | E::And(..) | E::Not(_) | E::Equal(..) | E::SameTerm(..) | E::Greater(..) | E::GreaterOrEqual(..) | E::Less(..) | E::LessOrEqual(..) | E::In(..) | E::Exists(_) | E::Bound(_) => {
            Some(Class::Boolean)
        }
        E::If(_, a, b) => of(a).or_else(|| of(b)),
        E::Coalesce(all) => all.iter().find_map(of),
        E::FunctionCall(Function::Abs | Function::Ceil | Function::Floor | Function::Round, all) => all.first().and_then(of),
        E::FunctionCall(Function::StrLen | Function::Year | Function::Month | Function::Day | Function::Hours | Function::Minutes, _) => Some(Class::Integer),
        E::FunctionCall(
            Function::Contains | Function::StrStarts | Function::StrEnds | Function::Regex | Function::LangMatches | Function::IsIri | Function::IsBlank | Function::IsLiteral | Function::IsNumeric,
            _,
        ) => Some(Class::Boolean),
        _ => Some(Class::Text),
    }
}

fn divides(e: &E) -> bool {
    match e {
        E::Divide(..) => true,
        E::Add(a, b) | E::Subtract(a, b) | E::Multiply(a, b) => divides(a) || divides(b),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_names() {
        let q = "PREFIX ex: <http://ex.org/a:b>\nSELECT ?x:y # no:thing\nWHERE { ?s orders:ship\\-to ?x ; a orders: . _:b ex:p \"a:b\\\" c:d\"@en . ?s dim_customer:a.b.c:d . }";
        let found: Vec<(String, String)> = names(q).into_iter().filter(|n| !n.prefix.is_empty()).map(|n| (n.prefix, n.local)).collect();
        assert_eq!(found, [("ex", ""), ("orders", "ship-to"), ("orders", ""), ("ex", "p"), ("dim_customer", "a.b.c:d")].map(|(a, b)| (a.to_string(), b.to_string())));
    }
}
