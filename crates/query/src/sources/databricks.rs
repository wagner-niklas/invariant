//! Databricks adapter.
//!
//! * Discovery: Unity Catalog REST API (`/api/2.1/unity-catalog/{catalogs,schemas,tables}`)
//!   for governed objects, columns, comments and key constraints, and the lineage API
//!   (`/api/2.0/lineage-tracking/table-lineage`). Native identifiers are UC full names and
//!   table IDs.
//! * Execution: SQL Statement Execution API (`/api/2.0/sql/statements`) on a SQL
//!   warehouse, with named parameters (`:p1`). Small answers come inline, larger ones as
//!   files, and both are read part by part.
//! * Auth: personal access token, or OAuth machine-to-machine (client credentials against
//!   `/oidc/v1/token`) with token caching and refresh.
//! * Metric views: `DESCRIBE TABLE EXTENDED ... AS JSON` says which columns are measures. They
//!   are read as `MEASURE(column)` for the groups a query asks for (see `crate::measures`).
//! * Read-only: only generated `SELECT` statements are sent; effective UC privileges are
//!   checked and any write privilege is reported.

use super::grouped::{Grouping, Of, Part, What, Write};
use super::live::Recorded;
use super::scan::{Conditions, Grouped, Remote, Scan, only_rows};
use super::*;
use crate::sql_gen::{Dialect, SqlBuilder, SqlParam};
use anyhow::{anyhow, bail};
use datafusion::arrow::array::*;
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef, TimeUnit};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::Session;
use datafusion::common::DataFusionError;
use datafusion::datasource::TableType;
use datafusion::logical_expr::{Expr, TableProviderFilterPushDown};
use datafusion::physical_plan::ExecutionPlan;
use datafusion::sql::sqlparser::dialect::DatabricksDialect;
use futures::Stream;
use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_semantic::model::*;
use invariant_semantic::things::Pairs;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone)]
enum Auth {
    Token(String),
    OAuth { client_id: String, client_secret: String },
}

pub struct DatabricksSource {
    cfg: SourceConfig,
    host: String,
    warehouse: String,
    auth: Auth,
    http: reqwest::Client,
    allowance: Allowance,
    token: tokio::sync::Mutex<Option<(String, Instant)>>,
    meta: tokio::sync::RwLock<Option<SourceMeta>>,
}

/// Cancels a statement when its answer is no longer awaited: it would go on, and cost.
struct Running {
    http: reqwest::Client,
    at: String,
    token: String,
    id: Option<String>,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let (Some(id), Ok(rt)) = (self.id.take(), tokio::runtime::Handle::try_current()) {
            let cancel = self.http.post(format!("{}{id}/cancel", self.at)).bearer_auth(&self.token).send();
            rt.spawn(async move {
                if let Err(e) = cancel.await {
                    tracing::warn!("statement {id} may still run on Databricks: {}", e.without_url());
                }
            });
        }
    }
}

/// How long a query waits for a warehouse that is not ready.
const START: Duration = Duration::from_secs(300);

type Row = Vec<Option<String>>;

/// The answer to a statement: its columns, its first rows, and where the others are.
struct Answer {
    columns: Vec<(String, String)>,
    rows: Vec<Row>,
    next: Option<String>,
}

/// Databricks puts up to 25 MiB into its own answer. What is larger it lays down as files, and
/// says where they are.
const INLINE: usize = 25 << 20;

/// What became of a statement.
enum Outcome {
    Done(Answer),
    /// It is larger than [`INLINE`] and has to be asked for as files.
    Large,
    /// It did not run, and can be sent again in a moment.
    NotReady(String),
}

/// Databricks was busy or away. The request itself was fine.
fn away(status: u16) -> bool {
    matches!(status, 429 | 502..=504)
}

fn still_running(v: &Value) -> Option<String> {
    matches!(v["status"]["state"].as_str(), Some("PENDING" | "RUNNING")).then(|| v["statement_id"].as_str().map(str::to_string)).flatten()
}

#[derive(Clone)]
pub struct DbxClient {
    inner: Arc<DatabricksSource>,
}

impl DatabricksSource {
    pub fn new(cfg: SourceConfig, secrets: SourceSecrets, allowance: Allowance) -> Result<Self> {
        let host = cfg.settings.get("host").ok_or_else(|| anyhow!("Databricks host is required"))?.trim_end_matches('/').to_string();
        if !host.starts_with("https://") && !host.starts_with("http://127.0.0.1") && !host.starts_with("http://localhost") {
            bail!("Databricks host must be an https:// URL");
        }
        let warehouse = cfg.settings.get("warehouse_id").cloned().unwrap_or_default();
        let auth = match (secrets.get("token"), secrets.get("client_id"), secrets.get("client_secret")) {
            (Some(t), _, _) => Auth::Token(t.to_string()),
            (None, Some(id), Some(s)) => Auth::OAuth { client_id: id.into(), client_secret: s.into() },
            _ => bail!("Databricks needs a personal access token or an OAuth client ID and secret"),
        };
        Ok(DatabricksSource {
            cfg,
            host,
            warehouse,
            auth,
            allowance,
            http: reqwest::Client::builder().timeout(Duration::from_secs(120)).build()?,
            token: tokio::sync::Mutex::new(None),
            meta: tokio::sync::RwLock::new(None),
        })
    }

    async fn bearer(&self) -> Result<String> {
        match &self.auth {
            Auth::Token(t) => Ok(t.clone()),
            Auth::OAuth { client_id, client_secret } => {
                let mut g = self.token.lock().await;
                if let Some((t, exp)) = g.as_ref()
                    && Instant::now() + Duration::from_secs(60) < *exp
                {
                    return Ok(t.clone());
                }
                let r: Value = self
                    .http
                    .post(format!("{}/oidc/v1/token", self.host))
                    .basic_auth(client_id, Some(client_secret))
                    .form(&[("grant_type", "client_credentials"), ("scope", "all-apis")])
                    .send()
                    .await?
                    .error_for_status()
                    .map_err(|e| anyhow!("OAuth token request failed: {e}"))?
                    .json()
                    .await?;
                let t = r["access_token"].as_str().ok_or_else(|| anyhow!("OAuth response has no access_token"))?.to_string();
                let ttl = r["expires_in"].as_u64().unwrap_or(3600);
                *g = Some((t.clone(), Instant::now() + Duration::from_secs(ttl)));
                Ok(t)
            }
        }
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        let (status, body) = self.answer(path, query).await?;
        if !status.is_success() {
            bail!("Databricks {path} returned {status}: {}", body["message"].as_str().unwrap_or(""));
        }
        Ok(body)
    }

