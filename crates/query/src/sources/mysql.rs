//! MySQL adapter, also for MariaDB and services that speak its protocol.
//!
//! * Discovery reads `information_schema`: databases, tables, views, columns, types, keys,
//!   constraints, comments, row estimates, histograms and which tables a view reads.
//! * Every statement runs in `START TRANSACTION READ ONLY`, in a session that is read-only
//!   too, so the server itself refuses writes even if the user could perform them.
//! * The connection is encrypted and the server's certificate checked, unless the server is
//!   on this machine or the source says otherwise.
//! * MySQL calls a database a schema: `source.database.table` in SQL.

use super::live::{Backend, Cell, Class, LiveColumn, LiveTable, Rows, days, relations};
use super::*;
use crate::sql_gen::{Dialect, SqlBuilder, SqlParam};
use anyhow::{Context, anyhow, bail};
use datafusion::sql::sqlparser::dialect::MySqlDialect;
use invariant_semantic::model::*;
use mysql_async::prelude::*;
use mysql_async::{Opts, OptsBuilder, Params, Pool, PoolConstraints, PoolOpts, Row, SslOpts, TxOpts, Value};
use std::time::Duration;

const SYSTEM: &str = "('mysql','information_schema','performance_schema','sys')";

pub struct MySqlSource {
    cfg: SourceConfig,
    pool: Pool,
    /// Neither encrypted nor on this machine.
    exposed: bool,
    meta: tokio::sync::RwLock<Option<SourceMeta>>,
}

