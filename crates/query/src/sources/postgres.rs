//! PostgreSQL adapter.
//!
//! * Discovery reads `pg_catalog` and `information_schema`: schemas, tables, views,
//!   columns, types, primary/foreign keys, check/unique constraints, comments, row and
//!   distinct estimates, and view lineage. Native identifiers (OIDs, constraint names)
//!   are kept.
//! * Every statement runs inside `BEGIN READ ONLY`, so the database itself refuses writes
//!   even if the role could perform them.
//! * The live table pushes projections, limits and exact filters into the SQL it sends,
//!   and absorbs hash-join dynamic filters (for example the codes a `SPARQL_TABLE` returned)
//!   as `= ANY($n)` predicates.

use super::grouped::{Grouping, Of, Part, What, Write};
use super::pg_tls::{Reach, Tls};
use super::scan::{Conditions, Grouped, Remote, Scan, about, only_rows};
use super::*;
use crate::sources::Actor;
use crate::sql_gen::{Dialect, SqlBuilder, SqlParam};
use anyhow::{Context, anyhow, bail};
use datafusion::arrow::array::*;
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef, TimeUnit};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::Session;
use datafusion::common::{DataFusionError, Statistics};
use datafusion::datasource::TableType;
use datafusion::logical_expr::{Expr, TableProviderFilterPushDown};
use datafusion::physical_plan::ExecutionPlan;
use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod};
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_semantic::model::*;
use invariant_semantic::things::Pairs;
use std::time::{Duration, Instant};
use tokio_postgres::types::ToSql;

pub struct PostgresSource {
    cfg: SourceConfig,
    pool: Pool,
    /// What is not protected about the connection.
    exposed: Option<&'static str>,
    meta: tokio::sync::RwLock<Option<SourceMeta>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cat {
    Int,
    Float,
    Bool,
    Text,
    TextCast,
    Date,
    Ts,
    TsTz,
}

fn category(udt: &str) -> Cat {
    match udt {
        "int2" | "int4" | "int8" | "oid" => Cat::Int,
        "float4" | "float8" | "numeric" | "money" => Cat::Float,
        "bool" => Cat::Bool,
        "text" | "varchar" | "bpchar" | "name" | "citext" => Cat::Text,
        "date" => Cat::Date,
        "timestamp" => Cat::Ts,
        "timestamptz" => Cat::TsTz,
        _ => Cat::TextCast,
    }
}

fn arrow_type(c: Cat) -> DataType {
    match c {
        Cat::Int => DataType::Int64,
        Cat::Float => DataType::Float64,
        Cat::Bool => DataType::Boolean,
        Cat::Text | Cat::TextCast => DataType::Utf8,
        Cat::Date => DataType::Date32,
        Cat::Ts => DataType::Timestamp(TimeUnit::Microsecond, None),
        Cat::TsTz => DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
    }
}

fn select_expr(b: &SqlBuilder, col: &str, c: Cat) -> String {
    let q = b.ident(col);
    match c {
        Cat::Int => format!("{q}::bigint"),
        Cat::Float => format!("{q}::double precision"),
        Cat::TextCast => format!("{q}::text"),
        _ => q,
    }
}

pub fn pg_params(params: &[SqlParam]) -> Vec<Box<dyn ToSql + Sync + Send>> {
    params
        .iter()
        .map(|p| -> Box<dyn ToSql + Sync + Send> {
            match p {
                SqlParam::Text(s) => Box::new(s.clone()),
                SqlParam::Int(i) => Box::new(*i),
                SqlParam::Float(f) => Box::new(*f),
                SqlParam::Bool(b) => Box::new(*b),
                SqlParam::TextArray(v) => Box::new(v.clone()),
                SqlParam::IntArray(v) => Box::new(v.clone()),
            }
        })
        .collect()
}

/// Adds explicit casts to `$n` placeholders so Postgres never has to guess parameter types.
pub fn typed_placeholders(sql: &str, params: &[SqlParam]) -> String {
    let mut out = sql.to_string();
    for (i, p) in params.iter().enumerate().rev() {
        let n = i + 1;
        let cast = match p {
            SqlParam::Text(_) => "text",
            SqlParam::Int(_) => "bigint",
            SqlParam::Float(_) => "double precision",
            SqlParam::Bool(_) => "boolean",
            SqlParam::TextArray(_) => "text[]",
            SqlParam::IntArray(_) => "bigint[]",
        };
        // Replace whole-token occurrences only ($1 must not match $10).
        let pat = format!("${n}");
        let mut res = String::new();
        let mut rest = out.as_str();
        while let Some(pos) = rest.find(&pat) {
            let after = &rest[pos + pat.len()..];
            res.push_str(&rest[..pos]);
            if after.starts_with(|c: char| c.is_ascii_digit()) {
                res.push_str(&pat);
            } else {
                res.push_str(&format!("{pat}::{cast}"));
            }
            rest = after;
        }
        res.push_str(rest);
        out = res;
    }
    out
}

impl PostgresSource {
    pub fn new(cfg: SourceConfig, secrets: SourceSecrets) -> Result<Self> {
        let (mut pg, asked, url_ca): (tokio_postgres::Config, _, _) = match secrets.get("url").or(cfg.settings.get("url").map(|s| s.as_str())) {
            Some(url) => {
                let (url, tls, ca) = pg_tls::from_url(url)?;
                (url.parse().context("invalid PostgreSQL URL")?, tls, ca)
            }
            None => (tokio_postgres::Config::new(), None, None),
        };
        if let Some(h) = cfg.settings.get("host") {
            pg.host(h);
        }
        if let Some(p) = cfg.settings.get("port") {
            pg.port(p.parse().context("invalid port")?);
        }
        if let Some(d) = cfg.settings.get("database") {
            pg.dbname(d);
        }
        if let Some(u) = cfg.settings.get("user") {
            pg.user(u);
        }
        if let Some(pw) = secrets.get("password") {
            pg.password(pw);
        }
        pg.application_name("invariant");
        pg.connect_timeout(Duration::from_secs(5));
        let set = |k: &str| cfg.settings.get(k).map(|s| s.trim()).filter(|s| !s.is_empty());
        let local = pg_tls::reach(&pg) == Reach::Here;
        let ca = set("tls_ca").or(url_ca.as_deref());
        let tls = match set("tls").filter(|t| *t != "auto") {
            Some("off") => Tls::Off,
            Some("verify") => Tls::Verify,
            Some("unverified") => Tls::Unverified,
            Some(other) => bail!("tls is \"verify\", \"unverified\" or \"off\", not \"{other}\""),
            None => asked.unwrap_or(match pg_tls::reach(&pg) {
                _ if ca.is_some() => Tls::Verify,
                Reach::Here => Tls::Off,
                Reach::Nearby => Tls::Prefer,
                Reach::Far => Tls::Verify,
            }),
        };
        let connector = pg_tls::connector(&mut pg, tls, ca)?;
        let mgr = Manager::from_config(pg, connector, ManagerConfig { recycling_method: RecyclingMethod::Fast });
        let pool = Pool::builder(mgr).max_size(8).build().map_err(|e| anyhow!("{e}"))?;
        Ok(PostgresSource { cfg, pool, exposed: tls.warning(local), meta: tokio::sync::RwLock::new(None) })
    }

