//! Metrics: one reviewed SQL calculation under a term.
//!
//! The term is a concept page (name, synonyms, definition). The metric says how it is
//! calculated: `SELECT SUM(a) / SUM(b) FROM table WHERE ...` over one table or view. Queries
//! use it as `METRIC(name)`, which stands for the calculation over the rows of each group, so a
//! ratio is always recalculated and never averaged or added up.
//!
//! * [`Calculation`] reads the SQL and refuses what cannot be regrouped.
//! * [`expand`] replaces `METRIC(name)` in a query. The query has to read the metric's own
//!   table, and joins may not repeat its rows: that would count them more than once.
//! * The rest is the graph side: proposal, retirement and reading.

use crate::pages::{self, PageSpec, Ref};
use crate::reference;
use crate::review::{Evidence, Proposal, ProposalKind};
use crate::rules::{label_of, slugify};
use crate::store::Changeset;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::{Lookup, subject_of};
use invariant_core::vocab::{Iris, Layer, csvw, dct, inv, prov, rdf, rdfs, rr};
use oxigraph::model::{Literal, NamedNode, Quad};
use oxigraph::store::Store;
use serde::{Deserialize, Serialize};
use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments, Ident, Join, JoinConstraint, JoinOperator, ObjectName, OrderByKind, Query, Select, SelectItem, SetExpr, Statement,
    TableFactor, TableWithJoins, Value, ValueWithSpan, VisitMut, VisitorMut, visit_expressions, visit_expressions_mut,
};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
use std::collections::BTreeSet;
use std::ops::ControlFlow;

/// Aggregates that skip empty values, so that a condition on the rows can move into each.
const AGGREGATES: [&str; 11] = ["sum", "count", "avg", "min", "max", "median", "stddev", "stddev_pop", "stddev_samp", "var_pop", "var_samp"];
/// Stands for a measure of a metric view at the source, which calculates it.
const MEASURE: &str = "measure";
/// Other functions that every reader of Apache Ossie has to know.
const PORTABLE: [&str; 10] = ["nullif", "coalesce", "abs", "round", "floor", "ceil", "lower", "upper", "trim", "sqrt"];

/// A metric's SQL, taken apart. The row condition is part of every aggregate.
#[derive(Clone, Debug)]
pub struct Calculation {
    /// The table (`source.schema.table`) or view (`views.name`), as the engine reads the name.
    pub base: Vec<String>,
    expr: Expr,
    portable: bool,
}

fn over_rows(function: &str) -> bool {
    AGGREGATES.contains(&function) || function == MEASURE
}

/// Unquoted names are lower-cased by the engine; quoted ones are exact.
fn norm(i: &Ident) -> String {
    if i.quote_style.is_some() { i.value.clone() } else { i.value.to_lowercase() }
}