    async fn answer(&self, path: &str, query: &[(&str, &str)]) -> Result<(reqwest::StatusCode, Value)> {
        let r = self.http.get(format!("{}{}", self.host, path)).bearer_auth(self.bearer().await?).query(query).send().await?;
        Ok((r.status(), r.json().await.unwrap_or(Value::Null)))
    }

    async fn paged(&self, path: &str, key: &str, query: &[(&str, &str)]) -> Result<Vec<Value>> {
        let mut out = vec![];
        let mut token = String::new();
        loop {
            let mut q: Vec<(&str, &str)> = query.to_vec();
            if !token.is_empty() {
                q.push(("page_token", &token));
            }
            let v = self.get(path, &q).await?;
            out.extend(v[key].as_array().cloned().unwrap_or_default());
            match v["next_page_token"].as_str() {
                Some(t) if !t.is_empty() => token = t.to_string(),
                _ => break,
            }
        }
        Ok(out)
    }

    /// Executes a read-only statement on the warehouse and returns (columns, rows).
    pub async fn execute(&self, sql: &str, params: &[SqlParam]) -> Result<(Vec<(String, String)>, Vec<Row>)> {
        assert_read_only(sql, &DatabricksDialect {})?;
        self.run(sql, params, None).await
    }

    /// The whole answer.
    async fn run(&self, sql: &str, params: &[SqlParam], patience: Option<Duration>) -> Result<(Vec<(String, String)>, Vec<Row>)> {
        let Answer { columns, mut rows, mut next } = self.open(sql, params, patience, false).await?;
        while let Some(link) = next {
            let (more, then) = self.part(&self.get(&link, &[]).await?).await?;
            rows.extend(more);
            next = then;
        }
        Ok((columns, rows))
    }

    /// The rows of one part of an answer, and the way to the next part.
    async fn part(&self, result: &Value) -> Result<(Vec<Row>, Option<String>)> {
        let read = |rows: Vec<Value>| -> Vec<Row> {
            rows.into_iter()
                .map(|r| match r {
                    Value::Array(r) => r
                        .into_iter()
                        .map(|x| match x {
                            Value::String(s) => Some(s),
                            Value::Null => None,
                            x => Some(x.to_string()),
                        })
                        .collect(),
                    _ => vec![],
                })
                .collect()
        };
        let mut rows = read(result["data_array"].as_array().cloned().unwrap_or_default());
        let mut next = result["next_chunk_internal_link"].as_str().map(str::to_string);
        for l in result["external_links"].as_array().into_iter().flatten() {
            let at = l["external_link"].as_str().unwrap_or_default();
            // Files are fetched over an encrypted connection only, as everything else.
            if !at.starts_with("https://") && !(self.host.starts_with("http://") && at.starts_with("http://127.0.0.1")) {
                bail!("Databricks answered with a file at an address that is not https://");
            }
            // The address carries its own permission: the token is not sent there, and the address
            // is in no message.
            let r = self.http.get(at).send().await.map_err(|e| anyhow!("a large answer lies in the cloud storage of the workspace, which cannot be reached from here: {}", e.without_url()))?;
            if !r.status().is_success() {
                bail!("a part of the answer could not be read from the cloud storage of the workspace: HTTP {}", r.status().as_u16());
            }
            let bytes = r.bytes().await.map_err(|e| anyhow!("a part of the answer could not be read: {}", e.without_url()))?;
            rows.extend(read(serde_json::from_slice(&bytes).map_err(|_| anyhow!("a part of the answer cannot be read"))?));
            next = l["next_chunk_internal_link"].as_str().map(str::to_string).or(next);
        }
        Ok((rows, next))
    }

