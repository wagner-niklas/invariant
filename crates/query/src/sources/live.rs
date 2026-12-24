//! The live table shared by the MySQL, SQL Server, SQLite and Snowflake adapters.
//!
//! It pushes projections, limits, filters and the keys of a hash join into the SQL it sends.
//! Databases do not agree on what `=` means: MySQL finds 'de' when asked for 'DE'. So every
//! filter is judged by the type of its column and the database ([`rule`]):
//!
//! * `Exact`: the database keeps the same rows DataFusion would.
//! * `Superset`: it keeps at least those rows. It is sent, and DataFusion checks again.
//! * `No`: it could lose rows, and is never sent.

use super::grouped::{Grouping, Of, Part, What, Write};
use super::scan::{Conditions, Grouped, Remote, Scan, about, only_rows};
use super::*;
use crate::sql_gen::{Dialect, SqlBuilder, SqlParam};
use datafusion::arrow::array::*;
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef, TimeUnit};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::Session;
use datafusion::common::{DataFusionError, ScalarValue, Statistics};
use datafusion::datasource::TableType;
use datafusion::logical_expr::{BinaryExpr, Expr, Operator, TableProviderFilterPushDown};
use datafusion::physical_expr::PhysicalExpr;
use datafusion::physical_expr::expressions as pe;
use datafusion::physical_plan::ExecutionPlan;
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use std::time::Instant;

/// What a column holds, as far as reading and filtering it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Int,
    Float,
    Bool,
    Text,
    Date,
    /// A date and time without a time zone.
    Ts,
    /// A moment, read as UTC.
    TsTz,
    /// Anything else, read as the text the database makes of it.
    Other,
}

impl Class {
    pub fn arrow(self) -> DataType {
        match self {
            Class::Int => DataType::Int64,
            Class::Float => DataType::Float64,
            Class::Bool => DataType::Boolean,
            Class::Text | Class::Other => DataType::Utf8,
            Class::Date => DataType::Date32,
            Class::Ts => DataType::Timestamp(TimeUnit::Microsecond, None),
            Class::TsTz => DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
        }
    }
}

/// One value as it arrived.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(String),
    /// Days since 1970-01-01.
    Date(i32),
    /// Microseconds since 1970-01-01.
    Ts(i64),
}

#[derive(Clone, Debug)]
pub struct LiveColumn {
    pub name: String,
    pub class: Class,
    /// SQL that reads the column.
    pub select: String,
    /// SQL that stands for the column in a filter.
    pub filter: String,
    /// The same for values beyond ASCII, where the column's own character set may not have them.
    pub filter_wide: Option<String>,
}

pub type Rows = BoxStream<'static, Result<Vec<Vec<Cell>>>>;

/// A database that answers a SELECT with rows of the given classes.
pub trait Backend: Send + Sync + std::fmt::Debug {
    fn source(&self) -> &str;
    fn dialect(&self) -> Dialect;
    /// Whether text sorts by its bytes, as it does in DataFusion.
    fn text_sorts_by_bytes(&self) -> bool;
    /// Whether it counts rows faster than it sends them, as a warehouse does.
    fn counts(&self) -> bool {
        false
    }
    fn rows(&self, sql: String, params: Vec<SqlParam>, columns: Vec<LiveColumn>) -> Rows;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    No,
    Superset,
    Exact,
}

#[derive(Clone, Copy, PartialEq)]
enum Test {
    Equal,
    Unequal,
    Range,
    Null,
    NotNull,
    Like,
}

fn rule(d: Dialect, by_bytes: bool, c: Class, t: Test) -> Fit {
    use Fit::*;
    match (d, c, t) {
        (_, Class::Other, Test::Null | Test::NotNull) => Exact,
        (_, Class::Other, _) => No,
        // A MySQL collation may ignore case, accents and trailing spaces, and sorts its own way.
        (Dialect::MySql, Class::Text, Test::Equal | Test::Like) => Superset,
        (Dialect::MySql, Class::Text, Test::Unequal | Test::Range) => No,
        // MySQL's '0000-00-00' is no date and is read as NULL.
        (Dialect::MySql, Class::Date | Class::Ts | Class::TsTz, Test::Null) => No,
        (Dialect::MySql, Class::Date | Class::Ts | Class::TsTz, _) => Superset,
        // The collations of SQL Server ignore case and trailing spaces too.
        (Dialect::SqlServer, Class::Text, Test::Equal | Test::Like) => Superset,
        (Dialect::SqlServer, Class::Text, Test::Unequal | Test::Range) => No,
        // SQLite keeps a time as text of varying form.
        (Dialect::Sqlite, Class::Ts | Class::TsTz, Test::Null | Test::NotNull) => Exact,
        (Dialect::Sqlite, Class::Ts | Class::TsTz, _) => No,
        (Dialect::Sqlite, Class::Text, Test::Like) => Superset,
        (_, Class::Text, Test::Range) => {
            if by_bytes {
                Exact
            } else {
                No
            }
        }
        (_, Class::Text, _) => Exact,
        (_, _, Test::Like) => No,
        _ => Exact,
    }
}

