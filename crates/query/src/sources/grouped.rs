//! Counting and adding up at the source.
//!
//! `SELECT region, SUM(amount) FROM sales GROUP BY region` has as many rows as there are regions.
//! Reading all sales to find that out would take long, and cost money where a warehouse is paid
//! for its time. So a grouping of one table is sent as a whole: by its columns and by the days,
//! months and years in them, with sums of columns and of what is calculated from them.
//!
//! A join with another source happens here. Then the rows of a group that have the same key are
//! added up at the source, joined, and added up again ([`below`]).
//!
//! It is only sent where the answer is the same as here: every condition is one the source
//! understands exactly, and two values that are equal there are equal here. Everything else is
//! read row by row as before.

use super::databricks::DatabricksTable;
use super::live::LiveTable;
use super::postgres::PostgresTable;
use crate::sql_gen::Dialect;
use datafusion::arrow::datatypes::DataType;
use datafusion::common::tree_node::{Transformed, TransformedResult, TreeNode};
use datafusion::common::{Column, Result};
use datafusion::common::{JoinType, ScalarValue};
use datafusion::datasource::{TableProvider, provider_as_source, source_as_provider};
use datafusion::functions_aggregate::{
    count::count_udaf,
    min_max::{max_udaf, min_udaf},
    sum::sum_udaf,
};
use datafusion::logical_expr::expr::{AggregateFunction, ScalarFunction};
use datafusion::logical_expr::{Aggregate, Expr, LogicalPlan, LogicalPlanBuilder, Projection, TableProviderFilterPushDown};
use datafusion::logical_expr::{AggregateUDF, BinaryExpr, ExprSchemable, Join, JoinConstraint, Operator, cast, lit, when};
use datafusion::optimizer::{ApplyOrder, OptimizerConfig, OptimizerRule};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

/// A number calculated from the columns of a row: whole numbers, or fractions of 64 bits.
#[derive(Clone, Debug)]
pub enum Term {
    Column(String),
    Int(i64),
    Fraction(f64),
    /// A whole number as a fraction.
    ToFraction(Box<Term>),
    Both(Box<Term>, char, Box<Term>),
    First(Vec<Term>),
    Case(Vec<(Expr, Term)>, Option<Box<Term>>),
}

/// How a source writes its columns.
pub trait Write {
    fn dialect(&self) -> Dialect;
    /// A column that holds numbers, and whether they are fractions.
    fn number(&self, column: &str) -> Option<(bool, String)>;
    /// A condition that means the same there.
    fn condition(&mut self, e: &Expr) -> Option<String>;
}

impl Term {
    /// In the order in which it is read, since some sources count their parameters.
    pub fn write(&self, w: &mut dyn Write) -> Option<(bool, String)> {
        let d = w.dialect();
        let fraction = |sql: String| match d {
            Dialect::MySql => format!("({sql} + 0E0)"),
            Dialect::Snowflake => format!("{sql}::FLOAT"),
            Dialect::SqlServer => format!("CAST({sql} AS float)"),
            Dialect::Postgres => format!("{sql}::double precision"),
            _ => format!("CAST({sql} AS DOUBLE)"),
        };
        Some(match self {
            Term::Column(c) => w.number(c)?,
            Term::Int(i) => (false, if *i < 0 { format!("({i})") } else { i.to_string() }),
            Term::Fraction(x) if x.is_finite() => (true, fraction(if *x < 0.0 { format!("({x:e})") } else { format!("{x:e}") })),
            Term::Fraction(_) => return None,
            Term::ToFraction(t) => match t.write(w)? {
                (true, sql) => (true, sql),
                (false, sql) => (true, fraction(sql)),
            },
            Term::Both(a, op, b) => {
                let ((x, a), (y, b)) = (a.write(w)?, b.write(w)?);
                if x != y {
                    return None;
                }
                (x, format!("({a} {op} {b})"))
            }
            Term::First(all) => {
                let all = all.iter().map(|t| t.write(w)).collect::<Option<Vec<_>>>()?;
                let is = all.first()?.0;
                if all.iter().any(|t| t.0 != is) {
                    return None;
                }
                (is, format!("COALESCE({})", all.into_iter().map(|t| t.1).collect::<Vec<_>>().join(", ")))
            }
            Term::Case(cases, or) => {
                let (mut sql, mut is) = (String::from("CASE"), None);
                for (e, t) in cases {
                    let e = w.condition(e)?;
                    let (x, t) = t.write(w)?;
                    if is.is_some_and(|is| is != x) {
                        return None;
                    }
                    is = Some(x);
                    sql += &format!(" WHEN {e} THEN {t}");
                }
                if let Some(t) = or {
                    let (x, t) = t.write(w)?;
                    if is != Some(x) {
                        return None;
                    }
                    sql += &format!(" ELSE {t}");
                }
                (is?, format!("({sql} END)"))
            }
        })
    }
}

