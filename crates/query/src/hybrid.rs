//! Mixed SQL and SPARQL, following SAP HANA Cloud's design:
//!
//! * `SPARQL_TABLE('<sparql select>')` is a SQL table function. Each projected variable
//!   becomes a column (IRIs and literals as their lexical value; integer, decimal, double
//!   and boolean literals typed when every value in the column agrees).
//! * `SQL_TABLE("<sql query>")` is a SPARQL graph pattern. Each SQL output column binds
//!   the SPARQL variable of the same name; the rows join the surrounding pattern on shared
//!   variables. Text values become plain literals, except columns whose name ends in `_iri`
//!   that hold absolute IRIs, which become IRIs.
//! * Parameters are passed separately (`{"code": "DE"}`) and bound, never interpolated:
//!   `$code` in SQL through DataFusion placeholders, `?code`/`$code` in SPARQL through
//!   variable substitution.
//! * `METRIC(name)` stands for a published metric's calculation (see `invariant_semantic::metrics`).
//! * `MEASURE(name)` is a measure of a metric view at the source (see `crate::measures`).
//! * `LABEL(column)`, `ENTITY(column)` and `PROPERTY(column, 'name')` read what a value means
//!   (see `crate::labels`).
//! * A dot after a column goes on to what it stands for: `customer_id.name` (see `crate::paths`).
//! * Only read-only statements are accepted, and every source call is recorded.

use crate::cache::{self, Answer, Cache, Question as Asking};
use crate::limits::Memory;
use crate::receipt::{Audit, Receipt, Sent, Used};
use crate::sources::{Actor, DynSource, QueryLog, SourceCall, assert_read_only_sql};
use crate::tables::Tables;
use crate::writing::{Draft, Problem, planning};
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use datafusion::arrow::array::*;
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::TableFunctionArgs;
use datafusion::catalog::{CatalogProvider, MemoryCatalogProviderList, SchemaProvider, Session, TableFunctionImpl, TableProvider};
use datafusion::common::{DataFusionError, ParamValues, ScalarValue, Statistics};
use datafusion::datasource::MemTable;
use datafusion::execution::SessionStateBuilder;
use datafusion::execution::context::SQLOptions;
use datafusion::logical_expr::{Expr, LogicalPlan, TableProviderFilterPushDown, TableType};
use datafusion::physical_plan::ExecutionPlan;
use datafusion::prelude::{DataFrame, SessionConfig, SessionContext};
use datafusion::sql::sqlparser::ast::Statement;
use futures::StreamExt;
use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_core::when::{self, When};
use invariant_semantic::oxigraph::model::{Literal, NamedNode, Term};
use invariant_semantic::oxigraph::sparql::CancellationToken;
use invariant_semantic::store::{Asked as Question, TooLarge};
use invariant_semantic::store::{Dataset, KnowledgeStore, SparqlOutput, SparqlTable};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// All rows of a query, as many as there are.
pub const ALL: usize = usize::MAX;

/// A query parameter. JSON strings, numbers and booleans map directly; `{"iri": "..."}`
/// is an IRI in SPARQL and a string in SQL.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Param {
    Iri { iri: String },
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
}

impl Param {
    pub fn from_json(v: &Value) -> Result<Param> {
        serde_json::from_value(v.clone()).map_err(|_| anyhow!("unsupported parameter value {v}"))
    }
    fn scalar(&self) -> ScalarValue {
        match self {
            Param::Iri { iri } => ScalarValue::from(iri.as_str()),
            Param::Bool(b) => ScalarValue::Boolean(Some(*b)),
            Param::Int(i) => ScalarValue::Int64(Some(*i)),
            Param::Float(f) => ScalarValue::Float64(Some(*f)),
            Param::Text(s) => ScalarValue::from(s.as_str()),
        }
    }
    pub fn term(&self) -> Result<Term> {
        Ok(match self {
            Param::Iri { iri } => NamedNode::new(iri.clone()).map_err(|e| anyhow!("invalid IRI parameter: {e}"))?.into(),
            Param::Bool(b) => Literal::from(*b).into(),
            Param::Int(i) => Literal::from(*i).into(),
            Param::Float(f) => Literal::from(*f).into(),
            Param::Text(s) => Literal::new_simple_literal(s).into(),
        })
    }
}

pub type Params = BTreeMap<String, Param>;

#[derive(Clone, Debug, Serialize)]
pub struct GraphCall {
    pub sparql: String,
    pub rows: usize,
    pub millis: f64,
    pub revision: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub types: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// The rows in this answer. If it is `truncated` there are more; nobody counted them.
    pub row_count: usize,
    pub truncated: bool,
    pub millis: f64,
    pub revision: u64,
    pub source_calls: Vec<SourceCall>,
    pub graph_calls: Vec<GraphCall>,
    pub plan: Option<String>,
    /// When the sources were read, if that was for an earlier question.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The query with full names, when it was written with short ones.
    pub read_as: Option<String>,
    /// What could be surprising about this answer, with corrections.
    pub notes: Vec<Problem>,
    pub receipt: Arc<Receipt>,
}

/// Whether planning may ask a source something, such as if a join repeats rows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Run {
    Plan,
    Full,
}

/// A query that is ready to run.
pub(crate) struct Read {
    pub frame: DataFrame,
    pub sql: String,
    /// The SQL behind every `SPARQL_TABLE` that reads tables.
    pub nested: Vec<String>,
    log: Arc<QueryLog>,
    calls: Arc<Mutex<Vec<GraphCall>>>,
}

#[derive(Clone)]
pub struct HybridEngine {
    pub ks: Arc<KnowledgeStore>,
    pub(crate) sources: Arc<RwLock<Sources>>,
    /// Classes and properties in use, with the revision they were read from.
    pub(crate) terms: Arc<Mutex<Option<(u64, Arc<crate::terms::Terms>)>>>,
    meanings: Arc<Mutex<crate::labels::Kept>>,
    /// Which columns a query may read. Nothing here: all of the selected ones.
    readable: Option<Arc<Readable>>,
    /// What all its queries may use together.
    memory: Arc<RwLock<Memory>>,
    cache: Arc<Cache>,
    reuse: Reuse,
    /// Counts how often a source was connected or went.
    changes: Arc<AtomicU64>,
    /// Who the queries are for. Their receipts go into the audit log.
    user: Option<Arc<str>>,
    /// For whom the sources are asked, where it is not the person the request is for.
    actor: Option<Actor>,
    audit: Arc<Audit>,
    /// For calculating an old answer again.
    past: Option<Arc<Past>>,
}

/// The definitions and data of an earlier moment.
struct Past {
    definitions: invariant_semantic::oxigraph::store::Store,
    /// Source and table, and the version to read of it.
    data: Arc<Pins>,
}

type Pins = HashMap<(String, String), When>;

/// What a query does with answers that are kept.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reuse {
    No,
    Yes,
    /// It reads the sources, and the next one may use that.
    Renew,
}

type Sources = BTreeMap<String, (DynSource, BTreeMap<String, Vec<String>>)>;

/// The columns that somebody who may not read everything may read. It lists what is
/// allowed: a column that nobody has looked at yet is not.
#[derive(Debug, Default)]
pub struct Readable {
    pub open: HashSet<ColumnRef>,
    pub closed: HashSet<ColumnRef>,
}

/// What a service elsewhere said can be another thing a moment later: such an answer is not kept.
fn asked_outside(calls: &[GraphCall]) -> bool {
    calls.iter().any(|c| c.sparql.to_ascii_uppercase().contains("SERVICE"))
}

/// `SPARQL_TABLE` in a query that is being planned. Planning cannot wait for an answer: what is
/// not here yet is asked for, and the query is planned again, see [`HybridEngine::answer`].
struct SparqlTableFn {
    answers: Answers,
    log: Arc<QueryLog>,
    calls: Arc<Mutex<Vec<GraphCall>>>,
}

#[derive(Clone)]
struct Answered {
    table: Arc<MemTable>,
    call: GraphCall,
    source_calls: Vec<SourceCall>,
    /// The SQL that read tables for it.
    sql: Vec<String>,
}

#[derive(Default)]
struct Asked {
    ready: HashMap<String, Answered>,
    wanted: Vec<String>,
}
type Answers = Arc<Mutex<Asked>>;

tokio::task_local! {
    /// The `SPARQL_TABLE` around this query. A view could name itself through one.
    static INSIDE: Vec<String>;
}