    /// Sends a statement and waits until its answer is there. `patience`: the longest it may take,
    /// at most 50 seconds; then the warehouse stops it. `large`: the answer will not fit into
    /// [`INLINE`]. Where that turns out later, the statement is sent again.
    async fn open(&self, sql: &str, params: &[SqlParam], patience: Option<Duration>, large: bool) -> Result<Answer> {
        if self.warehouse.is_empty() {
            bail!("no SQL warehouse configured for {}", self.cfg.id);
        }
        let ps: Vec<Value> = params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let (v, t) = match p {
                    SqlParam::Text(s) => (json!(s), "STRING"),
                    SqlParam::Int(n) => (json!(n.to_string()), "BIGINT"),
                    SqlParam::Float(f) => (json!(f.to_string()), "DOUBLE"),
                    SqlParam::Bool(b) => (json!(b.to_string()), "BOOLEAN"),
                    SqlParam::TextArray(_) | SqlParam::IntArray(_) => (Value::Null, "STRING"),
                };
                json!({"name": format!("p{}", i + 1), "value": v, "type": t})
            })
            .collect();
        let mut body = json!({
            "statement": sql, "warehouse_id": self.warehouse, "wait_timeout": format!("{}s", patience.map_or(10, |p| p.as_secs().clamp(5, 50))),
            "on_wait_timeout": if patience.is_some() { "CANCEL" } else { "CONTINUE" }, "disposition": if large { "EXTERNAL_LINKS" } else { "INLINE" }, "format": "JSON_ARRAY", "parameters": ps,
        });
        let (began, mut tries) = (Instant::now(), 0);
        loop {
            let why = match self.attempt(&body, patience, tries).await? {
                Outcome::Done(answer) => return Ok(answer),
                Outcome::Large if body["disposition"] == "INLINE" => {
                    body["disposition"] = json!("EXTERNAL_LINKS");
                    continue;
                }
                Outcome::Large => bail!("the answer is too large for Databricks to send. Name fewer columns, or add a condition"),
                Outcome::NotReady(why) => why,
            };
            let pause = Duration::from_millis(500 << tries.min(3));
            if began.elapsed() + pause > patience.unwrap_or(START) {
                bail!("the SQL warehouse of {} is not ready: {why}", self.cfg.id);
            }
            tries += 1;
            tokio::time::sleep(pause).await;
        }
    }

    /// Whether the warehouse is on its way. One that is stopped starts with the next statement,
    /// unless it is refused again and again.
    async fn waking(&self, tries: u32) -> bool {
        let state = self.get(&format!("/api/2.0/sql/warehouses/{}", self.warehouse), &[]).await.unwrap_or(Value::Null);
        match state["state"].as_str() {
            Some("STARTING" | "STOPPING") => true,
            Some("STOPPED") => tries < 3,
            _ => false,
        }
    }

    async fn attempt(&self, body: &Value, patience: Option<Duration>, tries: u32) -> Result<Outcome> {
        let tok = self.bearer().await?;
        let work = Arc::new(self.allowance.begin()?);
        // Sent on its own: whoever waits may go away before Databricks has said how the statement
        // is called, and it has to be cancelled then too.
        let mut running = Running { http: self.http.clone(), at: format!("{}/api/2.0/sql/statements/", self.host), token: tok, id: None };
        let (tell, told) = tokio::sync::oneshot::channel();
        let sent = self.http.post(&running.at).bearer_auth(&running.token).json(body).send();
        let (http, at, token, counts) = (running.http.clone(), running.at.clone(), running.token.clone(), work.clone());
        tokio::spawn(async move {
            let answer: reqwest::Result<(u16, Value)> = async {
                let r = sent.await?;
                let status = r.status().as_u16();
                // A gateway does not answer in JSON.
                Ok((status, serde_json::from_slice(&r.bytes().await?).unwrap_or(Value::Null)))
            }
            .await;
            if let Err(Ok((_, v))) = tell.send(answer) {
                drop(Running { id: still_running(&v), http, at, token });
            }
            drop(counts);
        });
        let (status, mut v) = told.await.map_err(|_| anyhow!("the statement was not sent"))??;
        running.id = still_running(&v);
        let id = v["statement_id"].as_str().unwrap_or_default().to_string();
        while matches!(v["status"]["state"].as_str(), Some("PENDING") | Some("RUNNING")) {
            work.check()?;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let (status, now) = self.answer(&format!("/api/2.0/sql/statements/{id}"), &[]).await?;
            // It goes on, though nobody can say how far it is.
            if away(status.as_u16()) {
                continue;
            }
            if !status.is_success() {
                bail!("Databricks returned {status} for a running statement: {}", now["message"].as_str().unwrap_or(""));
            }
            v = now;
        }
        // It has ended, one way or the other.
        running.id = None;
        drop(work);
        if v["status"]["state"] == "CANCELED"
            && let Some(p) = patience
        {
            bail!("stopped after {} seconds", p.as_secs());
        }
        if v["status"]["state"] != "SUCCEEDED" {
            let why = v["status"]["error"]["message"].as_str().or(v["message"].as_str()).map_or_else(|| format!("no reason given (HTTP {status})"), str::to_string);
            if why.to_ascii_lowercase().contains("inline byte limit") || why.contains("EXTERNAL_LINKS") {
                return Ok(Outcome::Large);
            }
            let code = v["status"]["error"]["error_code"].as_str().or(v["error_code"].as_str()).unwrap_or_default();
            // Without a state it was refused before it ran. A refusal of the sign-in stays one.
            let refused = v["status"]["state"].is_null() && !matches!(status, 401 | 403);
            if ["TEMPORARILY_UNAVAILABLE", "WORKSPACE_TEMPORARILY_UNAVAILABLE", "SERVICE_UNDER_MAINTENANCE"].contains(&code) || refused && (matches!(status, 429 | 503) || self.waking(tries).await) {
                return Ok(Outcome::NotReady(why));
            }
            bail!("Databricks statement failed: {why}");
        }
        let cols: Vec<(String, String)> = v["manifest"]["schema"]["columns"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|c| (c["name"].as_str().unwrap_or_default().to_string(), c["type_name"].as_str().unwrap_or("STRING").to_string()))
            .collect();
        if v["manifest"]["truncated"] == true {
            bail!("Databricks sent only a part of the answer");
        }
        let (rows, next) = self.part(&v["result"]).await?;
        Ok(Outcome::Done(Answer { columns: cols, rows, next }))
    }

    /// Marks the measures of a metric view. The catalog API does not document which columns
    /// those are; the description does.
    async fn mark_measures(&self, t: &mut TableMeta) -> Result<()> {
        let b = SqlBuilder::new(Dialect::Databricks);
        let name = [&t.table.catalog, &t.table.schema, &t.table.table].map(|p| b.ident(p)).join(".");
        let (_, rows) = self.run(&format!("DESCRIBE TABLE EXTENDED {name} AS JSON"), &[], None).await?;
        let text = rows.into_iter().flatten().flatten().next().ok_or_else(|| anyhow!("no description of {name}"))?;
        let described: Value = serde_json::from_str(&text)?;
        for d in described["columns"].as_array().into_iter().flatten().filter(|d| d["is_measure"] == true) {
            let Some(c) = t.columns.iter_mut().find(|c| Some(c.name.as_str()) == d["name"].as_str()) else { continue };
            let kind = d["type"]["name"].as_str().unwrap_or("string");
            let size = match (d["type"]["precision"].as_i64(), d["type"]["scale"].as_i64()) {
                (Some(p), Some(s)) => format!("({p},{s})"),
                _ => String::new(),
            };
            c.data_type = format!("{kind}{size} measure");
            c.tags = vec![format!("dbx_type:{}", kind.to_ascii_uppercase()), MEASURE.to_string()];
        }
        Ok(())
    }

    /// Reads Unity Catalog, which costs nothing. The measures of metric views in `known` are taken
    /// from there, as the warehouse would have to say them again.
    async fn read_catalog(&self, known: Option<&SourceMeta>) -> Result<SourceMeta> {
        let wanted: Vec<String> = self.cfg.settings.get("catalogs").map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
        let catalogs = self.paged("/api/2.1/unity-catalog/catalogs", "catalogs", &[]).await?;
        let mut tables = vec![];
        let mut lineage = vec![];
        for c in catalogs {
            let cname = c["name"].as_str().unwrap_or_default().to_string();
            if (!wanted.is_empty() && !wanted.contains(&cname)) || cname == "system" || cname == "samples" && wanted.is_empty() {
                continue;
            }
            for s in self.paged("/api/2.1/unity-catalog/schemas", "schemas", &[("catalog_name", &cname)]).await? {
                let sname = s["name"].as_str().unwrap_or_default().to_string();
                if sname == "information_schema" || (!self.cfg.schemas.is_empty() && !self.cfg.schemas.contains(&sname)) {
                    continue;
                }
                for t in self.paged("/api/2.1/unity-catalog/tables", "tables", &[("catalog_name", &cname), ("schema_name", &sname)]).await? {
                    let tname = t["name"].as_str().unwrap_or_default();
                    let tref = TableRef::new(&self.cfg.id, &cname, &sname, tname);
                    let mut pk = vec![];
                    let mut fks = vec![];
                    let mut constraints = vec![];
                    for k in t["table_constraints"].as_array().cloned().unwrap_or_default() {
                        if let Some(p) = k.get("primary_key_constraint") {
                            pk = p["child_columns"].as_array().cloned().unwrap_or_default().iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
                            constraints.push(format!("{}: PRIMARY KEY ({})", p["name"].as_str().unwrap_or(""), pk.join(", ")));
                        }
                        if let Some(f) = k.get("foreign_key_constraint") {
                            let parent: Vec<&str> = f["parent_table"].as_str().unwrap_or("").split('.').collect();
                            if parent.len() == 3 {
                                let cols: Vec<String> = f["child_columns"].as_array().cloned().unwrap_or_default().iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
                                let pcols: Vec<String> = f["parent_columns"].as_array().cloned().unwrap_or_default().iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
                                constraints.push(format!("{}: FOREIGN KEY ({}) REFERENCES {}", f["name"].as_str().unwrap_or(""), cols.join(", "), f["parent_table"].as_str().unwrap_or("")));
                                fks.push(ForeignKey {
                                    name: f["name"].as_str().unwrap_or("").into(),
                                    columns: cols,
                                    references: TableRef::new(&self.cfg.id, parent[0], parent[1], parent[2]),
                                    referenced_columns: pcols,
                                });
                            }
                        }
                    }
                    let columns = t["columns"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .map(|c| ColumnMeta {
                            name: c["name"].as_str().unwrap_or_default().into(),
                            data_type: c["type_text"].as_str().or(c["type_name"].as_str()).unwrap_or("string").to_string(),
                            nullable: c["nullable"].as_bool().unwrap_or(true),
                            ordinal: c["position"].as_i64().unwrap_or(0) as i32 + 1,
                            comment: c["comment"].as_str().map(str::to_string),
                            distinct_estimate: None,
                            tags: vec![format!("dbx_type:{}", c["type_name"].as_str().unwrap_or("STRING"))],
                        })
                        .collect();
                    let full = t["full_name"].as_str().map(str::to_string).unwrap_or_else(|| format!("{cname}.{sname}.{tname}"));
                    if let Ok(l) = self.get("/api/2.0/lineage-tracking/table-lineage", &[("table_name", &full), ("include_entity_lineage", "false")]).await {
                        for u in l["upstreams"].as_array().cloned().unwrap_or_default() {
                            let ti = &u["tableInfo"];
                            if let (Some(c2), Some(s2), Some(n2)) = (ti["catalog_name"].as_str(), ti["schema_name"].as_str(), ti["name"].as_str()) {
                                lineage.push(LineageEdge { upstream: TableRef::new(&self.cfg.id, c2, s2, n2), downstream: tref.clone() });
                            }
                        }
                    }
                    let mut table = TableMeta {
                        table: tref,
                        native_id: format!("unity-catalog:{}:{}", full, t["table_id"].as_str().unwrap_or("")),
                        kind: t["table_type"].as_str().unwrap_or("TABLE").to_string(),
                        comment: t["comment"].as_str().map(str::to_string),
                        row_estimate: t["properties"]["spark.sql.statistics.numRows"].as_str().and_then(|s| s.parse().ok()),
                        columns,
                        primary_key: pk,
                        foreign_keys: fks,
                        constraints,
                        tags: t["data_source_format"].as_str().map(|f| vec![format!("format:{f}")]).unwrap_or_default(),
                    };
                    // Asks the warehouse, so only for what is used. Without an answer the view
                    // stays listed, and its page says what is missing.
                    if table.is_metric_view()
                        && self.cfg.selects_table(&table.table)
                        && !known.is_some_and(|k| same_measures(k, &mut table))
                        && let Err(e) = self.mark_measures(&mut table).await
                    {
                        tracing::warn!("measures of {full}: {e:#}");
                    }
                    tables.push(table);
                }
            }
        }
        let meta =
            SourceMeta { id: self.cfg.id.clone(), kind: SourceKind::Databricks, title: self.cfg.title.clone(), description: Some(format!("Databricks workspace {}", self.host)), tables, lineage };
        *self.meta.write().await = Some(meta.clone());
        Ok(meta)
    }

    async fn meta(&self) -> Result<SourceMeta> {
        if let Some(m) = self.meta.read().await.clone() {
            return Ok(m);
        }
        self.discover().await
    }
}

