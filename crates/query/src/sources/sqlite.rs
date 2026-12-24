//! SQLite adapter.
//!
//! * The database is one file on the server. It is opened read-only, with `query_only` and
//!   without trusting functions its schema names, so nothing can change it or be created.
//! * Discovery reads `sqlite_schema` and the PRAGMA functions: tables, views, columns, keys,
//!   unique and check constraints, and which tables a view reads.
//! * A declared type is only a wish in SQLite: any column can hold any value. Discovery
//!   looks at what is stored and gives a column a type only when its values have it. Mixed
//!   columns are read as text, so nothing is lost or guessed.
//! * SQLite runs in this process. Its work is kept off the async threads, and a query nobody
//!   waits for any more is interrupted.

use super::live::{Backend, Cell, Class, LiveColumn, LiveTable, Rows, days, relations};
use super::*;
use crate::sql_gen::{Dialect, SqlBuilder, SqlParam};
use anyhow::{Context, anyhow, bail};
use datafusion::sql::sqlparser::{ast, dialect::SQLiteDialect, parser::Parser};
use invariant_semantic::model::*;
use rusqlite::config::DbConfig;
use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Up to this size every value is looked at to find the type of a column. In a larger file
/// it is the first [`SAMPLE`] rows of each table.
const SMALL: u64 = 1 << 30;
const SAMPLE: i64 = 200_000;
/// Different values are counted up to here.
const DISTINCT: i64 = 1000;

pub struct SqliteSource {
    cfg: SourceConfig,
    path: PathBuf,
    meta: tokio::sync::RwLock<Option<SourceMeta>>,
    /// Open connections of a search. Each new one reads the schema of all tables first, which
    /// takes longer than reading one of them. None gets old, as the file may be replaced.
    open: Arc<parking_lot::Mutex<Vec<(Instant, Connection)>>>,
}

/// How long a connection is used again.
const YOUNG: Duration = Duration::from_secs(2);

fn open(path: &Path) -> Result<Connection> {
    let about = std::fs::metadata(path).with_context(|| format!("cannot open {}", path.display()))?;
    if !about.is_file() {
        bail!("{} is not a file", path.display());
    }
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    c.busy_timeout(Duration::from_secs(5))?;
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    c.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    c.pragma_update(None, "query_only", true)?;
    // The first read finds out whether this is a database at all.
    c.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(())).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(c)
}

fn bound(p: &SqlParam) -> Result<Value> {
    Ok(match p {
        SqlParam::Text(s) => Value::Text(s.clone()),
        SqlParam::Int(i) => Value::Integer(*i),
        SqlParam::Float(f) => Value::Real(*f),
        SqlParam::Bool(b) => Value::Integer(*b as i64),
        SqlParam::TextArray(_) | SqlParam::IntArray(_) => bail!("SQLite takes no lists"),
    })
}

fn ident(s: &str) -> String {
    SqlBuilder::new(Dialect::Sqlite).ident(s)
}

/// How a column is read. The class is stored in a tag of the column; `mixed` marks text that
/// has to be made from other values first.
fn live_column(c: &ColumnMeta) -> LiveColumn {
    let q = ident(&c.name);
    let as_text = as_text(&c.name);
    let tag = c.tags.iter().find_map(|t| t.strip_prefix("sqlite_class:")).unwrap_or("mixed");
    let (class, select, filter) = match tag {
        "int" => (Class::Int, q.clone(), q),
        "real" => (Class::Float, q.clone(), q),
        // Whole numbers and fractions side by side: compared as what they are read as.
        "number" => (Class::Float, q.clone(), format!("CAST({q} AS REAL)")),
        "bool" => (Class::Bool, q.clone(), q),
        // A column may be declared to ignore case.
        "text" => (Class::Text, q.clone(), format!("{q} COLLATE BINARY")),
        "date" => (Class::Date, q.clone(), format!("{q} COLLATE BINARY")),
        "datetime" => (Class::Ts, q.clone(), q),
        _ => (Class::Text, as_text.clone(), as_text),
    };
    LiveColumn { name: c.name.clone(), class, select, filter, filter_wide: None }
}

/// Every value as text; bytes as hexadecimal digits.
fn as_text(column: &str) -> String {
    let q = ident(column);
    format!("CASE typeof({q}) WHEN 'blob' THEN lower(hex({q})) ELSE CAST({q} AS TEXT) END")
}