/// `types` says what a column holds that has no value to see it from.
fn sparql_table_to_batch(t: &SparqlTable, types: &HashMap<String, DataType>) -> Result<(SchemaRef, RecordBatch)> {
    let mut fields = vec![];
    let mut cols: Vec<ArrayRef> = vec![];
    for (i, v) in t.variables.iter().enumerate() {
        let vals: Vec<Option<&Term>> = t.rows.iter().map(|r| r[i].as_ref()).collect();
        let dt = |l: &Literal| l.datatype().as_str().trim_start_matches("http://www.w3.org/2001/XMLSchema#").to_string();
        let all = |f: &dyn Fn(&str) -> bool| {
            vals.iter().all(|x| match x {
                None => true,
                Some(Term::Literal(l)) => f(&dt(l)),
                _ => false,
            }) && vals.iter().any(|x| x.is_some())
        };
        let (ty, arr): (DataType, ArrayRef) = if all(&|d| matches!(d, "integer" | "int" | "long" | "short" | "nonNegativeInteger" | "positiveInteger")) {
            (DataType::Int64, Arc::new(Int64Array::from_iter(vals.iter().map(|x| x.and_then(|t| if let Term::Literal(l) = t { l.value().parse().ok() } else { None })))))
        } else if all(&|d| matches!(d, "decimal" | "double" | "float" | "integer")) {
            (DataType::Float64, Arc::new(Float64Array::from_iter(vals.iter().map(|x| x.and_then(|t| if let Term::Literal(l) = t { l.value().parse().ok() } else { None })))))
        } else if all(&|d| d == "boolean") {
            (DataType::Boolean, Arc::new(BooleanArray::from_iter(vals.iter().map(|x| x.map(|t| matches!(t, Term::Literal(l) if l.value() == "true" || l.value() == "1"))))))
        } else if let Some(ty) = types.get(v).filter(|_| vals.iter().all(|x| x.is_none())) {
            (ty.clone(), new_null_array(ty, vals.len()))
        } else {
            (DataType::Utf8, Arc::new(StringArray::from_iter(vals.iter().map(|x| x.map(invariant_semantic::store::term_plain)))))
        };
        fields.push(Field::new(v, ty, true));
        cols.push(arr);
    }
    let schema = Arc::new(Schema::new(fields));
    let batch = if cols.is_empty() {
        RecordBatch::try_new_with_options(schema.clone(), vec![], &RecordBatchOptions::new().with_row_count(Some(t.rows.len())))?
    } else {
        RecordBatch::try_new(schema.clone(), cols)?
    };
    Ok((schema, batch))
}

impl std::fmt::Debug for SparqlTableFn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SPARQL_TABLE")
    }
}

impl TableFunctionImpl for SparqlTableFn {
    fn call_with_args(&self, args: TableFunctionArgs) -> datafusion::error::Result<Arc<dyn TableProvider>> {
        let exprs = args.exprs();
        let q = match exprs.first() {
            Some(Expr::Literal(ScalarValue::Utf8(Some(s)), _)) | Some(Expr::Literal(ScalarValue::Utf8View(Some(s)), _)) | Some(Expr::Literal(ScalarValue::LargeUtf8(Some(s)), _)) => s.clone(),
            _ => return Err(DataFusionError::Plan("SPARQL_TABLE expects one string literal: SPARQL_TABLE('SELECT ...'). Pass values through query parameters.".into())),
        };
        if exprs.len() > 1 {
            return Err(DataFusionError::Plan("SPARQL_TABLE takes one argument; bind values with query parameters ($name in SQL, ?name in SPARQL)".into()));
        }
        let mut asked = self.answers.lock();
        let Some(a) = asked.ready.get(&q) else {
            asked.wanted.push(q);
            return Err(DataFusionError::Plan("SPARQL_TABLE is not read yet".into()));
        };
        let mut calls = self.calls.lock();
        if !calls.iter().any(|c| c.sparql == q) {
            calls.push(a.call.clone());
            a.source_calls.iter().cloned().for_each(|c| self.log.push(c));
        }
        Ok(a.table.clone())
    }
}

/// Parameters whose names appear as variables (`?name` or `$name`) in the SPARQL text.
pub fn substitutions(q: &str, params: &Params) -> Result<Vec<(String, Term)>> {
    let mut out = vec![];
    for (k, v) in params {
        let used = [format!("?{k}"), format!("${k}")].iter().any(|pat| q.match_indices(pat.as_str()).any(|(i, _)| !q[i + pat.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')));
        if used {
            out.push((k.clone(), v.term()?));
        }
    }
    Ok(out)
}

#[derive(Debug)]
struct SourceSchema {
    source: DynSource,
    schema: String,
    /// The catalog and the name of each. Of two with one name the first is meant.
    tables: Vec<(String, String)>,
    log: Arc<QueryLog>,
    readable: Option<Arc<Readable>>,
    /// The source, and the versions to read where a query names none.
    source_id: String,
    pins: Option<Arc<Pins>>,
}

impl SourceSchema {
    /// The catalog and name of a table, and which state of it is meant.
    fn find<'a>(&'a self, name: &'a str) -> Option<(&'a str, &'a str, Option<When>)> {
        let of = |name: &str| self.tables.iter().find(|t| t.1 == name);
        of(name)
            .map(|t| (t, None))
            .or_else(|| {
                let (table, when) = when::split(name);
                Some((of(table)?, when))
            })
            .map(|(t, w)| (t.0.as_str(), t.1.as_str(), w))
    }
}

#[async_trait]
impl SchemaProvider for SourceSchema {
    fn table_names(&self) -> Vec<String> {
        self.tables.iter().map(|t| t.1.clone()).collect()
    }
    async fn table(&self, name: &str) -> datafusion::error::Result<Option<Arc<dyn TableProvider>>> {
        let Some((catalog, table, when)) = self.find(name) else { return Ok(None) };
        let t = TableRef::new(&self.source.config().id, catalog, &self.schema, table);
        let inner = match when.or_else(|| self.pins.as_ref()?.get(&(self.source_id.clone(), t.table.clone())).copied()) {
            None => self.source.table_provider(&t, self.log.clone()).await,
            Some(w) => self.source.table_at(&t, w, self.log.clone()).await,
        }
        .map_err(|e| DataFusionError::External(e.into()))?;
        let schema = inner.schema();
        let columns: Vec<usize> = (0..schema.fields().len())
            .filter(|&i| {
                let name = schema.field(i).name();
                self.source.config().selects_column(&t, name) && self.readable.as_ref().is_none_or(|r| r.open.contains(&ColumnRef::new(t.clone(), name)))
            })
            .collect();
        if columns.len() == schema.fields().len() {
            return Ok(Some(inner));
        }
        Ok(Some(Arc::new(SelectedColumns { schema: Arc::new(schema.project(&columns)?), inner, columns })))
    }
    fn table_exist(&self, name: &str) -> bool {
        self.find(name).is_some()
    }
}

/// A table without its excluded columns: no query can name them, and `*` leaves them out.
#[derive(Debug)]
pub(crate) struct SelectedColumns {
    pub(crate) inner: Arc<dyn TableProvider>,
    /// Positions of the selected columns in the full table.
    columns: Vec<usize>,
    schema: SchemaRef,
}

#[async_trait]
impl TableProvider for SelectedColumns {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }
    fn table_type(&self) -> TableType {
        self.inner.table_type()
    }
    fn supports_filters_pushdown(&self, filters: &[&Expr]) -> datafusion::error::Result<Vec<TableProviderFilterPushDown>> {
        self.inner.supports_filters_pushdown(filters)
    }
    fn statistics(&self) -> Option<Statistics> {
        self.inner.statistics().map(|s| s.project(Some(&self.columns)))
    }
    async fn scan(&self, state: &dyn Session, projection: Option<&Vec<usize>>, filters: &[Expr], limit: Option<usize>) -> datafusion::error::Result<Arc<dyn ExecutionPlan>> {
        let full = projection.map_or_else(|| self.columns.clone(), |p| p.iter().map(|&i| self.columns[i]).collect());
        self.inner.scan(state, Some(&full), filters, limit).await
    }
}

impl std::fmt::Debug for dyn crate::sources::SourceAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Source({})", self.config().id)
    }
}

#[derive(Debug)]
struct SourceCatalog {
    schemas: HashMap<String, Arc<dyn SchemaProvider>>,
}

impl CatalogProvider for SourceCatalog {
    fn schema_names(&self) -> Vec<String> {
        self.schemas.keys().cloned().collect()
    }
    fn schema(&self, name: &str) -> Option<Arc<dyn SchemaProvider>> {
        self.schemas.get(name).cloned()
    }
}

/// Finds `SQL_TABLE("...")` calls outside strings and IRIs. Returns (start, end, sql).
fn find_sql_tables(q: &str) -> Result<Vec<(usize, usize, String)>> {
    let b = q.as_bytes();
    let mut i = 0;
    let mut out = vec![];
    let up = q.to_ascii_uppercase();
    while i < b.len() {
        match b[i] {
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'<' => {
                // IRI reference or less-than; skip to '>' only when it looks like an IRI.
                if let Some(j) = q[i + 1..].find(|c: char| c == '>' || c.is_whitespace())
                    && q[i + 1 + j..].starts_with('>')
                {
                    i += j + 2;
                    continue;
                }
                i += 1;
            }
            b'"' | b'\'' => {
                let (_, end) = read_string(q, i)?;
                i = end;
            }
            _ if up[i..].starts_with("SQL_TABLE") && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')) => {
                let mut j = i + "SQL_TABLE".len();
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= b.len() || b[j] != b'(' {
                    bail!("SQL_TABLE must be followed by (\"<sql>\")");
                }
                j += 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let (sql, end) = read_string(q, j)?;
                let mut k = end;
                while k < b.len() && b[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k >= b.len() || b[k] != b')' {
                    bail!("SQL_TABLE takes exactly one string argument");
                }
                out.push((i, k + 1, sql));
                i = k + 1;
            }
            _ => i += 1,
        }
    }
    Ok(out)
}

fn read_string(q: &str, start: usize) -> Result<(String, usize)> {
    let b = q.as_bytes();
    let quote = b[start];
    if quote != b'"' && quote != b'\'' {
        bail!("expected a string literal at offset {start}");
    }
    let long = q[start..].starts_with(&String::from_utf8(vec![quote; 3]).unwrap());
    let mut i = start + if long { 3 } else { 1 };
    let mut s = String::new();
    while i < b.len() {
        if long && q[i..].starts_with(&String::from_utf8(vec![quote; 3]).unwrap()) {
            return Ok((s, i + 3));
        }
        let c = q[i..].chars().next().unwrap();
        if !long && b[i] == quote {
            return Ok((s, i + 1));
        }
        if c == '\\' && i + 1 < b.len() {
            let n = q[i + 1..].chars().next().unwrap();
            s.push(match n {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            });
            i += 1 + n.len_utf8();
            continue;
        }
        s.push(c);
        i += c.len_utf8();
    }
    bail!("unterminated string literal")
}