/// Takes over which columns are measures, if the metric view still has the same columns.
fn same_measures(known: &SourceMeta, t: &mut TableMeta) -> bool {
    let Some(old) = known.tables.iter().find(|o| o.table == t.table && o.native_id == t.native_id) else { return false };
    if !old.columns.iter().any(|c| c.is_measure()) || !old.columns.iter().map(|c| &c.name).eq(t.columns.iter().map(|c| &c.name)) {
        return false;
    }
    for (c, o) in t.columns.iter_mut().zip(&old.columns).filter(|(_, o)| o.is_measure()) {
        (c.data_type, c.tags) = (o.data_type.clone(), o.tags.clone());
    }
    true
}

fn dbx_type(t: &str) -> DataType {
    match t.to_ascii_uppercase().as_str() {
        "INT" | "LONG" | "SHORT" | "BYTE" | "BIGINT" | "INTEGER" | "SMALLINT" | "TINYINT" => DataType::Int64,
        "DOUBLE" | "FLOAT" | "DECIMAL" | "REAL" => DataType::Float64,
        "BOOLEAN" => DataType::Boolean,
        "DATE" => DataType::Date32,
        "TIMESTAMP" | "TIMESTAMP_LTZ" => DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
        _ => DataType::Utf8,
    }
}

#[async_trait]
impl SourceAdapter for DatabricksSource {
    fn config(&self) -> &SourceConfig {
        &self.cfg
    }

    async fn resume(&self, known: SourceMeta) -> Result<SourceMeta> {
        self.read_catalog(Some(&known)).await
    }

    async fn remember(&self, known: SourceMeta) {
        *self.meta.write().await = Some(known);
    }

    async fn discover(&self) -> Result<SourceMeta> {
        self.read_catalog(None).await
    }

    async fn distinct_values(&self, col: &ColumnRef, limit: i64) -> Result<ValueSample> {
        let b = SqlBuilder::new(Dialect::Databricks);
        let tbl = format!("{}.{}.{}", b.ident(&col.table.catalog), b.ident(&col.table.schema), b.ident(&col.table.table));
        let c = b.ident(&col.column);
        let metric_view = self.meta.read().await.as_ref().is_some_and(|m| m.tables.iter().any(|t| t.table == col.table && t.is_metric_view()));
        // A metric view has no rows to count: 0 stands for unknown.
        let (n, by) = if metric_view { ("0", c.as_str()) } else { ("count(*)", "1") };
        // LIMIT takes an INT; number parameters are sent as BIGINT, which Databricks refuses here.
        let sql = format!("SELECT CAST({c} AS STRING) AS v, {n} AS n FROM {tbl} WHERE {c} IS NOT NULL GROUP BY {by} ORDER BY 2 DESC, 1 LIMIT {}", limit + 1);
        let (_, rows) = self.execute(&sql, &[]).await?;
        let truncated = rows.len() as i64 > limit;
        let values = rows.into_iter().take(limit as usize).filter_map(|r| Some((r.first()?.clone()?, r.get(1)?.as_ref()?.parse().ok()?))).collect::<Vec<_>>();
        let n = values.len() as i64;
        Ok(ValueSample { column: col.clone(), values, truncated, distinct_total: if truncated { None } else { Some(n) } })
    }