    async fn client(&self) -> Result<deadpool_postgres::Object> {
        self.pool.get().await.map_err(|e| {
            let e = format!("{:#}", anyhow::Error::from(e));
            anyhow!("cannot connect to {}: {e}{}", self.cfg.id, pg_tls::hint(&e))
        })
    }

    /// Runs a read-only query and returns rows.
    async fn ro_query(&self, sql: &str, params: &[&(dyn ToSql + Sync)]) -> Result<Vec<tokio_postgres::Row>> {
        let mut c = self.client().await?;
        let tx = c.build_transaction().read_only(true).start().await?;
        let rows = tx.query(sql, params).await.with_context(|| format!("query failed: {}", sql.lines().next().unwrap_or("")))?;
        tx.commit().await?;
        Ok(rows)
    }

    async fn meta(&self) -> Result<SourceMeta> {
        if let Some(m) = self.meta.read().await.clone() {
            return Ok(m);
        }
        self.discover().await
    }

    fn table_meta<'a>(m: &'a SourceMeta, t: &TableRef) -> Result<&'a TableMeta> {
        m.tables.iter().find(|x| x.table.schema == t.schema && x.table.table == t.table).ok_or_else(|| anyhow!("table {} not found", t.sql_name()))
    }
}

const SYS: &str = "n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%'";

#[async_trait]
impl SourceAdapter for PostgresSource {
    fn config(&self) -> &SourceConfig {
        &self.cfg
    }

