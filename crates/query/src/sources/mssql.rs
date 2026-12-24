//! Microsoft SQL Server adapter, also for Azure SQL.
//!
//! * One source is one database: `source.schema.table` in SQL.
//! * Discovery reads the catalog views in `sys`: tables, views, columns, types, keys, check
//!   constraints, comments (`MS_Description`), row counts and which tables a view reads.
//! * SQL Server has no read-only transactions. Only SELECT is generated; the page of the
//!   source warns about a login that could change something.
//! * The connection is encrypted and the server's certificate checked, unless the server is
//!   on this machine or the source says otherwise.

use super::live::{Backend, Cell, Class, LiveColumn, LiveTable, Rows, days, relations};
use super::*;
use crate::sql_gen::{Dialect, SqlBuilder, SqlParam};
use anyhow::{Context, anyhow, bail};
use datafusion::sql::sqlparser::dialect::MsSqlDialect;
use futures::TryStreamExt;
use invariant_semantic::model::*;
use std::time::Duration;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, FromSql, QueryItem, ToSql};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

type Connection = Client<Compat<TcpStream>>;

/// Connections that are kept for the next statement.
const IDLE: usize = 8;

struct Pool {
    config: Config,
    idle: Mutex<Vec<Connection>>,
}

impl Pool {
    async fn connect(&self) -> Result<Connection> {
        let open = async {
            let tcp = TcpStream::connect(self.config.get_addr()).await?;
            tcp.set_nodelay(true)?;
            match Client::connect(self.config.clone(), tcp.compat_write()).await {
                // Azure SQL sends a client on to the machine that holds the database.
                Err(tiberius::error::Error::Routing { host, port }) => {
                    let mut config = self.config.clone();
                    config.host(&host);
                    config.port(port);
                    let tcp = TcpStream::connect(config.get_addr()).await?;
                    tcp.set_nodelay(true)?;
                    Client::connect(config, tcp.compat_write()).await.map_err(explain)
                }
                other => other.map_err(explain),
            }
        };
        tokio::time::timeout(Duration::from_secs(10), open).await.map_err(|_| anyhow!("no answer within 10 seconds"))?
    }