fn exact(name: &str) -> Ident {
    let plain = name.starts_with(|c: char| c.is_ascii_lowercase()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if plain { Ident::new(name) } else { Ident::with_quote('"', name) }
}

fn parts(name: &ObjectName) -> Option<Vec<String>> {
    let mut out: Vec<String> = name.0.iter().map(|p| p.as_ident().map(norm)).collect::<Option<_>>()?;
    // A metric is worked out over an earlier state of its table in the same way.
    if let Some(last) = out.last_mut() {
        *last = invariant_core::when::split(last).0.to_string();
    }
    if out.len() == 3 && out[0] == "invariant" {
        out.remove(0);
    }
    Some(out)
}

/// A plain table with its name and alias; `None` for functions, subqueries and samples.
fn plain_table(t: &TableFactor) -> Option<(&ObjectName, Option<&Ident>)> {
    match t {
        TableFactor::Table { name, alias, args: None, with_hints, version: None, with_ordinality: false, partitions, json_path: None, sample: None, .. }
            if with_hints.is_empty() && partitions.is_empty() && alias.as_ref().is_none_or(|a| a.columns.is_empty()) =>
        {
            Some((name, alias.as_ref().map(|a| &a.name)))
        }
        _ => None,
    }
}

fn function_name(f: &Function) -> Option<String> {
    match f.name.0.as_slice() {
        [p] => p.as_ident().map(|i| i.value.to_lowercase()),
        _ => None,
    }
}

/// How many leading parts of a column name only repeat the table's name or alias.
fn qualifier_len(ids: &[Ident], alias: Option<&Ident>, table: &[String]) -> usize {
    let ids: Vec<String> = ids.iter().map(norm).collect();
    if let Some(a) = alias {
        return usize::from(ids.len() > 1 && ids[0] == norm(a));
    }
    (1..=table.len()).rev().find(|n| ids.len() > *n && ids[..*n] == table[table.len() - n..]).unwrap_or(0)
}

pub fn parse_one(sql: &str) -> Result<Statement> {
    let mut all = Parser::parse_sql(&GenericDialect {}, sql).map_err(|e| anyhow!("SQL syntax error: {e}"))?;
    if all.len() != 1 {
        bail!("exactly one statement is allowed");
    }
    Ok(all.remove(0))
}

impl Calculation {
    pub fn parse(sql: &str) -> Result<Calculation> {
        const SHAPE: &str = "a metric is one calculation over one table or view: SELECT <calculation> FROM <table> [WHERE <condition>]. Put joins, subqueries and groups into a view";
        let Statement::Query(query) = parse_one(sql)? else { bail!("{SHAPE}") };
        let SetExpr::Select(select) = query.body.as_ref() else { bail!("{SHAPE}") };
        let ([item], [TableWithJoins { relation, joins }]) = (select.projection.as_slice(), select.from.as_slice()) else { bail!("{SHAPE}") };
        let (Some((table, alias)), true) = (plain_table(relation), joins.is_empty()) else { bail!("{SHAPE}") };
        // Nothing but these three parts: any other clause would make the text differ.
        let condition = select.selection.as_ref().map(|w| format!(" WHERE {w}")).unwrap_or_default();
        if query.to_string() != format!("SELECT {item} FROM {relation}{condition}") {
            bail!("{SHAPE}");
        }
        let mut expr = match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => e.clone(),
            _ => bail!("{SHAPE}"),
        };
        let base = parts(table).ok_or_else(|| anyhow!("{SHAPE}"))?;

        let mut filter = select.selection.clone();
        for e in std::iter::once(&expr).chain(&filter) {
            check_values(e)?;
        }
        if filter.as_ref().is_some_and(|w| !functions(w, over_rows).is_empty()) {
            bail!("WHERE decides about single rows and cannot contain a calculation such as SUM");
        }
        if functions(&expr, over_rows).is_empty() {
            bail!("a metric adds up rows: use SUM, COUNT, AVG, MIN, MAX, MEDIAN, STDDEV or VAR_POP, or MEASURE for a measure of a metric view");
        }
        for e in std::iter::once(&mut expr).chain(&mut filter) {
            let r = visit_expressions_mut(e, |x| {
                let ids = match x {
                    Expr::Identifier(i) => vec![i.clone()],
                    Expr::CompoundIdentifier(v) => v[qualifier_len(v, alias, &base)..].to_vec(),
                    _ => return ControlFlow::<()>::Continue(()),
                };
                let mut ids: Vec<Ident> = ids.iter().map(|i| exact(&norm(i))).collect();
                *x = if ids.len() == 1 { Expr::Identifier(ids.remove(0)) } else { Expr::CompoundIdentifier(ids) };
                ControlFlow::Continue(())
            });
            debug_assert!(r.is_continue());
        }
        let portable = std::iter::once(&expr).chain(&filter).all(|e| functions(e, |n| !AGGREGATES.contains(&n) && !PORTABLE.contains(&n)).is_empty());
        if let Some(filter) = filter {
            let _ = visit_expressions_mut(&mut expr, |x| {
                if let Expr::Function(f) = x
                    && function_name(f).is_some_and(|n| over_rows(&n))
                {
                    f.filter = Some(Box::new(match f.filter.take() {
                        Some(own) => Expr::BinaryOp { left: Box::new(Expr::Nested(own)), op: BinaryOperator::And, right: Box::new(Expr::Nested(Box::new(filter.clone()))) },
                        None => filter.clone(),
                    }));
                }
                ControlFlow::<()>::Continue(())
            });
        }
        Ok(Calculation { base, expr, portable })
    }

    /// The table or view as written in SQL.
    pub fn base_sql(&self) -> String {
        self.base.iter().map(|p| exact(p).to_string()).collect::<Vec<_>>().join(".")
    }

    /// The base columns it reads.
    pub fn columns(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let _ = visit_expressions(&self.expr, |x| {
            match x {
                Expr::Identifier(i) => out.extend([norm(i)]),
                Expr::CompoundIdentifier(v) => out.extend(v.first().map(norm)),
                _ => {}
            }
            ControlFlow::<()>::Continue(())
        });
        out
    }

    /// The calculation with bare column names, and whether every Ossie reader has its functions.
    pub fn expression(&self) -> (String, bool) {
        (self.expr.to_string(), self.portable)
    }

    fn qualified(&self, table: &[Ident]) -> Expr {
        let mut e = self.expr.clone();
        let _ = visit_expressions_mut(&mut e, |x| {
            let own = match x {
                Expr::Identifier(i) => vec![i.clone()],
                Expr::CompoundIdentifier(v) => v.clone(),
                _ => return ControlFlow::<()>::Continue(()),
            };
            *x = Expr::CompoundIdentifier(table.iter().cloned().chain(own).collect());
            ControlFlow::Continue(())
        });
        Expr::Nested(Box::new(e))
    }
}

/// Names of the functions called in `e` that `pick` accepts.
fn functions(e: &Expr, pick: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out = vec![];
    let _ = visit_expressions(e, |x| {
        if let Expr::Function(f) = x {
            let name = function_name(f).unwrap_or_else(|| f.name.to_string().to_lowercase());
            if pick(&name) {
                out.push(name);
            }
        }
        ControlFlow::<()>::Continue(())
    });
    out
}