    async fn discover(&self) -> Result<SourceMeta> {
        let db: String = self.ro_query("SELECT current_database()", &[]).await?[0].get(0);
        let tables = self
            .ro_query(
                &format!(
                    "SELECT n.nspname, c.relname, c.oid::bigint, c.relkind::text, obj_description(c.oid,'pg_class'), CASE WHEN c.relkind IN ('r','m','p') THEN GREATEST(c.reltuples,0)::bigint END
                     FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
                     WHERE c.relkind IN ('r','v','m','p','f') AND {SYS} ORDER BY 1,2"
                ),
                &[],
            )
            .await?;
        let cols = self
            .ro_query(
                &format!(
                    "SELECT n.nspname, c.relname, a.attname, format_type(a.atttypid,a.atttypmod), t.typname, NOT a.attnotnull, a.attnum::int,
                            col_description(c.oid, a.attnum), s.n_distinct::float8
                     FROM pg_attribute a JOIN pg_class c ON c.oid=a.attrelid JOIN pg_namespace n ON n.oid=c.relnamespace
                     JOIN pg_type t ON t.oid=a.atttypid
                     LEFT JOIN pg_stats s ON s.schemaname=n.nspname AND s.tablename=c.relname AND s.attname=a.attname
                     WHERE a.attnum>0 AND NOT a.attisdropped AND c.relkind IN ('r','v','m','p','f') AND {SYS} ORDER BY 1,2,7"
                ),
                &[],
            )
            .await?;
        let cons = self
            .ro_query(
                &format!(
                    "SELECT n.nspname, cl.relname, con.conname, con.contype::text, pg_get_constraintdef(con.oid),
                       ARRAY(SELECT a.attname::text FROM unnest(con.conkey) WITH ORDINALITY k(n,o) JOIN pg_attribute a ON a.attrelid=con.conrelid AND a.attnum=k.n ORDER BY k.o),
                       fn.nspname::text, fcl.relname::text,
                       ARRAY(SELECT a.attname::text FROM unnest(con.confkey) WITH ORDINALITY k(n,o) JOIN pg_attribute a ON a.attrelid=con.confrelid AND a.attnum=k.n ORDER BY k.o)
                     FROM pg_constraint con JOIN pg_class cl ON cl.oid=con.conrelid JOIN pg_namespace n ON n.oid=cl.relnamespace
                     LEFT JOIN pg_class fcl ON fcl.oid=con.confrelid LEFT JOIN pg_namespace fn ON fn.oid=fcl.relnamespace
                     WHERE {SYS} ORDER BY 1,2,3"
                ),
                &[],
            )
            .await?;
        let lineage = self
            .ro_query(
                &format!(
                    "SELECT DISTINCT n.nspname, v.relname, tn.nspname, t.relname
                     FROM pg_depend d JOIN pg_rewrite r ON r.oid=d.objid JOIN pg_class v ON v.oid=r.ev_class
                     JOIN pg_class t ON t.oid=d.refobjid JOIN pg_namespace n ON n.oid=v.relnamespace JOIN pg_namespace tn ON tn.oid=t.relnamespace
                     WHERE d.classid='pg_rewrite'::regclass AND v.oid<>t.oid AND t.relkind IN ('r','v','m','p') AND {SYS} AND tn.nspname NOT IN ('pg_catalog','information_schema')"
                ),
                &[],
            )
            .await?;
        let keep = |schema: &str| self.cfg.schemas.is_empty() || self.cfg.schemas.iter().any(|s| s == schema);
        let mut out: Vec<TableMeta> = vec![];
        for r in &tables {
            let schema: String = r.get(0);
            if !keep(&schema) {
                continue;
            }
            let kind = match r.get::<_, String>(3).as_str() {
                "v" => "VIEW",
                "m" => "MATERIALIZED VIEW",
                "f" => "FOREIGN TABLE",
                _ => "BASE TABLE",
            };
            out.push(TableMeta {
                table: TableRef::new(&self.cfg.id, &db, &schema, &r.get::<_, String>(1)),
                native_id: format!("postgres:oid:{}", r.get::<_, i64>(2)),
                kind: kind.into(),
                comment: r.get(4),
                // A view has no stored rows to count.
                row_estimate: r.get(5),
                columns: vec![],
                primary_key: vec![],
                foreign_keys: vec![],
                constraints: vec![],
                tags: vec![],
            });
        }
        let find = |out: &mut Vec<TableMeta>, s: &str, t: &str| out.iter().position(|x| x.table.schema == s && x.table.table == t);
        for r in &cols {
            let (s, t): (String, String) = (r.get(0), r.get(1));
            let Some(i) = find(&mut out, &s, &t) else { continue };
            let rows = out[i].row_estimate.unwrap_or(0);
            let nd: Option<f64> = r.get(8);
            let distinct = nd.map(|d| if d < 0.0 { (-d * rows as f64).round() as i64 } else { d as i64 });
            out[i].columns.push(ColumnMeta {
                name: r.get(2),
                data_type: r.get(3),
                nullable: r.get(5),
                ordinal: r.get(6),
                comment: r.get(7),
                distinct_estimate: distinct,
                tags: vec![format!("pg_type:{}", r.get::<_, String>(4))],
            });
        }
        for r in &cons {
            let (s, t): (String, String) = (r.get(0), r.get(1));
            let Some(i) = find(&mut out, &s, &t) else { continue };
            let name: String = r.get(2);
            let kind: String = r.get(3);
            let def: String = r.get(4);
            let cols: Vec<String> = r.get(5);
            match kind.as_str() {
                "p" => out[i].primary_key = cols,
                "f" => {
                    let fs: Option<String> = r.get(6);
                    let ft: Option<String> = r.get(7);
                    let fcols: Vec<String> = r.get(8);
                    if let (Some(fs), Some(ft)) = (fs, ft) {
                        let db = out[i].table.catalog.clone();
                        out[i].foreign_keys.push(ForeignKey { name: name.clone(), columns: cols, references: TableRef::new(&self.cfg.id, &db, &fs, &ft), referenced_columns: fcols });
                    }
                }
                _ => {}
            }
            out[i].constraints.push(format!("{name}: {def}"));
        }
        let lineage = lineage
            .iter()
            .map(|r| LineageEdge {
                downstream: TableRef::new(&self.cfg.id, &db, &r.get::<_, String>(0), &r.get::<_, String>(1)),
                upstream: TableRef::new(&self.cfg.id, &db, &r.get::<_, String>(2), &r.get::<_, String>(3)),
            })
            .collect();
        let meta = SourceMeta { id: self.cfg.id.clone(), kind: SourceKind::Postgres, title: self.cfg.title.clone(), description: Some(format!("PostgreSQL database {db}")), tables: out, lineage };
        *self.meta.write().await = Some(meta.clone());
        Ok(meta)
    }