/// A condition both kinds of DataFusion expression can be read as.
enum Cond {
    All(Vec<Cond>),
    Any(Vec<Cond>),
    Not(Box<Cond>),
    Compare(usize, Operator, ScalarValue),
    In(usize, Vec<ScalarValue>, bool),
    Null(usize, bool),
    Like(usize, String, bool),
    True(usize),
    Always,
}

fn compared(columns: &[LiveColumn], l: Side, op: Operator, r: Side) -> Option<Cond> {
    let known = matches!(op, Operator::Eq | Operator::NotEq | Operator::Lt | Operator::LtEq | Operator::Gt | Operator::GtEq);
    match (l, r) {
        _ if !known => None,
        (Side::Column(c), Side::Value(v)) => Some(Cond::Compare(find(columns, &c)?, op, v)),
        (Side::Value(v), Side::Column(c)) => Some(Cond::Compare(find(columns, &c)?, op.swap()?, v)),
        _ => None,
    }
}

enum Side {
    Column(String),
    Value(ScalarValue),
}

fn find(columns: &[LiveColumn], name: &str) -> Option<usize> {
    columns.iter().position(|c| c.name == name)
}

fn logical(columns: &[LiveColumn], e: &Expr) -> Option<Cond> {
    let side = |e: &Expr| match e {
        Expr::Column(c) => Some(Side::Column(c.name.clone())),
        Expr::Literal(v, _) => Some(Side::Value(v.clone())),
        _ => None,
    };
    let column = |e: &Expr| if let Expr::Column(c) = e { find(columns, &c.name) } else { None };
    Some(match e {
        Expr::BinaryExpr(BinaryExpr { left, op: Operator::And, right }) => Cond::All(vec![logical(columns, left)?, logical(columns, right)?]),
        Expr::BinaryExpr(BinaryExpr { left, op: Operator::Or, right }) => Cond::Any(vec![logical(columns, left)?, logical(columns, right)?]),
        Expr::BinaryExpr(BinaryExpr { left, op, right }) => compared(columns, side(left)?, *op, side(right)?)?,
        Expr::Not(x) => Cond::Not(Box::new(logical(columns, x)?)),
        Expr::IsNull(x) => Cond::Null(column(x)?, false),
        Expr::IsNotNull(x) => Cond::Null(column(x)?, true),
        Expr::InList(l) => Cond::In(column(&l.expr)?, l.list.iter().map(|x| if let Expr::Literal(v, _) = x { Some(v.clone()) } else { None }).collect::<Option<_>>()?, l.negated),
        Expr::Like(l) if !l.case_insensitive && l.escape_char.is_none() => match side(&l.pattern)? {
            Side::Value(v) => Cond::Like(column(&l.expr)?, text(&v)?, l.negated),
            Side::Column(_) => return None,
        },
        Expr::Column(c) => Cond::True(find(columns, &c.name)?),
        _ => return None,
    })
}

/// The keys of a join. What cannot be read is left out where that only lets more rows through.
fn physical(columns: &[LiveColumn], e: &Arc<dyn PhysicalExpr>) -> Option<Cond> {
    let side = |e: &Arc<dyn PhysicalExpr>| {
        if let Some(c) = e.downcast_ref::<pe::Column>() {
            return Some(Side::Column(c.name().to_string()));
        }
        e.downcast_ref::<pe::Literal>().map(|l| Side::Value(l.value().clone()))
    };
    if let Some(l) = e.downcast_ref::<pe::Literal>() {
        return matches!(l.value(), ScalarValue::Boolean(Some(true))).then_some(Cond::Always);
    }
    if let Some(b) = e.downcast_ref::<pe::BinaryExpr>() {
        return match b.op() {
            Operator::And => {
                let both: Vec<Cond> = [b.left(), b.right()].into_iter().filter_map(|x| physical(columns, x)).collect();
                (!both.is_empty()).then_some(Cond::All(both))
            }
            Operator::Or => Some(Cond::Any(vec![physical(columns, b.left())?, physical(columns, b.right())?])),
            op => compared(columns, side(b.left())?, *op, side(b.right())?),
        };
    }
    if let Some(l) = e.downcast_ref::<pe::InListExpr>() {
        let Side::Column(c) = side(l.expr())? else { return None };
        let values = l.list().iter().map(|x| x.downcast_ref::<pe::Literal>().map(|v| v.value().clone())).collect::<Option<_>>()?;
        return Some(Cond::In(find(columns, &c)?, values, l.negated()));
    }
    // A dynamic filter wraps the condition it has now.
    let now = datafusion::physical_expr_common::physical_expr::snapshot_physical_expr(Arc::clone(e)).ok()?;
    if Arc::ptr_eq(&now, e) { None } else { physical(columns, &now) }
}