/// What a calculation may not contain, whatever the engine thinks of it.
fn check_values(e: &Expr) -> Result<()> {
    let found = visit_expressions(e, |x| {
        let problem = match x {
            Expr::Subquery(_) | Expr::InSubquery { .. } | Expr::Exists { .. } => "a metric cannot contain a subquery; put it into a view",
            Expr::Value(ValueWithSpan { value: Value::Placeholder(_), .. }) => "a metric has no parameters; filter in the query that uses it",
            // The SQL writer would drop one of two quotes in a row.
            Expr::Value(ValueWithSpan { value: Value::SingleQuotedString(s), .. }) if s.contains("''") => "a text in a metric cannot contain two quotes in a row",
            Expr::Function(f) if f.over.is_some() => "a metric cannot contain a window function (OVER); put it into a view",
            Expr::Function(f) if is_metric(f) => "a metric cannot use another metric; write its calculation out",
            Expr::Function(f) if has_qualified_wildcard(f) => "write COUNT(*) without a table name",
            _ => return ControlFlow::Continue(()),
        };
        ControlFlow::Break(problem)
    });
    match found {
        ControlFlow::Break(problem) => bail!("{problem}"),
        ControlFlow::Continue(()) => Ok(()),
    }
}

fn has_qualified_wildcard(f: &Function) -> bool {
    matches!(&f.args, FunctionArguments::List(l) if l.args.iter().any(|a| matches!(a, FunctionArg::Unnamed(FunctionArgExpr::QualifiedWildcard(_)))))
}

/// Aggregates of the engine a metric may not use, because a condition cannot move into them.
pub fn supported_aggregate(name: &str) -> bool {
    AGGREGATES.contains(&name.to_lowercase().as_str())
}

fn is_metric(f: &Function) -> bool {
    function_name(f).as_deref() == Some("metric")
}

/// A query to run before the main one: any row means that the join would repeat rows.
pub struct Check {
    pub statement: Statement,
    pub message: String,
}

struct Expander<'a> {
    find: &'a dyn Fn(&str) -> Result<Calculation>,
    checks: Vec<Check>,
}

/// Replaces every `METRIC(name)`, and says what has to be checked before the query runs.
pub fn expand(statement: &mut Statement, find: &dyn Fn(&str) -> Result<Calculation>) -> Result<Vec<Check>> {
    let mut x = Expander { find, checks: vec![] };
    match statement.visit(&mut x) {
        ControlFlow::Break(e) => Err(e),
        ControlFlow::Continue(()) => Ok(x.checks),
    }
}

impl VisitorMut for Expander<'_> {
    type Break = anyhow::Error;
    /// Inner queries come first, so what is left here belongs to this query's own FROM.
    fn post_visit_query(&mut self, query: &mut Query) -> ControlFlow<Self::Break> {
        match self.query(query) {
            Ok(()) => ControlFlow::Continue(()),
            Err(e) => ControlFlow::Break(e),
        }
    }
}

impl Expander<'_> {
    fn query(&mut self, query: &mut Query) -> Result<()> {
        // Joined tables may be named by this query's WITH, whose metrics are already replaced.
        let head = Query {
            body: Box::new(SetExpr::Values(sqlparser::ast::Values { explicit_row: false, value_keyword: false, rows: vec![] })),
            order_by: None,
            limit_clause: None,
            fetch: None,
            ..query.clone()
        };
        let mut order: Vec<&mut Expr> = match query.order_by.as_mut().map(|o| &mut o.kind) {
            Some(OrderByKind::Expressions(list)) => list.iter_mut().map(|o| &mut o.expr).collect(),
            _ => vec![],
        };
        self.body(&mut query.body, &mut order, &head)?;
        let left = visit_expressions(&*query, |x| if matches!(x, Expr::Function(f) if is_metric(f)) { ControlFlow::Break(()) } else { ControlFlow::Continue(()) });
        if left.is_break() {
            bail!("METRIC(name) stands for a calculation over a group: use it in SELECT, HAVING or ORDER BY");
        }
        Ok(())
    }

    fn body(&mut self, body: &mut SetExpr, order: &mut [&mut Expr], head: &Query) -> Result<()> {
        match body {
            SetExpr::Select(select) => self.select(select, order, head),
            SetExpr::SetOperation { left, right, .. } => {
                self.body(left, &mut [], head)?;
                self.body(right, &mut [], head)
            }
            _ => Ok(()),
        }
    }

    fn select(&mut self, select: &mut Select, order: &mut [&mut Expr], head: &Query) -> Result<()> {
        let from = select.from.clone();
        for item in &mut select.projection {
            // The column is called like the metric unless the query names it.
            let name = match &*item {
                SelectItem::UnnamedExpr(Expr::Function(f)) if is_metric(f) => Some(called(f)?),
                _ => None,
            };
            match item {
                SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => self.replace(e, &from, head)?,
                _ => {}
            }
            if let (Some(name), SelectItem::UnnamedExpr(e)) = (name, &*item) {
                *item = SelectItem::ExprWithAlias { expr: e.clone(), alias: exact(&name) };
            }
        }
        for e in select.having.iter_mut().chain(order.iter_mut().map(|e| &mut **e)) {
            self.replace(e, &from, head)?;
        }
        Ok(())
    }

    fn replace(&mut self, e: &mut Expr, from: &[TableWithJoins], head: &Query) -> Result<()> {
        let r = visit_expressions_mut(e, |x| {
            let Expr::Function(f) = x else { return ControlFlow::Continue(()) };
            if !is_metric(f) {
                return ControlFlow::Continue(());
            }
            match called(f).and_then(|name| self.scoped(&name, from, head)) {
                Ok(new) => *x = new,
                Err(e) => return ControlFlow::Break(e),
            }
            ControlFlow::Continue(())
        });
        match r {
            ControlFlow::Break(e) => Err(e),
            ControlFlow::Continue(()) => Ok(()),
        }
    }

    /// The metric's calculation over the rows this FROM gives it.
    fn scoped(&mut self, name: &str, from: &[TableWithJoins], head: &Query) -> Result<Expr> {
        let calc = (self.find)(name)?;
        let base = calc.base_sql();
        let wrong = || anyhow!("METRIC({name}) is calculated from {base}: the query has to start with FROM {base} and can join other tables to it");
        let [TableWithJoins { relation, joins }] = from else { return Err(wrong()) };
        let (table, alias) = plain_table(relation).ok_or_else(wrong)?;
        if parts(table).as_ref() != Some(&calc.base) {
            return Err(wrong());
        }
        let qualifier: Vec<Ident> = match alias {
            Some(a) => vec![a.clone()],
            None => table.0.iter().filter_map(|p| p.as_ident().cloned()).collect(),
        };
        for join in joins {
            if let Some(statement) = repeats(join, head).map_err(|e| anyhow!("METRIC({name}): {e}"))?
                && !self.checks.iter().any(|c| c.statement == statement)
            {
                let message = format!(
                    "METRIC({name}): the join with {} finds several rows for one row of {base}, which would count that row more than once. Join something that has each key once",
                    short(&join.relation)
                );
                self.checks.push(Check { statement, message });
            }
        }
        Ok(calc.qualified(&qualifier))
    }
}