/// The type for values that were seen, given what the column was declared as.
fn class_of(declared: &str, seen: &Seen) -> &'static str {
    let d = declared.to_ascii_uppercase();
    let (int, real, text, blob) = (seen.int, seen.real, seen.text, seen.blob);
    if blob {
        return "mixed";
    }
    if text {
        return match () {
            _ if int || real => "mixed",
            _ if d.contains("DATE") && !d.contains("TIME") && seen.dates => "date",
            _ if (d.contains("DATE") || d.contains("TIME")) && seen.moments => "datetime",
            _ => "text",
        };
    }
    if int || real {
        return match () {
            _ if d.contains("BOOL") && !real && seen.zero_one => "bool",
            _ if d.contains("CHAR") || d.contains("TEXT") || d.contains("CLOB") => "mixed",
            _ if int && real => "number",
            _ if real => "real",
            // Declared to hold fractions, and none is there yet.
            _ if ["REAL", "FLOA", "DOUB", "DEC", "NUMERIC"].iter().any(|x| d.contains(x)) => "number",
            _ => "int",
        };
    }
    // Nothing is stored yet: what SQLite itself makes of the declaration.
    match () {
        _ if d.contains("BOOL") => "bool",
        _ if d.contains("INT") => "int",
        _ if d.contains("CHAR") || d.contains("TEXT") || d.contains("CLOB") => "text",
        _ if ["REAL", "FLOA", "DOUB", "DEC", "NUMERIC"].iter().any(|x| d.contains(x)) => "number",
        _ if d.contains("DATE") && !d.contains("TIME") => "date",
        _ if d.contains("DATE") || d.contains("TIME") => "datetime",
        _ => "mixed",
    }
}

#[derive(Default)]
struct Seen {
    int: bool,
    real: bool,
    text: bool,
    blob: bool,
    zero_one: bool,
    dates: bool,
    moments: bool,
}

const MOMENTS: [&str; 4] = ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M"];

fn moment(s: &str) -> Option<i64> {
    let s = s.trim_end_matches('Z');
    MOMENTS
        .iter()
        .find_map(|f| chrono::NaiveDateTime::parse_from_str(s, f).ok())
        .or_else(|| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0))
        .map(|t| t.and_utc().timestamp_micros())
}

/// Counts rows and looks at what the columns hold. `None` stands for all rows.
fn look(c: &Connection, table: &str, columns: &[ColumnMeta], sample: Option<i64>) -> rusqlite::Result<(i64, Vec<Seen>)> {
    let from = match sample {
        Some(n) => format!("(SELECT * FROM {} LIMIT {n})", ident(table)),
        None => ident(table),
    };
    let mut seen: Vec<Seen> = vec![];
    let mut rows = 0;
    // SQLite allows 2,000 result columns.
    for part in columns.chunks(200) {
        let mut asks = vec!["count(*)".to_string()];
        for x in part {
            let q = ident(&x.name);
            let any = |t: &str| format!("total(typeof({q}) = '{t}') > 0");
            asks.extend([any("integer"), any("real"), any("text"), any("blob")]);
            asks.push(format!("total(typeof({q}) <> 'null' AND NOT ({q} IN (0, 1))) = 0"));
            let day = "[0-9][0-9][0-9][0-9]-[0-1][0-9]-[0-3][0-9]";
            asks.push(format!("total(typeof({q}) = 'text' AND NOT ({q} GLOB '{day}' AND date({q}, '+0 days') IS {q})) = 0"));
            // A whole day, or a day with a time and no zone but Z.
            asks.push(format!(
                "total(typeof({q}) = 'text' AND NOT (date({q}) IS substr({q}, 1, 10) AND ({q} GLOB '{day}' OR ({q} GLOB '{day}[ T][0-2][0-9]:[0-5][0-9]*' AND replace(substr({q}, 17), 'Z', '') NOT GLOB '*[^0-9:.]*')))) = 0"
            ));
        }
        c.query_row(&format!("SELECT {} FROM {from}", asks.join(", ")), [], |r| {
            rows = r.get(0)?;
            for i in 0..part.len() {
                let at = |k: usize| r.get::<_, bool>(1 + i * 7 + k);
                seen.push(Seen { int: at(0)?, real: at(1)?, text: at(2)?, blob: at(3)?, zero_one: at(4)?, dates: at(5)?, moments: at(6)? });
            }
            Ok(())
        })?;
    }
    Ok((rows, seen))
}