fn text(v: &ScalarValue) -> Option<String> {
    v.try_as_str().flatten().map(str::to_string)
}

/// The most values one statement carries: SQLite takes 32,766, MySQL 65,535.
const MAX_PARAMS: usize = 20_000;
/// SQL Server takes 2,100.
const MAX_PARAMS_SQL_SERVER: usize = 2_000;

fn max_params(d: Dialect) -> usize {
    if d == Dialect::SqlServer { MAX_PARAMS_SQL_SERVER } else { MAX_PARAMS }
}

struct Writer<'a> {
    b: SqlBuilder,
    by_bytes: bool,
    columns: &'a [LiveColumn],
}

impl Writer<'_> {
    /// A bound value of the type of its column.
    fn value(&mut self, c: Class, v: &ScalarValue) -> Option<String> {
        let d = self.b.dialect;
        let moment = |v: &ScalarValue| -> Option<String> {
            let us = match v {
                ScalarValue::TimestampSecond(Some(x), _) => x.checked_mul(1_000_000)?,
                ScalarValue::TimestampMillisecond(Some(x), _) => x.checked_mul(1000)?,
                ScalarValue::TimestampMicrosecond(Some(x), _) => *x,
                ScalarValue::TimestampNanosecond(Some(x), _) if x % 1000 == 0 => x / 1000,
                _ => return None,
            };
            let t = chrono::DateTime::from_timestamp_micros(us)?;
            let year = chrono::Datelike::year(&t);
            (1..=9999).contains(&year).then(|| t.format("%Y-%m-%d %H:%M:%S%.6f").to_string())
        };
        let (p, kind) = match c {
            Class::Int => {
                let i = match v {
                    ScalarValue::Int8(Some(i)) => *i as i64,
                    ScalarValue::Int16(Some(i)) => *i as i64,
                    ScalarValue::Int32(Some(i)) => *i as i64,
                    ScalarValue::Int64(Some(i)) => *i,
                    ScalarValue::UInt8(Some(i)) => *i as i64,
                    ScalarValue::UInt16(Some(i)) => *i as i64,
                    ScalarValue::UInt32(Some(i)) => *i as i64,
                    _ => return None,
                };
                (SqlParam::Int(i), None)
            }
            Class::Float => match v {
                ScalarValue::Float64(Some(f)) if f.is_finite() => (SqlParam::Float(*f), None),
                ScalarValue::Float32(Some(f)) if f.is_finite() => (SqlParam::Float(*f as f64), None),
                _ => return None,
            },
            Class::Bool => match v {
                // SQL Server has no TRUE or FALSE.
                ScalarValue::Boolean(Some(x)) if d == Dialect::SqlServer => return Some(u8::from(*x).to_string()),
                ScalarValue::Boolean(Some(x)) => return Some(if *x { "TRUE".into() } else { "FALSE".into() }),
                _ => return None,
            },
            Class::Text => (SqlParam::Text(text(v)?), None),
            Class::Date => match v {
                ScalarValue::Date32(Some(days)) => {
                    let day = chrono::NaiveDate::from_epoch_days(*days)?;
                    if !(1..=9999).contains(&chrono::Datelike::year(&day)) {
                        return None;
                    }
                    (SqlParam::Text(day.format("%Y-%m-%d").to_string()), (d != Dialect::Sqlite).then_some("DATE"))
                }
                _ => return None,
            },
            Class::Ts | Class::TsTz if d == Dialect::SqlServer => (SqlParam::Text(moment(v)?), Some("datetime2(6)")),
            Class::Ts => (SqlParam::Text(moment(v)?), Some(if d == Dialect::MySql { "DATETIME(6)" } else { "TIMESTAMP_NTZ" })),
            Class::TsTz if d == Dialect::MySql => (SqlParam::Text(moment(v)?), Some("DATETIME(6)")),
            Class::TsTz => (SqlParam::Text(format!("{} +00:00", moment(v)?)), Some("TIMESTAMP_TZ")),
            Class::Other => return None,
        };
        let p = self.b.param(p);
        Some(match kind {
            Some(k) => format!("CAST({p} AS {k})"),
            None => p,
        })
    }

    fn rule(&self, i: usize, t: Test) -> Option<Fit> {
        Some(rule(self.b.dialect, self.by_bytes, self.columns[i].class, t)).filter(|f| *f != Fit::No)
    }

    /// The condition in SQL. `lax` leaves out what cannot be sent, where more rows do no harm.
    fn write(&mut self, c: &Cond, lax: bool) -> Option<(String, Fit)> {
        let mark = self.b.params.len();
        let out = self.write_inner(c, lax).filter(|_| self.b.params.len() <= max_params(self.b.dialect));
        if out.is_none() {
            self.b.params.truncate(mark);
        }
        out
    }

    fn write_inner(&mut self, c: &Cond, lax: bool) -> Option<(String, Fit)> {
        let columns = self.columns;
        let name = |i: usize| columns[i].filter.as_str();
        let name_for = |i: usize, ascii: bool| columns[i].filter_wide.as_deref().filter(|_| !ascii).unwrap_or(name(i));
        let ascii = |v: &ScalarValue| v.try_as_str().flatten().is_none_or(str::is_ascii);
        Some(match c {
            Cond::Always => (if self.b.dialect == Dialect::SqlServer { "1 = 1".into() } else { "TRUE".into() }, Fit::Exact),
            Cond::All(v) | Cond::Any(v) => {
                let all = matches!(c, Cond::All(_));
                let mut parts = vec![];
                let mut fit = Fit::Exact;
                for x in v {
                    match self.write(x, lax) {
                        Some((s, f)) => {
                            fit = fit.min(f);
                            parts.push(s);
                        }
                        None if all && lax => fit = Fit::Superset,
                        None => return None,
                    }
                }
                if parts.is_empty() {
                    return None;
                }
                (format!("({})", parts.join(if all { " AND " } else { " OR " })), fit)
            }
            // The opposite of too many rows is too few.
            Cond::Not(x) => match self.write(x, false)? {
                (s, Fit::Exact) => (format!("(NOT {s})"), Fit::Exact),
                _ => return None,
            },
            Cond::Compare(i, op, v) => {
                let test = match op {
                    Operator::Eq => Test::Equal,
                    Operator::NotEq => Test::Unequal,
                    _ => Test::Range,
                };
                let fit = self.rule(*i, test)?;
                let column = name_for(*i, ascii(v));
                let v = self.value(columns[*i].class, v)?;
                (format!("({column} {op} {v})").replace(" != ", " <> "), fit)
            }
            Cond::In(i, values, negated) => {
                let fit = self.rule(*i, if *negated { Test::Unequal } else { Test::Equal })?;
                if values.is_empty() {
                    return None;
                }
                let column = name_for(*i, values.iter().all(ascii));
                let v = values.iter().map(|v| self.value(columns[*i].class, v)).collect::<Option<Vec<_>>>()?;
                (format!("({column} {}IN ({}))", if *negated { "NOT " } else { "" }, v.join(", ")), fit)
            }
            Cond::Null(i, negated) => {
                let fit = self.rule(*i, if *negated { Test::NotNull } else { Test::Null })?;
                (format!("({} IS {}NULL)", name(*i), if *negated { "NOT " } else { "" }), fit)
            }
            Cond::Like(i, pattern, negated) => {
                let fit = self.rule(*i, Test::Like)?;
                // Databases differ in what a backslash escapes.
                if pattern.contains('\\') || (*negated && fit != Fit::Exact) {
                    return None;
                }
                // To SQL Server `[` starts a set of characters, and `_` may be half of an emoji.
                if self.b.dialect == Dialect::SqlServer && pattern.contains(['[', '_']) {
                    return None;
                }
                let p = self.b.param(SqlParam::Text(pattern.clone()));
                (format!("({} {}LIKE {p})", name_for(*i, pattern.is_ascii()), if *negated { "NOT " } else { "" }), fit)
            }
            Cond::True(i) if columns[*i].class == Class::Bool => (format!("({} = {})", name(*i), if self.b.dialect == Dialect::SqlServer { "1" } else { "TRUE" }), Fit::Exact),
            Cond::True(_) => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct LiveTable {
    backend: Arc<dyn Backend>,
    /// The full name, quoted.
    from: String,
    columns: Vec<LiveColumn>,
    schema: SchemaRef,
    estimate: Option<i64>,
    log: Arc<QueryLog>,
}

impl LiveTable {
    pub fn new(backend: Arc<dyn Backend>, from: String, columns: Vec<LiveColumn>, estimate: Option<i64>, log: Arc<QueryLog>) -> Self {
        let schema = Arc::new(Schema::new(columns.iter().map(|c| Field::new(&c.name, c.class.arrow(), true)).collect::<Vec<_>>()));
        LiveTable { backend, from, columns, schema, estimate, log }
    }

    fn writer(&self, params: Vec<SqlParam>) -> Writer<'_> {
        let mut b = SqlBuilder::new(self.backend.dialect());
        b.params = params;
        Writer { b, by_bytes: self.backend.text_sorts_by_bytes(), columns: &self.columns }
    }

    fn rows(&self) -> Option<usize> {
        self.estimate.map(|n| n.max(0) as usize)
    }
}

#[async_trait]
impl TableProvider for LiveTable {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }
    fn table_type(&self) -> TableType {
        TableType::Base
    }
    fn supports_filters_pushdown(&self, filters: &[&Expr]) -> datafusion::error::Result<Vec<TableProviderFilterPushDown>> {
        Ok(filters
            .iter()
            .map(|f| match logical(&self.columns, f).and_then(|c| self.writer(vec![]).write(&c, false)) {
                Some((_, Fit::Exact)) => TableProviderFilterPushDown::Exact,
                Some(_) => TableProviderFilterPushDown::Inexact,
                None => TableProviderFilterPushDown::Unsupported,
            })
            .collect())
    }
    fn statistics(&self) -> Option<Statistics> {
        Some(about(&self.schema, self.rows()))
    }
    async fn scan(&self, _state: &dyn Session, projection: Option<&Vec<usize>>, filters: &[Expr], limit: Option<usize>) -> datafusion::error::Result<Arc<dyn ExecutionPlan>> {
        let picked: Vec<usize> = projection.cloned().unwrap_or_else(|| (0..self.columns.len()).collect());
        let schema = Arc::new(self.schema.project(&picked)?);
        let columns: Vec<LiveColumn> = picked.iter().map(|&i| self.columns[i].clone()).collect();
        let mut w = self.writer(vec![]);
        let (mut wheres, mut pushed) = (vec![], vec![]);
        for f in filters {
            if let Some((sql, _)) = logical(&self.columns, f).and_then(|c| w.write(&c, false)) {
                wheres.push(sql);
                pushed.push(f.to_string());
            } else {
                // Said to be possible one by one, but too many values together.
                return Err(DataFusionError::Plan(format!("the conditions on {} hold more than {} values", self.from, max_params(w.b.dialect))));
            }
        }
        let read: Vec<String> = columns.iter().map(|c| format!("{} AS {}", c.select, w.b.ident(&c.name))).collect();
        let given = Conditions { params: w.b.params, wheres, pushed };
        Ok(Arc::new(Scan::new(LiveScan { table: self.clone(), columns }, schema, read, self.from.clone(), given, limit)))
    }
}

/// Writes what a grouping needs.
struct Asks<'a> {
    w: Writer<'a>,
}