/// The name in `METRIC(name)` or `METRIC('name')`.
fn called(f: &Function) -> Result<String> {
    let usage = || anyhow!("write METRIC(name) with the name of one published metric");
    let FunctionArguments::List(l) = &f.args else { return Err(usage()) };
    if f.over.is_some() || f.filter.is_some() || !f.within_group.is_empty() || l.duplicate_treatment.is_some() || !l.clauses.is_empty() {
        bail!("METRIC(name) takes no FILTER, OVER or DISTINCT: filter the rows with WHERE");
    }
    match l.args.as_slice() {
        [FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Identifier(i)))] => Ok(i.value.to_lowercase()),
        [FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(ValueWithSpan { value: Value::SingleQuotedString(s), .. })))] => Ok(s.to_lowercase()),
        _ => Err(usage()),
    }
}

fn short(t: &TableFactor) -> String {
    match t {
        TableFactor::Table { name, alias, args, .. } => match (alias, args) {
            (Some(a), Some(_)) => format!("{name}(…) {}", a.name),
            (None, Some(_)) => format!("{name}(…)"),
            _ => name.to_string(),
        },
        TableFactor::Derived { alias: Some(a), .. } => a.name.to_string(),
        _ => "the joined table".into(),
    }
}

/// The query that finds a join key the joined relation has twice. `None`: the join cannot
/// repeat rows.
fn repeats(join: &Join, head: &Query) -> Result<Option<Statement>> {
    let on = match &join.join_operator {
        JoinOperator::LeftSemi(_) | JoinOperator::LeftAnti(_) => return Ok(None),
        JoinOperator::Join(c) | JoinOperator::Inner(c) | JoinOperator::Left(c) | JoinOperator::LeftOuter(c) => c,
        _ => bail!("only JOIN and LEFT JOIN can be combined with a metric"),
    };
    let (alias, table): (Option<&Ident>, Vec<String>) = match &join.relation {
        TableFactor::Table { name, alias, .. } => (alias.as_ref().map(|a| &a.name), parts(name).unwrap_or_default()),
        TableFactor::Derived { alias: Some(a), .. } => (Some(&a.name), vec![]),
        _ => bail!("give the joined table a name"),
    };
    let mut keys: Vec<Expr> = vec![];
    match on {
        JoinConstraint::Using(columns) => keys.extend(columns.iter().filter_map(|c| c.0.last().and_then(|p| p.as_ident()).map(|i| Expr::Identifier(i.clone())))),
        JoinConstraint::On(e) => {
            let mut work = vec![e];
            while let Some(e) = work.pop() {
                match e {
                    Expr::Nested(x) => work.push(x),
                    Expr::BinaryOp { left, op: BinaryOperator::And, right } => work.extend([left.as_ref(), right.as_ref()]),
                    Expr::BinaryOp { left, op: BinaryOperator::Eq, right } => match (side(left, alias, &table), side(right, alias, &table)) {
                        (Some(true), Some(false)) => keys.push((**left).clone()),
                        (Some(false), Some(true)) => keys.push((**right).clone()),
                        _ => {}
                    },
                    // Any further condition only removes matches.
                    _ => {}
                }
            }
        }
        _ => {}
    }
    if keys.is_empty() {
        bail!("join {} with table.column = table.column, so that it can be checked that no row is counted twice", short(&join.relation));
    }
    let list = |f: &dyn Fn(&Expr) -> String, sep: &str| keys.iter().map(f).collect::<Vec<_>>().join(sep);
    // Written as text for its shape only; the relation and the keys are put in as parsed.
    let mut statement = parse_one(&format!("SELECT 1 FROM t WHERE {} GROUP BY {} HAVING COUNT(*) > 1 LIMIT 1", list(&|_| "k IS NOT NULL".into(), " AND "), list(&|_| "k".into(), ", ")))?;
    let Statement::Query(q) = &mut statement else { unreachable!() };
    q.with = head.with.clone();
    let SetExpr::Select(s) = q.body.as_mut() else { unreachable!() };
    s.from[0].relation = join.relation.clone();
    let mut fill = keys.iter().cloned().chain(keys.iter().cloned());
    let mut put = |x: &mut Expr| {
        if matches!(x, Expr::Identifier(i) if i.value == "k") {
            *x = fill.next().unwrap_or_else(|| x.clone());
        }
        ControlFlow::<()>::Continue(())
    };
    let _ = visit_expressions_mut(&mut s.selection, &mut put);
    let _ = visit_expressions_mut(&mut s.group_by, &mut put);
    Ok(Some(statement))
}