    async fn pairs(&self, key: &ColumnRef, name: &ColumnRef, limit: i64) -> Result<Option<Pairs>> {
        let b = SqlBuilder::new(Dialect::Databricks);
        let tbl = format!("{}.{}.{}", b.ident(&key.table.catalog), b.ident(&key.table.schema), b.ident(&key.table.table));
        let (k, n) = (b.ident(&key.column), b.ident(&name.column));
        let sql = format!("SELECT CAST({k} AS STRING) AS k, CAST({n} AS STRING) AS v, count(*) AS n FROM {tbl} WHERE {k} IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2 LIMIT {}", limit + 1);
        let (_, rows) = self.execute(&sql, &[]).await?;
        let truncated = rows.len() as i64 > limit;
        let values = rows.into_iter().take(limit as usize).filter_map(|r| Some((r.first()?.clone()?, r.get(1)?.clone(), r.get(2)?.as_ref()?.parse().ok()?))).collect();
        Ok(Some(Pairs { values, truncated }))
    }

    async fn marks(&self, table: &TableRef, columns: &[Pick], look: &Look) -> Result<Option<Seen>> {
        let sql = marks::marks_sql(Dialect::Databricks, &[&table.catalog, &table.schema, &table.table], columns, look);
        assert_read_only(&sql, &DatabricksDialect {})?;
        // The warehouse stops by itself: it is paid for as long as it works.
        let (_, rows) = self.run(&sql, &[], Some(crate::limits::look()).filter(|l| l.as_secs() <= 50)).await?;
        marks::read_marks_text(columns.len(), rows).map(Some)
    }

    async fn table_provider(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        Ok(Arc::new(self.table(t, log).await?))
    }

    /// Delta keeps earlier versions for as long as the workspace says, 7 days without a setting.
    async fn table_at(&self, t: &TableRef, when: When, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        let table = self.table(t, log).await?;
        if table.metric_view {
            bail!("{} is a metric view and has no earlier states", t.sql_name());
        }
        // How many rows there were is not known.
        Ok(Arc::new(DatabricksTable { when: Some(when), rows: None, ..table }))
    }