    async fn distinct_values(&self, col: &ColumnRef, limit: i64) -> Result<ValueSample> {
        let b = SqlBuilder::new(Dialect::Postgres);
        let tbl = format!("{}.{}", b.ident(&col.table.schema), b.ident(&col.table.table));
        let c = b.ident(&col.column);
        let distinct: i64 = self.ro_query(&format!("SELECT count(*) FROM (SELECT DISTINCT {c} FROM {tbl} WHERE {c} IS NOT NULL LIMIT $1::bigint) s"), &[&(limit + 1)]).await?[0].get(0);
        let rows = self.ro_query(&format!("SELECT {c}::text, count(*) FROM {tbl} WHERE {c} IS NOT NULL GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT $1::bigint"), &[&limit]).await?;
        Ok(ValueSample {
            column: col.clone(),
            values: rows.iter().map(|r| (r.get(0), r.get(1))).collect(),
            truncated: distinct > limit,
            distinct_total: if distinct > limit { None } else { Some(distinct) },
        })
    }

    async fn pairs(&self, key: &ColumnRef, name: &ColumnRef, limit: i64) -> Result<Option<Pairs>> {
        let b = SqlBuilder::new(Dialect::Postgres);
        let tbl = format!("{}.{}", b.ident(&key.table.schema), b.ident(&key.table.table));
        let (k, n) = (b.ident(&key.column), b.ident(&name.column));
        let rows = self.ro_query(&format!("SELECT {k}::text, {n}::text, count(*) FROM {tbl} WHERE {k} IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2 LIMIT $1::bigint"), &[&(limit + 1)]).await?;
        Ok(Some(Pairs { truncated: rows.len() as i64 > limit, values: rows.iter().take(limit as usize).map(|r| (r.get(0), r.get(1), r.get(2))).collect() }))
    }

    async fn marks(&self, table: &TableRef, columns: &[Pick], look: &Look) -> Result<Option<Seen>> {
        let sql = marks::marks_sql(Dialect::Postgres, &[&table.schema, &table.table], columns, look);
        let mut c = self.client().await?;
        let tx = c.build_transaction().read_only(true).start().await?;
        // Nobody waits longer, and the server must not go on alone.
        tx.batch_execute(&format!("SET LOCAL statement_timeout = {}", crate::limits::look().as_millis())).await?;
        let rows = tx.query(&sql, &[]).await.with_context(|| format!("comparing {}", table.sql_name()))?;
        tx.commit().await?;
        marks::read_marks(columns.len(), rows.iter().map(|r| (i64::from(r.get::<_, i32>(0)), r.get(1), r.get(2)))).map(Some)
    }

    async fn table_provider(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        let m = self.meta().await?;
        let tm = Self::table_meta(&m, t)?;
        let cats: Vec<Cat> = tm.columns.iter().map(|c| category(c.tags.iter().find_map(|t| t.strip_prefix("pg_type:")).unwrap_or("text"))).collect();
        let schema = Arc::new(Schema::new(tm.columns.iter().zip(&cats).map(|(c, k)| Field::new(&c.name, arrow_type(*k), true)).collect::<Vec<_>>()));
        let b = SqlBuilder::new(Dialect::Postgres);
        let at = PostgresAt { source: self.cfg.id.clone(), pool: self.pool.clone(), cats, rows: tm.row_estimate.map(|r| r.max(0) as usize), log, as_user: crate::sources::runs_as_user(&self.cfg) };
        let types: Vec<&str> = tm.columns.iter().map(|c| c.tags.iter().find_map(|t| t.strip_prefix("pg_type:")).unwrap_or("unknown")).collect();
        let table = Arc::new(PostgresTable { at, from: format!("{}.{}", b.ident(&t.schema), b.ident(&t.table)), schema });
        Ok(joinable(table, &types, &t.schema, &t.table))
    }