impl Write for Asks<'_> {
    fn dialect(&self) -> Dialect {
        self.w.b.dialect
    }
    fn number(&self, column: &str) -> Option<(bool, String)> {
        let c = self.w.columns.iter().find(|c| c.name == column)?;
        match c.class {
            Class::Int => Some((false, c.select.clone())),
            Class::Float => Some((
                true,
                match self.dialect() {
                    Dialect::MySql => format!("({} + 0E0)", c.select),
                    Dialect::SqlServer => format!("CAST({} AS float)", c.select),
                    _ => format!("{}::FLOAT", c.select),
                },
            )),
            _ => None,
        }
    }
    fn condition(&mut self, e: &Expr) -> Option<String> {
        let c = logical(self.w.columns, e)?;
        self.w.write(&c, false).filter(|(_, fit)| *fit == Fit::Exact).map(|c| c.0)
    }
}

impl LiveTable {
    /// Groups and sums that the database works out as DataFusion would; see [`super::grouped`].
    pub fn grouped(&self, g: &Grouping) -> Option<Arc<dyn TableProvider>> {
        let d = self.backend.dialect();
        // SQLite is read from the disk of this machine, and any of its columns may hold anything.
        if d == Dialect::Sqlite {
            return None;
        }
        let find = |name: &str| self.columns.iter().find(|c| c.name == *name);
        let exact = |c: &LiveColumn, t: Test| rule(d, self.backend.text_sorts_by_bytes(), c.class, t) == Fit::Exact;
        // What is read in microseconds is grouped by them.
        let as_read = |c: &LiveColumn| !matches!(c.class, Class::Ts | Class::TsTz) || c.select == c.filter;
        let same = |c: &&LiveColumn| exact(c, Test::Equal) && as_read(c) && !matches!(c.class, Class::Float | Class::Other);
        let of_group = |c: &LiveColumn| if c.class == Class::Text { c.filter.clone() } else { c.select.clone() };
        let mut keys = vec![];
        let mut plain = vec![];
        let mut columns = vec![];
        let mut wide = vec![];
        for (i, g) in g.groups.iter().enumerate() {
            let c = find(&g.column)?;
            let (class, sql) = match g.part {
                None => (c.class, of_group(Some(c).filter(same)?)),
                Some(p) => {
                    let day = match c.class {
                        Class::Date => c.select.clone(),
                        Class::Ts => format!("CAST({} AS DATE)", c.filter),
                        Class::TsTz if d == Dialect::Snowflake => format!("CAST(CONVERT_TIMEZONE('UTC', {}) AS DATE)", c.filter),
                        Class::TsTz if matches!(d, Dialect::MySql | Dialect::SqlServer) => format!("CAST({} AS DATE)", c.filter),
                        _ => return None,
                    };
                    (if matches!(p, Part::Start(_)) { Class::Date } else { Class::Int }, p.write(&day, d)?)
                }
            };
            if g.part.is_none() {
                plain.push((format!("g{i}"), c.name.clone()));
                wide.push(c.filter_wide.clone());
            } else {
                wide.push(None);
            }
            keys.push(sql.clone());
            columns.push((class, sql));
        }
        let mut w = Asks { w: self.writer(vec![]) };
        for s in &g.sums {
            let only = match &s.only {
                Some(e) => Some(w.condition(e)?),
                None => None,
            };
            let when = |x: String| only.as_ref().map_or(x.clone(), |c| format!("CASE WHEN {c} THEN {x} END"));
            let mysql = d == Dialect::MySql;
            let server = d == Dialect::SqlServer;
            // SQL Server adds up and counts in 32 bits unless told otherwise.
            let count = if server { "COUNT_BIG" } else { "COUNT" };
            let added = |float: bool, x: String| {
                if float {
                    (Class::Float, if mysql { format!("SUM({x}) + 0E0") } else { format!("SUM({x})") })
                } else {
                    let sum = match d {
                        Dialect::MySql => format!("CAST(SUM({x}) AS SIGNED)"),
                        Dialect::SqlServer => format!("SUM(CAST({x} AS bigint))"),
                        _ => format!("SUM({x})"),
                    };
                    (Class::Int, sum)
                }
            };
            // An average of whole numbers or decimals would be rounded to a few places.
            let average = |x: String| {
                let average = match d {
                    Dialect::MySql => format!("AVG({x} + 0E0)"),
                    Dialect::SqlServer => format!("AVG(CAST({x} AS float))"),
                    _ => format!("AVG({x}::FLOAT)"),
                };
                (Class::Float, average)
            };
            columns.push(match &s.of {
                Of::Rows => (Class::Int, if only.is_some() { format!("{count}({})", when("1".into())) } else { format!("{count}(*)") }),
                Of::Number(t) => {
                    let (float, x) = t.write(&mut w)?;
                    match s.what {
                        What::Sum => added(float, when(x)),
                        What::Count => (Class::Int, format!("{count}({})", when(x))),
                        What::Avg => average(if only.is_some() { format!("({})", when(x)) } else { x }),
                        _ => return None,
                    }
                }
                Of::Column(name) => {
                    let c = find(name)?;
                    let x = when(c.select.clone());
                    match (s.what, c.class) {
                        (What::Count, _) if s.distinct => (Class::Int, format!("{count}(DISTINCT {})", when(of_group(Some(c).filter(same)?)))),
                        (What::Count, _) if exact(c, Test::NotNull) => (Class::Int, format!("{count}({})", when(c.filter.clone()))),
                        (What::Sum, Class::Int | Class::Float) => added(c.class == Class::Float, x),
                        (What::Avg, Class::Int | Class::Float) => average(if only.is_some() { format!("({x})") } else { x }),
                        // SQL Server takes no smallest or largest of a bit.
                        (What::Min | What::Max, class) if exact(c, Test::Range) && as_read(c) && !(server && class == Class::Bool) => {
                            (c.class, format!("{}({})", if s.what == What::Min { "MIN" } else { "MAX" }, when(of_group(c))))
                        }
                        _ => return None,
                    }
                }
            });
        }
        let bound = !w.w.b.params.is_empty();
        let (mut wheres, mut pushed) = (vec![], vec![]);
        for f in &g.wheres {
            wheres.push(w.condition(f)?);
            pushed.push(f.to_string());
        }
        let given = Conditions { params: w.w.b.params, wheres, pushed };
        let columns: Vec<LiveColumn> = g
            .names()
            .into_iter()
            .zip(columns)
            .enumerate()
            .map(|(i, (name, (class, select)))| {
                // In a condition on the rows a key is the column that it is made of.
                let own = plain.iter().find(|p| p.0 == name).and_then(|p| find(&p.1));
                LiveColumn { name, class, filter: own.map_or(select.clone(), |c| c.filter.clone()), select, filter_wide: wide.get(i).cloned().flatten() }
            })
            .collect();
        let schema = Arc::new(Schema::new(columns.iter().map(|c| Field::new(&c.name, c.class.arrow(), true)).collect::<Vec<_>>()));
        let table = LiveTable { estimate: None, columns: columns.clone(), ..self.clone() };
        let read = columns.iter().map(|c| c.select.clone()).collect();
        Some(Arc::new(Grouped { source: LiveScan { table, columns }, schema, columns: read, from: self.from.clone(), keys, plain, bound, given }))
    }
}