    async fn permissions(&self) -> Result<PermissionReport> {
        let m = self.meta().await?;
        // Asking for each of thousands of tables would take minutes at every connection. What is
        // granted on a schema or its catalog holds for all of its tables.
        const TABLES: usize = 50;
        let schemas: std::collections::BTreeSet<String> = m.tables.iter().map(|t| format!("{}.{}", t.table.catalog, t.table.schema)).collect();
        let tables = m.tables.iter().take(TABLES).map(|t| format!("{}.{}.{}", t.table.catalog, t.table.schema, t.table.table));
        let asked: Vec<(&'static str, String)> = schemas.into_iter().map(|s| ("schema", s)).chain(tables.map(|t| ("table", t))).collect();
        let mut found = vec![];
        for some in asked.chunks(8) {
            found.extend(futures::future::join_all(some.iter().map(|(kind, full)| self.may_write(kind, full))).await);
        }
        let rest = m.tables.len().saturating_sub(TABLES);
        let checked = if rest > 0 {
            format!("Unity Catalog privileges are checked for all schemas and for {TABLES} tables, not one by one for the other {rest}.")
        } else {
            "Unity Catalog privileges are checked.".into()
        };
        Ok(PermissionReport {
            read_only_enforced: true,
            mechanism: format!("Only generated SELECT and DESCRIBE statements are sent to the SQL warehouse. {checked}"),
            warnings: found.into_iter().flatten().collect(),
        })
    }

    async fn ping(&self) -> Result<String> {
        let (_, rows) = self.execute("SELECT current_version().dbsql_version AS v", &[]).await?;
        Ok(rows.first().and_then(|r| r.first().cloned().flatten()).unwrap_or_else(|| "connected".into()))
    }
}

impl DatabricksSource {
    async fn table(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<DatabricksTable> {
        let m = self.meta().await?;
        let tm = m.tables.iter().find(|x| x.table.schema == t.schema && x.table.table == t.table).ok_or_else(|| anyhow!("table {} not found", t.sql_name()))?;
        let types: Vec<String> = tm.columns.iter().map(|c| c.tags.iter().find_map(|t| t.strip_prefix("dbx_type:")).unwrap_or("STRING").to_string()).collect();
        let schema = Arc::new(Schema::new(
            tm.columns
                .iter()
                .zip(&types)
                .map(|(c, t)| {
                    let f = Field::new(&c.name, dbx_type(t), true);
                    if c.is_measure() { f.with_metadata([(MEASURE.to_string(), String::new())].into()) } else { f }
                })
                .collect::<Vec<_>>(),
        ));
        Ok(DatabricksTable {
            when: None,
            client: DbxClient { inner: Arc::new(self.clone_handle()) },
            catalog: tm.table.catalog.clone(),
            schema_name: t.schema.clone(),
            table: t.table.clone(),
            schema,
            metric_view: tm.is_metric_view(),
            rows: tm.row_estimate.and_then(|n| usize::try_from(n).ok()).filter(|n| *n > 0),
            log,
        })
    }

    /// What the principal could change in a schema or table, in words.
    async fn may_write(&self, kind: &str, full: &str) -> Option<String> {
        let p = self.get(&format!("/api/2.1/unity-catalog/effective-permissions/{kind}/{full}"), &[]).await.ok()?;
        let held: std::collections::BTreeSet<&str> =
            p["privilege_assignments"].as_array()?.iter().flat_map(|a| a["privileges"].as_array().into_iter().flatten()).filter_map(|x| x["privilege"].as_str()).collect();
        held.iter()
            .any(|p| ["MODIFY", "ALL_PRIVILEGES", "ALL PRIVILEGES"].contains(p))
            .then(|| format!("{full}: the principal holds {}; grant SELECT only", held.into_iter().collect::<Vec<_>>().join(", ")))
    }

    fn clone_handle(&self) -> DatabricksSource {
        DatabricksSource {
            cfg: self.cfg.clone(),
            host: self.host.clone(),
            warehouse: self.warehouse.clone(),
            auth: self.auth.clone(),
            http: self.http.clone(),
            allowance: self.allowance.clone(),
            token: tokio::sync::Mutex::new(None),
            meta: tokio::sync::RwLock::new(None),
        }
    }
}

#[derive(Clone)]
pub struct DatabricksTable {
    client: DbxClient,
    catalog: String,
    schema_name: String,
    table: String,
    schema: SchemaRef,
    /// Its measures are fields marked with [`MEASURE`].
    pub metric_view: bool,
    /// Which state of it, if not the one of now.
    when: Option<When>,
    /// About how many there are.
    rows: Option<usize>,
    log: Arc<QueryLog>,
}

/// The measures of a metric view for one set of groups: what the source calculates for
/// `SELECT groups, MEASURE(...) ... WHERE ... GROUP BY groups`.
#[derive(Clone, Debug)]
pub struct Measured {
    pub table: DatabricksTable,
    pub groups: Vec<String>,
    /// Each measure with the condition of its own `FILTER (WHERE ...)`.
    pub measures: Vec<(String, Option<Expr>)>,
    pub wheres: Vec<Expr>,
    schema: SchemaRef,
}

impl Measured {
    pub fn new(table: DatabricksTable, groups: Vec<String>, measures: Vec<(String, Option<Expr>)>, wheres: Vec<Expr>) -> Result<Self> {
        let mut b = SqlBuilder::new(Dialect::Databricks);
        for e in wheres.iter().chain(measures.iter().filter_map(|m| m.1.as_ref())) {
            if b.expr(e).is_none() {
                bail!("a metric view cannot be filtered by {e}: compare its columns with plain values");
            }
        }
        let field = |name: &str| Ok(table.schema.field_with_name(name)?.clone().with_metadata(Default::default()));
        let mut fields = groups.iter().map(|g| field(g)).collect::<Result<Vec<Field>>>()?;
        for (i, (m, _)) in measures.iter().enumerate() {
            fields.push(field(m)?.with_name(format!("measure_{i}")).with_metadata([(CALCULATED.to_string(), String::new())].into()));
        }
        Ok(Measured { table, groups, measures, wheres, schema: Arc::new(Schema::new(fields)) })
    }
}

/// Marks a field that repeats no column of the source.
pub const CALCULATED: &str = "calculated";

#[async_trait]
impl TableProvider for Measured {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }
    fn table_type(&self) -> TableType {
        TableType::View
    }
    async fn scan(&self, _s: &dyn Session, projection: Option<&Vec<usize>>, _f: &[Expr], limit: Option<usize>) -> datafusion::error::Result<Arc<dyn ExecutionPlan>> {
        let idx: Vec<usize> = projection.cloned().unwrap_or_else(|| (0..self.schema.fields().len()).collect());
        let mut b = SqlBuilder::new(Dialect::Databricks);
        let not_sent = || DataFusionError::Plan("this condition cannot be sent to the metric view".into());
        let mut cols = vec![];
        for &i in &idx {
            let f = self.schema.field(i);
            let value = match self.groups.get(i) {
                Some(g) => b.ident(g),
                None => {
                    let (m, filter) = &self.measures[i - self.groups.len()];
                    let own = match filter {
                        Some(e) => format!(" FILTER (WHERE {})", b.expr(e).ok_or_else(not_sent)?),
                        None => String::new(),
                    };
                    format!("MEASURE({}){own}", b.ident(m))
                }
            };
            cols.push(typed(&b, f, value));
        }
        let wheres = self.wheres.iter().map(|e| b.expr(e).ok_or_else(not_sent)).collect::<datafusion::error::Result<Vec<_>>>()?;
        let groups: Vec<String> = self.groups.iter().map(|g| b.ident(g)).collect();
        let pushed = self.wheres.iter().map(|e| e.to_string()).collect();
        // Every group counts, also one the query does not show.
        let given = Conditions { wheres, params: b.params, pushed };
        let scan = Scan::new(self.table.clone(), Arc::new(self.schema.project(&idx)?), cols, self.table.from(), given, limit);
        Ok(Arc::new(scan.grouped(groups, true)))
    }
}

/// Reads a value as the type its field has.
fn typed(b: &SqlBuilder, f: &Field, value: String) -> String {
    let name = b.ident(f.name());
    match f.data_type() {
        DataType::Utf8 => format!("CAST({value} AS STRING) AS {name}"),
        _ if value == name => name,
        _ => format!("{value} AS {name}"),
    }
}

impl std::fmt::Debug for DatabricksTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DatabricksTable({}.{}.{})", self.catalog, self.schema_name, self.table)
    }
}

#[async_trait]
impl TableProvider for DatabricksTable {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }
    fn table_type(&self) -> TableType {
        TableType::Base
    }
    fn supports_filters_pushdown(&self, filters: &[&Expr]) -> datafusion::error::Result<Vec<TableProviderFilterPushDown>> {
        Ok(filters.iter().map(|f| if SqlBuilder::new(Dialect::Databricks).expr(f).is_some() { TableProviderFilterPushDown::Exact } else { TableProviderFilterPushDown::Unsupported }).collect())
    }
    async fn scan(&self, _s: &dyn Session, projection: Option<&Vec<usize>>, filters: &[Expr], limit: Option<usize>) -> datafusion::error::Result<Arc<dyn ExecutionPlan>> {
        let idx: Vec<usize> = projection.cloned().unwrap_or_else(|| (0..self.schema.fields().len()).collect());
        let schema = Arc::new(self.schema.project(&idx)?);
        let mut b = SqlBuilder::new(Dialect::Databricks);
        let cols: Vec<String> = idx.iter().map(|&i| self.schema.field(i)).map(|f| typed(&b, f, b.ident(f.name()))).collect();
        let mut wheres = vec![];
        let mut pushed = vec![];
        for f in filters {
            if let Some(s) = b.expr(f) {
                wheres.push(s);
                pushed.push(f.to_string());
            }
        }
        // The rows of a metric view are the combinations of the columns a query names.
        let groups = if self.metric_view { idx.iter().map(|&i| b.ident(self.schema.field(i).name())).collect() } else { vec![] };
        if self.metric_view && groups.is_empty() {
            return Err(DataFusionError::Plan(format!("{} is a metric view and has no rows to count: use one of its measures, such as MEASURE(name)", self.table)));
        }
        let given = Conditions { wheres, params: b.params, pushed };
        let scan = Scan::new(self.clone(), schema, cols, self.from(), given, limit);
        Ok(Arc::new(scan.grouped(groups, false)))
    }
}

/// Writes what a grouping needs.
struct Asks<'a> {
    table: &'a DatabricksTable,
    b: SqlBuilder,
}