/// Whether an expression reads the joined relation (true), only others (false), or cannot be
/// told because a column has no table name or both are mixed.
fn side(e: &Expr, alias: Option<&Ident>, table: &[String]) -> Option<bool> {
    let (mut joined, mut other, mut unknown) = (false, false, false);
    let _ = visit_expressions(e, |x| {
        match x {
            Expr::CompoundIdentifier(v) if qualifier_len(v, alias, table) > 0 => joined = true,
            Expr::CompoundIdentifier(_) => other = true,
            Expr::Identifier(_) | Expr::Subquery(_) => unknown = true,
            _ => {}
        }
        ControlFlow::<()>::Continue(())
    });
    if unknown || joined && other { None } else { Some(joined) }
}

#[derive(schemars::JsonSchema, Clone, Debug, Default, Serialize, Deserialize)]
pub struct MetricSpec {
    /// Used in SQL as `METRIC(name)`; made from the term when empty.
    #[serde(default)]
    pub name: String,
    /// The concept page this calculates. Empty: a new one is proposed with the metric.
    #[serde(default)]
    pub concept: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub synonyms: Vec<String>,
    #[serde(default)]
    pub definition: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub owner: String,
    pub sql: String,
    /// What the number counts, such as EUR or kg.
    #[serde(default)]
    pub unit: String,
}

/// What planning the SQL found out; never taken from the client.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Planned {
    pub base: String,
    pub columns: Vec<String>,
    pub data_type: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct MetricInfo {
    pub iri: String,
    pub name: String,
    pub sql: String,
    pub unit: String,
    pub data_type: String,
    pub base: Ref,
    pub columns: Vec<Ref>,
    /// Why it cannot be calculated any more: something it reads left the source.
    pub broken: Option<String>,
}

pub fn of_concept(store: &Store, iris: &Iris, concept: &str) -> Option<MetricInfo> {
    store.pointing(inv::CALCULATES, concept).filter_map(subject_of).find_map(|m| get(store, iris, &m))
}

pub fn by_name(store: &Store, iris: &Iris, name: &str) -> Option<MetricInfo> {
    get(store, iris, iris.metric(name).as_str())
}

fn get(store: &Store, iris: &Iris, iri: &str) -> Option<MetricInfo> {
    let refs = |all: Vec<String>| all.into_iter().map(|i| Ref { label: pages::asset_label(store, iris, &i), iri: i }).collect::<Vec<_>>();
    let base = refs(store.iris(iri, dct::SOURCE)).into_iter().next()?;
    let mut columns = refs(store.iris(iri, inv::READS_COLUMN));
    columns.sort_by(|a, b| a.label.cmp(&b.label));
    let gone: Vec<&str> = std::iter::once(&base).chain(&columns).filter(|r| !is_asset(store, &r.iri)).map(|r| r.label.as_str()).collect();
    Some(MetricInfo {
        iri: iri.to_string(),
        name: store.text(iri, dct::IDENTIFIER)?,
        sql: store.text(iri, rr::SQL_QUERY)?,
        unit: store.text(iri, inv::UNIT).unwrap_or_default(),
        data_type: store.text(iri, inv::DATA_TYPE).unwrap_or_default(),
        broken: (!gone.is_empty()).then(|| format!("{} no longer exists", gone.join(", "))),
        base,
        columns,
    })
}

fn is_asset(store: &Store, iri: &str) -> bool {
    [csvw::TABLE, csvw::COLUMN, rr::R2RML_VIEW, inv::VIEW_COLUMN].into_iter().any(|c| store.is_a(iri, c))
}