fn sparql_var(name: &str) -> String {
    let v: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if v.starts_with(|c: char| c.is_ascii_digit()) { format!("_{v}") } else { v }
}

fn sparql_string(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            _ => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Every column binds a variable of its own.
fn one_variable_each<'a>(columns: impl Iterator<Item = &'a String>) -> Result<()> {
    let mut seen = HashSet::new();
    match columns.map(|c| sparql_var(c)).find(|v| !seen.insert(v.clone())) {
        Some(v) => bail!("SQL_TABLE returns two columns for ?{v}. Give them different names with AS"),
        None => Ok(()),
    }
}

/// Renders SQL rows as a SPARQL VALUES block following the documented binding rules.
fn values_block(r: &QueryResult, marked: &[usize]) -> String {
    let vars: Vec<String> = r.columns.iter().map(|c| format!("?{}", sparql_var(c))).chain(marked.iter().map(|i| format!("?{}", crate::nulls::mark(&sparql_var(&r.columns[*i]))))).collect();
    let mut s = format!("VALUES ({}) {{\n", vars.join(" "));
    for row in &r.rows {
        s.push_str("  (");
        for (i, v) in row.iter().enumerate() {
            let cell = match v {
                Value::Null => "UNDEF".to_string(),
                Value::Bool(b) => b.to_string(),
                Value::Number(n) if n.is_i64() || n.is_u64() => format!("\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
                Value::Number(n) => format!("\"{n}\"^^<http://www.w3.org/2001/XMLSchema#double>"),
                Value::String(t) => {
                    let is_iri_col = r.columns[i].to_ascii_lowercase().ends_with("_iri") || r.columns[i].eq_ignore_ascii_case("iri");
                    if is_iri_col && (t.starts_with("http://") || t.starts_with("https://") || t.starts_with("urn:")) && !t.contains(['<', '>', '"', ' ', '{', '}']) {
                        format!("<{t}>")
                    } else if r.types[i] == "Date32" {
                        format!("\"{t}\"^^<http://www.w3.org/2001/XMLSchema#date>")
                    } else {
                        sparql_string(t)
                    }
                }
                other => sparql_string(&other.to_string()),
            };
            s.push_str(&cell);
            s.push(' ');
        }
        marked.iter().for_each(|i| s.push_str(if row[*i].is_null() { "true " } else { "UNDEF " }));
        s.push_str(")\n");
    }
    s.push('}');
    s
}

pub fn batches_to_rows(batches: &[RecordBatch]) -> Result<(Vec<String>, Vec<String>, Vec<Vec<Value>>)> {
    let schema = match batches.first() {
        Some(b) => b.schema(),
        None => return Ok((vec![], vec![], vec![])),
    };
    let columns: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
    let types: Vec<String> = schema.fields().iter().map(|f| format!("{}", f.data_type())).collect();
    // Two columns may have one name, as in `SELECT a.id, b.id`; their places differ.
    let places: Vec<String> = (0..columns.len()).map(|i| i.to_string()).collect();
    let placed: SchemaRef = Arc::new(Schema::new(schema.fields().iter().zip(&places).map(|(f, i)| f.as_ref().clone().with_name(i).with_nullable(true)).collect::<Vec<_>>()));
    let mut rows = vec![];
    for b in batches {
        let b = RecordBatch::try_new_with_options(placed.clone(), b.columns().to_vec(), &RecordBatchOptions::new().with_row_count(Some(b.num_rows())))?;
        let mut buf = Vec::new();
        {
            let mut w = datafusion::arrow::json::ArrayWriter::new(&mut buf);
            w.write(&b)?;
            w.finish()?;
        }
        if buf.is_empty() {
            continue;
        }
        let objs: Vec<serde_json::Map<String, Value>> = serde_json::from_slice(&buf)?;
        for o in objs {
            rows.push(places.iter().map(|c| o.get(c).cloned().unwrap_or(Value::Null)).collect());
        }
    }
    Ok((columns, types, rows))
}

fn list_depth(sql: &str) -> usize {
    sql.to_ascii_lowercase().matches("views.").count()
}

/// Binds the parameters the query names.
fn with_params(df: DataFrame, sql: &str, params: &Params) -> Result<DataFrame> {
    let used: Vec<(String, ScalarValue)> = params.iter().filter(|(k, _)| sql.contains(&format!("${k}"))).map(|(k, v)| (k.clone(), v.scalar())).collect();
    if used.is_empty() {
        return Ok(df);
    }
    df.with_param_values(ParamValues::from(used)).map_err(planning)
}

/// The SQL of every `SQL_TABLE(...)` in a SPARQL query.
pub fn sql_tables_in(query: &str) -> Result<Vec<String>> {
    Ok(find_sql_tables(query)?.into_iter().map(|t| t.2).collect())
}

/// Follows output column `i` of a plan down to the source column it repeats.
pub(crate) fn origin(plan: &LogicalPlan, i: usize) -> Option<(datafusion::common::TableReference, String)> {
    let through = |input: &LogicalPlan, e: &Expr| {
        let mut e = e;
        while let Expr::Alias(a) = e {
            e = &a.expr;
        }
        let Expr::Column(c) = e else { return None };
        origin(input, input.schema().index_of_column(c).ok()?)
    };
    match plan {
        LogicalPlan::TableScan(t) if t.projected_schema.field(i).metadata().contains_key(crate::sources::databricks::CALCULATED) => None,
        LogicalPlan::TableScan(t) => Some((t.table_name.clone(), t.projected_schema.field(i).name().clone())),
        LogicalPlan::Projection(p) => through(&p.input, p.expr.get(i)?),
        LogicalPlan::Aggregate(a) if a.group_expr.iter().all(|e| !matches!(e, Expr::GroupingSet(_))) => through(&a.input, a.group_expr.get(i)?),
        LogicalPlan::SubqueryAlias(s) => origin(&s.input, i),
        LogicalPlan::Filter(f) => origin(&f.input, i),
        LogicalPlan::Sort(s) => origin(&s.input, i),
        LogicalPlan::Limit(l) => origin(&l.input, i),
        LogicalPlan::Distinct(datafusion::logical_expr::Distinct::All(d)) => origin(d, i),
        LogicalPlan::Join(j) => {
            use datafusion::common::JoinType::{Full, Inner, Left, Right};
            let left = j.left.schema().fields().len();
            match j.join_type {
                Inner | Left | Right | Full if i >= left => origin(&j.right, i - left),
                Inner | Left | Right | Full => origin(&j.left, i),
                _ => None,
            }
        }
        _ => None,
    }
}

impl HybridEngine {
    pub fn new(ks: Arc<KnowledgeStore>) -> Self {
        let audit = Audit::new(ks.state_path("audit.jsonl"));
        HybridEngine {
            ks,
            sources: Default::default(),
            terms: Default::default(),
            meanings: Default::default(),
            readable: None,
            memory: Arc::new(RwLock::new(Memory::new(crate::limits::memory()))),
            cache: Arc::new(Cache::new(crate::limits::cache())),
            reuse: Reuse::No,
            changes: Default::default(),
            user: None,
            actor: None,
            audit: Arc::new(audit),
            past: None,
        }
    }

    /// The same engine for somebody who may only read some columns: no query can name the
    /// others, not in a condition, through a view or from SPARQL, and `*` leaves them out.
    pub fn limited(&self, readable: Arc<Readable>) -> HybridEngine {
        HybridEngine { readable: Some(readable), ..self.clone() }
    }

    /// The same engine for a question that somebody may have asked a moment ago, see [`crate::cache`].
    pub fn reusing(&self) -> HybridEngine {
        HybridEngine { reuse: Reuse::Yes, ..self.clone() }
    }

    /// The same engine for a question whose answer has to be new.
    pub fn renewing(&self) -> HybridEngine {
        HybridEngine { reuse: Reuse::Renew, ..self.clone() }
    }

    /// The same engine for this user: what they ask is recorded in the audit log.
    pub fn asked_by(&self, user: &str) -> HybridEngine {
        HybridEngine { user: Some(user.into()), ..self.clone() }
    }

    /// The same engine for somebody who signs in with this address: sources that run questions
    /// with the rights of whoever asks take their place.
    pub fn on_behalf_of(&self, login: Option<&str>) -> HybridEngine {
        HybridEngine { actor: Some(Actor::Person(login.map(str::to_string))), ..self.clone() }
    }

    fn actor(&self) -> Actor {
        self.actor.clone().or_else(|| crate::person::person().map(|p| Actor::Person(p.email))).unwrap_or_default()
    }

    pub fn audit(&self) -> &Audit {
        &self.audit
    }

    /// The same engine with the metrics of an earlier revision and these versions of tables, to
    /// calculate an old answer again. `data` has (source, table, version).
    pub fn as_it_was(&self, revision: u64, data: Vec<(String, String, u64)>) -> Result<HybridEngine> {
        let past = Past { definitions: self.ks.dataset_at(revision)?, data: Arc::new(data.into_iter().map(|(s, t, v)| ((s, t), When::Version(v))).collect()) };
        Ok(HybridEngine { past: Some(Arc::new(past)), reuse: Reuse::No, ..self.clone() })
    }

    /// The one record of an answer, or of why there is none.
    #[allow(clippy::too_many_arguments)]
    fn receipt(&self, language: &str, query: &str, params: &Params, revision: u64, calls: &[SourceCall], answered_from: Option<String>, rows: usize, error: Option<String>) -> Arc<Receipt> {
        let iris = &self.ks.iris;
        let mut used: BTreeSet<String> = BTreeSet::new();
        let lower = query.to_lowercase();
        {
            let v = self.ks.read();
            for part in lower.split("metric").skip(1) {
                if let Some(name) = part.trim_start().strip_prefix('(').and_then(|r| r.split(')').next()) {
                    let name = name.trim().trim_matches(['"', '\'']);
                    if let Some(m) = invariant_semantic::metrics::by_name(v.store, iris, name) {
                        used.insert(m.iri);
                    }
                }
            }
            for part in lower.split("views.").skip(1) {
                let name: String = part.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if !name.is_empty() {
                    used.insert(iris.view(&name).into_string());
                }
            }
        }
        used.extend(calls.iter().map(|c| iris.node(&format!("mapping/{}", invariant_core::vocab::enc(&c.source))).into_string()));
        let definitions = used.into_iter().filter_map(|iri| self.ks.ledger.version_at(iris, &iri, revision).map(|v| Used { version: Some(v.iri), iri })).collect();
        let user = self.user.as_deref().map(str::to_string).or_else(crate::receipt::asker);
        let receipt = Arc::new(Receipt {
            id: uuid::Uuid::now_v7().to_string(),
            user,
            at: chrono::Utc::now(),
            language: language.into(),
            query: query.into(),
            params: params.iter().map(|(k, v)| (k.clone(), format!("{v:?}"))).collect(),
            revision,
            definitions,
            sent: calls.iter().map(Sent::from).collect(),
            answered_from,
            rows,
            error,
        });
        if receipt.user.is_some() {
            self.audit.record(&receipt);
        }
        receipt
    }

    fn known_answer(&self, q: &Asking) -> Option<Arc<Answer>> {
        if self.reuse == Reuse::Yes { self.cache.get(q) } else { None }
    }

    /// Where the calls of a query are noted. A question may not pull whole warehouses here.
    fn log(&self) -> QueryLog {
        let most = |c: &crate::sources::SourceConfig| Some((c.id.clone(), crate::meter::rows(c).ok()??));
        QueryLog {
            actor: self.actor(),
            calls: Default::default(),
            most: if self.reuse == Reuse::No { HashMap::new() } else { self.sources.read().values().filter_map(|s| most(s.0.config())).collect() },
        }
    }

    fn asking(&self, sql: &str, params: &Params, rows: Option<usize>) -> Asking {
        // Where sources answer each person differently, so does what is kept of their answers.
        let actor = if self.sources.read().values().any(|s| crate::sources::runs_as_user(s.0.config())) { format!("{:?}", self.actor()) } else { String::new() };
        Asking::new(sql, params, rows, self.ks.head(), self.changes.load(Ordering::SeqCst), self.readable.as_ref()).of(actor)
    }

    /// How long the answer of these calls may be used again: as long as all of their sources allow.
    fn time(&self, calls: &[SourceCall]) -> std::time::Duration {
        let sources = self.sources.read();
        calls
            .iter()
            .map(|c| {
                let time = sources.get(&c.source).and_then(|s| cache::time(s.0.config()).ok()).unwrap_or_default();
                // What is old already does not become new in another answer.
                let age = c.read_at.map(|t| (chrono::Utc::now() - t).to_std().unwrap_or_default()).unwrap_or_default();
                time.saturating_sub(age)
            })
            .min()
            .unwrap_or_default()
    }

    /// Lets the queries of this engine use so many bytes together, instead of what suits the machine.
    pub fn allow_memory(&self, bytes: usize) {
        *self.memory.write() = Memory::new(bytes);
    }

    /// Columns of this name in these tables that this query may not read.
    pub(crate) fn closed(&self, column: &str, tables: &[String]) -> Option<String> {
        self.readable
            .as_ref()?
            .closed
            .iter()
            .find(|c| c.column.eq_ignore_ascii_case(column) && tables.iter().any(|t| t.eq_ignore_ascii_case(&c.table.table)))
            .map(|c| format!("{}.{}", c.table.table, c.column))
    }

    /// Registers a source and the tables discovery found (catalog.schema -> tables).
    pub fn register(&self, src: DynSource, tables: &[TableRef]) {
        let mut by_schema: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for t in tables {
            by_schema.entry(format!("{}\u{1f}{}", t.catalog, t.schema)).or_default().push(t.table.clone());
        }
        self.sources.write().insert(src.config().id.clone(), (src, by_schema));
        self.changes.fetch_add(1, Ordering::SeqCst);
    }

    pub fn unregister(&self, id: &str) {
        self.sources.write().remove(id);
        self.changes.fetch_add(1, Ordering::SeqCst);
    }

    pub fn source(&self, id: &str) -> Option<DynSource> {
        self.sources.read().get(id).map(|s| s.0.clone())
    }

    pub fn sources(&self) -> Vec<DynSource> {
        self.sources.read().values().map(|s| s.0.clone()).collect()
    }

    fn context(&self, answers: &Answers, log: Arc<QueryLog>, calls: Arc<Mutex<Vec<GraphCall>>>) -> SessionContext {
        let mut cfg = SessionConfig::new().with_information_schema(true).with_default_catalog_and_schema("invariant", "public");
        cfg.options_mut().optimizer.enable_join_dynamic_filter_pushdown = true;
        // The sources wait until a filter is final. That of a join is, before its other side is
        // read; that of ORDER BY ... LIMIT or MAX only when the source has answered, so every
        // such query would wait for itself.
        cfg.options_mut().optimizer.enable_topk_dynamic_filter_pushdown = false;
        cfg.options_mut().optimizer.enable_aggregate_dynamic_filter_pushdown = false;
        // Errors say where they are.
        cfg.options_mut().sql_parser.collect_spans = true;
        let catalogs = Arc::new(MemoryCatalogProviderList::new());
        let state = SessionStateBuilder::new()
            .with_config(cfg)
            .with_runtime_env(self.memory.read().runtime())
            .with_catalog_list(catalogs)
            .with_default_features()
            .with_optimizer_rules(crate::sources::federated::rules(crate::sources::grouped::AtTheSource::among_the_others()))
            .with_query_planner(Arc::new(datafusion_federation::FederatedQueryPlanner::new()))
            .build();
        let ctx = SessionContext::new_with_state(state);
        for (id, (src, schemas)) in self.sources.read().iter() {
            let mut sch: HashMap<String, Arc<dyn SchemaProvider>> = HashMap::new();
            // A schema can be in several catalogs of the source.
            let mut named: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
            for (k, tables) in schemas {
                let (catalog, schema) = k.split_once('\u{1f}').unwrap();
                named.entry(schema).or_default().extend(tables.iter().map(|t| (catalog.to_string(), t.clone())));
            }
            for (schema, tables) in named {
                sch.insert(
                    schema.to_string(),
                    Arc::new(SourceSchema {
                        source: src.clone(),
                        schema: schema.into(),
                        tables,
                        log: log.clone(),
                        readable: self.readable.clone(),
                        source_id: id.clone(),
                        pins: self.past.as_ref().map(|p| p.data.clone()),
                    }),
                );
            }
            ctx.register_catalog(id, Arc::new(SourceCatalog { schemas: sch }));
        }
        // Table-function lookup is case-sensitive; HANA writes SPARQL_TABLE in capitals.
        let f = Arc::new(SparqlTableFn { answers: answers.clone(), log, calls });
        ctx.register_udtf("sparql_table", f.clone());
        ctx.register_udtf("SPARQL_TABLE", f);
        ctx.register_udaf(crate::measures::function());
        for f in crate::labels::functions(&self.ks) {
            ctx.register_udf(f);
        }
        ctx
    }

    /// Answers the `SPARQL_TABLE` that planning came across, over the graph and tables alike.
    /// Says whether there was one.
    async fn answer(&self, answers: &Answers, params: &Params, run: Run) -> Result<bool> {
        let wanted: Vec<String> = std::mem::take(&mut answers.lock().wanted);
        let around = INSIDE.try_with(|d| d.clone()).unwrap_or_default();
        for q in &wanted {
            // Any depth has an end, unless a query comes back to itself.
            if around.contains(q) {
                bail!("this query reads itself: a view names itself through SPARQL_TABLE and SQL_TABLE");
            }
            let a = Box::pin(INSIDE.scope([around.clone(), vec![q.clone()]].concat(), self.answered(q, params, run))).await.map_err(|e| {
                planning(DataFusionError::Plan(match e.downcast_ref::<Problem>() {
                    Some(p) => p.message.clone(),
                    None => e.to_string(),
                }))
            })?;
            answers.lock().ready.insert(q.clone(), a);
        }
        Ok(!wanted.is_empty())
    }

    async fn answered(&self, q: &str, params: &Params, run: Run) -> Result<Answered> {
        let (t0, revision) = (Instant::now(), self.ks.head());
        let SparqlRead { query, text, mut calls, tables, .. } = self.sparql_read(q, params, run).await?;
        let (types, mut sql) = match (&tables, &query) {
            (Some(t), Some(q)) => (t.types(q), t.sql.clone()),
            _ => Default::default(),
        };
        sql.extend(sql_tables_in(q)?);
        calls.extend(tables.map(|t| t.calls).unwrap_or_default());
        let out = self.of_graph(query, text, params, None).await?;
        let table = out.table().map_err(|_| anyhow!("SPARQL_TABLE needs a SELECT query"))?;
        let (schema, batch) = sparql_table_to_batch(&table, &types)?;
        let call = GraphCall { sparql: q.into(), rows: batch.num_rows(), millis: t0.elapsed().as_secs_f64() * 1000.0, revision };
        Ok(Answered { table: Arc::new(MemTable::try_new(schema, vec![vec![batch]])?), call, source_calls: calls, sql })
    }

    /// Registers every published governed view as `views.<name>`. Only done when the query
    /// mentions a view, so plain queries pay nothing for it.
    async fn register_views(&self, ctx: &SessionContext, sql: &str, run: Run) -> Result<()> {
        if !sql.to_ascii_lowercase().contains("views.") {
            return Ok(());
        }
        let all = {
            let v = self.ks.read();
            invariant_semantic::views::list(v.store, &self.ks.iris)
        };
        // Only the views this query reaches (directly or through other views): planning a view
        // runs its SPARQL_TABLE calls, so unrelated views are left alone.
        let mut text = sql.to_ascii_lowercase();
        let mut used: Vec<bool> = vec![false; all.len()];
        loop {
            let mut grew = false;
            for (i, v) in all.iter().enumerate() {
                if !used[i] && text.contains(&format!("views.{}", v.name)) {
                    used[i] = true;
                    text.push(' ');
                    text.push_str(&v.sql.to_ascii_lowercase());
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        // Views a view depends on must exist before it is planned.
        let mut list: Vec<_> = all.into_iter().zip(used).filter(|(_, u)| *u).map(|(v, _)| v).collect();
        list.sort_by_key(|v| list_depth(&v.sql));

        if ctx.catalog("invariant").is_none() {
            ctx.register_catalog("invariant", Arc::new(datafusion::catalog::MemoryCatalogProvider::new()));
        }
        let cat = ctx.catalog("invariant").ok_or_else(|| anyhow!("no default catalog"))?;
        cat.register_schema("views", Arc::new(datafusion::catalog::MemorySchemaProvider::new())).map_err(|e| anyhow!("{e}"))?;
        for v in list {
            let df = Box::pin(self.frame(ctx, &v.sql, &Params::new(), run)).await.map_err(|e| {
                // Not broken, only not for everybody.
                let text = e.to_string();
                let tables: Vec<String> = crate::writing::named_tables(&v.sql).iter().filter_map(|n| n.parts.last().cloned()).collect();
                let missing = text.split("No field named ").nth(1).and_then(|t| t.split(['.', '\n']).filter(|p| !p.is_empty()).map(|p| p.trim_matches('"')).find_map(|p| self.closed(p, &tables)));
                match missing {
                    Some(c) => anyhow!("views.{} uses {c}, which holds a secret that this sign-in may not read. An administrator can allow it under Settings, Access.", v.name),
                    None => anyhow!("view views.{} no longer plans: {text}", v.name),
                }
            })?;
            ctx.register_table(format!("invariant.views.{}", v.name).as_str(), df.into_view()).map_err(|e| anyhow!("{e}"))?;
        }
        Ok(())
    }

    /// Reads a query as its writer meant it and plans it: names of tables may be short and
    /// columns written in any case. Returns the exact text as well. Errors are explained, see
    /// [`crate::writing::Problem`].
    pub(crate) async fn read(&self, sql: &str, params: &Params, run: Run) -> Result<Read> {
        let mut draft = Draft::new(sql);
        assert_read_only_sql(&draft.text).map_err(|e| crate::writing::syntax_problem(sql, &e.to_string()))?;
        self.complete_tables(&mut draft)?;
        self.follow(&mut draft)?;
        match Box::pin(self.attempt(&mut draft, params, run)).await {
            Ok(r) => Ok(r),
            Err(e) => Err(Box::pin(self.explain(&draft, e, params)).await),
        }
    }

    async fn attempt(&self, draft: &mut Draft, params: &Params, run: Run) -> Result<Read> {
        // Sources are asked only when every name is right.
        let mut stage = Run::Plan;
        let answers = Answers::default();
        for _ in 0..200 {
            let (log, calls) = (Arc::new(self.log()), Arc::new(Mutex::new(vec![])));
            let ctx = self.context(&answers, log.clone(), calls.clone());
            let planned = async {
                Box::pin(self.register_views(&ctx, &draft.text, stage)).await?;
                Box::pin(self.frame(&ctx, &draft.text, params, stage)).await
            }
            .await;
            if self.answer(&answers, params, stage).await? {
                continue;
            }
            // Some mistakes, such as an unknown column in ORDER BY or types that do not go
            // together, only show when the plan is improved.
            let frame = match planned {
                Ok(f) => crate::writing::complete(f.logical_plan()).and_then(|_| ctx.state().optimize(f.logical_plan()).map(|_| f).map_err(planning)),
                Err(e) => Err(e),
            };
            match frame {
                Ok(_) if stage != run && (["metric", "views."].iter().any(|w| draft.text.to_ascii_lowercase().contains(w)) || answers.lock().ready.values().any(|a| !a.sql.is_empty())) => {
                    stage = run;
                    // Those over tables were only planned.
                    answers.lock().ready.retain(|_, a| a.sql.is_empty());
                }
                Ok(frame) => {
                    // A stored text has its joins already; it was checked when they were written.
                    for c in draft.checks.iter().filter(|_| run == Run::Full) {
                        let twice = self.frame(&ctx, &c.sql, &Params::new(), run).await?.collect().await.map_err(|e| anyhow!("{e}"))?;
                        if twice.iter().any(|b| b.num_rows() > 0) {
                            return Err(c.problem.clone().into());
                        }
                    }
                    let used: Vec<GraphCall> = calls.lock().clone();
                    let nested = used.iter().filter_map(|c| answers.lock().ready.get(&c.sparql).map(|a| a.sql.clone())).flatten().collect();
                    return Ok(Read { frame, sql: draft.text.clone(), nested, log, calls });
                }
                Err(e) if self.repair(draft, &e) => {}
                Err(e) => return Err(e),
            }
        }
        bail!("the names in this query could not be read")
    }

    /// Whether a query could run. Says nothing about why not, as it is asked while explaining.
    pub(crate) async fn plans(&self, sql: &str, params: &Params) -> bool {
        let mut draft = Draft::new(sql);
        assert_read_only_sql(&draft.text).is_ok() && self.complete_tables(&mut draft).is_ok() && self.follow(&mut draft).is_ok() && Box::pin(self.attempt(&mut draft, params, Run::Plan)).await.is_ok()
    }

    /// The query with the full names of its tables and columns, as it is stored: a short name
    /// may fit two tables one day.
    pub async fn exact(&self, sql: &str) -> Result<String> {
        Ok(Box::pin(self.read(sql, &Params::new(), Run::Full)).await?.sql)
    }

    /// The query with the full names of its tables.
    pub(crate) fn completed(&self, sql: &str) -> Result<String> {
        let mut draft = Draft::new(sql);
        self.complete_tables(&mut draft)?;
        Ok(draft.text)
    }

    /// What a query would return, without asking a source: its columns with their types.
    pub async fn check(&self, sql: &str, params: &Params) -> Result<Vec<(String, String)>> {
        let r = Box::pin(self.read(sql, params, Run::Plan)).await?;
        Ok(r.frame.schema().fields().iter().map(|f| (f.name().clone(), f.data_type().to_string())).collect())
    }

    /// The columns of an answer as Arrow has them, without asking a source.
    pub async fn shape(&self, sql: &str, params: &Params) -> Result<SchemaRef> {
        let r = Box::pin(self.read(sql, params, Run::Plan)).await?;
        Ok(Arc::new(r.frame.schema().as_arrow().clone()))
    }

    /// The types a query has for its parameters, by their names with the `$`.
    pub async fn parameters(&self, sql: &str) -> Result<HashMap<String, Option<DataType>>> {
        let mut draft = Draft::new(sql);
        assert_read_only_sql(&draft.text)?;
        self.complete_tables(&mut draft)?;
        self.follow(&mut draft)?;
        let ctx = self.context(&Answers::default(), Default::default(), Default::default());
        Box::pin(self.register_views(&ctx, &draft.text, Run::Plan)).await?;
        let frame = Box::pin(self.planned(&ctx, &draft.text, &Params::new(), Run::Plan)).await?;
        // Comparing gives a parameter the type of the other side.
        use datafusion::optimizer::AnalyzerRule;
        let plan = datafusion::optimizer::analyzer::type_coercion::TypeCoercion::new().analyze(frame.logical_plan().clone(), ctx.state().config_options());
        plan.as_ref().unwrap_or(frame.logical_plan()).get_parameter_types().map_err(planning)
    }

    /// The columns of a table that this engine may read.
    pub async fn fields(&self, t: &TableRef) -> Result<SchemaRef> {
        let source = self.source(&t.source).ok_or_else(|| anyhow!("the source {} is not connected", t.source))?;
        let one = SourceSchema {
            source,
            schema: t.schema.clone(),
            tables: vec![(t.catalog.clone(), t.table.clone())],
            log: Default::default(),
            source_id: String::new(),
            pins: None,
            readable: self.readable.clone(),
        };
        Ok(one.table(&t.table).await.map_err(|e| anyhow!("{e}"))?.ok_or_else(|| anyhow!("no such table"))?.schema())
    }

    /// Plans one read-only query, with every `METRIC(name)` replaced by its calculation. A join
    /// that would make a metric count rows twice is refused.
    async fn frame(&self, ctx: &SessionContext, sql: &str, params: &Params, run: Run) -> Result<DataFrame> {
        let (state, plan) = Box::pin(self.planned(ctx, sql, params, run)).await?.into_parts();
        let plan = crate::labels::resolve(crate::measures::resolve(plan)?, &self.ks, &self.meanings)?;
        Ok(DataFrame::new(state, plan))
    }

    async fn planned(&self, ctx: &SessionContext, sql: &str, params: &Params, run: Run) -> Result<DataFrame> {
        let mut statement = invariant_semantic::metrics::parse_one(sql)?;
        crate::measures::group_all(&mut statement, &|name| name == "metric" || ctx.state().aggregate_functions().contains_key(name))?;
        let find = |name: &str| {
            let v = self.ks.read();
            let definitions = self.past.as_ref().map_or(v.store, |p| &p.definitions);
            let m = invariant_semantic::metrics::by_name(definitions, &self.ks.iris, name).ok_or_else(|| anyhow!("there is no published metric {name}"))?;
            if let Some(why) = m.broken {
                bail!("METRIC({name}) cannot be calculated: {why}");
            }
            invariant_semantic::metrics::Calculation::parse(&m.sql)
        };
        let checks = invariant_semantic::metrics::expand(&mut statement, &find)?;
        let opts = SQLOptions::new().with_allow_ddl(false).with_allow_dml(false).with_allow_statements(false);
        let plan = async |s: Statement| -> Result<DataFrame> {
            let plan = ctx.state().statement_to_plan(datafusion::sql::parser::Statement::Statement(Box::new(s))).await.map_err(planning)?;
            opts.verify_plan(&plan).map_err(planning)?;
            ctx.execute_logical_plan(plan).await.map_err(planning)
        };
        for c in if run == Run::Plan { vec![] } else { checks } {
            let text = c.statement.to_string();
            let found = with_params(plan(c.statement).await?, &text, params)?.collect().await.map_err(|e| anyhow!("{e}"))?;
            if found.iter().any(|b| b.num_rows() > 0) {
                bail!("{}", c.message);
            }
        }
        with_params(plan(statement).await?, sql, params)
    }

    /// Where each output column of a table or view comes from: the source column it repeats
    /// unchanged, or nothing when it is computed.
    pub async fn origins(&self, base_sql: &str) -> Result<Vec<(String, Option<ColumnRef>)>> {
        let sql = format!("SELECT * FROM {base_sql}");
        let (answers, none) = (Answers::default(), Params::new());
        let df = loop {
            let ctx = self.context(&answers, Default::default(), Default::default());
            let df = async {
                self.register_views(&ctx, &sql, Run::Plan).await?;
                // Only names are read, so a metric view may be named as a whole.
                self.planned(&ctx, &sql, &none, Run::Plan).await
            }
            .await;
            if !self.answer(&answers, &none, Run::Plan).await? {
                break df?;
            }
        };
        let plan = df.logical_plan();
        Ok(plan
            .schema()
            .fields()
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let from = origin(plan, i).and_then(|(t, column)| Some(ColumnRef::new(self.source_table(&t)?, &column)));
                (f.name().clone(), from)
            })
            .collect())
    }

    /// Checks a metric's SQL against the sources: the type of its result.
    pub async fn plan_metric(&self, sql: &str) -> Result<String> {
        use datafusion::common::tree_node::{TreeNode, TreeNodeRecursion};
        use datafusion::logical_expr::Operator;
        let df = Box::pin(self.read(sql, &Params::new(), Run::Plan)).await?.frame;
        // Only the calculation itself: views below the first aggregate may do as they like.
        let mut problem = None;
        let mut node = df.logical_plan();
        loop {
            let schemas = node.inputs();
            let Some(input) = schemas.first() else { break };
            for e in node.expressions() {
                e.apply(|x| {
                    match x {
                        Expr::BinaryExpr(b) if b.op == Operator::Divide => {
                            use datafusion::logical_expr::ExprSchemable;
                            let whole = |e: &Expr| e.get_type(input.schema()).is_ok_and(|t| t.is_integer());
                            if whole(&b.left) && whole(&b.right) {
                                problem = Some("this divides whole numbers, which drops the fraction. Write CAST(... AS DOUBLE) around the first number".to_string());
                            }
                        }
                        Expr::AggregateFunction(a) if !invariant_semantic::metrics::supported_aggregate(a.func.name()) => {
                            problem = Some(format!("{} cannot be used in a metric", a.func.name().to_uppercase()));
                        }
                        _ => {}
                    }
                    Ok(TreeNodeRecursion::Continue)
                })?;
            }
            if matches!(node, LogicalPlan::Aggregate(_)) {
                break;
            }
            node = input;
        }
        if let Some(p) = problem {
            bail!("{p}");
        }
        let fields = df.schema().fields();
        let field = fields.first().ok_or_else(|| anyhow!("the calculation returns nothing"))?;
        if !field.data_type().is_numeric() {
            bail!("a metric is a number, but this returns {}", field.data_type());
        }
        Ok(field.data_type().to_string())
    }

    pub(crate) fn source_table(&self, name: &datafusion::common::TableReference) -> Option<TableRef> {
        let (cat, sch, tbl) = (name.catalog()?, name.schema()?, name.table());
        let srcs = self.sources.read();
        srcs.get(cat)?.1.iter().find_map(|(k, tables)| {
            let (native, schema) = k.split_once('\u{1f}')?;
            let named = |name: &str| (schema == sch && tables.iter().any(|t| t == name)).then(|| TableRef::new(cat, native, schema, name));
            named(tbl).or_else(|| named(when::split(tbl).0))
        })
    }

    /// Plans a view definition without running it: output columns and the source tables (and
    /// other views) it reads.
    pub async fn plan_view(&self, sql: &str) -> Result<(Vec<(String, String)>, Vec<TableRef>, Vec<String>)> {
        use datafusion::common::tree_node::{TreeNode, TreeNodeRecursion};
        let Read { frame: df, nested, .. } = Box::pin(self.read(sql, &Params::new(), Run::Plan)).await?;
        let cols: Vec<(String, String)> = df.schema().fields().iter().map(|f| (f.name().clone(), f.data_type().to_string())).collect();
        let mut names: Vec<datafusion::common::TableReference> = vec![];
        df.logical_plan()
            .apply(|n| {
                if let LogicalPlan::TableScan(t) = n {
                    names.push(t.table_name.clone());
                }
                Ok(TreeNodeRecursion::Continue)
            })
            .map_err(|e| anyhow!("{e}"))?;
        let mut tables = vec![];
        let mut views = vec![];
        for sql in &nested {
            let (_, t, v) = Box::pin(self.plan_view(sql)).await?;
            tables.extend(t);
            views.extend(v);
        }
        let srcs = self.sources.read();
        for n in names {
            let (cat, sch, tbl) = (n.catalog().unwrap_or("invariant").to_string(), n.schema().unwrap_or("public").to_string(), n.table().to_string());
            if cat == "invariant" && sch == "views" {
                views.push(tbl);
                continue;
            }
            if let Some((_, by_schema)) = srcs.get(&cat) {
                for (k, ts) in by_schema {
                    let (native_catalog, schema) = k.split_once('\u{1f}').unwrap_or(("", k));
                    if schema == sch && ts.contains(&tbl) {
                        let t = TableRef::new(&cat, native_catalog, schema, &tbl);
                        if !tables.contains(&t) {
                            tables.push(t);
                        }
                    }
                }
            }
        }
        Ok((cols, tables, views))
    }

    /// Runs a query for at most `max_rows` rows. An answer that has more says so.
    pub async fn sql(&self, sql: &str, params: &Params, max_rows: usize, explain: bool) -> Result<QueryResult> {
        let asked = in_time(self.sql_inner(sql, params, max_rows, explain, false)).await;
        if let Err(e) = &asked {
            self.receipt("sql", sql, params, self.ks.head(), &[], None, 0, Some(e.to_string()));
        }
        asked
    }

    /// Asks the graph on a thread of its own, and stops when nobody waits for the answer any more.
    async fn of_graph(&self, query: Option<spargebra::Query>, text: String, params: &Params, dataset: Option<&Dataset>) -> Result<SparqlOutput> {
        let stop = CancellationToken::new();
        let _stops = Stops(stop.clone());
        let (ks, memory, dataset) = (self.ks.clone(), self.memory.read().clone(), dataset.cloned());
        let bound = if query.is_none() { substitutions(&text, params)? } else { vec![] };
        let services = crate::services::Services::new(tokio::runtime::Handle::current());
        let done = tokio::task::spawn_blocking(move || {
            let mut held = memory.hold("the answer of the graph");
            // Counted in steps: each asks the others how much is left.
            let mut waiting = 0;
            let mut more = |bytes: usize| {
                waiting += bytes;
                waiting < 1 << 20 || held.more(std::mem::take(&mut waiting))
            };
            let asked = match query {
                Some(q) => Question::Query(q),
                None => Question::Text(&text, &bound),
            };
            ks.query_until(asked, dataset.as_ref(), stop, &mut more, |e| e.with_default_service_handler(services)).map_err(|e| if e.is::<TooLarge>() { memory.over() } else { e })
        });
        done.await?
    }

    /// Everything a query answers, as it arrives. `nested`: the rows go on into another query,
    /// where each value is written down once more.
    async fn collected(&self, df: DataFrame, nested: bool) -> Result<Vec<RecordBatch>> {
        let memory = self.memory.read().clone();
        let mut held = memory.hold("an answer");
        let failed = |e: DataFusionError| match e.find_root() {
            DataFusionError::ResourcesExhausted(_) => memory.over(),
            _ => anyhow!("{}", e.to_string().trim_start_matches("External error: ")),
        };
        let mut stream = started(df).await.map_err(failed)?;
        let mut out = vec![];
        while let Some(batch) = stream.next().await {
            let batch = batch.map_err(failed)?;
            let written = batch.columns().iter().map(|c| c.to_data().get_slice_memory_size().unwrap_or(0)).sum::<usize>() + batch.num_rows() * batch.num_columns() * std::mem::size_of::<Value>();
            if !held.more(written * if nested { 4 } else { 1 }) {
                return Err(memory.over());
            }
            out.push(batch);
        }
        if out.is_empty() {
            out.push(RecordBatch::new_empty(stream.schema()));
        }
        Ok(out)
    }

    /// The rows of a query as they arrive, for an answer that is written down and not looked at:
    /// nothing is kept, so it can have any length. It ends with an error where it is not complete,
    /// and the sources stop when it is dropped.
    pub async fn sql_stream(&self, sql: &str, params: &Params) -> Result<futures::stream::BoxStream<'static, Result<RecordBatch>>> {
        let memory = self.memory.read().clone();
        let failed = move |e: DataFusionError| match e.find_root() {
            DataFusionError::ResourcesExhausted(_) => memory.over(),
            _ => anyhow!("{}", e.to_string().trim_start_matches("External error: ")),
        };
        let asking = (self.reuse != Reuse::No).then(|| self.asking(sql, params, None));
        if let Some(known) = asking.as_ref().and_then(|q| self.known_answer(q)) {
            let rows = known.batches.iter().map(|b| b.num_rows()).sum();
            self.receipt("sql", sql, params, self.ks.head(), &known.source_calls, known.receipt.clone(), rows, None);
            return Ok(futures::stream::iter(known.batches.clone().into_iter().map(Ok)).boxed());
        }
        let until = crate::limits::query().map(|most| tokio::time::Instant::now() + most);
        let opened = in_time(async {
            let Read { frame, sql: exact, log, calls, .. } = Box::pin(self.read(sql, params, Run::Full)).await?;
            let record = Recording { of: self.clone(), query: sql.into(), params: params.clone(), revision: self.ks.head(), log: log.clone(), rows: 0, done: false };
            let keep = asking.zip(cache::steady(frame.logical_plan())).filter(|_| !asked_outside(&calls.lock())).map(|(question, steady)| Keeping {
                of: self.clone(),
                question,
                steady,
                exact,
                log,
                calls,
                sent: vec![],
                batches: vec![],
                bytes: 0,
            });
            Ok((started(frame).await.map_err(&failed)?, keep, record))
        })
        .await;
        let (rows, keep, record) = opened.inspect_err(|e| drop(self.receipt("sql", sql, params, self.ks.head(), &[], None, 0, Some(e.to_string()))))?;
        Ok(futures::stream::unfold((rows, failed, false, keep, record), move |(mut rows, failed, over, mut keep, mut record)| async move {
            if over {
                return None;
            }
            let next = match until {
                Some(t) => tokio::time::timeout_at(t, rows.next()).await.unwrap_or_else(|_| Some(Err(DataFusionError::External(too_long().to_string().into())))),
                None => rows.next().await,
            };
            let Some(next) = next else {
                let id = record.finish(None);
                if let Some(mut k) = keep {
                    k.sent = k.log.take();
                    k.done(rows.schema(), id)
                }
                return None;
            };
            let next = next.map_err(&failed);
            let over = next.is_err();
            match &next {
                Ok(b) => record.rows += b.num_rows(),
                Err(e) => drop(record.finish(Some(e.to_string()))),
            }
            keep = keep.and_then(|k| k.with(next.as_ref().ok()?));
            Some((next, (rows, failed, over, keep, record)))
        })
        .boxed())
    }

    async fn sql_inner(&self, sql: &str, params: &Params, max_rows: usize, explain: bool, nested: bool) -> Result<QueryResult> {
        let t0 = Instant::now();
        let asking = (self.reuse != Reuse::No && !explain).then(|| self.asking(sql, params, Some(max_rows)));
        let mut _turn = None;
        if let Some(q) = &asking {
            _turn = Some(self.cache.turn(q).await);
            if let Some(known) = self.known_answer(q) {
                return self.result(sql, params, &known, max_rows, nested, t0, None, true);
            }
        }
        let Read { frame: df, sql: exact, log, calls, .. } = Box::pin(self.read(sql, params, Run::Full)).await?;
        // One more than is shown says that there are more; the sources need not send the rest.
        // A limit is written as a signed number, and one that large is none.
        let df = if i64::try_from(max_rows).is_ok_and(|n| n < i64::MAX) { df.limit(0, Some(max_rows + 1))? } else { df };
        let asking = asking.zip(cache::steady(df.logical_plan())).filter(|_| !asked_outside(&calls.lock()));
        let plan = if explain {
            let p = df.clone().create_physical_plan().await.map_err(|e| anyhow!("{e}"))?;
            Some(datafusion::physical_plan::displayable(p.as_ref()).indent(true).to_string())
        } else {
            None
        };
        let read_at = chrono::Utc::now();
        let batches = self.collected(df, nested).await?;
        let answer = Answer { batches, source_calls: log.take(), graph_calls: calls.lock().clone(), exact, read_at, receipt: None };
        let result = self.result(sql, params, &answer, max_rows, nested, t0, plan, false)?;
        let answer = Answer { receipt: Some(result.receipt.id.clone()), ..answer };
        if let Some((q, steady)) = asking {
            let time = self.time(&answer.source_calls).min(steady);
            self.cache.put(q, self.readable.clone(), answer, time);
        }
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn result(&self, sql: &str, params: &Params, a: &Answer, max_rows: usize, nested: bool, t0: Instant, plan: Option<String>, earlier: bool) -> Result<QueryResult> {
        let (columns, types, mut rows) = batches_to_rows(&a.batches)?;
        let truncated = rows.len() > max_rows;
        rows.truncate(max_rows);
        let mut source_calls = a.source_calls.clone();
        if earlier {
            source_calls.iter_mut().for_each(|c| {
                c.read_at.get_or_insert(a.read_at);
            });
        }
        let revision = a.graph_calls.first().map(|g| g.revision).unwrap_or_else(|| self.ks.head());
        let receipt = self.receipt("sql", sql, params, revision, &source_calls, a.receipt.clone(), rows.len(), None);
        Ok(QueryResult {
            receipt,
            columns,
            types,
            row_count: rows.len(),
            rows,
            truncated,
            millis: t0.elapsed().as_secs_f64() * 1000.0,
            revision,
            // The oldest part of it.
            read_at: source_calls.iter().filter_map(|c| c.read_at).min(),
            source_calls,
            graph_calls: a.graph_calls.clone(),
            plan,
            read_as: (a.exact != sql).then(|| a.exact.clone()),
            notes: if nested { vec![] } else { self.sql_notes(sql) },
        })
    }

    /// Runs SPARQL over the graph and live tables: `SQL_TABLE(...)`, and names of tables as
    /// prefixes (see [`crate::tables`]).
    pub async fn sparql(&self, query: &str, params: &Params) -> Result<(SparqlOutput, Vec<SourceCall>, Vec<GraphCall>, String)> {
        let a = self.sparql_answer(query, params).await?;
        Ok((a.out, a.source_calls, a.graph_calls, a.rewritten))
    }

    pub async fn sparql_answer(&self, query: &str, params: &Params) -> Result<SparqlAnswer> {
        self.sparql_answer_in(query, params, None).await
    }

    /// `dataset` replaces the graphs the query names itself. Rows of tables are not in a graph.
    pub async fn sparql_answer_in(&self, query: &str, params: &Params, dataset: Option<&Dataset>) -> Result<SparqlAnswer> {
        let asked = in_time(self.sparql_answered(query, params, dataset)).await;
        if let Err(e) = &asked {
            self.receipt("sparql", query, params, self.ks.head(), &[], None, 0, Some(e.to_string()));
        }
        asked
    }

    async fn sparql_answered(&self, query: &str, params: &Params, dataset: Option<&Dataset>) -> Result<SparqlAnswer> {
        let t0 = Instant::now();
        let head = self.ks.head();
        let SparqlRead { query: read, text, shown: rewritten, mut calls, tables } = Box::pin(self.sparql_read(query, params, Run::Full)).await?;
        let sql = tables
            .map(|t| {
                calls.extend(t.calls);
                t.sql
            })
            .unwrap_or_default();
        let out = self.of_graph(read, text, params, dataset).await?;
        let rows = match &out {
            SparqlOutput::Table(t) => t.rows.len(),
            _ => 0,
        };
        let graph_calls = vec![GraphCall { sparql: query.to_string(), rows, millis: t0.elapsed().as_secs_f64() * 1000.0, revision: head }];
        let receipt = self.receipt("sparql", query, params, head, &calls, None, rows, None);
        Ok(SparqlAnswer { out, source_calls: calls, graph_calls, rewritten, sql, notes: self.sparql_notes(query), receipt })
    }

    /// Whether a SPARQL query could run, without reading rows. Returns the SQL it needs.
    pub async fn check_sparql(&self, query: &str, params: &Params) -> Result<Vec<String>> {
        Ok(Box::pin(self.sparql_read(query, params, Run::Plan)).await?.tables.map(|t| t.sql).unwrap_or_default())
    }

    async fn sparql_read<'a>(&'a self, query: &'a str, params: &Params, run: Run) -> Result<SparqlRead<'a>> {
        let found = find_sql_tables(query)?;
        // The same text with an empty group for every SQL_TABLE, so that places stay right.
        let mut hidden = query.to_string();
        for (s, e, _) in &found {
            let blank: String = query[s + 1..e - 1].bytes().map(|c| if c == b'\n' { '\n' } else { ' ' }).collect();
            hidden.replace_range(*s..*e, &format!("{{{blank}}}"));
        }
        let expanded = self.expand(query, &hidden)?;
        let text = expanded.as_ref().map_or(query, |e| &e.text);
        let mut rewritten = String::new();
        // As it is shown, when that is not the same.
        let mut shown: Option<String> = None;
        let mut last = 0;
        let mut calls = vec![];
        for (s, e, sql) in find_sql_tables(text)? {
            rewritten.push_str(&text[last..s]);
            if let Some(o) = &mut shown {
                o.push_str(&text[last..s]);
            }
            if run == Run::Plan {
                let columns = self.check(&sql, params).await?;
                one_variable_each(columns.iter().map(|c| &c.0))?;
                let names: Vec<String> = columns.iter().map(|c| format!("?{}", sparql_var(&c.0))).collect();
                let empty = format!("VALUES ({}) {{ }}", names.join(" "));
                rewritten.push_str(&empty);
                if let Some(o) = &mut shown {
                    o.push_str(&empty);
                }
            } else {
                let r = Box::pin(self.sql_inner(&sql, params, ALL, false, true)).await?;
                one_variable_each(r.columns.iter())?;
                let missing: Vec<usize> = (0..r.columns.len()).filter(|i| r.rows.iter().any(|row| row[*i].is_null())).collect();
                if !missing.is_empty() && shown.is_none() {
                    shown = Some(rewritten.clone());
                }
                rewritten.push_str(&values_block(&r, &missing));
                if let Some(o) = &mut shown {
                    o.push_str(&values_block(&r, &[]));
                }
                calls.extend(r.source_calls);
            }
            last = e;
        }
        rewritten.push_str(&text[last..]);
        if let Some(o) = &mut shown {
            o.push_str(&text[last..]);
        }
        let base = &self.ks.iris.base;
        let about_tables = rewritten.contains(&format!("{base}source/")) || rewritten.contains(&format!("{base}view/"));
        let (mut read, mut tables) = (None, None);
        if about_tables || shown.is_some() {
            let bound = invariant_semantic::store::bind_params(&rewritten, &substitutions(&rewritten, params)?)?;
            if about_tables {
                (read, tables) = Tables::read(self, query, expanded.unwrap_or_default(), &bound, run == Run::Plan).await?.map(|(q, t)| (Some(q), Some(t))).unwrap_or_default();
            }
            if read.is_none() && shown.is_some() {
                let mut q = self.parser().parse_query(&bound).map_err(|e| anyhow!("SPARQL syntax error: {e}"))?;
                crate::nulls::join_as_sql(&mut q);
                read = Some(q);
            }
        }
        Ok(SparqlRead { query: read, shown: shown.unwrap_or_else(|| rewritten.clone()), text: rewritten, calls, tables })
    }

    /// The rows of a query as text, for work on a whole table. `true` says that not all of them
    /// were read: they would need more than half of the memory that all queries have together.
    pub async fn text_rows(&self, sql: &str) -> Result<(Vec<Vec<String>>, bool)> {
        let memory = self.memory.read().clone();
        let mut held = memory.hold("the rows of a table");
        let most = held.size() / 2;
        let mut stream = self.sql_stream(sql, &Params::new()).await?;
        let (mut out, mut used): (Vec<Vec<String>>, usize) = (vec![], 0);
        while let Some(batch) = stream.next().await {
            let batch = batch?;
            let columns = batch.columns().iter().map(|c| datafusion::arrow::compute::cast(c, &DataType::Utf8)).collect::<Result<Vec<_>, _>>()?;
            let columns: Vec<&StringArray> = columns.iter().filter_map(|c| c.as_any().downcast_ref()).collect();
            let bytes = columns.iter().map(|c| c.value_data().len()).sum::<usize>() + batch.num_rows() * (24 + 40 * columns.len());
            used += bytes;
            if used > most || !held.more(bytes) {
                return Ok((out, true));
            }
            out.extend((0..batch.num_rows()).map(|r| columns.iter().map(|c| if c.is_null(r) { String::new() } else { c.value(r).trim().to_string() }).collect::<Vec<_>>()));
        }
        Ok((out, false))
    }

    /// Every row of a query, for another one.
    pub(crate) async fn rows_of(&self, sql: &str) -> Result<QueryResult> {
        Box::pin(self.sql_inner(sql, &Params::new(), ALL, false, true)).await
    }
}

/// The rows of a stream on their way into the cache, as long as they are few enough.
struct Keeping {
    of: HybridEngine,
    question: Asking,
    steady: std::time::Duration,
    exact: String,
    log: Arc<QueryLog>,
    calls: Arc<Mutex<Vec<GraphCall>>>,
    /// What was sent, once all of it was.
    sent: Vec<SourceCall>,
    batches: Vec<RecordBatch>,
    bytes: usize,
}

impl Keeping {
    fn with(mut self, b: &RecordBatch) -> Option<Keeping> {
        self.bytes += b.get_array_memory_size();
        self.batches.push(b.clone());
        (self.bytes <= self.of.cache.largest()).then_some(self)
    }
    /// All rows were read.
    fn done(mut self, schema: SchemaRef, receipt: Option<String>) {
        if self.batches.is_empty() {
            self.batches.push(RecordBatch::new_empty(schema));
        }
        let answer = Answer { batches: self.batches, source_calls: self.sent, graph_calls: self.calls.lock().clone(), exact: self.exact, read_at: chrono::Utc::now(), receipt };
        let time = self.of.time(&answer.source_calls).min(self.steady);
        self.of.cache.put(self.question, self.of.readable.clone(), answer, time);
    }
}

/// The record of a stream, written when it ends: after its last row, at an error, or when nobody
/// reads on.
struct Recording {
    of: HybridEngine,
    query: String,
    params: Params,
    revision: u64,
    log: Arc<QueryLog>,
    rows: usize,
    done: bool,
}

impl Recording {
    fn finish(&mut self, error: Option<String>) -> Option<String> {
        if std::mem::replace(&mut self.done, true) {
            return None;
        }
        let sent = self.log.calls.lock().clone();
        Some(self.of.receipt("sql", &self.query, &self.params, self.revision, &sent, None, self.rows, error).id.clone())
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.finish(Some("the answer was not read to its end".into()));
    }
}

/// The rows of a query, on the threads that queries have.
async fn started(df: DataFrame) -> Result<datafusion::execution::SendableRecordBatchStream, DataFusionError> {
    let context = Arc::new(df.task_ctx());
    crate::stoppable::run(df.create_physical_plan().await?, context)
}

/// Ends a query of the graph when it is dropped. One that has ended does not mind.
struct Stops(CancellationToken);

impl Drop for Stops {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Waits as long as the administrator of the server lets a query take, or until it is done.
fn too_long() -> anyhow::Error {
    anyhow!("the query was stopped after {} seconds, the longest this server allows (INVARIANT_QUERY_SECONDS)", crate::limits::query().unwrap_or_default().as_secs())
}

async fn in_time<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    match crate::limits::query() {
        None => work.await,
        Some(most) => tokio::time::timeout(most, work).await.unwrap_or_else(|_| Err(too_long())),
    }
}

/// A SPARQL query that is ready to be asked of the graph.
struct SparqlRead<'a> {
    /// With the rows of tables in their places. Without them the text is asked.
    query: Option<spargebra::Query>,
    text: String,
    shown: String,
    calls: Vec<SourceCall>,
    tables: Option<Tables<'a>>,
}

/// The answer to a SPARQL query and where it came from.
pub struct SparqlAnswer {
    pub out: SparqlOutput,
    pub source_calls: Vec<SourceCall>,
    pub graph_calls: Vec<GraphCall>,
    pub rewritten: String,
    /// The SQL that read the tables.
    pub sql: Vec<String>,
    /// What could be surprising about this answer, with corrections.
    pub notes: Vec<Problem>,
    pub receipt: Arc<Receipt>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_sql_table_calls() {
        let q = r#"SELECT ?id WHERE { ?fv <x:p> "SQL_TABLE(no)" . SQL_TABLE("SELECT shipment_id AS id, 'a\"b' AS q FROM erp.public.shipments") }"#;
        let f = find_sql_tables(q).unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].2, "SELECT shipment_id AS id, 'a\"b' AS q FROM erp.public.shipments");
        let q2 = "SELECT * WHERE { SQL_TABLE('''SELECT 1 AS x''') }";
        assert_eq!(find_sql_tables(q2).unwrap()[0].2, "SELECT 1 AS x");
    }
    #[test]
    fn substitutes_only_used_params() {
        let mut p = Params::new();
        p.insert("code".into(), Param::Text("DE".into()));
        p.insert("codex".into(), Param::Text("x".into()));
        let s = substitutions("SELECT ?e WHERE { ?e <x:n> ?code }", &p).unwrap();
        assert_eq!(s.len(), 1);
    }
    #[test]
    fn rejects_writes() {
        assert!(assert_read_only_sql("DELETE FROM t").is_err());
        assert!(assert_read_only_sql("SELECT 1; DROP TABLE t").is_err());
        assert!(assert_read_only_sql("WITH a AS (SELECT 1) SELECT * FROM a").is_ok());
    }
}