/// Where a scan reads and what its columns hold.
#[derive(Clone)]
struct LiveScan {
    table: LiveTable,
    columns: Vec<LiveColumn>,
}

impl Remote for LiveScan {
    const NAME: &'static str = "LiveScanExec";
    fn dialect(&self) -> Dialect {
        self.table.backend.dialect()
    }
    fn estimate(&self) -> Option<usize> {
        self.table.rows()
    }
    fn pick(&self, columns: &[usize]) -> Self {
        LiveScan { table: self.table.clone(), columns: columns.iter().map(|&i| self.columns[i].clone()).collect() }
    }
    fn read(scan: Scan<Self>) -> impl Stream<Item = datafusion::error::Result<RecordBatch>> + Send + 'static {
        async_stream::try_stream! {
            let scan = { let t = scan.source.table.clone(); scan.bounded(&t.log, t.backend.source()) };
            let LiveScan { table, columns } = &scan.source;
            let source = table.backend.source();
            scan.wait().await;
            let counted = scan.counted() && table.backend.counts();
            let mut w = table.writer(scan.given.params.clone());
            let (wheres, join_filter) = scan.joined(|d| Some(w.write(&physical(&table.columns, d)?, true)?.0));
            let (sql, params) = (scan.statement(&wheres, counted), w.b.params);
            let call = scan.call(source, &sql, &params, join_filter);
            let outside = |e: anyhow::Error| DataFusionError::External(format!("{source}: {e:#}").into());
            // Without columns only the number of rows matters: the source counts them itself.
            if counted {
                let started = Instant::now();
                let count = [LiveColumn { name: "n".into(), class: Class::Int, select: String::new(), filter: String::new(), filter_wide: None }];
                let answer: Vec<_> = table.backend.rows(sql, params, count.to_vec()).collect().await;
                let n = answer.into_iter().collect::<Result<Vec<_>>>().map_err(outside)?;
                let Some(Cell::Int(n)) = n.into_iter().flatten().flatten().next() else { Err(DataFusionError::External("the source did not say how many rows there are".into()))? };
                table.log.push(SourceCall { rows: 1, millis: started.elapsed().as_secs_f64() * 1000.0, ..call });
                yield scan.number(usize::try_from(n).unwrap_or(0))?;
                return;
            }
            let mut rows = table.backend.rows(sql, params, columns.clone());
            let mut call = Recorded::new(table.log.clone(), call);
            while let Some(part) = rows.next().await {
                let part = part.map_err(outside)?;
                call.add(part.len())?;
                if !part.is_empty() {
                    yield batch(&scan.schema, columns, part).map_err(outside)?;
                }
            }
            if call.rows() == 0 {
                yield batch(&scan.schema, columns, vec![]).map_err(outside)?;
            }
        }
    }
}