    async fn permissions(&self) -> Result<PermissionReport> {
        let r = self
            .ro_query(
                &format!(
                    "SELECT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user),
                            ARRAY(SELECT n.nspname||'.'||c.relname FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
                                  WHERE c.relkind IN ('r','p') AND {SYS} AND (has_table_privilege(c.oid,'INSERT') OR has_table_privilege(c.oid,'UPDATE') OR has_table_privilege(c.oid,'DELETE') OR has_table_privilege(c.oid,'TRUNCATE')))"
                ),
                &[],
            )
            .await?;
        let superuser: bool = r[0].get(0);
        let writable: Vec<String> = r[0].get(1);
        let mut warnings: Vec<String> = self.exposed.map(Into::into).into_iter().collect();
        if superuser {
            warnings.push("The connection role is a superuser. Use a role with SELECT only.".into());
        }
        if !writable.is_empty() {
            warnings.push(format!(
                "The role could write to {} table(s) (for example {}). Invariant still only opens READ ONLY transactions; grant SELECT only for defence in depth.",
                writable.len(),
                writable.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        Ok(PermissionReport { read_only_enforced: true, mechanism: "Every statement runs in BEGIN READ ONLY; only SELECT is generated.".into(), warnings })
    }

    async fn ping(&self) -> Result<String> {
        let r = self.ro_query("SELECT version()", &[]).await?;
        Ok(r[0].get(0))
    }
}

#[derive(Debug)]
pub struct PostgresTable {
    at: PostgresAt,
    /// Quoted.
    from: String,
    schema: SchemaRef,
}

/// Where a scan reads and what its columns hold.
#[derive(Clone, Debug)]
struct PostgresAt {
    source: String,
    pool: Pool,
    cats: Vec<Cat>,
    rows: Option<usize>,
    log: Arc<QueryLog>,
    /// Whether a question takes the place of whoever asks it.
    as_user: bool,
}

impl PostgresTable {
    fn pushable(&self, e: &Expr) -> bool {
        let mut ok = true;
        let _ = e.apply(|x| {
            if let Expr::Column(c) = x {
                match self.schema.index_of(&c.name) {
                    Ok(i) if matches!(self.at.cats[i], Cat::Int | Cat::Float | Cat::Bool | Cat::Text) => {}
                    _ => ok = false,
                }
            }
            Ok(datafusion::common::tree_node::TreeNodeRecursion::Continue)
        });
        ok && SqlBuilder::new(Dialect::Postgres).expr(e).is_some()
    }
}

use datafusion::common::tree_node::TreeNode;

#[async_trait]
impl TableProvider for PostgresTable {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }
    fn table_type(&self) -> TableType {
        TableType::Base
    }
    fn supports_filters_pushdown(&self, filters: &[&Expr]) -> datafusion::error::Result<Vec<TableProviderFilterPushDown>> {
        Ok(filters.iter().map(|f| if self.pushable(f) { TableProviderFilterPushDown::Exact } else { TableProviderFilterPushDown::Unsupported }).collect())
    }
    fn statistics(&self) -> Option<Statistics> {
        Some(about(&self.schema, self.at.rows))
    }
    async fn scan(&self, _state: &dyn Session, projection: Option<&Vec<usize>>, filters: &[Expr], limit: Option<usize>) -> datafusion::error::Result<Arc<dyn ExecutionPlan>> {
        let idx: Vec<usize> = projection.cloned().unwrap_or_else(|| (0..self.schema.fields().len()).collect());
        let schema = Arc::new(self.schema.project(&idx)?);
        let mut b = SqlBuilder::new(Dialect::Postgres);
        let cols: Vec<String> = idx.iter().map(|&i| format!("{} AS {}", select_expr(&b, self.schema.field(i).name(), self.at.cats[i]), b.ident(self.schema.field(i).name()))).collect();
        let (mut wheres, mut pushed) = (vec![], vec![]);
        for f in filters.iter().filter(|f| self.pushable(f)) {
            if let Some(s) = b.expr(f) {
                wheres.push(s);
                pushed.push(f.to_string());
            }
        }
        let given = Conditions { wheres, params: b.params, pushed };
        Ok(Arc::new(Scan::new(self.at.pick(&idx), schema, cols, self.from.clone(), given, limit)))
    }
}

/// Writes what a grouping needs.
struct Asks<'a> {
    table: &'a PostgresTable,
    b: SqlBuilder,
}

impl Write for Asks<'_> {
    fn dialect(&self) -> Dialect {
        Dialect::Postgres
    }
    fn number(&self, column: &str) -> Option<(bool, String)> {
        let cat = self.table.at.cats[self.table.schema.index_of(column).ok()?];
        matches!(cat, Cat::Int | Cat::Float).then(|| (matches!(cat, Cat::Float), select_expr(&self.b, column, cat)))
    }
    fn condition(&mut self, e: &Expr) -> Option<String> {
        if self.table.pushable(e) { self.b.expr(e) } else { None }
    }
}