fn params(p: &[SqlParam]) -> Result<Params> {
    let values = p
        .iter()
        .map(|p| {
            Ok(match p {
                SqlParam::Text(s) => Value::from(s.as_str()),
                SqlParam::Int(i) => Value::from(*i),
                SqlParam::Float(f) => Value::from(*f),
                SqlParam::Bool(b) => Value::from(*b),
                SqlParam::TextArray(_) | SqlParam::IntArray(_) => bail!("MySQL takes no lists"),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(if values.is_empty() { Params::Empty } else { Params::Positional(values) })
}

fn read_only() -> TxOpts {
    let mut o = TxOpts::new();
    o.with_readonly(true);
    o
}

/// What a server says when it refuses, with a hint where the reason is not plain.
fn explain(e: mysql_async::Error) -> anyhow::Error {
    let text = e.to_string();
    let hint = match () {
        _ if text.contains("UnknownIssuer") || text.contains("invalid peer certificate") => {
            ". The server's certificate is not signed by a public authority or not made for this host name: enter the file of its CA certificate, or set TLS to \"unverified\""
        }
        _ if text.contains("does not have this capability") || text.to_lowercase().contains("tls") && text.contains("not support") => {
            ". The server offers no encryption: set TLS to \"off\" if the network between is trusted"
        }
        _ => "",
    };
    anyhow!("{text}{hint}")
}

impl MySqlSource {
    pub fn new(cfg: SourceConfig, secrets: SourceSecrets) -> Result<Self> {
        let set = |k: &str| cfg.settings.get(k).map(|s| s.trim()).filter(|s| !s.is_empty());
        let mut o = match secrets.get("url").or(set("url")) {
            // MariaDB's own tools write mariadb://.
            Some(url) => OptsBuilder::from_opts(Opts::from_url(&url.replacen("mariadb://", "mysql://", 1)).context("invalid MySQL URL")?),
            None if set("host").is_none() => bail!("the host or the connection URL is required"),
            None => OptsBuilder::default(),
        };
        if let Some(h) = set("host") {
            o = o.ip_or_hostname(h);
        }
        if let Some(p) = set("port") {
            o = o.tcp_port(p.parse().context("invalid port")?);
        }
        if let Some(u) = set("user") {
            o = o.user(Some(u));
        }
        if let Some(d) = set("database") {
            o = o.db_name(Some(d));
        }
        if let Some(p) = secrets.get("password") {
            o = o.pass(Some(p));
        }
        let local = Opts::from(o.clone()).addr_is_loopback();
        let ca = set("tls_ca");
        let tls = set("tls").filter(|t| *t != "auto").unwrap_or(if local && ca.is_none() { "off" } else { "verify" });
        let ssl = match tls {
            "off" => None,
            "verify" => Some(ca.map_or_else(SslOpts::default, |f| SslOpts::default().with_root_certs(vec![std::path::PathBuf::from(f).into()]))),
            "unverified" => Some(SslOpts::default().with_danger_accept_invalid_certs(true)),
            other => bail!("TLS is \"verify\", \"unverified\" or \"off\", not \"{other}\""),
        };
        let exposed = ssl.is_none() && !local;
        // This process holds two TLS libraries; the driver needs to be told which one to use.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let pool = PoolOpts::new().with_constraints(PoolConstraints::new(0, 8).expect("0 is less than 8")).with_inactive_connection_ttl(Duration::from_secs(60));
        o = o
            .ssl_opts(ssl)
            .pool_opts(pool)
            // The address given is the one to use, not a socket the server names.
            .prefer_socket(false)
            .tcp_keepalive(Some(Duration::from_secs(60)))
            // Runs again whenever a connection is used anew.
            .setup(vec!["SET NAMES utf8mb4", "SET SESSION sql_mode = '', time_zone = '+00:00'", "SET SESSION TRANSACTION READ ONLY"]);
        Ok(MySqlSource { cfg, pool: Pool::new(o), exposed, meta: tokio::sync::RwLock::new(None) })
    }

    async fn query<T: FromRow + Send + 'static>(&self, sql: &str, p: Params) -> Result<Vec<T>> {
        let connect = tokio::time::timeout(Duration::from_secs(10), self.pool.get_conn()).await;
        let mut c = connect.map_err(|_| anyhow!("cannot connect to {}: no answer within 10 seconds", self.cfg.id))?.map_err(explain).with_context(|| format!("cannot connect to {}", self.cfg.id))?;
        let mut tx = c.start_transaction(read_only()).await.map_err(explain)?;
        let rows: Vec<Row> = tx.exec(sql, p).await.with_context(|| format!("query failed: {}", sql.lines().next().unwrap_or("")))?;
        tx.commit().await?;
        rows.into_iter().map(|r| T::from_row_opt(r).map_err(|e| anyhow!("unexpected answer: {e}"))).collect()
    }

    async fn meta(&self) -> Result<SourceMeta> {
        if let Some(m) = self.meta.read().await.clone() {
            return Ok(m);
        }
        self.discover().await
    }

    /// The first of several statements the server understands: MySQL and MariaDB, and their
    /// versions, do not have the same tables.
    async fn first_of<T: FromRow + Send + 'static>(&self, statements: &[String]) -> Vec<T> {
        for (i, s) in statements.iter().enumerate() {
            match self.query(s, Params::Empty).await {
                Ok(v) => return v,
                Err(e) if i + 1 == statements.len() => tracing::debug!("{}: {e:#}", self.cfg.id),
                Err(_) => {}
            }
        }
        vec![]
    }
}

/// How a column is read, from its `mysql_type` tag.
fn live_column(c: &ColumnMeta) -> LiveColumn {
    let q = SqlBuilder::new(Dialect::MySql).ident(&c.name);
    let kind = c.tags.iter().find_map(|t| t.strip_prefix("mysql_type:")).unwrap_or("");
    let class = match kind {
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "year" | "bits" => Class::Int,
        "decimal" | "float" | "double" => Class::Float,
        "bit" => Class::Bool,
        "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "enum" | "set" => Class::Text,
        "date" => Class::Date,
        "datetime" => Class::Ts,
        "timestamp" => Class::TsTz,
        _ => Class::Other,
    };
    let select = match kind {
        "bit" | "bits" => format!("{q} + 0"),
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => format!("LOWER(HEX({q}))"),
        "geometry" | "point" | "linestring" | "polygon" | "multipoint" | "multilinestring" | "multipolygon" | "geometrycollection" | "geomcollection" => format!("ST_AsText({q})"),
        _ if class == Class::Other => format!("CAST({q} AS CHAR)"),
        _ => q.clone(),
    };
    let filter_wide = c.tags.iter().any(|t| t.starts_with("charset:")).then(|| format!("CONVERT({q} USING utf8mb4)"));
    LiveColumn { name: c.name.clone(), class, select, filter: q, filter_wide }
}

type ColumnRow = (String, String, String, String, String, String, i32, String, String, Option<String>);
type KeyRow = (String, String, String, String, String, Option<String>, Option<String>, Option<String>);

#[async_trait]
impl SourceAdapter for MySqlSource {
    fn config(&self) -> &SourceConfig {
        &self.cfg
    }

    async fn discover(&self) -> Result<SourceMeta> {
        let only = self.cfg.settings.get("database").map(|s| s.trim()).filter(|s| !s.is_empty());
        let keep = |s: &str| only.is_none_or(|d| d == s) && (self.cfg.schemas.is_empty() || self.cfg.schemas.iter().any(|x| x == s));
        let named = |s: &str, t: &str| TableRef::new(&self.cfg.id, "def", s, t);
        let tables: Vec<(String, String, String, Option<u64>, Option<String>, Option<String>)> = self
            .query(
                &format!("SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE, TABLE_ROWS, TABLE_COMMENT, ENGINE FROM information_schema.TABLES WHERE TABLE_SCHEMA NOT IN {SYSTEM} ORDER BY 1, 2"),
                Params::Empty,
            )
            .await?;
        let columns: Vec<ColumnRow> = self
            .query(
                &format!("SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, LOWER(DATA_TYPE), COLUMN_TYPE, IS_NULLABLE, CAST(ORDINAL_POSITION AS SIGNED), COLUMN_COMMENT, EXTRA, CHARACTER_SET_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA NOT IN {SYSTEM} ORDER BY 1, 2, 7"),
                Params::Empty,
            )
            .await?;
        let keys: Vec<KeyRow> = self
            .query(
                &format!(
                    "SELECT k.TABLE_SCHEMA, k.TABLE_NAME, k.CONSTRAINT_NAME, c.CONSTRAINT_TYPE, k.COLUMN_NAME, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, k.REFERENCED_COLUMN_NAME
                     FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.TABLE_CONSTRAINTS c
                       ON c.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND c.CONSTRAINT_NAME = k.CONSTRAINT_NAME AND c.TABLE_SCHEMA = k.TABLE_SCHEMA AND c.TABLE_NAME = k.TABLE_NAME
                     WHERE k.TABLE_SCHEMA NOT IN {SYSTEM} ORDER BY 1, 2, 3, k.ORDINAL_POSITION"
                ),
                Params::Empty,
            )
            .await?;
        let checks: Vec<(String, String, String, String)> = self
            .first_of(&[
                // MariaDB names the table; two of its tables may use one name for a constraint.
                format!("SELECT CONSTRAINT_SCHEMA, TABLE_NAME, CONSTRAINT_NAME, CHECK_CLAUSE FROM information_schema.CHECK_CONSTRAINTS WHERE CONSTRAINT_SCHEMA NOT IN {SYSTEM} ORDER BY 1, 2, 3"),
                format!(
                    "SELECT t.TABLE_SCHEMA, t.TABLE_NAME, t.CONSTRAINT_NAME, c.CHECK_CLAUSE FROM information_schema.CHECK_CONSTRAINTS c JOIN information_schema.TABLE_CONSTRAINTS t
                       ON t.CONSTRAINT_SCHEMA = c.CONSTRAINT_SCHEMA AND t.CONSTRAINT_NAME = c.CONSTRAINT_NAME AND t.CONSTRAINT_TYPE = 'CHECK' WHERE t.TABLE_SCHEMA NOT IN {SYSTEM} ORDER BY 1, 2, 3"
                ),
            ])
            .await;
        // Histograms, where ANALYZE TABLE made some (MySQL 8).
        let histograms: Vec<(String, String, String, String)> =
            self.first_of(&[format!("SELECT SCHEMA_NAME, TABLE_NAME, COLUMN_NAME, CAST(HISTOGRAM AS CHAR) FROM information_schema.COLUMN_STATISTICS WHERE SCHEMA_NAME NOT IN {SYSTEM}")]).await;
        // The first column of an index: how many different values it has, as estimated.
        let indexes: Vec<(String, String, String, Option<i64>)> = self
            .first_of(&[format!("SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, CAST(MAX(CARDINALITY) AS SIGNED) FROM information_schema.STATISTICS WHERE SEQ_IN_INDEX = 1 AND COLUMN_NAME IS NOT NULL AND TABLE_SCHEMA NOT IN {SYSTEM} GROUP BY 1, 2, 3")])
            .await;
        let views: Vec<(String, String, String)> =
            self.query(&format!("SELECT TABLE_SCHEMA, TABLE_NAME, VIEW_DEFINITION FROM information_schema.VIEWS WHERE TABLE_SCHEMA NOT IN {SYSTEM}"), Params::Empty).await?;

        let mut out: Vec<TableMeta> = vec![];
        let mut at: std::collections::HashMap<(String, String), usize> = Default::default();
        for (s, t, kind, rows, comment, engine) in tables.into_iter().filter(|t| keep(&t.0)) {
            let view = kind.contains("VIEW");
            at.insert((s.clone(), t.clone()), out.len());
            out.push(TableMeta {
                table: named(&s, &t),
                native_id: format!("mysql:{s}.{t}"),
                kind: if view { "VIEW".into() } else { "BASE TABLE".into() },
                // MySQL writes "VIEW" where the comment of a table is.
                comment: comment.filter(|c| !c.is_empty() && !view),
                row_estimate: rows.filter(|_| !view).map(|n| n.min(i64::MAX as u64) as i64),
                columns: vec![],
                primary_key: vec![],
                foreign_keys: vec![],
                constraints: vec![],
                tags: engine.map(|e| vec![format!("engine:{e}")]).unwrap_or_default(),
            });
        }
        for (s, t, name, kind, full, nullable, ordinal, comment, extra, charset) in columns {
            let Some(&i) = at.get(&(s, t)) else { continue };
            // One bit is a yes or no; more are a number.
            let kind = if kind == "bit" && full != "bit(1)" { "bits".to_string() } else { kind };
            let mut tags = vec![format!("mysql_type:{kind}")];
            if extra.contains("GENERATED") && !extra.contains("DEFAULT_GENERATED") {
                tags.push("generated".into());
            }
            // Only named where it lacks characters others have.
            tags.extend(charset.filter(|c| c != "utf8mb4").map(|c| format!("charset:{c}")));
            out[i].columns.push(ColumnMeta { name, data_type: full, nullable: nullable == "YES", ordinal, comment: Some(comment).filter(|c| !c.is_empty()), distinct_estimate: None, tags });
        }
        let mut distinct = |s: String, t: String, c: String, n: i64| {
            if let Some(x) = at.get(&(s, t)).and_then(|&i| out[i].columns.iter_mut().find(|x| x.name == c)) {
                x.distinct_estimate = Some(n);
            }
        };
        for (s, t, c, n) in indexes {
            if let Some(n) = n.filter(|n| *n > 0) {
                distinct(s, t, c, n);
            }
        }
        for (s, t, c, h) in histograms {
            if let Some(n) = different_values(&h) {
                distinct(s, t, c, n);
            }
        }
        // The columns of one key follow each other.
        let mut done: Vec<((String, String), String, String, Vec<String>, Option<(TableRef, Vec<String>)>)> = vec![];
        for (s, t, name, kind, column, rs, rt, rc) in keys {
            let place = (s, t);
            if done.last().is_none_or(|d| d.0 != place || d.1 != name) {
                done.push((place, name, kind, vec![], rs.zip(rt).map(|(rs, rt)| (named(&rs, &rt), vec![]))));
            }
            let d = done.last_mut().expect("just added");
            d.3.push(column);
            if let (Some(r), Some(c)) = (&mut d.4, rc) {
                r.1.push(c);
            }
        }
        for (place, name, kind, columns, target) in done {
            let Some(&i) = at.get(&place) else { continue };
            let list = columns.join(", ");
            match target {
                Some((references, referenced_columns)) => {
                    out[i].constraints.push(format!("{name}: FOREIGN KEY ({list}) REFERENCES {}.{} ({})", references.schema, references.table, referenced_columns.join(", ")));
                    out[i].foreign_keys.push(ForeignKey { name, columns, references, referenced_columns });
                }
                None => {
                    out[i].constraints.push(format!("{name}: {kind} ({list})"));
                    if kind == "PRIMARY KEY" {
                        out[i].primary_key = columns;
                    }
                }
            }
        }
        for (s, t, name, clause) in checks {
            if let Some(&i) = at.get(&(s, t)) {
                out[i].constraints.push(format!("{name}: CHECK {}", if clause.starts_with('(') { clause } else { format!("({clause})") }));
            }
        }
        let mut lineage: Vec<LineageEdge> = vec![];
        for (s, v, sql) in views {
            for part in relations(&sql, &MySqlDialect {}) {
                let (rs, rt) = match part.as_slice() {
                    [t] => (s.clone(), t.clone()),
                    [.., s, t] => (s.clone(), t.clone()),
                    [] => continue,
                };
                let edge = LineageEdge { upstream: named(&rs, &rt), downstream: named(&s, &v) };
                if at.contains_key(&(rs, rt)) && at.contains_key(&(s.clone(), v.clone())) && !lineage.iter().any(|e| e.upstream == edge.upstream && e.downstream == edge.downstream) {
                    lineage.push(edge);
                }
            }
        }
        let version = self.ping().await?;
        let meta = SourceMeta { id: self.cfg.id.clone(), kind: SourceKind::MySql, title: self.cfg.title.clone(), description: Some(version), tables: out, lineage };
        *self.meta.write().await = Some(meta.clone());
        Ok(meta)
    }

    async fn distinct_values(&self, col: &ColumnRef, limit: i64) -> Result<ValueSample> {
        let m = self.meta().await?;
        let column = m.column(col)?;
        let b = SqlBuilder::new(Dialect::MySql);
        let q = b.ident(&col.column);
        // Grouped by its bytes: 'DE' and 'de' are two values, whatever the collation says.
        let sql = format!(
            "SELECT CAST(CONVERT({} USING utf8mb4) AS BINARY) AS v, COUNT(*) AS n FROM {}.{} WHERE {q} IS NOT NULL GROUP BY v ORDER BY n DESC, v LIMIT {}",
            live_column(column).select,
            b.ident(&col.table.schema),
            b.ident(&col.table.table),
            limit + 1
        );
        let rows: Vec<(Option<Vec<u8>>, i64)> = self.query(&sql, Params::Empty).await?;
        let truncated = rows.len() as i64 > limit;
        let values: Vec<(String, i64)> = rows.into_iter().take(limit as usize).filter_map(|(v, n)| Some((String::from_utf8_lossy(&v?).into_owned(), n))).collect();
        let distinct_total = (!truncated).then_some(values.len() as i64);
        Ok(ValueSample { column: col.clone(), values, truncated, distinct_total })
    }

    async fn pairs(&self, key: &ColumnRef, name: &ColumnRef, limit: i64) -> Result<Option<Pairs>> {
        let m = self.meta().await?;
        let b = SqlBuilder::new(Dialect::MySql);
        let mut read = vec![];
        for col in [key, name] {
            let c = m.column(col)?;
            read.push(format!("CAST(CONVERT({} USING utf8mb4) AS BINARY)", live_column(c).select));
        }
        let sql = format!(
            "SELECT {} AS k, {} AS v, COUNT(*) AS n FROM {}.{} WHERE {} IS NOT NULL GROUP BY k, v ORDER BY k, v LIMIT {}",
            read[0],
            read[1],
            b.ident(&key.table.schema),
            b.ident(&key.table.table),
            b.ident(&key.column),
            limit + 1
        );
        let rows: Vec<(Option<Vec<u8>>, Option<Vec<u8>>, i64)> = self.query(&sql, Params::Empty).await?;
        let truncated = rows.len() as i64 > limit;
        let text = |v: Vec<u8>| String::from_utf8_lossy(&v).into_owned();
        Ok(Some(Pairs { truncated, values: rows.into_iter().take(limit as usize).filter_map(|(k, v, n)| Some((text(k?), v.map(text), n))).collect() }))
    }

    async fn marks(&self, table: &TableRef, columns: &[Pick], look: &Look) -> Result<Option<Seen>> {
        let sql = marks::marks_sql(Dialect::MySql, &[&table.schema, &table.table], columns, look);
        // Nobody waits longer, and the server must not go on alone. MariaDB skips the comment.
        let sql = sql.replacen("SELECT", &format!("SELECT /*+ MAX_EXECUTION_TIME({}) */", crate::limits::look().as_millis()), 1);
        marks::read_marks(columns.len(), self.query::<(i64, String, i64)>(&sql, Params::Empty).await?).map(Some)
    }

    async fn table_provider(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        let m = self.meta().await?;
        let tm = m.tables.iter().find(|x| x.table == *t).ok_or_else(|| anyhow!("table {} not found", t.sql_name()))?;
        let b = SqlBuilder::new(Dialect::MySql);
        let backend = Arc::new(Server { source: self.cfg.id.clone(), pool: self.pool.clone() });
        Ok(Arc::new(LiveTable::new(backend, format!("{}.{}", b.ident(&t.schema), b.ident(&t.table)), tm.columns.iter().map(live_column).collect(), tm.row_estimate, log)))
    }

    async fn permissions(&self) -> Result<PermissionReport> {
        let grants: Vec<String> = self.query("SHOW GRANTS", Params::Empty).await?;
        let mut warnings: Vec<String> = grants.iter().filter_map(|g| more_than_reading(g)).collect();
        if self.exposed {
            warnings.push("The connection is not encrypted. Set TLS to \"verify\".".into());
        }
        Ok(PermissionReport { read_only_enforced: true, mechanism: "Every statement runs in START TRANSACTION READ ONLY; only SELECT is generated.".into(), warnings })
    }

    async fn ping(&self) -> Result<String> {
        let v: Vec<String> = self.query("SELECT VERSION()", Params::Empty).await?;
        let v = v.into_iter().next().unwrap_or_default();
        Ok(if v.contains("MariaDB") { format!("MariaDB {}", v.split("-MariaDB").next().unwrap_or(&v)) } else { format!("MySQL {v}") })
    }
}

/// The number of different values a histogram was made from.
fn different_values(histogram: &str) -> Option<i64> {
    let h: serde_json::Value = serde_json::from_str(histogram).ok()?;
    // A sample may have missed some.
    if h["sampling-rate"].as_f64()? < 1.0 {
        return None;
    }
    let buckets = h["buckets"].as_array()?;
    match h["histogram-type"].as_str()? {
        "singleton" => Some(buckets.len() as i64),
        _ => buckets.iter().map(|b| b.as_array()?.last()?.as_i64()).sum(),
    }
}

/// What a line of SHOW GRANTS allows beyond reading.
fn more_than_reading(grant: &str) -> Option<String> {
    let upper = grant.to_ascii_uppercase();
    let (rights, rest) = grant.get(6..)?.split_at(upper.get(6..)?.find(" ON ")?);
    let on = rest[4..].split(" TO ").next().unwrap_or("").replace('`', "");
    // Commas also stand between the columns of one right.
    let mut depth = 0;
    let names: Vec<String> = rights
        .split(|c| {
            depth += (c == '(') as i32 - (c == ')') as i32;
            c == ',' && depth == 0
        })
        .map(|r| r.split('(').next().unwrap_or("").trim().to_ascii_uppercase())
        .filter(|r| !["", "USAGE", "SELECT", "SHOW VIEW", "SHOW DATABASES", "REFERENCES", "PROCESS", "REPLICATION CLIENT", "BINLOG MONITOR"].contains(&r.as_str()))
        .collect();
    if names.is_empty() {
        return None;
    }
    let shown = if names.len() > 4 { format!("{} and {} more", names[..4].join(", "), names.len() - 4) } else { names.join(", ") };
    Some(format!("The user holds {shown} on {on}. Invariant still only opens READ ONLY transactions; grant SELECT only for defence in depth."))
}

#[derive(Debug)]
struct Server {
    source: String,
    pool: Pool,
}

impl Backend for Server {
    fn source(&self) -> &str {
        &self.source
    }
    fn dialect(&self) -> Dialect {
        Dialect::MySql
    }
    fn text_sorts_by_bytes(&self) -> bool {
        false
    }
    fn rows(&self, sql: String, p: Vec<SqlParam>, columns: Vec<LiveColumn>) -> Rows {
        let pool = self.pool.clone();
        Box::pin(async_stream::try_stream! {
            let mut c = tokio::time::timeout(Duration::from_secs(10), pool.get_conn()).await.map_err(|_| anyhow!("no connection within 10 seconds"))?.map_err(explain)?;
            let mut tx = c.start_transaction(read_only()).await?;
            let mut result = tx.exec_iter(sql, params(&p)?).await?;
            let mut part = vec![];
            while let Some(row) = result.next().await? {
                part.push(row.unwrap().into_iter().zip(&columns).map(|(v, c)| cell(v, c)).collect::<Result<Vec<_>>>()?);
                if part.len() == 8192 {
                    yield std::mem::take(&mut part);
                }
            }
            yield part;
            drop(result);
            tx.commit().await?;
        })
    }
}

fn cell(v: Value, c: &LiveColumn) -> Result<Cell> {
    let time = |y: u16, mo: u8, d: u8, h: u8, mi: u8, s: u8, us: u32| chrono::NaiveDate::from_ymd_opt(y as i32, mo as u32, d as u32)?.and_hms_micro_opt(h as u32, mi as u32, s as u32, us);
    let read = match (c.class, v) {
        (_, Value::NULL) => Some(Cell::Null),
        (Class::Int, Value::Int(i)) => Some(Cell::Int(i)),
        (Class::Int, Value::UInt(u)) => match i64::try_from(u) {
            Ok(i) => Some(Cell::Int(i)),
            Err(_) => bail!("column {} holds {u}, which is larger than a 64-bit whole number can be here", c.name),
        },
        (Class::Bool, Value::Int(i)) => Some(Cell::Bool(i != 0)),
        (Class::Bool, Value::UInt(i)) => Some(Cell::Bool(i != 0)),
        (Class::Float, Value::Float(f)) => Some(Cell::Float(f as f64)),
        (Class::Float, Value::Double(f)) => Some(Cell::Float(f)),
        (Class::Float, Value::Bytes(b)) => std::str::from_utf8(&b).ok().and_then(|s| s.parse().ok()).map(Cell::Float),
        (Class::Text | Class::Other, Value::Bytes(b)) => Some(Cell::Text(String::from_utf8_lossy(&b).into_owned())),
        // '0000-00-00' and '2024-00-00' are no days.
        (Class::Date, Value::Date(y, m, d, ..)) => Some(chrono::NaiveDate::from_ymd_opt(y as i32, m as u32, d as u32).filter(|_| y > 0).map_or(Cell::Null, |d| Cell::Date(days(d)))),
        (Class::Ts | Class::TsTz, Value::Date(y, mo, d, h, mi, s, us)) => Some(time(y, mo, d, h, mi, s, us).filter(|_| y > 0).map_or(Cell::Null, |t| Cell::Ts(t.and_utc().timestamp_micros()))),
        _ => None,
    };
    read.ok_or_else(|| anyhow!("column {} holds a value of an unexpected type. Reconnect the source to read its types again", c.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_beyond_reading_are_named() {
        assert_eq!(more_than_reading("GRANT USAGE ON *.* TO `reader`@`%`"), None);
        assert_eq!(more_than_reading("GRANT SELECT, SHOW VIEW ON `shop`.* TO `reader`@`%`"), None);
        assert_eq!(more_than_reading("GRANT SELECT (`id`, `name`) ON `shop`.`t` TO `reader`@`%`"), None);
        assert_eq!(more_than_reading("GRANT `app_role`@`%` TO `reader`@`%`"), None);
        assert!(more_than_reading("GRANT SELECT, INSERT (`a`, `b`) ON `shop`.`t` TO `w`@`%`").unwrap().starts_with("The user holds INSERT on shop.t."));
        assert!(more_than_reading("GRANT ALL PRIVILEGES ON *.* TO `root`@`%` WITH GRANT OPTION").unwrap().starts_with("The user holds ALL PRIVILEGES on *.*."));
    }

    #[test]
    fn histograms_give_the_number_of_values() {
        assert_eq!(different_values(r#"{"buckets": [[1, 0.5], [2, 1.0]], "histogram-type": "singleton", "sampling-rate": 1.0}"#), Some(2));
        assert_eq!(different_values(r#"{"buckets": [[1, 9, 0.5, 7], [10, 20, 1.0, 5]], "histogram-type": "equi-height", "sampling-rate": 1.0}"#), Some(12));
        assert_eq!(different_values(r#"{"buckets": [[1, 1.0]], "histogram-type": "singleton", "sampling-rate": 0.1}"#), None);
    }
}