/// Records a statement when its answer ends, also when the query needed no more of it.
pub(super) struct Recorded {
    log: Arc<QueryLog>,
    start: Instant,
    call: Option<SourceCall>,
}

impl Recorded {
    pub(super) fn new(log: Arc<QueryLog>, call: SourceCall) -> Recorded {
        Recorded { log, start: Instant::now(), call: Some(call) }
    }
    /// Fails when it were too many.
    pub(super) fn add(&mut self, rows: usize) -> datafusion::error::Result<()> {
        let Some(c) = &mut self.call else { return Ok(()) };
        c.rows += rows;
        self.log.check(&c.source, c.rows)
    }
    pub(super) fn rows(&self) -> usize {
        self.call.as_ref().map_or(0, |c| c.rows)
    }
}

impl Drop for Recorded {
    fn drop(&mut self) {
        if let Some(mut c) = self.call.take() {
            c.millis = self.start.elapsed().as_secs_f64() * 1000.0;
            self.log.push(c);
        }
    }
}

fn batch(schema: &SchemaRef, columns: &[LiveColumn], rows: Vec<Vec<Cell>>) -> Result<RecordBatch> {
    if columns.is_empty() {
        return Ok(only_rows(schema, rows.len())?);
    }
    /// One column of the rows; a value of another type is an error, never a silent NULL.
    fn all<'a, T>(rows: &'a [Vec<Cell>], i: usize, c: &LiveColumn, get: impl Fn(&'a Cell) -> Option<T>) -> Result<Vec<Option<T>>> {
        rows.iter()
            .map(|r| match r.get(i) {
                Some(Cell::Null) => Ok(None),
                Some(x) => get(x).map(Some).ok_or_else(|| anyhow::anyhow!("column {} holds a value that is not {:?}", c.name, c.class.arrow())),
                None => anyhow::bail!("the answer has no column {}", c.name),
            })
            .collect()
    }
    let mut out: Vec<ArrayRef> = vec![];
    for (i, c) in columns.iter().enumerate() {
        let ts = || all(&rows, i, c, |x| if let Cell::Ts(v) = x { Some(*v) } else { None });
        out.push(match c.class {
            Class::Int => Arc::new(Int64Array::from(all(&rows, i, c, |x| if let Cell::Int(v) = x { Some(*v) } else { None })?)),
            Class::Float => Arc::new(Float64Array::from(all(&rows, i, c, |x| match x {
                Cell::Float(v) => Some(*v),
                Cell::Int(v) => Some(*v as f64),
                _ => None,
            })?)),
            Class::Bool => Arc::new(BooleanArray::from(all(&rows, i, c, |x| if let Cell::Bool(v) = x { Some(*v) } else { None })?)),
            Class::Text | Class::Other => Arc::new(StringArray::from(all(&rows, i, c, |x| if let Cell::Text(v) = x { Some(v.as_str()) } else { None })?)),
            Class::Date => Arc::new(Date32Array::from(all(&rows, i, c, |x| if let Cell::Date(v) = x { Some(*v) } else { None })?)),
            Class::Ts => Arc::new(TimestampMicrosecondArray::from(ts()?)),
            Class::TsTz => Arc::new(TimestampMicrosecondArray::from(ts()?).with_timezone("UTC")),
        });
    }
    Ok(RecordBatch::try_new(schema.clone(), out)?)
}