impl PostgresTable {
    /// Groups and sums that the database works out as DataFusion would; see [`super::grouped`].
    pub fn grouped(&self, g: &Grouping) -> Option<Arc<dyn TableProvider>> {
        let b = SqlBuilder::new(Dialect::Postgres);
        let find = |name: &str| {
            let i = self.schema.index_of(name).ok()?;
            Some((self.at.cats[i], select_expr(&b, name, self.at.cats[i]), b.ident(name)))
        };
        let (mut keys, mut plain, mut columns) = (vec![], vec![], vec![]);
        for (i, g) in g.groups.iter().enumerate() {
            let (cat, sql, own) = find(&g.column)?;
            if let Some(p) = g.part {
                let day = match cat {
                    Cat::Date => own,
                    Cat::Ts => format!("{own}::date"),
                    Cat::TsTz => format!("({own} AT TIME ZONE 'UTC')::date"),
                    _ => return None,
                };
                let sql = p.write(&day, Dialect::Postgres)?;
                keys.push(sql.clone());
                columns.push((if matches!(p, Part::Start(_)) { Cat::Date } else { Cat::Int }, sql));
                continue;
            }
            if matches!(cat, Cat::Float) {
                return None;
            }
            keys.push(sql.clone());
            // Text may be of a type that ignores case; its bytes do not.
            if matches!(cat, Cat::Text) {
                keys.push(format!("{sql}::text COLLATE \"C\""));
            }
            plain.push((format!("g{i}"), g.column.clone()));
            columns.push((cat, sql));
        }
        let mut w = Asks { table: self, b: SqlBuilder::new(Dialect::Postgres) };
        for s in &g.sums {
            let only = match &s.only {
                Some(e) => Some(w.condition(e)?),
                None => None,
            };
            let when = |x: String| only.as_ref().map_or(x.clone(), |c| format!("CASE WHEN {c} THEN {x} END"));
            let average = |x: String| (Cat::Float, if only.is_some() { format!("AVG(({x})::double precision)") } else { format!("AVG({x}::double precision)") });
            columns.push(match &s.of {
                Of::Rows => (Cat::Int, if only.is_some() { format!("COUNT({})", when("1".into())) } else { "COUNT(*)".into() }),
                Of::Number(t) => {
                    let (float, x) = t.write(&mut w)?;
                    match (s.what, float) {
                        (What::Sum, false) => (Cat::Int, format!("SUM({})::bigint", when(x))),
                        (What::Sum, true) => (Cat::Float, format!("SUM({})::double precision", when(x))),
                        (What::Avg, _) => average(when(x)),
                        (What::Count, _) => (Cat::Int, format!("COUNT({})", when(x))),
                        _ => return None,
                    }
                }
                Of::Column(name) => {
                    let (cat, sql, own) = find(name)?;
                    match (s.what, cat) {
                        (What::Count, Cat::Float) if s.distinct => return None,
                        (What::Count, _) if s.distinct => (Cat::Int, format!("COUNT(DISTINCT {})", when(if matches!(cat, Cat::Text) { format!("{sql}::text COLLATE \"C\"") } else { sql }))),
                        (What::Count, _) => (Cat::Int, format!("COUNT({})", when(own))),
                        (What::Sum, Cat::Int) => (Cat::Int, format!("SUM({})::bigint", when(own))),
                        (What::Sum, Cat::Float) => (Cat::Float, format!("SUM({})::double precision", when(own))),
                        (What::Avg, Cat::Int | Cat::Float) => average(when(own)),
                        (What::Min | What::Max, Cat::Int | Cat::Float | Cat::Date | Cat::Ts | Cat::TsTz) => (cat, format!("{}({})", if s.what == What::Min { "MIN" } else { "MAX" }, when(sql))),
                        _ => return None,
                    }
                }
            });
        }
        let bound = !w.b.params.is_empty();
        let wheres = g.wheres.iter().map(|f| w.condition(f)).collect::<Option<Vec<_>>>()?;
        let schema = Arc::new(Schema::new(g.names().into_iter().zip(&columns).map(|(n, c)| Field::new(n, arrow_type(c.0), true)).collect::<Vec<_>>()));
        let (cats, columns) = columns.into_iter().unzip();
        let given = Conditions { wheres, params: w.b.params, pushed: g.wheres.iter().map(|f| f.to_string()).collect() };
        Some(Arc::new(Grouped { source: PostgresAt { cats, rows: None, ..self.at.clone() }, schema, columns, from: self.from.clone(), keys, plain, bound, given }))
    }
}