/// What is counted or added up.
#[derive(Clone, Debug)]
pub enum Of {
    Rows,
    Column(String),
    Number(Term),
}

/// One number for each group.
#[derive(Clone, Debug)]
pub struct Sum {
    pub what: What,
    pub of: Of,
    /// Every value once.
    pub distinct: bool,
    /// Only these rows.
    pub only: Option<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

/// What of a date is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The first day of its week, month and so on.
    Start(Unit),
    /// Which month of the year, day of the month and so on.
    Number(Unit),
}

impl Unit {
    fn of(name: &str) -> Option<Unit> {
        Some(match name.to_ascii_lowercase().as_str() {
            "day" => Unit::Day,
            "week" => Unit::Week,
            "month" => Unit::Month,
            "quarter" => Unit::Quarter,
            "year" => Unit::Year,
            _ => return None,
        })
    }
}

impl Part {
    /// From a day, as a day or a number.
    pub fn write(self, day: &str, d: Dialect) -> Option<String> {
        let name = |u: Unit| format!("{u:?}").to_uppercase();
        Some(match (self, d) {
            (Part::Start(Unit::Day), _) => day.into(),
            (Part::Start(Unit::Month), Dialect::MySql) => format!("CAST(DATE_FORMAT({day}, '%Y-%m-01') AS DATE)"),
            (Part::Start(Unit::Year), Dialect::MySql) => format!("CAST(DATE_FORMAT({day}, '%Y-01-01') AS DATE)"),
            (Part::Start(_), Dialect::MySql) => return None,
            (Part::Start(Unit::Month), Dialect::SqlServer) => format!("DATEFROMPARTS(YEAR({day}), MONTH({day}), 1)"),
            (Part::Start(Unit::Year), Dialect::SqlServer) => format!("DATEFROMPARTS(YEAR({day}), 1, 1)"),
            // A setting of the session decides on which day a week begins.
            (Part::Start(_), Dialect::SqlServer) => return None,
            // The account decides on which day a week begins.
            (Part::Start(Unit::Week), Dialect::Snowflake) => return None,
            (Part::Start(u), Dialect::Postgres) => format!("DATE_TRUNC('{}', {day}::timestamp)::date", name(u)),
            (Part::Start(u), _) => format!("CAST(DATE_TRUNC('{}', {day}) AS DATE)", name(u)),
            // The first week of a year is not the same everywhere.
            (Part::Number(Unit::Week), _) => return None,
            (Part::Number(u), Dialect::SqlServer) => format!("DATEPART({}, {day})", name(u).to_lowercase()),
            (Part::Number(u), Dialect::Postgres) => format!("EXTRACT({} FROM {day})::bigint", name(u)),
            (Part::Number(u), _) => format!("EXTRACT({} FROM {day})", name(u)),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Group {
    pub column: String,
    pub part: Option<Part>,
}

/// What a source is asked for: the groups in this order, then the sums.
#[derive(Clone, Debug)]
pub struct Grouping {
    pub groups: Vec<Group>,
    pub sums: Vec<Sum>,
    pub wheres: Vec<Expr>,
}

impl Grouping {
    /// The columns of the answer: `g0`, `g1`, ..., `a0`, `a1`, ...
    pub fn names(&self) -> Vec<String> {
        (0..self.groups.len()).map(|i| format!("g{i}")).chain((0..self.sums.len()).map(|i| format!("a{i}"))).collect()
    }
}

/// Sends a grouping to the source where it can.
#[derive(Debug)]
pub struct AtTheSource;

impl AtTheSource {
    /// The rules of DataFusion with this one among them: after the conditions have reached the
    /// tables, and before a count of different values is taken apart.
    pub fn among_the_others() -> Vec<Arc<dyn OptimizerRule + Send + Sync>> {
        let mut rules = datafusion::optimizer::Optimizer::new().rules;
        let at = rules.iter().position(|r| r.name() == "single_distinct_aggregation_to_group_by").unwrap_or(rules.len());
        rules.insert(at, Arc::new(AtTheSource));
        rules
    }
}

fn pushed(a: &Aggregate) -> Result<Option<LogicalPlan>> {
    Ok(match sent(a)? {
        Some(new) => Some(new),
        None => below(a)?,
    })
}

impl OptimizerRule for AtTheSource {
    fn name(&self) -> &str {
        "group_at_the_source"
    }
    fn apply_order(&self) -> Option<ApplyOrder> {
        Some(ApplyOrder::BottomUp)
    }
    fn rewrite(&self, plan: LogicalPlan, _config: &dyn OptimizerConfig) -> Result<Transformed<LogicalPlan>> {
        let LogicalPlan::Aggregate(a) = &plan else { return Ok(Transformed::no(plan)) };
        match pushed(a)? {
            Some(new) => Ok(Transformed::yes(new)),
            None => Ok(Transformed::no(plan)),
        }
    }
}

fn bare(e: &Expr) -> &Expr {
    match e {
        Expr::Alias(a) => bare(&a.expr),
        e => e,
    }
}

/// The table or join under a plan that only renames, chooses and calculates columns.
fn leaf(plan: &LogicalPlan) -> &LogicalPlan {
    match plan {
        LogicalPlan::SubqueryAlias(a) => leaf(&a.input),
        LogicalPlan::Projection(p) => leaf(&p.input),
        _ => plan,
    }
}

/// An expression over such a plan as one over its [`leaf`].
fn inside(plan: &LogicalPlan, e: &Expr) -> Option<Expr> {
    let input = match plan {
        LogicalPlan::SubqueryAlias(a) => &a.input,
        LogicalPlan::Projection(p) => &p.input,
        _ => return Some(e.clone()),
    };
    let mut fine = true;
    let e = e
        .clone()
        .transform_up(|x| {
            let Expr::Column(c) = &x else { return Ok(Transformed::no(x)) };
            let at = plan.schema().index_of_column(c)?;
            let new = match plan {
                LogicalPlan::Projection(p) => bare(&p.expr[at]).clone(),
                _ => Expr::Column(Column::from(input.schema().qualified_field(at))),
            };
            // Written twice it would be thrown twice.
            fine &= !new.is_volatile();
            Ok(Transformed::yes(new))
        })
        .data()
        .ok()?;
    if fine { inside(input, &e) } else { None }
}

fn function<'a>(e: &'a Expr, name: &str) -> Option<&'a [Expr]> {
    match e {
        Expr::ScalarFunction(ScalarFunction { func, args }) if func.name() == name => Some(args),
        _ => None,
    }
}

fn group(e: &Expr) -> Option<Group> {
    let column = |e: &Expr| match bare(e) {
        Expr::Column(c) => Some(c.name.clone()),
        Expr::Cast(c) if matches!(c.field.data_type(), DataType::Timestamp(..)) => match bare(&c.expr) {
            Expr::Column(c) => Some(c.name.clone()),
            _ => None,
        },
        _ => None,
    };
    let unit = |e: &Expr| match bare(e) {
        Expr::Literal(v, _) => Unit::of(v.try_as_str()??),
        _ => None,
    };
    let e = bare(e);
    if let Some([u, c]) = function(e, "date_trunc") {
        return Some(Group { column: column(c)?, part: Some(Part::Start(unit(u)?)) });
    }
    if let Some([u, c]) = function(e, "date_part") {
        return Some(Group { column: column(c)?, part: Some(Part::Number(unit(u)?)) });
    }
    match e {
        Expr::Column(c) => Some(Group { column: c.name.clone(), part: None }),
        Expr::Cast(c) if *c.field.data_type() == DataType::Date32 => match bare(&c.expr) {
            Expr::Column(c) => Some(Group { column: c.name.clone(), part: Some(Part::Start(Unit::Day)) }),
            _ => None,
        },
        _ => None,
    }
}

fn term(e: &Expr) -> Option<Term> {
    Some(match bare(e) {
        Expr::Column(c) => Term::Column(c.name.clone()),
        Expr::Literal(ScalarValue::Int64(Some(i)), _) => Term::Int(*i),
        Expr::Literal(ScalarValue::Float64(Some(x)), _) => Term::Fraction(*x),
        Expr::Cast(c) if *c.field.data_type() == DataType::Float64 => Term::ToFraction(Box::new(term(&c.expr)?)),
        // A quotient is not the same everywhere: whole numbers, and nothing below the line.
        Expr::BinaryExpr(BinaryExpr { left, op, right }) => {
            let op = match op {
                Operator::Plus => '+',
                Operator::Minus => '-',
                Operator::Multiply => '*',
                _ => return None,
            };
            Term::Both(Box::new(term(left)?), op, Box::new(term(right)?))
        }
        Expr::Case(c) if c.expr.is_none() => {
            let or = match &c.else_expr {
                Some(e) if matches!(bare(e), Expr::Literal(v, _) if v.is_null()) => None,
                Some(e) => Some(Box::new(term(e)?)),
                None => None,
            };
            Term::Case(c.when_then_expr.iter().map(|(w, t)| Some((unqualified(w)?, term(t)?))).collect::<Option<_>>()?, or)
        }
        e => Term::First(function(e, "coalesce")?.iter().map(term).collect::<Option<_>>()?),
    })
}

/// A condition as a table is asked it.
fn unqualified(e: &Expr) -> Option<Expr> {
    e.clone()
        .transform_up(|x| {
            Ok(match x {
                Expr::Column(c) => Transformed::yes(Expr::Column(Column::from_name(c.name))),
                x => Transformed::no(x),
            })
        })
        .data()
        .ok()
}

fn what(f: &AggregateFunction) -> Option<What> {
    if !f.params.order_by.is_empty() || f.params.null_treatment.is_some() || f.params.args.len() != 1 {
        return None;
    }
    let what = match f.func.name() {
        "count" => What::Count,
        "sum" => What::Sum,
        "avg" => What::Avg,
        "min" => What::Min,
        "max" => What::Max,
        _ => return None,
    };
    (!f.params.distinct || what == What::Count).then_some(what)
}

fn sum(e: &Expr) -> Option<Sum> {
    let Expr::AggregateFunction(f) = bare(e) else { return None };
    let what = what(f)?;
    let arg = bare(&f.params.args[0]);
    let of = match arg {
        Expr::Column(c) => Of::Column(c.name.clone()),
        Expr::Literal(v, _) if what == What::Count && !v.is_null() && !f.params.distinct => Of::Rows,
        // An average is worked out as a fraction, also of whole numbers.
        Expr::Cast(c) if what == What::Avg && *c.field.data_type() == DataType::Float64 && matches!(bare(&c.expr), Expr::Column(_)) => match bare(&c.expr) {
            Expr::Column(c) => Of::Column(c.name.clone()),
            _ => return None,
        },
        _ if matches!(what, What::Sum | What::Avg | What::Count) && !f.params.distinct => Of::Number(term(arg)?),
        _ => return None,
    };
    let only = match &f.params.filter {
        Some(e) => Some(unqualified(e)?),
        None => None,
    };
    Some(Sum { what, of, distinct: f.params.distinct, only })
}

/// The conditions that have to mean the same at the source, besides those of the scan.
fn conditions(sums: &[Sum]) -> Vec<Expr> {
    fn of(t: &Term, to: &mut Vec<Expr>) {
        match t {
            Term::ToFraction(t) => of(t, to),
            Term::Both(a, _, b) => {
                of(a, to);
                of(b, to)
            }
            Term::First(all) => all.iter().for_each(|t| of(t, to)),
            Term::Case(cases, or) => {
                for (e, t) in cases {
                    to.push(e.clone());
                    of(t, to)
                }
                if let Some(t) = or {
                    of(t, to)
                }
            }
            _ => {}
        }
    }
    let mut out = vec![];
    for s in sums {
        out.extend(s.only.clone());
        if let Of::Number(t) = &s.of {
            of(t, &mut out)
        }
    }
    out
}

fn sent(a: &Aggregate) -> Result<Option<LogicalPlan>> {
    let LogicalPlan::TableScan(scan) = leaf(&a.input) else { return Ok(None) };
    if scan.fetch.is_some() {
        return Ok(None);
    }
    let groups: Option<Vec<Group>> = a.group_expr.iter().map(|g| group(&inside(&a.input, bare(g))?)).collect();
    let sums: Option<Vec<Sum>> = a.aggr_expr.iter().map(|e| sum(&inside(&a.input, bare(e))?)).collect();
    let (Some(groups), Some(sums)) = (groups, sums) else { return Ok(None) };
    let whole = source_as_provider(&scan.source)?;
    let provider = whole.downcast_ref::<crate::hybrid::SelectedColumns>().map_or(&whole, |s| &s.inner);
    let provider = super::federated::alone(provider);
    let inner = conditions(&sums);
    if provider.supports_filters_pushdown(&scan.filters.iter().chain(&inner).collect::<Vec<_>>())?.iter().any(|f| *f != TableProviderFilterPushDown::Exact) {
        return Ok(None);
    }
    let asked = Grouping { groups, sums, wheres: scan.filters.clone() };
    let answer: Option<Arc<dyn TableProvider>> = if let Some(t) = provider.downcast_ref::<LiveTable>() {
        t.grouped(&asked)
    } else if let Some(t) = provider.downcast_ref::<DatabricksTable>() {
        t.grouped(&asked)
    } else if let Some(t) = provider.downcast_ref::<PostgresTable>() {
        t.grouped(&asked)
    } else {
        None
    };
    let Some(answer) = answer else { return Ok(None) };
    let is = answer.schema();
    // A part of a date arrives as a day or a number, and becomes what it is called here.
    let part = |i: usize| asked.groups.get(i).is_some_and(|g| g.part.is_some());
    if is.fields().len() != a.schema.fields().len() || is.fields().iter().zip(a.schema.fields()).enumerate().any(|(i, (new, old))| new.data_type() != old.data_type() && !part(i)) {
        return Ok(None);
    }
    // The result keeps the names the rest of the query knows.
    let columns = asked
        .names()
        .into_iter()
        .enumerate()
        .map(|(i, name)| {
            let (relation, field) = a.schema.qualified_field(i);
            let column = Expr::Column(Column::new(Some(scan.table_name.clone()), name));
            let column = if is.field(i).data_type() == field.data_type() { column } else { cast(column, field.data_type().clone()) };
            column.alias_qualified(relation.cloned(), field.name())
        })
        .collect();
    let input = LogicalPlanBuilder::scan(scan.table_name.clone(), provider_as_source(answer), None)?.build()?;
    Ok(Some(LogicalPlan::Projection(Projection::try_new_with_schema(columns, Arc::new(input), a.schema.clone())?)))
}

/// About how many rows are read below.
fn rows(plan: &LogicalPlan) -> usize {
    match leaf(plan) {
        LogicalPlan::TableScan(t) => source_as_provider(&t.source).ok().and_then(|p| p.statistics()).and_then(|s| s.num_rows.get_value().copied()).unwrap_or(0),
        LogicalPlan::Join(j) => rows(&j.left).max(rows(&j.right)),
        _ => 0,
    }
}

/// Adds up one side of a join before it is joined. `SUM(sale.amount) GROUP BY customer.region`
/// needs one sum for each customer number, and not every sale: those are added up where they are,
/// joined with the customers, and added up again for each region.
fn below(a: &Aggregate) -> Result<Option<LogicalPlan>> {
    let LogicalPlan::Join(j) = leaf(&a.input) else { return Ok(None) };
    if j.filter.is_some() || j.on.is_empty() {
        return Ok(None);
    }
    let resolved = |all: &[Expr]| all.iter().map(|e| inside(&a.input, bare(e)).filter(|e| !e.is_volatile())).collect::<Option<Vec<Expr>>>();
    let (Some(groups), Some(sums)) = (resolved(&a.group_expr), resolved(&a.aggr_expr)) else { return Ok(None) };
    if groups.iter().any(|g| matches!(g, Expr::GroupingSet(_))) {
        return Ok(None);
    }
    // Every row of this side is in the answer as often as it has partners, or once without one.
    let mut sides = vec![];
    if matches!(j.join_type, JoinType::Inner | JoinType::Left | JoinType::LeftSemi | JoinType::LeftAnti) {
        sides.push(true)
    }
    if matches!(j.join_type, JoinType::Inner | JoinType::Right | JoinType::RightSemi | JoinType::RightAnti) {
        sides.push(false)
    }
    if sides.len() == 2 && rows(&j.right) > rows(&j.left) {
        sides.reverse()
    }
    for left in sides {
        if let Some(new) = one_side(a, j, &groups, &sums, left)? {
            return Ok(Some(new));
        }
    }
    Ok(None)
}

/// The columns of a plan that is being made, each of them once.
#[derive(Default)]
struct Made {
    prefix: &'static str,
    all: Vec<(Expr, Expr)>,
}

impl Made {
    /// The column that holds this.
    fn add(&mut self, e: Expr) -> Expr {
        if let Some((_, c)) = self.all.iter().find(|(x, _)| *x == e) {
            return c.clone();
        }
        let c = if matches!(e, Expr::Column(_)) { e.clone() } else { Expr::Column(Column::from_name(format!("{}{}", self.prefix, self.all.len()))) };
        self.all.push((e, c.clone()));
        c
    }
    fn exprs(self) -> Vec<Expr> {
        self.all
            .into_iter()
            .map(|(e, c)| match (&e, &c) {
                (Expr::Column(_), _) => e,
                (_, Expr::Column(c)) => e.alias(&c.name),
                _ => e,
            })
            .collect()
    }
}

fn one_side(a: &Aggregate, j: &Join, groups: &[Expr], sums: &[Expr], left: bool) -> Result<Option<LogicalPlan>> {
    let (mine, before) = (if left { &j.left } else { &j.right }, j.left.schema().fields().len());
    // Which sides an expression reads: this one, the other one.
    let reads = |e: &Expr| -> Option<(bool, bool)> {
        let mut found = (false, false);
        for c in e.column_refs() {
            let at = j.schema.maybe_index_of_column(c)?;
            let is_left = match j.join_type {
                JoinType::LeftSemi | JoinType::LeftAnti => true,
                JoinType::RightSemi | JoinType::RightAnti => false,
                _ => at < before,
            };
            if is_left == left { found.0 = true } else { found.1 = true }
        }
        Some(found)
    };
    let (mut keys, mut parts) = (Made { prefix: "__key_", all: vec![] }, Made { prefix: "__part_", all: vec![] });
    let (mut by, mut all) = (Made { prefix: "__group_", all: vec![] }, Made { prefix: "__sum_", all: vec![] });
    let mut out = vec![];
    for g in groups {
        let Some(reads) = reads(g) else { return Ok(None) };
        let g = match reads {
            (true, true) => return Ok(None),
            (true, false) => keys.add(g.clone()),
            _ => g.clone(),
        };
        out.push(by.add(g));
    }
    for (l, r) in &j.on {
        for c in (if left { l } else { r }).column_refs() {
            keys.add(Expr::Column(c.clone()));
        }
    }
    let make = |f: Arc<AggregateUDF>, x: Expr, distinct: bool, only: Option<Box<Expr>>| Expr::AggregateFunction(AggregateFunction::new_udf(f, vec![x], distinct, only, vec![], None));
    for e in sums {
        let Expr::AggregateFunction(f) = e else { return Ok(None) };
        let (Some(what), Some(reads)) = (what(f), reads(e)) else { return Ok(None) };
        let (x, only) = (&f.params.args[0], &f.params.filter);
        out.push(match (reads, what) {
            // It does not matter how often a value of the other side is there.
            ((false, true), What::Min | What::Max) => all.add(e.clone()),
            ((false, true), What::Count) if f.params.distinct => all.add(e.clone()),
            ((true, false), What::Count) if f.params.distinct => {
                let x = keys.add(x.clone());
                // A value counts if one of its rows meets the condition.
                let some = only.as_ref().map(|_| Box::new(parts.add(make(count_udaf(), lit(1i64), false, only.clone())).gt(lit(0i64))));
                all.add(make(count_udaf(), x, true, some))
            }
            _ if f.params.distinct => return Ok(None),
            ((_, false), What::Count) => {
                let n = all.add(make(sum_udaf(), parts.add(e.clone()), false, None));
                // Without groups there is an answer also when nothing is found.
                when(n.clone().is_null(), lit(0i64)).otherwise(n)?
            }
            ((true, false), What::Sum) => all.add(make(sum_udaf(), parts.add(e.clone()), false, None)),
            ((true, false), What::Min) => all.add(make(min_udaf(), parts.add(e.clone()), false, None)),
            ((true, false), What::Max) => all.add(make(max_udaf(), parts.add(e.clone()), false, None)),
            ((true, false), What::Avg) if x.get_type(mine.schema())? == DataType::Float64 => {
                let sum = all.add(make(sum_udaf(), parts.add(make(sum_udaf(), x.clone(), false, only.clone())), false, None));
                let n = all.add(make(sum_udaf(), parts.add(make(count_udaf(), x.clone(), false, only.clone())), false, None));
                sum / cast(n, DataType::Float64)
            }
            _ => return Ok(None),
        });
    }
    let Some(small) = pushed(&Aggregate::try_new(mine.clone(), keys.exprs(), parts.exprs())?)? else { return Ok(None) };
    let (l, r) = if left { (Arc::new(small), j.right.clone()) } else { (j.left.clone(), Arc::new(small)) };
    let join = Join::try_new(l, r, j.on.clone(), None, j.join_type, JoinConstraint::On, j.null_equality, j.null_aware)?;
    let whole = LogicalPlan::Aggregate(Aggregate::try_new(Arc::new(LogicalPlan::Join(join)), by.exprs(), all.exprs())?);
    let columns = out
        .into_iter()
        .enumerate()
        .map(|(i, e)| {
            let (relation, field) = a.schema.qualified_field(i);
            let e = if e.get_type(whole.schema())? == *field.data_type() { e } else { cast(e, field.data_type().clone()) };
            Ok(e.alias_qualified(relation.cloned(), field.name()))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some(LogicalPlan::Projection(Projection::try_new_with_schema(columns, Arc::new(whole), a.schema.clone())?)))
}