/// CHECK constraints are only kept in the text of CREATE TABLE.
fn checks(sql: &str) -> Vec<String> {
    let Ok(parsed) = Parser::parse_sql(&SQLiteDialect {}, sql) else { return vec![] };
    let Some(ast::Statement::CreateTable(t)) = parsed.into_iter().next() else { return vec![] };
    let own = t.constraints.iter().filter_map(|c| if let ast::TableConstraint::Check(c) = c { Some(c.to_string()) } else { None });
    let of_columns = t.columns.iter().flat_map(|c| c.options.iter()).filter_map(|o| if let ast::ColumnOption::Check(c) = &o.option { Some(c.to_string()) } else { None });
    own.chain(of_columns).collect()
}

fn read_all<T>(c: &Connection, sql: &str, params: &[&dyn rusqlite::ToSql], f: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>) -> Result<Vec<T>> {
    Ok(c.prepare(sql)?.query_map(params, f)?.collect::<rusqlite::Result<_>>()?)
}

fn discover(path: &Path, cfg: &SourceConfig) -> Result<SourceMeta> {
    let c = open(path)?;
    let small = std::fs::metadata(path)?.len() <= SMALL;
    let catalog = path.file_stem().and_then(|s| s.to_str()).unwrap_or("sqlite").to_string();
    let named = |t: &str| TableRef::new(&cfg.id, &catalog, "main", t);
    let has_stats: bool = c.query_row("SELECT count(*) > 0 FROM sqlite_schema WHERE name = 'sqlite_stat1'", [], |r| r.get(0))?;
    let listed = read_all(
        &c,
        "SELECT l.name, l.type, coalesce(s.sql, ''), coalesce(s.rootpage, 0) FROM pragma_table_list l LEFT JOIN sqlite_schema s ON s.name = l.name AND s.type IN ('table', 'view')
         WHERE l.schema = 'main' AND l.type IN ('table', 'view', 'virtual') AND l.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY l.name",
        &[],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)),
    )?;
    if !cfg.schemas.is_empty() && !cfg.schemas.iter().any(|s| s == "main") {
        bail!("a SQLite file has one schema, main");
    }
    let names: Vec<String> = listed.iter().map(|l| l.0.clone()).collect();
    let (mut tables, mut lineage) = (vec![], vec![]);
    for (name, kind, sql, page) in listed {
        // hidden: 1 is internal to a virtual table; 2 and 3 are calculated columns.
        let columns = read_all(&c, "SELECT name, type, \"notnull\", pk, cid FROM pragma_table_xinfo(?1) WHERE hidden <> 1 ORDER BY cid", &[&name], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?, r.get::<_, i64>(3)?, r.get::<_, i32>(4)?))
        });
        // A view over a table that is gone cannot be read by anyone.
        let columns = match columns {
            Ok(v) if !v.is_empty() => v,
            Ok(_) => continue,
            Err(e) => {
                tracing::warn!("{}: {name} is left out: {e:#}", cfg.id);
                continue;
            }
        };
        let mut key: Vec<(i64, String)> = columns.iter().filter(|x| x.3 > 0).map(|x| (x.3, x.0.clone())).collect();
        key.sort();
        let primary_key: Vec<String> = key.into_iter().map(|k| k.1).collect();
        let mut columns: Vec<ColumnMeta> = columns
            .into_iter()
            .map(|(name, data_type, required, pk, cid)| ColumnMeta { name, data_type, nullable: !required && pk == 0, ordinal: cid + 1, comment: None, distinct_estimate: None, tags: vec![] })
            .collect();
        let (rows, seen) = match look(&c, &name, &columns, (!small).then_some(SAMPLE)) {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!("{}: {name} is left out: {e:#}", cfg.id);
                continue;
            }
        };
        for (x, s) in columns.iter_mut().zip(&seen) {
            let class = class_of(&x.data_type, s);
            x.tags = vec![format!("sqlite_class:{class}")];
            if x.data_type.is_empty() {
                x.data_type = if class == "mixed" { "ANY".into() } else { class.to_ascii_uppercase() };
            }
            if small {
                let q = ident(&x.name);
                let n: i64 = c.query_row(&format!("SELECT count(*) FROM (SELECT DISTINCT {q} FROM {} WHERE {q} IS NOT NULL LIMIT {})", ident(&name), DISTINCT + 1), [], |r| r.get(0))?;
                x.distinct_estimate = (n <= DISTINCT).then_some(n);
            }
        }
        let row_estimate = match () {
            _ if kind == "view" => None,
            _ if small || rows < SAMPLE => Some(rows),
            // ANALYZE leaves "rows, rows per key ..." behind.
            _ if has_stats => c.query_row("SELECT max(CAST(stat AS INTEGER)) FROM sqlite_stat1 WHERE tbl = ?1", [&name], |r| r.get(0))?,
            _ => None,
        };
        let mut constraints = vec![];
        if !primary_key.is_empty() {
            constraints.push(format!("PRIMARY KEY ({})", primary_key.join(", ")));
        }
        for index in read_all(&c, "SELECT name FROM pragma_index_list(?1) WHERE \"unique\" AND origin <> 'pk' AND NOT partial ORDER BY seq", &[&name], |r| r.get::<_, String>(0))? {
            let of = read_all(&c, "SELECT name FROM pragma_index_info(?1) ORDER BY seqno", &[&index], |r| r.get::<_, Option<String>>(0))?;
            if let Some(of) = of.into_iter().collect::<Option<Vec<_>>>() {
                constraints.push(format!("{index}: UNIQUE ({})", of.join(", ")));
            }
        }
        constraints.extend(checks(&sql));
        let mut foreign_keys: Vec<ForeignKey> = vec![];
        let mut last = None;
        for (id, to, from, target) in read_all(&c, "SELECT id, \"table\", \"from\", \"to\" FROM pragma_foreign_key_list(?1) ORDER BY id, seq", &[&name], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?))
        })? {
            // Names ignore case in SQLite; everywhere else they do not.
            let to = names.iter().find(|n| n.eq_ignore_ascii_case(&to)).cloned().unwrap_or(to);
            if last != Some(id) {
                foreign_keys.push(ForeignKey { name: format!("{name}_fk_{id}"), columns: vec![], references: named(&to), referenced_columns: vec![] });
                last = Some(id);
            }
            let fk = foreign_keys.last_mut().expect("just added");
            fk.columns.push(from);
            fk.referenced_columns.extend(target);
        }
        if kind == "view" {
            for part in relations(&sql, &SQLiteDialect {}) {
                let Some(read) = part.last().and_then(|p| names.iter().find(|n| n.eq_ignore_ascii_case(p))) else { continue };
                let edge = LineageEdge { upstream: named(read), downstream: named(&name) };
                if *read != name && !lineage.iter().any(|e: &LineageEdge| e.upstream == edge.upstream && e.downstream == edge.downstream) {
                    lineage.push(edge);
                }
            }
        }
        tables.push(TableMeta {
            table: named(&name),
            native_id: format!("sqlite:{page}:{name}"),
            kind: match kind.as_str() {
                "view" => "VIEW",
                "virtual" => "VIRTUAL TABLE",
                _ => "BASE TABLE",
            }
            .into(),
            comment: None,
            row_estimate,
            columns,
            primary_key,
            foreign_keys,
            constraints,
            tags: vec![],
        });
    }
    // A key may name only the table it points at, which means that table's primary key.
    let keys: Vec<(TableRef, Vec<String>)> = tables.iter().map(|t: &TableMeta| (t.table.clone(), t.primary_key.clone())).collect();
    for t in &mut tables {
        for fk in &mut t.foreign_keys {
            if fk.referenced_columns.len() != fk.columns.len() {
                fk.referenced_columns = keys.iter().find(|k| k.0 == fk.references).map(|k| k.1.clone()).unwrap_or_default();
            }
            t.constraints.push(format!("{}: FOREIGN KEY ({}) REFERENCES {} ({})", fk.name, fk.columns.join(", "), fk.references.table, fk.referenced_columns.join(", ")));
        }
        let table = t.table.clone();
        t.foreign_keys.retain(|fk| {
            let whole = fk.referenced_columns.len() == fk.columns.len();
            if !whole {
                tracing::warn!("{}: a foreign key points at {}, which has no matching key", table.sql_name(), fk.references.table);
            }
            whole
        });
    }
    let file = path.file_name().and_then(|s| s.to_str()).unwrap_or_default();
    Ok(SourceMeta { id: cfg.id.clone(), kind: SourceKind::Sqlite, title: cfg.title.clone(), description: Some(format!("SQLite database {file}")), tables, lineage })
}