impl Remote for PostgresAt {
    const NAME: &'static str = "PostgresScanExec";
    fn dialect(&self) -> Dialect {
        Dialect::Postgres
    }
    fn estimate(&self) -> Option<usize> {
        self.rows
    }
    fn pick(&self, columns: &[usize]) -> Self {
        PostgresAt { cats: columns.iter().map(|&i| self.cats[i]).collect(), ..self.clone() }
    }
    fn read(scan: Scan<Self>) -> impl Stream<Item = datafusion::error::Result<RecordBatch>> + Send + 'static {
        async_stream::try_stream! {
            let scan = { let at = scan.source.clone(); scan.bounded(&at.log, &at.source) };
            let (t0, at) = (Instant::now(), &scan.source);
            scan.wait().await;
            let mut b = SqlBuilder::new(Dialect::Postgres);
            b.params = scan.given.params.clone();
            b.names = scan.keys.clone();
            let (wheres, join_filter) = scan.joined(|d| b.physical(d));
            let sql = scan.statement(&wheres, false);
            let sql = typed_placeholders(&sql, &b.params);
            let boxed = pg_params(&b.params);
            let mut client = at.pool.get().await.map_err(|e| DataFusionError::External(Box::new(e)))?;
            // One snapshot for the rows and for its name.
            let tx = client.build_transaction().read_only(true).isolation_level(tokio_postgres::IsolationLevel::RepeatableRead).start().await.map_err(|e| DataFusionError::External(Box::new(e)))?;
            let account = take_place(&tx, &at.source, at.as_user, &at.log.actor).await?;
            let refs: Vec<&(dyn ToSql + Sync)> = boxed.iter().map(|p| p.as_ref() as &(dyn ToSql + Sync)).collect();
            let rs = tx.query_raw(&sql, refs.iter().copied()).await.map_err(|e| DataFusionError::External(format!("{e}: {sql}").into()))?;
            futures::pin_mut!(rs);
            let mut buf = Vec::with_capacity(8192);
            let mut total = 0usize;
            while let Some(row) = rs.next().await {
                buf.push(row.map_err(|e| DataFusionError::External(Box::new(e)))?);
                if buf.len() == 8192 {
                    total += buf.len();
                    at.log.check(&at.source, total)?;
                    yield rows_to_batch(&scan.schema, &at.cats, std::mem::take(&mut buf))?;
                }
            }
            total += buf.len();
            at.log.check(&at.source, total)?;
            if !buf.is_empty() || total == 0 {
                yield rows_to_batch(&scan.schema, &at.cats, buf)?;
            }
            // Not every server that speaks this protocol names its snapshots.
            let data_version = tx.query_one("SELECT pg_current_snapshot()::text", &[]).await.ok().and_then(|r| r.try_get::<_, String>(0).ok()).map(|s| format!("postgres:snapshot:{s}"));
            tx.commit().await.map_err(|e| DataFusionError::External(Box::new(e)))?;
            at.log.push(SourceCall { data_version, account, rows: total, millis: t0.elapsed().as_secs_f64() * 1000.0, ..scan.call(&at.source, &sql, &b.params, join_filter) });
        }
    }
}

fn rows_to_batch(schema: &SchemaRef, cats: &[Cat], rows: Vec<tokio_postgres::Row>) -> datafusion::error::Result<RecordBatch> {
    let mut cols: Vec<ArrayRef> = vec![];
    for (i, c) in cats.iter().enumerate() {
        let a: ArrayRef = match c {
            Cat::Int => Arc::new(Int64Array::from_iter(rows.iter().map(|r| r.get::<_, Option<i64>>(i)))),
            Cat::Float => Arc::new(Float64Array::from_iter(rows.iter().map(|r| r.get::<_, Option<f64>>(i)))),
            Cat::Bool => Arc::new(BooleanArray::from_iter(rows.iter().map(|r| r.get::<_, Option<bool>>(i)))),
            Cat::Text | Cat::TextCast => Arc::new(StringArray::from_iter(rows.iter().map(|r| r.get::<_, Option<String>>(i)))),
            Cat::Date => Arc::new(Date32Array::from_iter(rows.iter().map(|r| r.get::<_, Option<chrono::NaiveDate>>(i).map(|d| d.to_epoch_days())))),
            Cat::Ts => Arc::new(TimestampMicrosecondArray::from_iter(rows.iter().map(|r| r.get::<_, Option<chrono::NaiveDateTime>>(i).map(|d| d.and_utc().timestamp_micros())))),
            Cat::TsTz => Arc::new(TimestampMicrosecondArray::from_iter(rows.iter().map(|r| r.get::<_, Option<chrono::DateTime<chrono::Utc>>>(i).map(|d| d.timestamp_micros()))).with_timezone("UTC")),
        };
        cols.push(a);
    }
    if cols.is_empty() {
        return only_rows(schema, rows.len());
    }
    RecordBatch::try_new(schema.clone(), cols).map_err(Into::into)
}

/// A table that can also take part in a join that the database does itself, see
/// [`crate::sources::federated`].
fn joinable(table: Arc<PostgresTable>, types: &[&str], schema_name: &str, table_name: &str) -> Arc<dyn TableProvider> {
    // Only where the database compares and adds exactly as this engine does: no case-blind or
    // padded text, and nothing that is read here as something it is not there.
    const AS_HERE: [&str; 13] = ["int2", "int4", "int8", "float4", "float8", "numeric", "bool", "text", "varchar", "name", "date", "timestamp", "timestamptz"];
    if !types.iter().all(|t| AS_HERE.contains(t)) {
        return table;
    }
    let at = Arc::new(Database { source: table.at.source.clone(), pool: table.at.pool.clone(), log: table.at.log.clone(), as_user: table.at.as_user });
    crate::sources::federated::table(at, datafusion::common::TableReference::partial(schema_name.to_string(), table_name.to_string()), table)
}