/// `Late shipment rate` -> `late_shipment_rate`.
pub fn name_for(title: &str) -> String {
    let s = slugify(title).replace('-', "_");
    let s = if s.starts_with(|c: char| c.is_ascii_lowercase()) { s } else { format!("m_{s}") };
    s.chars().take(63).collect()
}

fn changeset(iris: &Iris, spec: &MetricSpec, planned: &Planned) -> Changeset {
    let g = iris.graph(Layer::Concepts, &spec.domain);
    let mut cs = reference::graph_description(iris, Layer::Concepts, &spec.domain, &spec.domain, &format!("{} concepts", crate::semantics::title_case(&spec.domain)));
    let m = iris.metric(&spec.name);
    let text = |s: &str| Literal::new_simple_literal(s.trim());
    let node = |s: &str| NamedNode::new_unchecked(s);
    cs.add(m.clone(), rdf::TYPE.into_owned(), inv::METRIC.into_owned(), &g);
    cs.add(m.clone(), rdfs::LABEL.into_owned(), text(&spec.name), &g);
    cs.add(m.clone(), dct::IDENTIFIER.into_owned(), text(&spec.name), &g);
    cs.add(m.clone(), inv::CALCULATES.into_owned(), node(&spec.concept), &g);
    cs.add(m.clone(), rr::SQL_QUERY.into_owned(), text(&spec.sql), &g);
    cs.add(m.clone(), inv::DATA_TYPE.into_owned(), text(&planned.data_type), &g);
    cs.add(m.clone(), dct::SOURCE.into_owned(), node(&planned.base), &g);
    for c in &planned.columns {
        cs.add(m.clone(), inv::READS_COLUMN.into_owned(), node(c), &g);
    }
    if !spec.unit.trim().is_empty() {
        cs.add(m, inv::UNIT.into_owned(), text(&spec.unit), &g);
    }
    cs
}

/// Fills in what the spec leaves open and refuses a second calculation of one term.
/// Returns the metric that is published now, if this changes one.
pub fn complete(iris: &Iris, store: &Store, spec: &mut MetricSpec) -> Result<Option<MetricInfo>> {
    spec.sql = spec.sql.trim().trim_end_matches(';').trim_end().to_string();
    spec.name = spec.name.trim().to_string();
    let mut current = None;
    if spec.concept.trim().is_empty() {
        spec.concept.clear();
        if spec.title.trim().is_empty() {
            bail!("a metric needs a term: choose a concept page or give a name and a definition");
        }
        let wanted = crate::resolve::normalize(&spec.title);
        if let Some(p) = pages::list(store, iris).into_iter().find(|p| std::iter::once(&p.title).chain(&p.synonyms).any(|l| crate::resolve::normalize(l) == wanted)) {
            bail!("there is already a concept page \"{}\"; choose it as the term", p.title);
        }
    } else {
        let page = pages::get(store, iris, &spec.concept).ok_or_else(|| anyhow!("{} is not a concept page", spec.concept))?;
        spec.title = page.title;
        spec.domain = page.domain;
        current = page.metric;
        match &current {
            Some(m) if spec.name.is_empty() => spec.name = m.name.clone(),
            Some(m) if spec.name != m.name => bail!("\"{}\" is already calculated by METRIC({}); change that metric", spec.title, m.name),
            _ => {}
        }
    }
    if spec.name.is_empty() {
        spec.name = name_for(&spec.title);
    }
    if !crate::views::valid_name(&spec.name) {
        bail!("metric names use lower-case letters, digits and underscores, starting with a letter");
    }
    if current.is_none() && by_name(store, iris, &spec.name).is_some() {
        bail!("METRIC({}) already exists for \"{}\"; choose another name", spec.name, store.iri(iris.metric(&spec.name).as_str(), inv::CALCULATES).map(|c| label_of(store, &c)).unwrap_or_default());
    }
    Ok(current)
}