impl SqliteSource {
    pub fn new(cfg: SourceConfig) -> Result<Self> {
        let path = PathBuf::from(cfg.settings.get("path").ok_or_else(|| anyhow!("the path of the SQLite file is required"))?);
        Ok(SqliteSource { cfg, path, meta: tokio::sync::RwLock::new(None), open: Default::default() })
    }

    async fn blocking<T: Send + 'static>(&self, f: impl FnOnce(&Path) -> Result<T> + Send + 'static) -> Result<T> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || f(&path)).await?
    }

    async fn meta(&self) -> Result<SourceMeta> {
        if let Some(m) = self.meta.read().await.clone() {
            return Ok(m);
        }
        self.discover().await
    }
}

#[async_trait]
impl SourceAdapter for SqliteSource {
    fn config(&self) -> &SourceConfig {
        &self.cfg
    }

    async fn discover(&self) -> Result<SourceMeta> {
        let cfg = self.cfg.clone();
        let meta = self.blocking(move |p| discover(p, &cfg)).await?;
        *self.meta.write().await = Some(meta.clone());
        Ok(meta)
    }

    async fn distinct_values(&self, col: &ColumnRef, limit: i64) -> Result<ValueSample> {
        let sql = format!("SELECT {} AS v, count(*) FROM {} WHERE {} IS NOT NULL GROUP BY v ORDER BY 2 DESC, 1 LIMIT ?1", as_text(&col.column), ident(&col.table.table), ident(&col.column));
        let mut values = self.blocking(move |p| read_all(&open(p)?, &sql, &[&(limit + 1)], |r| Ok((String::from_utf8_lossy(r.get_ref(0)?.as_bytes()?).into_owned(), r.get(1)?)))).await?;
        let truncated = values.len() as i64 > limit;
        values.truncate(limit as usize);
        let distinct_total = (!truncated).then_some(values.len() as i64);
        Ok(ValueSample { column: col.clone(), values, truncated, distinct_total })
    }