/// Takes the place of whoever asks, for this transaction: the database then lets them see what
/// their role may see, and nothing else. Fails rather than read with more rights. Returns how the
/// statement is labelled.
async fn take_place(tx: &tokio_postgres::Transaction<'_>, source: &str, as_user: bool, actor: &Actor) -> datafusion::error::Result<Option<String>> {
    let refuse = |why: String| DataFusionError::External(why.into());
    let login = match actor {
        _ if !as_user => return Ok(None),
        Actor::Server => return Ok(None),
        Actor::Person(Some(login)) => login,
        Actor::Person(None) => return Err(refuse(format!("{source} answers each person with their own rights. Sign in with an account to ask it: a token without one is nobody's"))),
    };
    tx.batch_execute(&format!("SET LOCAL ROLE \"{}\"", login.replace('"', "\"\""))).await.map_err(|e| {
        let why = e.as_db_error().map_or_else(|| e.to_string(), |d| d.message().to_string());
        refuse(format!("{source} cannot run this as {login}: {why}. Its administrator creates a role with that name and grants it to the role of the source"))
    })?;
    Ok(Some(format!("role {login}")))
}

/// The database that runs a join.
struct Database {
    source: String,
    pool: Pool,
    log: Arc<QueryLog>,
    as_user: bool,
}

impl crate::sources::federated::Runs for Database {
    fn source(&self) -> &str {
        &self.source
    }

    /// One database for one question.
    fn context(&self) -> String {
        format!("{}:{:p}", self.source, Arc::as_ptr(&self.log))
    }

    fn dialect(&self) -> Arc<dyn datafusion::sql::unparser::dialect::Dialect> {
        Arc::new(datafusion::sql::unparser::dialect::PostgreSqlDialect {})
    }

    fn read(self: Arc<Self>, query: String, schema: SchemaRef) -> BoxStream<'static, datafusion::error::Result<RecordBatch>> {
        async_stream::try_stream! {
            let t0 = Instant::now();
            let outside = |e: tokio_postgres::Error| DataFusionError::External(Box::new(e));
            let mut cats = vec![];
            let mut selected = vec![];
            let mut names = vec![];
            for (i, f) in schema.fields().iter().enumerate() {
                let (cat, to) = match f.data_type() {
                    DataType::Int64 => (Cat::Int, "bigint"),
                    DataType::Float64 => (Cat::Float, "double precision"),
                    DataType::Boolean => (Cat::Bool, "boolean"),
                    DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8 => (Cat::Text, "text"),
                    DataType::Date32 => (Cat::Date, "date"),
                    DataType::Timestamp(_, None) => (Cat::Ts, "timestamp"),
                    DataType::Timestamp(_, Some(_)) => (Cat::TsTz, "timestamptz"),
                    other => Err(DataFusionError::External(format!("a join cannot give a value of type {other}").into()))?,
                };
                cats.push(cat);
                selected.push(format!("c{i}::{to}"));
                names.push(format!("c{i}"));
            }
            let sql = format!("SELECT {} FROM ({query}) AS joined({})", selected.join(", "), names.join(", "));
            let as_read = Arc::new(Schema::new(schema.fields().iter().zip(&cats).map(|(f, c)| Field::new(f.name(), arrow_type(*c), true)).collect::<Vec<_>>()));
            let mut client = self.pool.get().await.map_err(|e| DataFusionError::External(Box::new(e)))?;
            let tx = client.build_transaction().read_only(true).isolation_level(tokio_postgres::IsolationLevel::RepeatableRead).start().await.map_err(outside)?;
            let account = take_place(&tx, &self.source, self.as_user, &self.log.actor).await?;
            let no: [&(dyn ToSql + Sync); 0] = [];
            let rs = tx.query_raw(&sql, no).await.map_err(|e| DataFusionError::External(format!("{e}: {sql}").into()))?;
            futures::pin_mut!(rs);
            let mut buf = Vec::with_capacity(8192);
            let mut total = 0usize;
            let cast = |b: RecordBatch| -> datafusion::error::Result<RecordBatch> {
                let columns = b.columns().iter().zip(schema.fields()).map(|(c, f)| datafusion::arrow::compute::cast(c, f.data_type())).collect::<Result<Vec<_>, _>>()?;
                Ok(RecordBatch::try_new_with_options(schema.clone(), columns, &datafusion::arrow::record_batch::RecordBatchOptions::new().with_row_count(Some(b.num_rows())))?)
            };
            while let Some(row) = rs.next().await {
                buf.push(row.map_err(outside)?);
                if buf.len() == 8192 {
                    total += buf.len();
                    self.log.check(&self.source, total)?;
                    yield cast(rows_to_batch(&as_read, &cats, std::mem::take(&mut buf))?)?;
                }
            }
            total += buf.len();
            self.log.check(&self.source, total)?;
            if !buf.is_empty() || total == 0 {
                yield cast(rows_to_batch(&as_read, &cats, buf)?)?;
            }
            let data_version = tx.query_one("SELECT pg_current_snapshot()::text", &[]).await.ok().and_then(|r| r.try_get::<_, String>(0).ok()).map(|s| format!("postgres:snapshot:{s}"));
            tx.commit().await.map_err(outside)?;
            self.log.push(SourceCall { source: self.source.clone(), statement: sql, params: vec![], rows: total, millis: t0.elapsed().as_secs_f64() * 1000.0, pushed_filters: vec![], join_filter: None, data_version, account, read_at: None });
        }
        .boxed()
    }
}