pub fn days(d: chrono::NaiveDate) -> i32 {
    d.to_epoch_days()
}

/// The tables a view reads, as written in its definition.
pub fn relations(sql: &str, dialect: &dyn datafusion::sql::sqlparser::dialect::Dialect) -> Vec<Vec<String>> {
    use datafusion::sql::sqlparser::{ast, parser::Parser};
    let Ok(parsed) = Parser::parse_sql(dialect, sql) else { return vec![] };
    let mut out = vec![];
    let _ = ast::visit_relations(&parsed, |name| {
        out.push(name.0.iter().filter_map(|p| p.as_ident().map(|i| i.value.clone())).collect());
        std::ops::ControlFlow::<()>::Continue(())
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::prelude::{col, lit};

    #[derive(Debug)]
    struct Nowhere(Dialect);
    impl Backend for Nowhere {
        fn source(&self) -> &str {
            "t"
        }
        fn dialect(&self) -> Dialect {
            self.0
        }
        fn text_sorts_by_bytes(&self) -> bool {
            self.0 != Dialect::MySql
        }
        fn rows(&self, _: String, _: Vec<SqlParam>, _: Vec<LiveColumn>) -> Rows {
            Box::pin(futures::stream::empty())
        }
    }

    fn judged(d: Dialect, e: &Expr) -> TableProviderFilterPushDown {
        let columns = [("n", Class::Int), ("code", Class::Text), ("day", Class::Date), ("doc", Class::Other), ("ok", Class::Bool)];
        let columns = columns.map(|(n, class)| LiveColumn { name: n.into(), class, select: n.into(), filter: n.into(), filter_wide: None }).to_vec();
        let t = LiveTable::new(Arc::new(Nowhere(d)), "t".into(), columns, None, Default::default());
        t.supports_filters_pushdown(&[e]).unwrap().remove(0)
    }

    #[test]
    fn filters_are_judged_by_what_the_database_means() {
        use TableProviderFilterPushDown::*;
        let day = lit(ScalarValue::Date32(Some(20_000)));
        for (e, mysql, sqlite, snowflake) in [
            (col("n").gt(lit(3i64)), Exact, Exact, Exact),
            (col("code").eq(lit("DE")), Inexact, Exact, Exact),
            (col("code").not_eq(lit("DE")), Unsupported, Exact, Exact),
            (col("code").gt(lit("DE")), Unsupported, Exact, Exact),
            (col("code").in_list(vec![lit("DE"), lit("FR")], false), Inexact, Exact, Exact),
            (col("code").in_list(vec![lit("DE")], true), Unsupported, Exact, Exact),
            (col("code").like(lit("D%")), Inexact, Inexact, Exact),
            (col("code").not_like(lit("D%")), Unsupported, Unsupported, Exact),
            (col("code").like(lit("D\\_%")), Unsupported, Unsupported, Unsupported),
            (!(col("code").eq(lit("DE")).and(col("n").eq(lit(1i64)))), Unsupported, Exact, Exact),
            (col("code").eq(lit("DE")).or(col("n").eq(lit(1i64))), Inexact, Exact, Exact),
            (col("day").lt(day.clone()), Inexact, Exact, Exact),
            (col("day").is_null(), Unsupported, Exact, Exact),
            (col("doc").eq(lit("{}")), Unsupported, Unsupported, Unsupported),
            (col("doc").is_null(), Exact, Exact, Exact),
            (col("ok"), Exact, Exact, Exact),
            (col("n").eq(col("code")), Unsupported, Unsupported, Unsupported),
        ] {
            assert_eq!([judged(Dialect::MySql, &e), judged(Dialect::Sqlite, &e), judged(Dialect::Snowflake, &e)], [mysql, sqlite, snowflake], "{e}");
        }
    }
}