    /// The rows of one statement. A connection that was not read to its end is closed, which
    /// stops the statement on the server.
    fn read(self: Arc<Self>, sql: String, params: Vec<SqlParam>) -> impl futures::Stream<Item = Result<Vec<ColumnData<'static>>>> + Send + 'static {
        async_stream::try_stream! {
            let values = params
                .iter()
                .map(|p| {
                    Ok(match p {
                        SqlParam::Text(s) => Box::new(s.clone()) as Box<dyn ToSql>,
                        SqlParam::Int(i) => Box::new(*i),
                        SqlParam::Float(f) => Box::new(*f),
                        SqlParam::Bool(b) => Box::new(*b),
                        SqlParam::TextArray(_) | SqlParam::IntArray(_) => bail!("SQL Server takes no lists"),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let values: Vec<&dyn ToSql> = values.iter().map(|v| v.as_ref()).collect();
            // A kept connection may have been closed by the server since.
            let kept = self.idle.lock().pop();
            let mut alive = None;
            if let Some(mut c) = kept {
                let answers = match c.simple_query("SELECT 1").await {
                    Ok(s) => s.into_results().await.is_ok(),
                    Err(_) => false,
                };
                alive = answers.then_some(c);
            }
            let mut client = match alive {
                Some(c) => c,
                None => self.connect().await?,
            };
            {
                let mut answer = client.query(sql.as_str(), &values).await.map_err(explain)?;
                while let Some(item) = answer.try_next().await.map_err(explain)? {
                    if let QueryItem::Row(row) = item {
                        yield row.into_iter().collect::<Vec<_>>();
                    }
                }
            }
            let mut idle = self.idle.lock();
            if idle.len() < IDLE {
                idle.push(client);
            }
        }
    }
}

pub struct SqlServerSource {
    cfg: SourceConfig,
    pool: Arc<Pool>,
    database: String,
    /// Neither encrypted nor on this machine.
    exposed: bool,
    meta: tokio::sync::RwLock<Option<SourceMeta>>,
}

/// What a server says when it refuses, with a hint where the reason is not plain.
fn explain(e: tiberius::error::Error) -> anyhow::Error {
    let text = e.to_string();
    let hint = if text.contains("UnknownIssuer") || text.contains("certificate") {
        ". The server's certificate is not signed by a public authority or not made for this host name: enter the file of its CA certificate, or set TLS to \"unverified\""
    } else {
        ""
    };
    anyhow!("{text}{hint}")
}

fn text(v: &ColumnData<'static>) -> Option<String> {
    <&str>::from_sql(v).ok().flatten().map(str::to_string)
}

fn whole(v: &ColumnData<'static>) -> Option<i64> {
    match v {
        ColumnData::U8(x) => x.map(i64::from),
        ColumnData::I16(x) => x.map(i64::from),
        ColumnData::I32(x) => x.map(i64::from),
        ColumnData::I64(x) => *x,
        ColumnData::Bit(x) => x.map(i64::from),
        _ => None,
    }
}

fn cell(v: &ColumnData<'static>, c: &LiveColumn) -> Result<Cell> {
    let moment = || chrono::NaiveDateTime::from_sql(v).map(|t| t.map(|t| Cell::Ts(t.and_utc().timestamp_micros())));
    let read = match c.class {
        Class::Int => Ok(whole(v).map(Cell::Int)),
        Class::Float => match v {
            ColumnData::F32(x) => Ok(x.map(|x| Cell::Float(f64::from(x)))),
            ColumnData::F64(x) => Ok(x.map(Cell::Float)),
            _ => Ok(whole(v).map(|x| Cell::Float(x as f64))),
        },
        Class::Bool => Ok(whole(v).map(|x| Cell::Bool(x != 0))),
        Class::Text | Class::Other => <&str>::from_sql(v).map(|s| s.map(|s| Cell::Text(s.to_string()))),
        Class::Date => chrono::NaiveDate::from_sql(v).map(|d| d.map(|d| Cell::Date(days(d)))),
        Class::Ts | Class::TsTz => moment(),
    };
    match read {
        Ok(Some(cell)) => Ok(cell),
        // NULL of any type, or a value that is not what the column was said to hold.
        Ok(None) if is_null(v) => Ok(Cell::Null),
        _ => bail!("column {} holds a value of an unexpected type. Reconnect the source to read its types again", c.name),
    }
}

fn is_null(v: &ColumnData<'static>) -> bool {
    use ColumnData::*;
    matches!(
        v,
        U8(None)
            | I16(None)
            | I32(None)
            | I64(None)
            | F32(None)
            | F64(None)
            | Bit(None)
            | String(None)
            | Guid(None)
            | Binary(None)
            | Numeric(None)
            | Xml(None)
            | DateTime(None)
            | SmallDateTime(None)
            | Time(None)
            | Date(None)
            | DateTime2(None)
            | DateTimeOffset(None)
    )
}

/// How a column is read and filtered, from its `mssql_type` tag.
fn live_column(c: &ColumnMeta) -> LiveColumn {
    let q = SqlBuilder::new(Dialect::SqlServer).ident(&c.name);
    let kind = c.tags.iter().find_map(|t| t.strip_prefix("mssql_type:")).unwrap_or("");
    // More than the six places of a second that are kept here.
    let fine = c.tags.iter().any(|t| t == "fine_time");
    let (class, select) = match kind {
        "tinyint" | "smallint" | "int" | "bigint" => (Class::Int, q.clone()),
        "float" | "real" => (Class::Float, q.clone()),
        "decimal" | "numeric" | "money" | "smallmoney" => (Class::Float, format!("CAST({q} AS float)")),
        "bit" => (Class::Bool, q.clone()),
        "char" | "varchar" | "nchar" | "nvarchar" => (Class::Text, q.clone()),
        "text" | "ntext" => (Class::Text, format!("CAST({q} AS nvarchar(max))")),
        "uniqueidentifier" => (Class::Text, format!("LOWER(CAST({q} AS char(36)))")),
        "date" => (Class::Date, q.clone()),
        "datetime" => (Class::Ts, format!("CAST({q} AS datetime2(6))")),
        "datetime2" if fine => (Class::Ts, format!("CAST({q} AS datetime2(6))")),
        "datetime2" | "smalldatetime" => (Class::Ts, q.clone()),
        "datetimeoffset" => (Class::TsTz, format!("CAST(SWITCHOFFSET({q}, '+00:00') AS datetime2(6))")),
        "binary" | "varbinary" | "timestamp" => (Class::Other, format!("LOWER(CONVERT(varchar(max), {q}, 2))")),
        "image" => (Class::Other, format!("LOWER(CONVERT(varchar(max), CAST({q} AS varbinary(max)), 2))")),
        "geometry" | "geography" => (Class::Other, format!("{q}.STAsText()")),
        "hierarchyid" => (Class::Other, format!("{q}.ToString()")),
        "time" => (Class::Other, format!("CAST({q} AS varchar(16))")),
        _ => (Class::Other, format!("CAST({q} AS nvarchar(max))")),
    };
    // A filter means the value that is read, not the one behind it.
    let filter = if matches!(class, Class::Text | Class::Float | Class::Ts | Class::TsTz) { select.clone() } else { q };
    LiveColumn { name: c.name.clone(), class, select, filter, filter_wide: None }
}

impl SqlServerSource {
    pub fn new(cfg: SourceConfig, secrets: SourceSecrets) -> Result<Self> {
        let set = |k: &str| cfg.settings.get(k).map(|s| s.trim()).filter(|s| !s.is_empty());
        let host = set("host").ok_or_else(|| anyhow!("the host is required"))?;
        let database = set("database").ok_or_else(|| anyhow!("the database is required"))?.to_string();
        let user = set("user").ok_or_else(|| anyhow!("the user is required"))?;
        let mut config = Config::new();
        config.host(host);
        config.port(set("port").map(|p| p.parse().context("invalid port")).transpose()?.unwrap_or(1433));
        config.database(&database);
        config.application_name("invariant");
        // Read-only replicas of an availability group take such a connection.
        config.readonly(true);
        config.authentication(AuthMethod::sql_server(user, secrets.get("password").unwrap_or_default()));
        let local = matches!(host, "localhost" | "127.0.0.1" | "::1");
        let ca = set("tls_ca");
        let tls = set("tls").filter(|t| *t != "auto").unwrap_or(if local && ca.is_none() { "off" } else { "verify" });
        match tls {
            // The password is still encrypted on its way.
            "off" => {
                config.encryption(EncryptionLevel::Off);
                config.trust_cert();
            }
            "verify" => {
                config.encryption(EncryptionLevel::Required);
                config.trust_webpki_roots();
                if let Some(file) = ca {
                    config.trust_cert_ca(file);
                }
            }
            "unverified" => {
                config.encryption(EncryptionLevel::Required);
                config.trust_cert();
            }
            other => bail!("TLS is \"verify\", \"unverified\" or \"off\", not \"{other}\""),
        }
        // This process holds two TLS libraries; the driver needs to be told which one to use.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let pool = Arc::new(Pool { config, idle: Mutex::new(vec![]) });
        Ok(SqlServerSource { exposed: tls == "off" && !local, cfg, pool, database, meta: tokio::sync::RwLock::new(None) })
    }

    async fn query(&self, sql: &str) -> Result<Vec<Vec<ColumnData<'static>>>> {
        let rows = self.pool.clone().read(sql.to_string(), vec![]).try_collect().await;
        rows.with_context(|| format!("query of {} failed: {}", self.cfg.id, sql.lines().next().unwrap_or("")))
    }

    async fn meta(&self) -> Result<SourceMeta> {
        if let Some(m) = self.meta.read().await.clone() {
            return Ok(m);
        }
        self.discover().await
    }
}

fn from(t: &TableRef) -> String {
    let b = SqlBuilder::new(Dialect::SqlServer);
    format!("{}.{}", b.ident(&t.schema), b.ident(&t.table))
}

/// A column as it is grouped to count its values: text by its bytes, whatever the collation says.
fn grouped_value(c: &ColumnMeta) -> (LiveColumn, String) {
    let column = live_column(c);
    let sql = if matches!(column.class, Class::Text | Class::Other) { format!("CAST({} AS nvarchar(max)) COLLATE Latin1_General_100_BIN2", column.select) } else { column.select.clone() };
    (column, sql)
}

fn written(v: &ColumnData<'static>, c: &LiveColumn) -> Result<Option<String>> {
    Ok(match cell(v, c)? {
        Cell::Null => None,
        Cell::Int(i) => Some(i.to_string()),
        Cell::Float(f) => Some(f.to_string()),
        Cell::Bool(b) => Some(b.to_string()),
        Cell::Text(s) => Some(s),
        Cell::Date(d) => chrono::NaiveDate::from_epoch_days(d).map(|d| d.to_string()),
        Cell::Ts(us) => chrono::DateTime::from_timestamp_micros(us).map(|t| t.naive_utc().to_string()),
    })
}

/// The type of a column as SQL Server writes it, e.g. `nvarchar(50)` or `decimal(10,2)`.
fn type_name(kind: &str, length: i64, precision: i64, scale: i64) -> String {
    let characters = |n: i64| if length < 0 { "max".to_string() } else { (length / n).to_string() };
    match kind {
        "nchar" | "nvarchar" => format!("{kind}({})", characters(2)),
        "char" | "varchar" | "binary" | "varbinary" => format!("{kind}({})", characters(1)),
        "decimal" | "numeric" => format!("{kind}({precision},{scale})"),
        "datetime2" | "datetimeoffset" | "time" => format!("{kind}({scale})"),
        _ => kind.to_string(),
    }
}

/// The tables and views that can be read, without those the server brought itself.
const OBJECTS: &str = "sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id";
const OURS: &str = "o.type IN ('U','V') AND o.is_ms_shipped = 0";

#[async_trait]
impl SourceAdapter for SqlServerSource {
    fn config(&self) -> &SourceConfig {
        &self.cfg
    }

    async fn discover(&self) -> Result<SourceMeta> {
        let keep = |s: &str| self.cfg.schemas.is_empty() || self.cfg.schemas.iter().any(|x| x == s);
        let named = |s: &str, t: &str| TableRef::new(&self.cfg.id, &self.database, s, t);
        let s = |r: &[ColumnData<'static>], i: usize| text(&r[i]).unwrap_or_default();
        let n = |r: &[ColumnData<'static>], i: usize| whole(&r[i]).unwrap_or_default();

        let mut out: Vec<TableMeta> = vec![];
        let mut at: HashMap<(String, String), usize> = Default::default();
        let tables = self
            .query(&format!(
                "SELECT s.name, o.name, o.type, CAST(p.value AS nvarchar(max)), \
                 (SELECT SUM(rows) FROM sys.partitions x WHERE x.object_id = o.object_id AND x.index_id IN (0, 1)) \
                 FROM {OBJECTS} LEFT JOIN sys.extended_properties p ON p.class = 1 AND p.major_id = o.object_id AND p.minor_id = 0 AND p.name = 'MS_Description' \
                 WHERE {OURS} ORDER BY 1, 2"
            ))
            .await?;
        for r in tables {
            let (schema, name) = (s(&r, 0), s(&r, 1));
            if !keep(&schema) {
                continue;
            }
            let view = s(&r, 2).trim() == "V";
            at.insert((schema.clone(), name.clone()), out.len());
            out.push(TableMeta {
                table: named(&schema, &name),
                native_id: format!("sqlserver:{}.{schema}.{name}", self.database),
                kind: if view { "VIEW".into() } else { "BASE TABLE".into() },
                comment: text(&r[3]).filter(|c| !c.is_empty()),
                row_estimate: whole(&r[4]).filter(|_| !view),
                columns: vec![],
                primary_key: vec![],
                foreign_keys: vec![],
                constraints: vec![],
                tags: vec![],
            });
        }

        // A type of one's own is read as the type it is made of.
        let columns = self
            .query(&format!(
                "SELECT s.name, o.name, c.name, COALESCE(b.name, t.name), c.max_length, c.precision, c.scale, c.is_nullable, c.column_id, CAST(p.value AS nvarchar(max)), c.is_computed \
                 FROM {OBJECTS} JOIN sys.columns c ON c.object_id = o.object_id JOIN sys.types t ON t.user_type_id = c.user_type_id \
                 LEFT JOIN sys.types b ON b.user_type_id = t.system_type_id \
                 LEFT JOIN sys.extended_properties p ON p.class = 1 AND p.major_id = o.object_id AND p.minor_id = c.column_id AND p.name = 'MS_Description' \
                 WHERE {OURS} ORDER BY 1, 2, c.column_id"
            ))
            .await?;
        for r in columns {
            let Some(&i) = at.get(&(s(&r, 0), s(&r, 1))) else { continue };
            let (kind, scale) = (s(&r, 3).to_lowercase(), n(&r, 6));
            let mut tags = vec![format!("mssql_type:{kind}")];
            if kind == "datetime2" && scale > 6 {
                tags.push("fine_time".into());
            }
            if n(&r, 10) != 0 {
                tags.push("generated".into());
            }
            out[i].columns.push(ColumnMeta {
                name: s(&r, 2),
                data_type: type_name(&kind, n(&r, 4), n(&r, 5), scale),
                nullable: n(&r, 7) != 0,
                ordinal: n(&r, 8) as i32,
                comment: text(&r[9]).filter(|c| !c.is_empty()),
                distinct_estimate: None,
                tags,
            });
        }

        // The columns of one key follow each other.
        let keys = self
            .query(&format!(
                "SELECT s.name, o.name, i.name, i.is_primary_key, c.name FROM {OBJECTS} \
                 JOIN sys.indexes i ON i.object_id = o.object_id AND (i.is_primary_key = 1 OR i.is_unique_constraint = 1) \
                 JOIN sys.index_columns k ON k.object_id = i.object_id AND k.index_id = i.index_id AND k.key_ordinal > 0 \
                 JOIN sys.columns c ON c.object_id = k.object_id AND c.column_id = k.column_id \
                 WHERE {OURS} ORDER BY 1, 2, 3, k.key_ordinal"
            ))
            .await?;
        let mut unique: Vec<((String, String), String, bool, Vec<String>)> = vec![];
        for r in keys {
            let (place, name) = ((s(&r, 0), s(&r, 1)), s(&r, 2));
            if unique.last().is_none_or(|k| k.0 != place || k.1 != name) {
                unique.push((place, name, n(&r, 3) != 0, vec![]));
            }
            unique.last_mut().expect("just added").3.push(s(&r, 4));
        }
        for (place, name, primary, columns) in unique {
            let Some(&i) = at.get(&place) else { continue };
            out[i].constraints.push(format!("{name}: {} ({})", if primary { "PRIMARY KEY" } else { "UNIQUE" }, columns.join(", ")));
            if primary {
                out[i].primary_key = columns;
            }
        }

        let references = self
            .query(&format!(
                "SELECT s.name, o.name, f.name, c.name, rs.name, r.name, rc.name FROM {OBJECTS} \
                 JOIN sys.foreign_keys f ON f.parent_object_id = o.object_id \
                 JOIN sys.foreign_key_columns k ON k.constraint_object_id = f.object_id \
                 JOIN sys.columns c ON c.object_id = k.parent_object_id AND c.column_id = k.parent_column_id \
                 JOIN sys.objects r ON r.object_id = k.referenced_object_id JOIN sys.schemas rs ON rs.schema_id = r.schema_id \
                 JOIN sys.columns rc ON rc.object_id = k.referenced_object_id AND rc.column_id = k.referenced_column_id \
                 WHERE {OURS} ORDER BY 1, 2, 3, k.constraint_column_id"
            ))
            .await?;
        let mut foreign: Vec<((String, String), ForeignKey)> = vec![];
        for r in references {
            let (place, name) = ((s(&r, 0), s(&r, 1)), s(&r, 2));
            if foreign.last().is_none_or(|k| k.0 != place || k.1.name != name) {
                foreign.push((place, ForeignKey { name, columns: vec![], references: named(&s(&r, 4), &s(&r, 5)), referenced_columns: vec![] }));
            }
            let key = &mut foreign.last_mut().expect("just added").1;
            key.columns.push(s(&r, 3));
            key.referenced_columns.push(s(&r, 6));
        }
        for (place, key) in foreign {
            let Some(&i) = at.get(&place) else { continue };
            out[i].constraints.push(format!(
                "{}: FOREIGN KEY ({}) REFERENCES {}.{} ({})",
                key.name,
                key.columns.join(", "),
                key.references.schema,
                key.references.table,
                key.referenced_columns.join(", ")
            ));
            out[i].foreign_keys.push(key);
        }

        let checks =
            self.query(&format!("SELECT s.name, o.name, k.name, k.definition FROM {OBJECTS} JOIN sys.check_constraints k ON k.parent_object_id = o.object_id WHERE {OURS} ORDER BY 1, 2, 3")).await?;
        for r in checks {
            if let Some(&i) = at.get(&(s(&r, 0), s(&r, 1))) {
                out[i].constraints.push(format!("{}: CHECK {}", s(&r, 2), s(&r, 3)));
            }
        }

        // Empty for a user without VIEW DEFINITION: then there is no lineage.
        let views = self.query(&format!("SELECT s.name, o.name, m.definition FROM {OBJECTS} JOIN sys.sql_modules m ON m.object_id = o.object_id WHERE {OURS}")).await?;
        let mut lineage: Vec<LineageEdge> = vec![];
        for r in views {
            let (schema, view) = (s(&r, 0), s(&r, 1));
            for part in relations(&s(&r, 2), &MsSqlDialect {}) {
                let (rs, rt) = match part.as_slice() {
                    [t] => (schema.clone(), t.clone()),
                    [.., s, t] => (s.clone(), t.clone()),
                    [] => continue,
                };
                let edge = LineageEdge { upstream: named(&rs, &rt), downstream: named(&schema, &view) };
                let known = at.contains_key(&(rs, rt)) && at.contains_key(&(schema.clone(), view.clone()));
                if known && edge.upstream != edge.downstream && !lineage.iter().any(|e| e.upstream == edge.upstream && e.downstream == edge.downstream) {
                    lineage.push(edge);
                }
            }
        }

        let version = self.ping().await?;
        let meta = SourceMeta { id: self.cfg.id.clone(), kind: SourceKind::SqlServer, title: self.cfg.title.clone(), description: Some(version), tables: out, lineage };
        *self.meta.write().await = Some(meta.clone());
        Ok(meta)
    }

    async fn distinct_values(&self, col: &ColumnRef, limit: i64) -> Result<ValueSample> {
        let m = self.meta().await?;
        let (column, value) = grouped_value(m.column(col)?);
        let q = SqlBuilder::new(Dialect::SqlServer).ident(&col.column);
        let sql = format!("SELECT TOP ({}) v, COUNT_BIG(*) AS n FROM (SELECT {value} AS v FROM {} WHERE {q} IS NOT NULL) x GROUP BY v ORDER BY n DESC, v", limit + 1, from(&col.table));
        let rows = self.query(&sql).await?;
        let truncated = rows.len() as i64 > limit;
        let mut values = vec![];
        for r in rows.iter().take(limit as usize) {
            if let Some(v) = written(&r[0], &column)? {
                values.push((v, whole(&r[1]).unwrap_or_default()));
            }
        }
        let distinct_total = (!truncated).then_some(values.len() as i64);
        Ok(ValueSample { column: col.clone(), values, truncated, distinct_total })
    }

    async fn pairs(&self, key: &ColumnRef, name: &ColumnRef, limit: i64) -> Result<Option<Pairs>> {
        let m = self.meta().await?;
        let (k, key_value) = grouped_value(m.column(key)?);
        let (v, name_value) = grouped_value(m.column(name)?);
        let q = SqlBuilder::new(Dialect::SqlServer).ident(&key.column);
        let sql = format!(
            "SELECT TOP ({}) k, v, COUNT_BIG(*) AS n FROM (SELECT {key_value} AS k, {name_value} AS v FROM {} WHERE {q} IS NOT NULL) x GROUP BY k, v ORDER BY k, v",
            limit + 1,
            from(&key.table)
        );
        let rows = self.query(&sql).await?;
        let truncated = rows.len() as i64 > limit;
        let mut values = vec![];
        for r in rows.iter().take(limit as usize) {
            if let Some(key) = written(&r[0], &k)? {
                values.push((key, written(&r[1], &v)?, whole(&r[2]).unwrap_or_default()));
            }
        }
        Ok(Some(Pairs { truncated, values }))
    }

    async fn marks(&self, table: &TableRef, columns: &[Pick], look: &Look) -> Result<Option<Seen>> {
        let sql = marks::marks_sql(Dialect::SqlServer, &[&table.schema, &table.table], columns, look);
        let rows = self.query(&sql).await?;
        marks::read_marks(columns.len(), rows.iter().filter_map(|r| Some((whole(&r[0])?, text(&r[1])?, whole(&r[2])?)))).map(Some)
    }

    async fn table_provider(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        let m = self.meta().await?;
        let tm = m.tables.iter().find(|x| x.table == *t).ok_or_else(|| anyhow!("table {} not found", t.sql_name()))?;
        let backend = Arc::new(Server { source: self.cfg.id.clone(), pool: self.pool.clone() });
        Ok(Arc::new(LiveTable::new(backend, from(t), tm.columns.iter().map(live_column).collect(), tm.row_estimate, log)))
    }

    async fn permissions(&self) -> Result<PermissionReport> {
        let mut warnings = vec![];
        let admin = self.query("SELECT IS_SRVROLEMEMBER('sysadmin'), IS_ROLEMEMBER('db_owner')").await?;
        if admin.first().is_some_and(|r| r.iter().any(|v| whole(v) == Some(1))) {
            warnings.push("The user administers the server or owns the database. Use a user who can only read.".into());
        }
        let writable = ["INSERT", "UPDATE", "DELETE", "ALTER"].map(|p| format!("HAS_PERMS_BY_NAME(QUOTENAME(s.name) + '.' + QUOTENAME(o.name), 'OBJECT', '{p}') = 1")).join(" OR ");
        let found = self.query(&format!("SELECT s.name + '.' + o.name FROM {OBJECTS} WHERE {OURS} AND ({writable}) ORDER BY 1")).await?;
        if let Some(first) = found.first().and_then(|r| text(&r[0])) {
            warnings.push(format!("The user could change {} table(s) (for example {first}). Invariant only sends SELECT; grant SELECT only for defence in depth.", found.len()));
        }
        if self.exposed {
            warnings.push("The connection is not encrypted. Set TLS to \"verify\".".into());
        }
        Ok(PermissionReport { read_only_enforced: false, mechanism: "Only SELECT is generated; SQL Server has no read-only transactions.".into(), warnings })
    }

    async fn ping(&self) -> Result<String> {
        let rows = self.query("SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128)), CAST(SERVERPROPERTY('EngineEdition') AS int)").await?;
        let row = rows.first().ok_or_else(|| anyhow!("the server did not say its version"))?;
        let version = text(&row[0]).unwrap_or_default();
        Ok(if whole(&row[1]) == Some(5) { format!("Azure SQL Database {version}") } else { format!("SQL Server {version}") })
    }
}

#[derive(Debug)]
struct Server {
    source: String,
    pool: Arc<Pool>,
}

impl std::fmt::Debug for Pool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pool({})", self.config.get_addr())
    }
}

impl Backend for Server {
    fn source(&self) -> &str {
        &self.source
    }
    fn dialect(&self) -> Dialect {
        Dialect::SqlServer
    }
    fn text_sorts_by_bytes(&self) -> bool {
        false
    }
    fn rows(&self, sql: String, p: Vec<SqlParam>, columns: Vec<LiveColumn>) -> Rows {
        let pool = self.pool.clone();
        Box::pin(async_stream::try_stream! {
            let rows = pool.read(sql, p);
            futures::pin_mut!(rows);
            let mut part = vec![];
            while let Some(row) = rows.try_next().await? {
                part.push(row.iter().zip(&columns).map(|(v, c)| cell(v, c)).collect::<Result<Vec<_>>>()?);
                if part.len() == 8192 {
                    yield std::mem::take(&mut part);
                }
            }
            yield part;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_and_types_are_written_for_sql_server() {
        let look = Look { rows: Some(50), ..Default::default() };
        let sql = marks::marks_sql(Dialect::SqlServer, &["s", "t]"], &[Pick::one("id", 2048), Pick::kind("c")], &look);
        assert!(sql.contains("(SELECT TOP (50) [id], [c] FROM [s].[t]]]) part") && sql.contains("COUNT_BIG(*)") && !sql.contains("LIMIT"), "{sql}");
        crate::sources::assert_read_only(&sql, &MsSqlDialect {}).unwrap();
        assert_eq!(
            [type_name("nvarchar", 100, 0, 0), type_name("varchar", -1, 0, 0), type_name("decimal", 9, 10, 2), type_name("int", 4, 10, 0)],
            ["nvarchar(50)", "varchar(max)", "decimal(10,2)", "int"]
        );
    }
}