/// A proposal to add or change a metric, after [`complete`].
pub fn proposal(iris: &Iris, store: &Store, mut spec: MetricSpec, planned: &Planned, by: &str) -> Result<Proposal> {
    let current = complete(iris, store, &mut spec)?;
    let new_concept = spec.concept.is_empty();
    let mut cs = Changeset::default();
    if new_concept {
        let page =
            PageSpec { title: spec.title.clone(), synonyms: spec.synonyms.clone(), definition: spec.definition.clone(), domain: spec.domain.clone(), owner: spec.owner.clone(), ..Default::default() };
        let page = pages::proposal(iris, store, page, by)?;
        spec.concept = page.subject.clone();
        spec.domain = page.domain.clone();
        cs = page.changeset()?;
    }
    cs.extend(changeset(iris, &spec, planned));
    let metric = iris.metric(&spec.name);
    cs.removed = store.about(metric.as_str());
    let cs = cs.normalized();
    // Only who reviewed it would change.
    let known = cs.added.iter().filter(|q| q.subject == metric.as_ref().into()).all(|q| store.contains(q).unwrap_or(false));
    if known && cs.removed.iter().all(|q| q.predicate == prov::WAS_ATTRIBUTED_TO) {
        bail!("nothing changed");
    }
    let reads = |base: &str, columns: Vec<String>| format!("{}: {}", pages::asset_label(store, iris, base), if columns.is_empty() { "rows only".into() } else { columns.join(", ") });
    let mut evidence = vec![Evidence { label: "Calculation".into(), detail: spec.sql.clone(), weight: 0.0 }];
    if let Some(m) = &current {
        evidence.push(Evidence { label: "Calculation until now".into(), detail: m.sql.clone(), weight: 0.0 });
    }
    evidence.push(Evidence { label: "Reads".into(), detail: reads(&planned.base, planned.columns.iter().map(|c| label_of(store, c)).collect()), weight: 0.0 });
    if new_concept {
        evidence.push(Evidence { label: "New term".into(), detail: spec.definition.trim().to_string(), weight: 0.0 });
    }
    if !spec.unit.trim().is_empty() {
        evidence.push(Evidence { label: "Unit".into(), detail: spec.unit.trim().to_string(), weight: 0.0 });
    }
    let mut p = Proposal::new(
        ProposalKind::Metric,
        format!("metric:{}", spec.name),
        &spec.domain,
        format!("{} metric: {}", if current.is_some() { "Change" } else { "Add" }, spec.title.trim()),
        iris.metric(&spec.name).into_string(),
        spec.concept.clone(),
        1.0,
        evidence,
        &cs,
    );
    p.proposed_by = by.to_string();
    p.payload = serde_json::json!({"metric": spec, "new_concept": new_concept});
    Ok(p)
}

/// Removes the calculation; the term stays.
pub fn retire_proposal(iris: &Iris, store: &Store, name: &str, by: &str) -> Result<Proposal> {
    let m = by_name(store, iris, name).ok_or_else(|| anyhow!("there is no published metric {name}"))?;
    let concept = store.iri(&m.iri, inv::CALCULATES).unwrap_or_default();
    let domain = pages::get(store, iris, &concept).map(|p| p.domain).unwrap_or_else(|| "shared".into());
    let cs = Changeset { added: vec![], removed: store.about(&m.iri) };
    let mut p = Proposal::new(
        ProposalKind::Metric,
        format!("metric:{name}"),
        &domain,
        format!("Retire metric: {}", label_of(store, &concept)),
        m.iri,
        concept,
        1.0,
        vec![Evidence { label: "Effect".into(), detail: format!("Queries that use METRIC({name}) stop working once this is published. The concept page stays."), weight: 0.0 }],
        &cs,
    );
    p.proposed_by = by.to_string();
    Ok(p)
}