    async fn pairs(&self, key: &ColumnRef, name: &ColumnRef, limit: i64) -> Result<Option<Pairs>> {
        let sql = format!(
            "SELECT {} AS k, {} AS v, count(*) FROM {} WHERE {} IS NOT NULL GROUP BY k, v ORDER BY k, v LIMIT ?1",
            as_text(&key.column),
            as_text(&name.column),
            ident(&key.table.table),
            ident(&key.column)
        );
        let text = |v: ValueRef<'_>| -> rusqlite::Result<Option<String>> { Ok(v.as_bytes_or_null()?.map(|b| String::from_utf8_lossy(b).into_owned())) };
        let mut values = self.blocking(move |p| read_all(&open(p)?, &sql, &[&(limit + 1)], |r| Ok((text(r.get_ref(0)?)?.unwrap_or_default(), text(r.get_ref(1)?)?, r.get(2)?)))).await?;
        let truncated = values.len() as i64 > limit;
        values.truncate(limit as usize);
        Ok(Some(Pairs { values, truncated }))
    }

    async fn marks(&self, table: &TableRef, columns: &[Pick], look: &Look) -> Result<Option<marks::Seen>> {
        let mut keep = marks::Keeper::new(columns, look);
        let sql = format!("SELECT {} FROM {} LIMIT {}", keep.columns.iter().map(|c| as_text(c)).collect::<Vec<_>>().join(", "), ident(&table.table), look.rows.unwrap_or(-1));
        let pool = self.open.clone();
        self.blocking(move |p| {
            let kept = {
                let mut all = pool.lock();
                all.retain(|(at, _)| at.elapsed() < YOUNG);
                all.pop()
            };
            let (at, c) = match kept {
                Some(k) => k,
                None => (Instant::now(), open(p)?),
            };
            let mut read = c.prepare(&sql)?;
            let n = read.column_count();
            let mut rows = read.query([])?;
            let (began, mut done) = (Instant::now(), 0u64);
            while let Some(r) = rows.next()? {
                done += 1;
                // Nobody waits for it any more.
                if done.is_multiple_of(4096) && began.elapsed() > crate::limits::look() {
                    bail!("no answer within {} seconds", crate::limits::look().as_secs());
                }
                let values = (0..n).map(|i| Ok(r.get_ref(i)?.as_bytes_or_null()?.map(String::from_utf8_lossy))).collect::<Result<Vec<_>>>()?;
                keep.row(|i| values[i].as_ref());
            }
            drop(rows);
            drop(read);
            pool.lock().push((at, c));
            Ok(Some(keep.done()))
        })
        .await
    }