impl Write for Asks<'_> {
    fn dialect(&self) -> Dialect {
        Dialect::Databricks
    }
    fn number(&self, column: &str) -> Option<(bool, String)> {
        let q = self.b.ident(column);
        match self.table.schema.field_with_name(column).ok()?.data_type() {
            DataType::Int64 => Some((false, q)),
            DataType::Float64 => Some((true, format!("CAST({q} AS DOUBLE)"))),
            _ => None,
        }
    }
    fn condition(&mut self, e: &Expr) -> Option<String> {
        self.b.expr(e)
    }
}

impl DatabricksTable {
    fn from(&self) -> String {
        let name = [&self.catalog, &self.schema_name, &self.table].map(|p| SqlBuilder::new(Dialect::Databricks).ident(p)).join(".");
        match self.when {
            None => name,
            Some(When::Version(v)) => format!("{name} VERSION AS OF {v}"),
            Some(When::Time(t)) => format!("{name} TIMESTAMP AS OF '{}'", t.format("%Y-%m-%dT%H:%M:%S%.6fZ")),
        }
    }

    /// Groups and sums that the warehouse works out as DataFusion would; see [`super::grouped`].
    pub fn grouped(&self, g: &Grouping) -> Option<Arc<dyn TableProvider>> {
        if self.metric_view {
            return None;
        }
        // As it is read: what has no type of its own here is text.
        let read = |name: &str| -> Option<(DataType, String)> {
            let (is, q) = (self.schema.field_with_name(name).ok()?.data_type().clone(), SqlBuilder::new(Dialect::Databricks).ident(name));
            let sql = if is == DataType::Utf8 { format!("CAST({q} AS STRING)") } else { q };
            Some((is, sql))
        };
        let (mut keys, mut plain, mut columns) = (vec![], vec![], vec![]);
        for (i, g) in g.groups.iter().enumerate() {
            let (is, sql) = read(&g.column).filter(|(is, _)| *is != DataType::Float64)?;
            let (is, sql) = match g.part {
                None => {
                    plain.push((format!("g{i}"), g.column.clone()));
                    (is, sql)
                }
                Some(p) => {
                    let day = match is {
                        DataType::Date32 => sql,
                        // The day in UTC, whatever time zone the warehouse shows its times in.
                        DataType::Timestamp(..) => format!("DATE_FROM_UNIX_DATE(CAST(FLOOR(UNIX_SECONDS({sql}) / 86400) AS INT))"),
                        _ => return None,
                    };
                    (if matches!(p, Part::Start(_)) { DataType::Date32 } else { DataType::Int64 }, p.write(&day, Dialect::Databricks)?)
                }
            };
            keys.push(sql.clone());
            columns.push((is, sql));
        }
        let mut w = Asks { table: self, b: SqlBuilder::new(Dialect::Databricks) };
        for s in &g.sums {
            let only = match &s.only {
                Some(e) => Some(w.condition(e)?),
                None => None,
            };
            let when = |x: String| only.as_ref().map_or(x.clone(), |c| format!("CASE WHEN {c} THEN {x} END"));
            columns.push(match &s.of {
                Of::Rows => (DataType::Int64, if only.is_some() { format!("COUNT({})", when("1".into())) } else { "COUNT(*)".into() }),
                Of::Number(t) => {
                    let (float, x) = t.write(&mut w)?;
                    match s.what {
                        What::Sum => (if float { DataType::Float64 } else { DataType::Int64 }, format!("SUM({})", when(x))),
                        What::Avg => (DataType::Float64, format!("AVG(CAST({} AS DOUBLE))", when(x))),
                        What::Count => (DataType::Int64, format!("COUNT({})", when(x))),
                        _ => return None,
                    }
                }
                Of::Column(name) => {
                    let (is, sql) = read(name)?;
                    match (s.what, &is) {
                        (What::Count, DataType::Float64) if s.distinct => return None,
                        (What::Count, _) if s.distinct => (DataType::Int64, format!("COUNT(DISTINCT {})", when(sql))),
                        (What::Count, _) => (DataType::Int64, format!("COUNT({})", when(w.b.ident(name)))),
                        (What::Sum, DataType::Int64 | DataType::Float64) => (is, format!("SUM({})", when(sql))),
                        (What::Avg, DataType::Int64 | DataType::Float64) => (DataType::Float64, format!("AVG(CAST({} AS DOUBLE))", when(sql))),
                        (What::Min, i) if *i != DataType::Boolean => (is, format!("MIN({})", when(sql))),
                        (What::Max, i) if *i != DataType::Boolean => (is, format!("MAX({})", when(sql))),
                        _ => return None,
                    }
                }
            });
        }
        let bound = !w.b.params.is_empty();
        let wheres = g.wheres.iter().map(|f| w.condition(f)).collect::<Option<Vec<_>>>()?;
        let schema = Arc::new(Schema::new(g.names().into_iter().zip(&columns).map(|(n, (is, _))| Field::new(n, is.clone(), true)).collect::<Vec<_>>()));
        let given = Conditions { wheres, params: w.b.params, pushed: g.wheres.iter().map(|f| f.to_string()).collect() };
        Some(Arc::new(Grouped { source: DatabricksTable { rows: None, ..self.clone() }, schema, columns: columns.into_iter().map(|c| c.1).collect(), from: self.from(), keys, plain, bound, given }))
    }
}

impl Remote for DatabricksTable {
    const NAME: &'static str = "DatabricksScanExec";
    fn dialect(&self) -> Dialect {
        Dialect::Databricks
    }
    /// An answer is read by the types of its schema.
    fn pick(&self, _columns: &[usize]) -> Self {
        self.clone()
    }
    fn read(scan: Scan<Self>) -> impl Stream<Item = datafusion::error::Result<RecordBatch>> + Send + 'static {
        let outside = |e: anyhow::Error| DataFusionError::External(e.into());
        async_stream::try_stream! {
            let scan = { let t = scan.source.clone(); scan.bounded(&t.log, &t.client.inner.cfg.id) };
            let client = &scan.source.client.inner;
            scan.wait().await;
            let mut b = SqlBuilder::new(Dialect::Databricks);
            b.params = scan.given.params.clone();
            b.names = scan.keys.clone();
            let (wheres, join_filter) = scan.joined(|d| b.physical(d));
            let counted = scan.counted();
            let sql = scan.statement(&wheres, counted);
            assert_read_only(&sql, &DatabricksDialect {}).map_err(outside)?;
            let mut call = Recorded::new(scan.source.log.clone(), scan.call(&client.cfg.id, &sql, &b.params, join_filter));
            // About how much it is, where that is known: twenty characters for a value.
            let large = !counted && scan.groups.is_empty() && !scan.calculated && scan.limit.or(scan.source.rows.filter(|_| wheres.is_empty())).is_some_and(|n| n.saturating_mul(scan.schema.fields().len().max(1) * 20) > INLINE);
            let Answer { rows, mut next, .. } = client.open(&sql, &b.params, None, large).await.map_err(outside)?;
            call.add(rows.len())?;
            if counted {
                let n: usize = rows.first().and_then(|r| r.first()?.as_ref()?.parse().ok()).ok_or_else(|| DataFusionError::External("Databricks did not say how many rows there are".into()))?;
                yield scan.number(n)?;
                return;
            }
            yield json_rows_to_batch(&scan.schema, rows)?;
            // The next part is fetched when somebody wants it.
            while let Some(link) = next {
                let (rows, then) = client.part(&client.get(&link, &[]).await.map_err(outside)?).await.map_err(outside)?;
                next = then;
                call.add(rows.len())?;
                if !rows.is_empty() {
                    yield json_rows_to_batch(&scan.schema, rows)?;
                }
            }
        }
    }
}