/// A metric is kept with its term: when the page moves to another domain, so does the metric.
pub(crate) fn moved(store: &Store, iris: &Iris, concept: &str, domain: &str) -> Changeset {
    let to = iris.graph(Layer::Concepts, domain);
    let removed: Vec<Quad> = store.pointing(inv::CALCULATES, concept).filter_map(subject_of).flat_map(|m| store.about(&m)).collect();
    let added = removed.iter().map(|q| Quad::new(q.subject.clone(), q.predicate.clone(), q.object.clone(), to.clone())).collect();
    Changeset { added, removed }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(sql: &str) -> Result<Calculation> {
        Calculation::parse(sql)
    }

    #[test]
    fn reads_one_calculation_over_one_table() {
        let c = parse("SELECT SUM(o.Revenue - o.cost) / SUM(revenue) AS margin FROM erp.sales.Orders AS o WHERE status <> 'cancelled'").unwrap();
        assert_eq!(c.base, ["erp", "sales", "orders"]);
        assert_eq!(c.columns().into_iter().collect::<Vec<_>>(), ["cost", "revenue", "status"]);
        assert_eq!(c.expression(), ("SUM(revenue - cost) FILTER (WHERE status <> 'cancelled') / SUM(revenue) FILTER (WHERE status <> 'cancelled')".into(), true));
        let own = parse("SELECT COUNT(*) FILTER (WHERE a = 1 OR b = 2) FROM views.x WHERE c OR d").unwrap();
        assert_eq!(own.expression().0, "COUNT(*) FILTER (WHERE (a = 1 OR b = 2) AND (c OR d))");
        let quoted = parse("SELECT SUM(\"Net Amount\") FROM a.b.\"My Table\"").unwrap();
        assert_eq!((quoted.base_sql().as_str(), quoted.expression().0.as_str()), ("a.b.\"My Table\"", "SUM(\"Net Amount\")"));
        assert!(!parse("SELECT SUM(date_part('year', d)) FROM a.b.c").unwrap().expression().1);
        for bad in [
            "SELECT a FROM t",
            "SELECT 1 FROM t",
            "SELECT SUM(a), SUM(b) FROM t",
            "SELECT SUM(a) FROM t GROUP BY b",
            "SELECT SUM(a) FROM t JOIN u ON t.x = u.x",
            "SELECT SUM(a) FROM t, u",
            "SELECT DISTINCT SUM(a) FROM t",
            "SELECT SUM(a) FROM t LIMIT 1",
            "SELECT SUM(a) FROM t HAVING SUM(a) > 1",
            "SELECT SUM(a) FROM (SELECT * FROM t) x",
            "SELECT SUM(a) OVER () FROM t",
            "SELECT SUM(a) FROM t WHERE b IN (SELECT b FROM u)",
            "SELECT SUM(a) FROM t WHERE b = $b",
            "WITH t AS (SELECT 1 AS a) SELECT SUM(a) FROM t",
            "SELECT SUM(a) FROM SPARQL_TABLE('SELECT ?a WHERE {}') g",
            "SELECT METRIC(x) + SUM(a) FROM t",
            "SELECT SUM(a) FROM t UNION SELECT SUM(b) FROM t",
            "DELETE FROM t",
            "SELECT SUM(a) FROM t; SELECT 1",
            "SELECT SUM(a) FROM t WHERE b = 'x''''y'",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    fn run(sql: &str) -> Result<(String, Vec<String>)> {
        let find = |n: &str| if n == "margin" { parse("SELECT SUM(p) / SUM(r) FROM e.s.o WHERE ok") } else { bail!("no metric {n}") };
        let mut statement = parse_one(sql)?;
        let checks = expand(&mut statement, &find)?;
        Ok((statement.to_string(), checks.iter().map(|c| c.statement.to_string()).collect()))
    }

    #[test]
    fn stands_for_the_calculation_of_each_group() {
        let calc = |t: &str| format!("(SUM({t}.p) FILTER (WHERE {t}.ok) / SUM({t}.r) FILTER (WHERE {t}.ok))");
        let (sql, checks) = run("SELECT x.c, METRIC(margin) FROM e.s.o AS x GROUP BY x.c HAVING metric('Margin') > 0 ORDER BY METRIC(margin) DESC").unwrap();
        assert_eq!(sql, format!("SELECT x.c, {m} AS margin FROM e.s.o AS x GROUP BY x.c HAVING {m} > 0 ORDER BY {m} DESC", m = calc("x")));
        assert!(checks.is_empty());
        assert_eq!(run("SELECT METRIC(margin) * 100 AS pct FROM e.s.o").unwrap().0, format!("SELECT {} * 100 AS pct FROM e.s.o", calc("e.s.o")));
        // Each query is read with its own FROM.
        let nested = run("WITH a AS (SELECT METRIC(margin) FROM e.s.o i) SELECT * FROM a UNION ALL SELECT METRIC(margin) FROM e.s.o j").unwrap().0;
        assert!(nested.contains(&calc("i")) && nested.contains(&calc("j")), "{nested}");
        // Text that only mentions the word stays as it is.
        assert_eq!(run("SELECT 'METRIC(margin)' FROM metric_views").unwrap().0, "SELECT 'METRIC(margin)' FROM metric_views");
        for bad in [
            "SELECT METRIC(nope) FROM e.s.o",
            "SELECT METRIC(margin) FROM e.s.other",
            "SELECT METRIC(margin) FROM (SELECT * FROM e.s.o) x",
            "SELECT METRIC(margin) FROM e.s.o, e.s.b",
            "SELECT 1 FROM e.s.o WHERE METRIC(margin) > 1",
            "SELECT (SELECT 1 FROM b WHERE METRIC(margin) > 1) FROM e.s.o",
            "SELECT METRIC(margin) OVER () FROM e.s.o",
            "SELECT METRIC(margin) FILTER (WHERE a) FROM e.s.o",
            "SELECT METRIC(a, b) FROM e.s.o",
            "SELECT METRIC(margin)",
        ] {
            assert!(run(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn joins_are_checked_for_repeated_rows() {
        let (_, checks) = run("SELECT METRIC(margin) FROM e.s.o t JOIN SPARQL_TABLE('SELECT ?raw WHERE { ?s ?p ''x'' }') g ON (t.c = g.raw) AND g.kind = 'a' AND t.d > g.e").unwrap();
        assert_eq!(checks, ["SELECT 1 FROM SPARQL_TABLE('SELECT ?raw WHERE { ?s ?p ''x'' }') g WHERE g.kind IS NOT NULL AND g.raw IS NOT NULL GROUP BY g.kind, g.raw HAVING COUNT(*) > 1 LIMIT 1"]);
        let (_, with) = run("WITH k AS (SELECT id FROM x) SELECT METRIC(margin), METRIC(margin) FROM e.s.o t LEFT JOIN k USING (id)").unwrap();
        assert_eq!(with, ["WITH k AS (SELECT id FROM x) SELECT 1 FROM k WHERE id IS NOT NULL GROUP BY id HAVING COUNT(*) > 1 LIMIT 1"]);
        assert!(run("SELECT METRIC(margin) FROM e.s.o t LEFT SEMI JOIN k ON t.a = k.a").unwrap().1.is_empty());
        for bad in ["CROSS JOIN k", "JOIN k ON a = b", "JOIN k ON t.a > k.a", "FULL JOIN k ON t.a = k.a", "RIGHT JOIN k ON t.a = k.a", "JOIN k ON t.a + k.a = 1", "NATURAL JOIN k"] {
            assert!(run(&format!("SELECT METRIC(margin) FROM e.s.o t {bad}")).is_err(), "{bad}");
        }
    }
}