    async fn table_provider(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        let m = self.meta().await?;
        let tm = m.tables.iter().find(|x| x.table == *t).ok_or_else(|| anyhow!("table {} not found", t.sql_name()))?;
        let by_bytes = self.blocking(|p| Ok(open(p)?.query_row("PRAGMA encoding", [], |r| r.get::<_, String>(0))? == "UTF-8")).await?;
        let backend = Arc::new(File { source: self.cfg.id.clone(), path: self.path.clone(), by_bytes });
        Ok(Arc::new(LiveTable::new(backend, format!("main.{}", ident(&t.table)), tm.columns.iter().map(live_column).collect(), tm.row_estimate, log)))
    }

    async fn permissions(&self) -> Result<PermissionReport> {
        let writable = self.blocking(|p| Ok(std::fs::OpenOptions::new().append(true).open(p).is_ok())).await?;
        let warnings =
            if writable { vec!["The server's user may write to this file. Invariant still only opens it read-only; take that right away for defence in depth.".to_string()] } else { vec![] };
        Ok(PermissionReport { read_only_enforced: true, mechanism: "The file is opened read-only, so SQLite itself refuses every change; only SELECT is generated.".into(), warnings })
    }

    async fn ping(&self) -> Result<String> {
        self.blocking(|p| Ok(open(p)?.query_row("SELECT 'SQLite ' || sqlite_version()", [], |r| r.get(0))?)).await
    }
}

#[derive(Debug)]
struct File {
    source: String,
    path: PathBuf,
    by_bytes: bool,
}

/// Stops the query when nobody reads its rows any more.
struct Stop(rusqlite::InterruptHandle);
impl Drop for Stop {
    fn drop(&mut self) {
        self.0.interrupt();
    }
}

impl Backend for File {
    fn source(&self) -> &str {
        &self.source
    }
    fn dialect(&self) -> Dialect {
        Dialect::Sqlite
    }
    fn text_sorts_by_bytes(&self) -> bool {
        self.by_bytes
    }
    fn rows(&self, sql: String, params: Vec<SqlParam>, columns: Vec<LiveColumn>) -> Rows {
        let path = self.path.clone();
        Box::pin(async_stream::try_stream! {
            let c = tokio::task::spawn_blocking(move || open(&path)).await??;
            let _stop = Stop(c.get_interrupt_handle());
            let (send, mut receive) = tokio::sync::mpsc::channel::<Result<Vec<Vec<Cell>>>>(2);
            tokio::task::spawn_blocking(move || {
                if let Err(e) = read(&c, &sql, &params, &columns, &send) {
                    let _ = send.blocking_send(Err(e));
                }
            });
            while let Some(part) = receive.recv().await {
                yield part?;
            }
        })
    }
}

fn read(c: &Connection, sql: &str, params: &[SqlParam], columns: &[LiveColumn], send: &tokio::sync::mpsc::Sender<Result<Vec<Vec<Cell>>>>) -> Result<()> {
    let mut statement = c.prepare(sql)?;
    let mut rows = statement.query(rusqlite::params_from_iter(params.iter().map(bound).collect::<Result<Vec<_>>>()?))?;
    let mut part = vec![];
    while let Some(r) = rows.next()? {
        part.push(columns.iter().enumerate().map(|(i, x)| cell(r.get_ref(i)?, x)).collect::<Result<Vec<_>>>()?);
        if part.len() == 8192 && send.blocking_send(Ok(std::mem::take(&mut part))).is_err() {
            return Ok(());
        }
    }
    let _ = send.blocking_send(Ok(part));
    Ok(())
}

fn cell(v: ValueRef<'_>, c: &LiveColumn) -> Result<Cell> {
    let read = match (c.class, v) {
        (_, ValueRef::Null) => Some(Cell::Null),
        (Class::Int, ValueRef::Integer(i)) => Some(Cell::Int(i)),
        (Class::Float, ValueRef::Real(f)) => Some(Cell::Float(f)),
        (Class::Float, ValueRef::Integer(i)) => Some(Cell::Float(i as f64)),
        (Class::Bool, ValueRef::Integer(i @ (0 | 1))) => Some(Cell::Bool(i == 1)),
        (Class::Text, ValueRef::Text(t)) => Some(Cell::Text(String::from_utf8_lossy(t).into_owned())),
        (Class::Date, ValueRef::Text(t)) => std::str::from_utf8(t).ok().and_then(|t| chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d").ok()).map(|d| Cell::Date(days(d))),
        (Class::Ts, ValueRef::Text(t)) => std::str::from_utf8(t).ok().and_then(moment).map(Cell::Ts),
        _ => None,
    };
    read.ok_or_else(|| anyhow!("column {} now holds a value of another type ({}) than when the source was read. Reconnect the source to read its types again", c.name, v.data_type()))
}