pub fn json_rows_to_batch(schema: &SchemaRef, rows: Vec<Vec<Option<String>>>) -> datafusion::error::Result<RecordBatch> {
    let mut cols: Vec<ArrayRef> = vec![];
    for (i, f) in schema.fields().iter().enumerate() {
        let vals = rows.iter().map(|r| r.get(i).cloned().flatten());
        let a: ArrayRef = match f.data_type() {
            DataType::Int64 => Arc::new(Int64Array::from_iter(vals.map(|v| v.and_then(|s| s.parse().ok())))),
            DataType::Float64 => Arc::new(Float64Array::from_iter(vals.map(|v| v.and_then(|s| s.parse().ok())))),
            DataType::Boolean => Arc::new(BooleanArray::from_iter(vals.map(|v| v.map(|s| s == "true")))),
            DataType::Date32 => Arc::new(Date32Array::from_iter(vals.map(|v| v.and_then(|s| chrono::NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()).map(|d| d.to_epoch_days())))),
            DataType::Timestamp(_, _) => Arc::new(
                TimestampMicrosecondArray::from_iter(vals.map(|v| {
                    v.and_then(|s| {
                        chrono::DateTime::parse_from_rfc3339(&s)
                            .ok()
                            .map(|d| d.timestamp_micros())
                            .or_else(|| chrono::NaiveDateTime::parse_from_str(&s, "%Y-%m-%dT%H:%M:%S%.f").ok().map(|d| d.and_utc().timestamp_micros()))
                    })
                }))
                .with_timezone("UTC"),
            ),
            _ => Arc::new(StringArray::from_iter(vals)),
        };
        cols.push(a);
    }
    if cols.is_empty() {
        return only_rows(schema, rows.len());
    }
    RecordBatch::try_new(schema.clone(), cols).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Answers one request with `reply` and returns the body that was sent.
    async fn warehouse(listener: tokio::net::TcpListener, reply: Value) -> Value {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut got = vec![];
        let body = loop {
            let mut buf = [0; 4096];
            let n = s.read(&mut buf).await.unwrap();
            got.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&got);
            if let Some(v) = text.split_once("\r\n\r\n").and_then(|(_, b)| serde_json::from_str(b).ok()) {
                break v;
            }
            assert!(n > 0, "incomplete request: {text}");
        };
        let reply = reply.to_string();
        s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len()).as_bytes()).await.unwrap();
        body
    }

    #[tokio::test]
    async fn codes_come_with_their_names() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg: SourceConfig = serde_json::from_value(json!({
            "id": "dbx", "kind": "databricks", "title": "Databricks", "domain": "shared",
            "settings": {"host": format!("http://{}", listener.local_addr().unwrap()), "warehouse_id": "w"},
        }))
        .unwrap();
        let source = DatabricksSource::new(cfg.clone(), SourceSecrets { values: [("token".to_string(), "test".to_string())].into() }, Allowance::new(Default::default(), &cfg).unwrap()).unwrap();
        let reply = json!({"statement_id": "1", "status": {"state": "SUCCEEDED"},
            "manifest": {"schema": {"columns": [{"name": "k", "type_name": "STRING"}, {"name": "v", "type_name": "STRING"}, {"name": "n", "type_name": "LONG"}]}},
            "result": {"data_array": [["1", "Beverages", "12"], ["2", null, "1"], ["3", "Seafood", "4"]]}});
        let table = TableRef::new("dbx", "main", "gold", "dim_product");
        let (key, name) = (ColumnRef::new(table.clone(), "categoryID"), ColumnRef::new(table, "categoryName"));
        let (sent, pairs) = tokio::join!(warehouse(listener, reply), source.pairs(&key, &name, 2));
        assert_eq!(
            sent["statement"],
            "SELECT CAST(`categoryID` AS STRING) AS k, CAST(`categoryName` AS STRING) AS v, count(*) AS n FROM `main`.`gold`.`dim_product` WHERE `categoryID` IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2 LIMIT 3"
        );
        let pairs = pairs.unwrap().unwrap();
        assert_eq!(pairs.values, [("1".to_string(), Some("Beverages".to_string()), 12), ("2".to_string(), None, 1)]);
        assert!(pairs.truncated);
    }

    #[tokio::test]
    async fn distinct_values_send_a_limit_databricks_accepts() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg: SourceConfig = serde_json::from_value(json!({
            "id": "dbx", "kind": "databricks", "title": "Databricks", "domain": "shared",
            "settings": {"host": format!("http://{}", listener.local_addr().unwrap()), "warehouse_id": "w"},
        }))
        .unwrap();
        let secrets = SourceSecrets { values: [("token".to_string(), "test".to_string())].into() };
        let source = DatabricksSource::new(cfg.clone(), secrets, Allowance::new(Default::default(), &cfg).unwrap()).unwrap();
        let reply = json!({"statement_id": "1", "status": {"state": "SUCCEEDED"},
            "manifest": {"schema": {"columns": [{"name": "v", "type_name": "STRING"}, {"name": "n", "type_name": "LONG"}]}},
            "result": {"data_array": [["DE", "3"], ["FR", "2"], ["US", "1"]]}});
        let column = ColumnRef { table: TableRef::new("dbx", "main", "sales", "orders"), column: "country".into() };
        let (sent, sample) = tokio::join!(warehouse(listener, reply), source.distinct_values(&column, 2));
        // A BIGINT parameter in LIMIT is refused: INVALID_LIMIT_LIKE_EXPRESSION.DATA_TYPE.
        assert!(sent["statement"].as_str().unwrap().ends_with(" LIMIT 3"), "{sent}");
        assert_eq!(sent["parameters"], json!([]));
        let sample = sample.unwrap();
        assert_eq!(sample.values, [("DE".to_string(), 3), ("FR".to_string(), 2)]);
        assert!(sample.truncated);
    }
}
