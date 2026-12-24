//! Snowflake adapter.
//!
//! * Everything goes through the SQL API over HTTPS: a statement is sent, waited for, and its
//!   answer is fetched part by part. Values are bound, never written into the statement.
//! * Discovery reads one database: `INFORMATION_SCHEMA` for tables, views, columns, types,
//!   comments and row counts, `SHOW ... KEYS` for keys, and the dependencies of views.
//! * Signs in with a key pair, a programmatic access token, or OAuth client credentials.
//! * Snowflake has no read-only transactions. Only SELECT is generated, each statement is
//!   checked before it is sent, and the report says what the role could do beyond reading.
//! * A statement nobody waits for any more is cancelled, so the warehouse can rest.

use super::live::{Backend, Cell, Class, LiveColumn, LiveTable, Rows, relations};
use super::*;
use crate::sql_gen::{Dialect, SqlBuilder, SqlParam};
use anyhow::{Context, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use datafusion::sql::sqlparser::dialect::SnowflakeDialect;
use invariant_semantic::model::*;
use ring::signature::RsaKeyPair;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

/// Snowflake lists no more than this many keys at once.
const SHOWN: usize = 10_000;
/// The longest for what it answers without a warehouse. The settings of the source say it for all else.
const PATIENCE: Duration = Duration::from_secs(600);

enum Auth {
    Token(String),
    KeyPair {
        key: RsaKeyPair,
        account: String,
        user: String,
    },
    #[allow(clippy::enum_variant_names, reason = "OAuth is the name of the protocol")]
    OAuth {
        url: String,
        id: String,
        secret: String,
        scope: Option<String>,
    },
}

pub struct SnowflakeSource {
    cfg: SourceConfig,
    client: Arc<Client>,
    meta: tokio::sync::RwLock<Option<SourceMeta>>,
}

struct Client {
    source: String,
    host: String,
    database: String,
    warehouse: Option<String>,
    role: Option<String>,
    auth: Auth,
    http: reqwest::Client,
    allowance: Allowance,
    token: tokio::sync::Mutex<Option<(String, Instant)>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Snowflake({})", self.source)
    }
}

/// A name as Snowflake keeps it: in capitals, unless it is written in quotes.
fn stored_name(s: &str) -> String {
    match s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        Some(exact) => exact.replace("\"\"", "\""),
        None => s.to_uppercase(),
    }
}

/// The address of an account and its name in a signed token.
fn account(s: &str) -> Result<(String, String)> {
    let s = s.trim().trim_end_matches('/');
    let local = s.starts_with("http://127.0.0.1") || s.starts_with("http://localhost");
    let name = s.strip_prefix("https://").unwrap_or(s);
    let name = name.strip_suffix(".snowflakecomputing.com").unwrap_or(name);
    let first = name.split('.').next().unwrap_or("").to_uppercase();
    if local {
        return Ok((s.to_string(), "LOCAL".into()));
    }
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        bail!("the account is written as organization-account, for example myorg-myaccount");
    }
    // Snowflake's accounts in China have an ending of their own.
    let host = if name.ends_with(".snowflakecomputing.cn") { name.to_string() } else { format!("{name}.snowflakecomputing.com") };
    // A host name has no underscores; Snowflake answers to hyphens instead.
    Ok((format!("https://{}", host.replace('_', "-")), first))
}

/// Reads an RSA key in PEM form, also when its line breaks were lost on the way.
fn private_key(pem: &str, passphrase: Option<&str>) -> Result<RsaKeyPair> {
    let odd = || anyhow!("the private key is not in PEM form (-----BEGIN PRIVATE KEY-----)");
    let (_, rest) = pem.split_once("-----BEGIN ").ok_or_else(odd)?;
    let (label, rest) = rest.split_once("-----").ok_or_else(odd)?;
    let (body, _) = rest.split_once("-----END").ok_or_else(odd)?;
    let der = STANDARD.decode(body.chars().filter(|c| !c.is_whitespace()).collect::<String>()).map_err(|_| odd())?;
    let refused = |e: ring::error::KeyRejected| anyhow!("the private key cannot be used: {e}. Snowflake takes RSA keys of 2048 bits or more");
    match label {
        "PRIVATE KEY" => RsaKeyPair::from_pkcs8(&der).map_err(refused),
        "RSA PRIVATE KEY" => RsaKeyPair::from_der(&der).map_err(refused),
        "ENCRYPTED PRIVATE KEY" => {
            let pass = passphrase.filter(|p| !p.is_empty()).ok_or_else(|| anyhow!("the private key is encrypted: enter its passphrase"))?;
            let locked = pkcs8::EncryptedPrivateKeyInfo::try_from(der.as_slice()).map_err(|_| odd())?;
            let open = locked.decrypt(pass).map_err(|_| anyhow!("the private key cannot be opened with this passphrase"))?;
            RsaKeyPair::from_pkcs8(open.as_bytes()).map_err(refused)
        }
        _ => Err(odd()),
    }
}

/// The public key as Snowflake fingerprints it: a SubjectPublicKeyInfo around the RSA key.
fn fingerprint(key: &RsaKeyPair) -> String {
    fn wrap(tag: u8, body: Vec<u8>) -> Vec<u8> {
        let n = body.len();
        let mut out = vec![tag];
        match n {
            0..=127 => out.push(n as u8),
            128..=255 => out.extend([0x81, n as u8]),
            _ => out.extend([0x82, (n >> 8) as u8, n as u8]),
        }
        out.extend(body);
        out
    }
    const RSA: [u8; 15] = [0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00];
    let bits = wrap(0x03, [&[0u8], key.public().as_ref()].concat());
    format!("SHA256:{}", STANDARD.encode(Sha256::digest(wrap(0x30, [&RSA[..], &bits].concat()))))
}

fn signed_token(key: &RsaKeyPair, account: &str, user: &str, now: i64) -> Result<String> {
    let part = |v: Value| URL_SAFE_NO_PAD.encode(v.to_string());
    let subject = format!("{account}.{user}");
    let text = format!("{}.{}", part(json!({"alg": "RS256", "typ": "JWT"})), part(json!({"iss": format!("{subject}.{}", fingerprint(key)), "sub": subject, "iat": now, "exp": now + 3540})));
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), text.as_bytes(), &mut signature).map_err(|_| anyhow!("the private key cannot sign"))?;
    Ok(format!("{text}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

#[derive(Debug, Default)]
struct Answer {
    /// Lower case, in order.
    columns: Vec<String>,
    rows: Vec<Vec<Option<String>>>,
}

impl Answer {
    fn at<'a>(&self, row: &'a [Option<String>], name: &str) -> Option<&'a str> {
        row.get(self.columns.iter().position(|c| c == name)?)?.as_deref()
    }
}

/// Cancels a statement when its answer is no longer awaited.
struct Running {
    client: Arc<Client>,
    handle: Option<String>,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let (Some(h), Ok(rt)) = (self.handle.take(), tokio::runtime::Handle::try_current()) {
            let client = self.client.clone();
            rt.spawn(async move {
                let _ = client.send(reqwest::Method::POST, &format!("/api/v2/statements/{h}/cancel"), None).await;
            });
        }
    }
}

impl Client {
    async fn bearer(&self) -> Result<(String, &'static str)> {
        let kind = match &self.auth {
            Auth::Token(t) => return Ok((t.clone(), "PROGRAMMATIC_ACCESS_TOKEN")),
            Auth::KeyPair { .. } => "KEYPAIR_JWT",
            Auth::OAuth { .. } => "OAUTH",
        };
        let mut kept = self.token.lock().await;
        if let Some((t, until)) = kept.as_ref()
            && Instant::now() + Duration::from_secs(60) < *until
        {
            return Ok((t.clone(), kind));
        }
        let (t, seconds) = match &self.auth {
            Auth::KeyPair { key, account, user } => (signed_token(key, account, user, chrono::Utc::now().timestamp())?, 3540),
            Auth::OAuth { url, id, secret, scope } => {
                let mut form = vec![("grant_type", "client_credentials")];
                form.extend(scope.as_deref().map(|s| ("scope", s)));
                let r = self.http.post(url).basic_auth(id, Some(secret)).form(&form).send().await?.error_for_status().map_err(|e| anyhow!("the OAuth token request failed: {e}"))?;
                let v: Value = r.json().await?;
                (v["access_token"].as_str().ok_or_else(|| anyhow!("the OAuth answer has no access_token"))?.to_string(), v["expires_in"].as_u64().unwrap_or(600))
            }
            Auth::Token(_) => unreachable!("returned above"),
        };
        *kept = Some((t.clone(), Instant::now() + Duration::from_secs(seconds)));
        Ok((t, kind))
    }

    /// One request; asks again when Snowflake is busy. The request ID keeps a statement that
    /// did arrive from running twice.
    async fn send(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<(u16, Value)> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut tries = 0;
        loop {
            let (token, kind) = self.bearer().await?;
            let mut r = self.http.request(method.clone(), format!("{}{path}", self.host)).bearer_auth(token).header("X-Snowflake-Authorization-Token-Type", kind).header("Accept", "application/json");
            if let Some(b) = body {
                r = r.query(&[("requestId", id.as_str())]).json(b);
                if tries > 0 {
                    r = r.query(&[("retry", "true")]);
                }
            }
            let r = r.send().await.map_err(|e| anyhow!("cannot reach Snowflake: {}", e.without_url()))?;
            let status = r.status().as_u16();
            // While waiting for a statement, 429 means that it is not done yet.
            if matches!(status, 502..=504) || status == 429 && body.is_some() {
                tries += 1;
                if tries < 6 {
                    tokio::time::sleep(Duration::from_millis(250 << tries)).await;
                    continue;
                }
            }
            let zipped = r.headers().get("content-encoding").is_some_and(|v| v == "gzip");
            let mut bytes = r.bytes().await?.to_vec();
            if zipped {
                let mut plain = vec![];
                std::io::Read::read_to_end(&mut flate2::read::MultiGzDecoder::new(bytes.as_slice()), &mut plain).context("the answer cannot be unpacked")?;
                bytes = plain;
            }
            return Ok((status, serde_json::from_slice(&bytes).unwrap_or(Value::Null)));
        }
    }

    /// Runs a statement and returns its first part, with the number of parts.
    async fn start(self: &Arc<Self>, sql: &str, params: &[SqlParam], running: &mut Running) -> Result<(Vec<String>, Vec<Vec<Option<String>>>, usize)> {
        let mut bindings = serde_json::Map::new();
        for (i, p) in params.iter().enumerate() {
            let (kind, value) = match p {
                SqlParam::Text(s) => ("TEXT", s.clone()),
                SqlParam::Int(n) => ("FIXED", n.to_string()),
                SqlParam::Float(f) => ("REAL", f.to_string()),
                SqlParam::Bool(b) => ("BOOLEAN", b.to_string()),
                SqlParam::TextArray(_) | SqlParam::IntArray(_) => bail!("Snowflake takes no lists"),
            };
            bindings.insert((i + 1).to_string(), json!({"type": kind, "value": value}));
        }
        // These are answered without a warehouse.
        let free = sql.starts_with("SHOW ") || sql.starts_with("SELECT CURRENT_");
        let work = if free { None } else { Some(Arc::new(self.allowance.begin()?)) };
        let mut body = json!({"statement": sql, "database": self.database, "parameters": {"timezone": "UTC", "query_tag": "invariant"}});
        // Without it the limit of the warehouse, the user or the account holds.
        if let Some(patience) = work.as_ref().map_or(Some(PATIENCE), |w| w.left()) {
            body["timeout"] = json!(patience.as_secs().max(1));
        }
        if !bindings.is_empty() {
            body["bindings"] = Value::Object(bindings);
        }
        for (k, v) in [("warehouse", &self.warehouse), ("role", &self.role)] {
            if let Some(v) = v {
                body[k] = json!(v);
            }
        }
        let began = Instant::now();
        // Sent on its own: whoever waits may go away before Snowflake has said how the statement is
        // called, and it has to be cancelled then too.
        let (tell, told) = tokio::sync::oneshot::channel();
        let (client, counts) = (self.clone(), work.clone());
        tokio::spawn(async move {
            let answer = client.send(reqwest::Method::POST, "/api/v2/statements", Some(&body)).await;
            if let Err(Ok((202 | 429, v))) = tell.send(answer) {
                drop(Running { client, handle: v["statementHandle"].as_str().map(str::to_string) });
            }
            drop(counts);
        });
        let (mut status, mut v) = told.await.map_err(|_| anyhow!("the statement was not sent"))??;
        let mut pause = Duration::from_millis(200);
        while matches!(status, 202 | 429) {
            if let Some(h) = v["statementHandle"].as_str() {
                running.handle = Some(h.to_string());
            }
            let Some(h) = running.handle.clone() else { bail!("Snowflake is busy: {}", said(&v)) };
            if let Some(w) = &work {
                w.check()?;
            }
            if work.is_none() && began.elapsed() > PATIENCE {
                bail!("no answer within {} seconds", PATIENCE.as_secs());
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(Duration::from_secs(3));
            (status, v) = self.send(reqwest::Method::GET, &format!("/api/v2/statements/{h}"), None).await?;
        }
        // It has ended, one way or the other.
        running.handle = None;
        drop(work);
        match status {
            200 => {}
            401 => bail!("Snowflake refused the sign-in: {}", said(&v)),
            _ => bail!("Snowflake answered {status}: {}", said(&v)),
        }
        if v["code"] == "391908" {
            bail!("the answer is too large for Snowflake's SQL API. Name fewer columns, or add a condition");
        }
        let about = &v["resultSetMetaData"];
        let columns = about["rowType"].as_array().into_iter().flatten().map(|c| c["name"].as_str().unwrap_or_default().to_string()).collect();
        let parts = about["partitionInfo"].as_array().map_or(1, |p| p.len().max(1));
        if parts > 1 {
            running.handle = Some(v["statementHandle"].as_str().ok_or_else(|| anyhow!("the answer has no statement handle"))?.to_string());
        }
        Ok((columns, rows(&v["data"]), parts))
    }

    async fn part(&self, handle: &str, n: usize) -> Result<Vec<Vec<Option<String>>>> {
        let (status, v) = self.send(reqwest::Method::GET, &format!("/api/v2/statements/{handle}?partition={n}"), None).await?;
        if status != 200 {
            bail!("part {n} of the answer could not be read ({status}): {}", said(&v));
        }
        Ok(rows(if v.is_array() { &v } else { &v["data"] }))
    }

    /// Runs a statement and returns the whole answer.
    async fn ask(self: &Arc<Self>, sql: &str) -> Result<Answer> {
        let mut running = Running { client: self.clone(), handle: None };
        let (columns, mut rows, parts) = self.start(sql, &[], &mut running).await?;
        for n in 1..parts {
            let h = running.handle.clone().unwrap_or_default();
            rows.extend(self.part(&h, n).await?);
        }
        running.handle = None;
        Ok(Answer { columns: columns.into_iter().map(|c| c.to_lowercase()).collect(), rows })
    }
}

fn said(v: &Value) -> &str {
    v["message"].as_str().unwrap_or("no reason was given")
}

fn rows(v: &Value) -> Vec<Vec<Option<String>>> {
    let cell = |x: &Value| match x {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    };
    v.as_array().into_iter().flatten().map(|r| r.as_array().into_iter().flatten().map(cell).collect()).collect()
}

fn ident(s: &str) -> String {
    SqlBuilder::new(Dialect::Snowflake).ident(s)
}

fn text(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
}

/// How a column is read, from its `snowflake_type` tag: `NAME`, and what its precision needs.
fn live_column(c: &ColumnMeta) -> LiveColumn {
    let q = ident(&c.name);
    let tag = |p: &str| c.tags.iter().find_map(|t| t.strip_prefix(p));
    let kind = tag("snowflake_type:").unwrap_or("TEXT");
    let whole = |class, sql: String| (class, sql.clone(), sql);
    let (class, select, filter) = match kind {
        "INTEGER" => whole(Class::Int, q.clone()),
        "FLOAT" => whole(Class::Float, q.clone()),
        // Compared as the 64-bit fraction it is read as.
        "NUMBER" | "DECFLOAT" => (Class::Float, q.clone(), format!("{q}::FLOAT")),
        "BOOLEAN" => whole(Class::Bool, q.clone()),
        // A column may be declared to ignore case.
        "TEXT" if tag("collation:").is_some() => (Class::Text, q.clone(), format!("COLLATE({q}, '')")),
        "TEXT" => whole(Class::Text, q.clone()),
        "DATE" => whole(Class::Date, q.clone()),
        // Read in microseconds: a filter must not see the nanoseconds either.
        "TIMESTAMP_NTZ" | "TIMESTAMP_LTZ" | "TIMESTAMP_TZ" => {
            let class = if kind == "TIMESTAMP_NTZ" { Class::Ts } else { Class::TsTz };
            let fine = tag("fraction:").and_then(|p| p.parse::<i32>().ok()).unwrap_or(9) > 6;
            (class, q.clone(), if fine { format!("DATE_TRUNC('MICROSECOND', {q})") } else { q.clone() })
        }
        "VARIANT" | "OBJECT" | "ARRAY" | "MAP" => (Class::Other, format!("TO_JSON({q}::VARIANT)"), q.clone()),
        "VECTOR" => (Class::Other, format!("TO_JSON({q}::ARRAY::VARIANT)"), q.clone()),
        "BINARY" => (Class::Other, format!("LOWER(TO_VARCHAR({q}, 'HEX'))"), q.clone()),
        "GEOGRAPHY" | "GEOMETRY" => (Class::Other, format!("ST_ASWKT({q})"), q.clone()),
        _ => (Class::Other, format!("TO_VARCHAR({q})"), q.clone()),
    };
    LiveColumn { name: c.name.clone(), class, select, filter, filter_wide: None }
}

impl SnowflakeSource {
    pub fn new(cfg: SourceConfig, secrets: SourceSecrets, allowance: Allowance) -> Result<Self> {
        let set = |k: &str| cfg.settings.get(k).map(|s| s.trim()).filter(|s| !s.is_empty());
        let secret = |k: &str| secrets.get(k).filter(|s| !s.trim().is_empty());
        let (host, name) = account(set("account").ok_or_else(|| anyhow!("the Snowflake account is required"))?)?;
        let database = stored_name(set("database").ok_or_else(|| anyhow!("the Snowflake database is required"))?);
        let auth = if let Some(pem) = secret("private_key") {
            let user = set("user").ok_or_else(|| anyhow!("signing in with a key pair needs the user"))?;
            Auth::KeyPair { key: private_key(pem, secret("private_key_passphrase"))?, account: name, user: stored_name(user) }
        } else if let Some(t) = secret("token") {
            Auth::Token(t.trim().to_string())
        } else if let (Some(id), Some(s)) = (secret("client_id"), secret("client_secret")) {
            let url = set("oauth_token_url").ok_or_else(|| anyhow!("OAuth needs the token URL of your identity provider"))?;
            if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") && !url.starts_with("http://localhost") {
                bail!("the OAuth token URL must start with https://");
            }
            Auth::OAuth { url: url.into(), id: id.into(), secret: s.into(), scope: set("oauth_scope").map(str::to_string) }
        } else {
            bail!("Snowflake needs a private key, a programmatic access token, or an OAuth client ID and secret");
        };
        let http = reqwest::Client::builder().timeout(Duration::from_secs(120)).connect_timeout(Duration::from_secs(10)).user_agent(concat!("invariant/", env!("CARGO_PKG_VERSION"))).build()?;
        let client =
            Client { source: cfg.id.clone(), host, database, warehouse: set("warehouse").map(stored_name), role: set("role").map(stored_name), auth, http, allowance, token: Default::default() };
        Ok(SnowflakeSource { cfg, client: Arc::new(client), meta: tokio::sync::RwLock::new(None) })
    }

    async fn meta(&self) -> Result<SourceMeta> {
        if let Some(m) = self.meta.read().await.clone() {
            return Ok(m);
        }
        self.discover().await
    }

    /// `SHOW ... KEYS` for the database, or for one schema after the other where the list
    /// would be cut off.
    async fn keys(&self, kind: &str, schemas: &[String]) -> Result<Answer> {
        let db = ident(&self.client.database);
        let mut all = self.client.ask(&format!("SHOW {kind} KEYS IN DATABASE {db}")).await?;
        if all.rows.len() >= SHOWN {
            all.rows.clear();
            for s in schemas {
                let part = self.client.ask(&format!("SHOW {kind} KEYS IN SCHEMA {db}.{}", ident(s))).await?;
                if part.rows.len() >= SHOWN {
                    tracing::warn!("{}: schema {s} has more {kind} keys than Snowflake lists; some are missing", self.cfg.id);
                }
                all.rows.extend(part.rows);
            }
        }
        Ok(all)
    }
}

/// The columns of each key, in order: (schema, table, name of the key) to its rows.
fn grouped<'a>(a: &'a Answer, schema: &str, table: &str, name: &str) -> Vec<Vec<&'a [Option<String>]>> {
    let mut out: std::collections::BTreeMap<[String; 3], Vec<&[Option<String>]>> = Default::default();
    for r in &a.rows {
        let k = [schema, table, name].map(|c| a.at(r, c).unwrap_or_default().to_string());
        out.entry(k).or_default().push(r);
    }
    out.into_values()
        .map(|mut v| {
            v.sort_by_key(|r| a.at(r, "key_sequence").and_then(|n| n.parse::<i64>().ok()).unwrap_or(0));
            v
        })
        .collect()
}

/// A value of a column as text, for value dictionaries.
fn as_text(read: LiveColumn) -> String {
    match read.class {
        // Ignoring case would make one value of two.
        Class::Text => read.filter,
        Class::Other => read.select,
        _ => format!("TO_VARCHAR({})", read.select),
    }
}

#[async_trait]
impl SourceAdapter for SnowflakeSource {
    fn config(&self) -> &SourceConfig {
        &self.cfg
    }

    /// The catalog of Snowflake is read by a warehouse, so the server starts with what it knows.
    async fn resume(&self, known: SourceMeta) -> Result<SourceMeta> {
        self.ping().await?;
        *self.meta.write().await = Some(known.clone());
        Ok(known)
    }

    async fn remember(&self, known: SourceMeta) {
        *self.meta.write().await = Some(known);
    }

    async fn discover(&self) -> Result<SourceMeta> {
        let c = &self.client;
        let db = ident(&c.database);
        let named = |s: &str, t: &str| TableRef::new(&self.cfg.id, &c.database, s, t);
        let mut filter = "TABLE_SCHEMA <> 'INFORMATION_SCHEMA'".to_string();
        if !self.cfg.schemas.is_empty() {
            filter.push_str(&format!(" AND TABLE_SCHEMA IN ({})", self.cfg.schemas.iter().map(|s| text(s)).collect::<Vec<_>>().join(", ")));
        }
        let tables = c.ask(&format!("SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE, ROW_COUNT, COMMENT, CLUSTERING_KEY FROM {db}.INFORMATION_SCHEMA.TABLES WHERE {filter} ORDER BY 1, 2")).await?;
        let mut out: Vec<TableMeta> = vec![];
        let mut at: std::collections::HashMap<(String, String), usize> = Default::default();
        for r in &tables.rows {
            let get = |n: &str| tables.at(r, n).map(str::to_string);
            let (Some(s), Some(t)) = (get("table_schema"), get("table_name")) else { continue };
            at.insert((s.clone(), t.clone()), out.len());
            out.push(TableMeta {
                table: named(&s, &t),
                native_id: format!("snowflake:{}.{s}.{t}", c.database),
                kind: get("table_type").unwrap_or_else(|| "BASE TABLE".into()),
                comment: get("comment").filter(|x| !x.is_empty()),
                row_estimate: get("row_count").and_then(|n| n.parse().ok()),
                columns: vec![],
                primary_key: vec![],
                foreign_keys: vec![],
                constraints: vec![],
                tags: get("clustering_key").filter(|k| !k.is_empty()).map(|k| vec![format!("clustered:{k}")]).unwrap_or_default(),
            });
        }
        let columns = c
            .ask(&format!(
                "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, ORDINAL_POSITION, IS_NULLABLE, DATA_TYPE, CHARACTER_MAXIMUM_LENGTH, NUMERIC_PRECISION, NUMERIC_SCALE, DATETIME_PRECISION, COLLATION_NAME, COMMENT
                 FROM {db}.INFORMATION_SCHEMA.COLUMNS WHERE {filter} ORDER BY 1, 2, 4"
            ))
            .await?;
        for r in &columns.rows {
            let get = |n: &str| columns.at(r, n).filter(|x| !x.is_empty());
            let (Some(s), Some(t), Some(name), Some(kind)) = (get("table_schema"), get("table_name"), get("column_name"), get("data_type")) else { continue };
            let Some(&i) = at.get(&(s.to_string(), t.to_string())) else { continue };
            let scale = get("numeric_scale").unwrap_or("0");
            let fraction = get("datetime_precision").unwrap_or("9");
            let shown = match kind {
                "NUMBER" => format!("NUMBER({},{scale})", get("numeric_precision").unwrap_or("38")),
                // Without a length of its own a text may be of any.
                "TEXT" => get("character_maximum_length").filter(|n| n.parse::<i64>().is_ok_and(|n| n < 16_777_216)).map_or("VARCHAR".into(), |n| format!("VARCHAR({n})")),
                _ if kind.starts_with("TIMESTAMP") || kind == "TIME" => format!("{kind}({fraction})"),
                _ => kind.to_string(),
            };
            let mut tags = vec![format!("snowflake_type:{}", if kind == "NUMBER" && scale == "0" { "INTEGER" } else { kind })];
            if kind.starts_with("TIMESTAMP") {
                tags.push(format!("fraction:{fraction}"));
            }
            tags.extend(get("collation_name").map(|c| format!("collation:{c}")));
            out[i].columns.push(ColumnMeta {
                name: name.into(),
                data_type: shown,
                nullable: get("is_nullable") != Some("NO"),
                ordinal: get("ordinal_position").and_then(|n| n.parse().ok()).unwrap_or(0),
                comment: get("comment").map(str::to_string),
                distinct_estimate: None,
                tags,
            });
        }
        let mut schemas: Vec<String> = out.iter().map(|t| t.table.schema.clone()).collect();
        schemas.dedup();
        for (kind, label) in [("PRIMARY", "PRIMARY KEY"), ("UNIQUE", "UNIQUE")] {
            let a = self.keys(kind, &schemas).await?;
            for key in grouped(&a, "schema_name", "table_name", "constraint_name") {
                let get = |n: &str| a.at(key[0], n).unwrap_or_default().to_string();
                let Some(&i) = at.get(&(get("schema_name"), get("table_name"))) else { continue };
                let of: Vec<String> = key.iter().filter_map(|r| a.at(r, "column_name").map(str::to_string)).collect();
                out[i].constraints.push(format!("{}: {label} ({})", get("constraint_name"), of.join(", ")));
                if kind == "PRIMARY" {
                    out[i].primary_key = of;
                }
            }
        }
        let a = self.keys("IMPORTED", &schemas).await?;
        for key in grouped(&a, "fk_schema_name", "fk_table_name", "fk_name") {
            let get = |n: &str| a.at(key[0], n).unwrap_or_default().to_string();
            let Some(&i) = at.get(&(get("fk_schema_name"), get("fk_table_name"))) else { continue };
            let of = |n: &str| key.iter().filter_map(|r| a.at(r, n).map(str::to_string)).collect::<Vec<_>>();
            let (from, to) = (of("fk_column_name"), of("pk_column_name"));
            out[i].constraints.push(format!("{}: FOREIGN KEY ({}) REFERENCES {}.{} ({})", get("fk_name"), from.join(", "), get("pk_schema_name"), get("pk_table_name"), to.join(", ")));
            // A table of another database is another source here.
            if get("pk_database_name") == c.database {
                out[i].foreign_keys.push(ForeignKey { name: get("fk_name"), columns: from, references: named(&get("pk_schema_name"), &get("pk_table_name")), referenced_columns: to });
            }
        }
        let mut lineage: Vec<LineageEdge> = vec![];
        let mut edge = |up: (String, String), down: (String, String)| {
            let e = LineageEdge { upstream: named(&up.0, &up.1), downstream: named(&down.0, &down.1) };
            if up != down && at.contains_key(&up) && at.contains_key(&down) && !lineage.iter().any(|x| x.upstream == e.upstream && x.downstream == e.downstream) {
                lineage.push(e);
            }
        };
        // Snowflake's own record needs a right few roles have. Without it, the definitions of
        // the views this role may see are read.
        let own = text(&c.database);
        let recorded = c
            .ask(&format!(
                "SELECT REFERENCED_SCHEMA, REFERENCED_OBJECT_NAME, REFERENCING_SCHEMA, REFERENCING_OBJECT_NAME FROM SNOWFLAKE.ACCOUNT_USAGE.OBJECT_DEPENDENCIES WHERE REFERENCED_DATABASE = {own} AND REFERENCING_DATABASE = {own}"
            ))
            .await;
        if let Ok(a) = recorded {
            for r in &a.rows {
                let get = |n: &str| a.at(r, n).unwrap_or_default().to_string();
                edge((get("referenced_schema"), get("referenced_object_name")), (get("referencing_schema"), get("referencing_object_name")));
            }
        }
        match c.ask(&format!("SELECT TABLE_SCHEMA, TABLE_NAME, VIEW_DEFINITION FROM {db}.INFORMATION_SCHEMA.VIEWS WHERE {filter} AND VIEW_DEFINITION IS NOT NULL")).await {
            Ok(a) => {
                for r in &a.rows {
                    let get = |n: &str| a.at(r, n).unwrap_or_default().to_string();
                    let view = (get("table_schema"), get("table_name"));
                    for part in relations(&get("view_definition"), &SnowflakeDialect {}) {
                        // Written without quotes a name is kept in capitals; with them, as it is.
                        let known =
                            |s: &str, t: &str| [(s.to_string(), t.to_string()), (s.to_string(), t.to_uppercase()), (s.to_uppercase(), t.to_uppercase())].into_iter().find(|k| at.contains_key(k));
                        let read = match part.as_slice() {
                            [t] => known(&view.0, t),
                            [s, t] => known(s, t),
                            [d, s, t] if d.eq_ignore_ascii_case(&c.database) => known(s, t),
                            _ => None,
                        };
                        if let Some(read) = read {
                            edge(read, view.clone());
                        }
                    }
                }
            }
            Err(e) => tracing::warn!("{}: view definitions: {e:#}", self.cfg.id),
        }
        let meta =
            SourceMeta { id: self.cfg.id.clone(), kind: SourceKind::Snowflake, title: self.cfg.title.clone(), description: Some(format!("Snowflake database {}", c.database)), tables: out, lineage };
        *self.meta.write().await = Some(meta.clone());
        Ok(meta)
    }

    async fn distinct_values(&self, col: &ColumnRef, limit: i64) -> Result<ValueSample> {
        let m = self.meta().await?;
        let column = m.column(col)?;
        let read = live_column(column);
        let value = as_text(read);
        let from = [&self.client.database, &col.table.schema, &col.table.table].map(|p| ident(p)).join(".");
        let sql = format!("SELECT {value} AS V, COUNT(*) AS N FROM {from} WHERE {} IS NOT NULL GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT {}", ident(&col.column), limit + 1);
        assert_read_only(&sql, &SnowflakeDialect {})?;
        let a = self.client.ask(&sql).await?;
        let truncated = a.rows.len() as i64 > limit;
        let values: Vec<(String, i64)> = a.rows.into_iter().take(limit as usize).filter_map(|r| Some((r.first()?.clone()?, r.get(1)?.as_ref()?.parse().ok()?))).collect();
        let distinct_total = (!truncated).then_some(values.len() as i64);
        Ok(ValueSample { column: col.clone(), values, truncated, distinct_total })
    }

    async fn pairs(&self, key: &ColumnRef, name: &ColumnRef, limit: i64) -> Result<Option<Pairs>> {
        let m = self.meta().await?;
        let mut read = vec![];
        for col in [key, name] {
            let c = m.column(col)?;
            read.push(as_text(live_column(c)));
        }
        let from = [&self.client.database, &key.table.schema, &key.table.table].map(|p| ident(p)).join(".");
        let sql = format!("SELECT {} AS K, {} AS V, COUNT(*) AS N FROM {from} WHERE {} IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2 LIMIT {}", read[0], read[1], ident(&key.column), limit + 1);
        assert_read_only(&sql, &SnowflakeDialect {})?;
        let a = self.client.ask(&sql).await?;
        let truncated = a.rows.len() as i64 > limit;
        Ok(Some(Pairs { truncated, values: a.rows.into_iter().take(limit as usize).filter_map(|r| Some((r.first()?.clone()?, r.get(1)?.clone(), r.get(2)?.as_ref()?.parse().ok()?))).collect() }))
    }

    async fn marks(&self, table: &TableRef, columns: &[Pick], look: &Look) -> Result<Option<Seen>> {
        let sql = marks::marks_sql(Dialect::Snowflake, &[&self.client.database, &table.schema, &table.table], columns, look);
        assert_read_only(&sql, &SnowflakeDialect {})?;
        marks::read_marks_text(columns.len(), self.client.ask(&sql).await?.rows).map(Some)
    }

    async fn table_provider(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        let m = self.meta().await?;
        let tm = m.tables.iter().find(|x| x.table == *t).ok_or_else(|| anyhow!("table {} not found", t.sql_name()))?;
        let from = [&t.catalog, &t.schema, &t.table].map(|p| ident(p)).join(".");
        Ok(Arc::new(LiveTable::new(Arc::new(self.client.clone()), from, tm.columns.iter().map(live_column).collect(), tm.row_estimate, log)))
    }

    /// Snowflake keeps earlier states for as long as the table says, one day without a setting.
    async fn table_at(&self, t: &TableRef, when: When, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        let When::Time(at) = when else { bail!("Snowflake has no numbers for the states of a table. Ask for a time: {} TIMESTAMP AS OF '2026-12-01 08:00'", t.table) };
        let m = self.meta().await?;
        let tm = m.tables.iter().find(|x| x.table == *t).ok_or_else(|| anyhow!("table {} not found", t.sql_name()))?;
        let from = format!("{} AT(TIMESTAMP => '{} +00:00'::TIMESTAMP_TZ)", [&t.catalog, &t.schema, &t.table].map(|p| ident(p)).join("."), at.format("%Y-%m-%d %H:%M:%S%.6f"));
        Ok(Arc::new(LiveTable::new(Arc::new(self.client.clone()), from, tm.columns.iter().map(live_column).collect(), None, log)))
    }

    async fn permissions(&self) -> Result<PermissionReport> {
        let who = self.client.ask("SELECT CURRENT_ROLE() AS ROLE").await?;
        let role = who.rows.first().and_then(|r| who.at(r, "role")).ok_or_else(|| anyhow!("the user has no role"))?.to_string();
        let mut warnings = vec![];
        if ["ACCOUNTADMIN", "SECURITYADMIN", "SYSADMIN", "USERADMIN", "ORGADMIN", "GLOBALORGADMIN"].contains(&role.as_str()) {
            warnings.push(format!("The role {role} administers the account. Use a role that can only read."));
        }
        let a = self.client.ask(&format!("SHOW GRANTS TO ROLE {}", ident(&role))).await?;
        let writes = ["INSERT", "UPDATE", "DELETE", "TRUNCATE", "OWNERSHIP", "ALL"];
        let found: Vec<String> = a
            .rows
            .iter()
            .filter(|r| a.at(r, "granted_on") == Some("TABLE") && a.at(r, "privilege").is_some_and(|p| writes.contains(&p)))
            .filter_map(|r| a.at(r, "name").map(str::to_string))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !found.is_empty() {
            warnings.push(format!(
                "The role {role} could change {} table(s) (for example {}). Invariant only sends SELECT; grant SELECT only for defence in depth.",
                found.len(),
                found.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        // Rights that come with a role granted to this one are not in its own list.
        let roles: Vec<&str> = a.rows.iter().filter(|r| a.at(r, "granted_on") == Some("ROLE") && a.at(r, "privilege") == Some("USAGE")).filter_map(|r| a.at(r, "name")).collect();
        if !roles.is_empty() {
            warnings.push(format!("The role {role} also has the rights of {}, which are not checked here.", roles.join(", ")));
        }
        Ok(PermissionReport {
            read_only_enforced: false,
            mechanism: "Snowflake has no read-only transactions. Only generated SELECT and SHOW statements are sent; the role's grants are checked.".into(),
            warnings,
        })
    }

    async fn ping(&self) -> Result<String> {
        let a = self.client.ask("SELECT CURRENT_VERSION() AS V").await?;
        Ok(format!("Snowflake {}", a.rows.first().and_then(|r| a.at(r, "v")).unwrap_or("")))
    }
}

impl Backend for Arc<Client> {
    fn source(&self) -> &str {
        &self.source
    }
    fn dialect(&self) -> Dialect {
        Dialect::Snowflake
    }
    fn text_sorts_by_bytes(&self) -> bool {
        true
    }
    fn counts(&self) -> bool {
        true
    }
    fn rows(&self, sql: String, params: Vec<SqlParam>, columns: Vec<LiveColumn>) -> Rows {
        let client = self.clone();
        Box::pin(async_stream::try_stream! {
            assert_read_only(&sql, &SnowflakeDialect {})?;
            let mut running = Running { client: client.clone(), handle: None };
            let (_, first, parts) = client.start(&sql, &params, &mut running).await?;
            yield cells(first, &columns)?;
            for n in 1..parts {
                let h = running.handle.clone().unwrap_or_default();
                yield cells(client.part(&h, n).await?, &columns)?;
            }
            running.handle = None;
        })
    }
}

fn cells(rows: Vec<Vec<Option<String>>>, columns: &[LiveColumn]) -> Result<Vec<Vec<Cell>>> {
    rows.into_iter().map(|r| r.into_iter().zip(columns).map(|(v, c)| cell(v, c)).collect()).collect()
}

/// `1616173619.000000001`, seconds since 1970, in whole microseconds. The offset that follows
/// in a TIMESTAMP_TZ only says how the moment was written.
fn moment(s: &str) -> Option<i64> {
    let s = s.split_whitespace().next()?;
    let (negative, s) = s.strip_prefix('-').map_or((false, s), |s| (true, s));
    let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
    let nanos = whole.parse::<i128>().ok()? * 1_000_000_000 + format!("{fraction:0<9}").get(..9)?.parse::<i128>().ok()?;
    i64::try_from((if negative { -nanos } else { nanos }).div_euclid(1000)).ok()
}

fn cell(v: Option<String>, c: &LiveColumn) -> Result<Cell> {
    let Some(s) = v else { return Ok(Cell::Null) };
    let read = match c.class {
        Class::Text | Class::Other => return Ok(Cell::Text(s)),
        Class::Int => s.parse().ok().map(Cell::Int),
        Class::Float => s.parse().ok().map(Cell::Float),
        Class::Bool => match s.to_ascii_lowercase().as_str() {
            "true" | "1" => Some(Cell::Bool(true)),
            "false" | "0" => Some(Cell::Bool(false)),
            _ => None,
        },
        Class::Date => s.parse().ok().map(Cell::Date),
        Class::Ts | Class::TsTz => moment(&s).map(Cell::Ts),
    };
    read.ok_or_else(|| anyhow!("column {} holds {s}, which does not fit a value of type {}", c.name, c.class.arrow()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_and_names() {
        assert_eq!(account("myorg-my_account").unwrap(), ("https://myorg-my-account.snowflakecomputing.com".into(), "MYORG-MY_ACCOUNT".into()));
        assert_eq!(account("https://xy12345.eu-central-1.snowflakecomputing.com/").unwrap(), ("https://xy12345.eu-central-1.snowflakecomputing.com".into(), "XY12345".into()));
        assert!(account("evil.example/x?").is_err());
        assert_eq!((stored_name("analytics"), stored_name("\"Mixed\"")), ("ANALYTICS".into(), "Mixed".into()));
    }

    /// The key is made here with openssl, in every form Snowflake's guide leads to, so none
    /// lies in the repository.
    #[test]
    fn keys_sign_as_snowflake_checks_them() {
        let tmp = tempfile::tempdir().unwrap();
        let openssl = |args: &str| std::process::Command::new("openssl").args(args.split(' ')).current_dir(tmp.path()).output();
        if !openssl("genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out plain.pem").is_ok_and(|o| o.status.success()) {
            eprintln!("openssl is not here: skipping");
            return;
        }
        openssl("pkcs8 -topk8 -in plain.pem -out aes.pem -v2 aes-256-cbc -passout pass:test-only").unwrap();
        openssl("pkcs8 -topk8 -in plain.pem -out des3.pem -v2 des3 -passout pass:test-only").unwrap();
        openssl("rsa -in plain.pem -pubout -outform DER -out public.der").unwrap();
        let public = std::fs::read(tmp.path().join("public.der")).unwrap();
        for (file, pass) in [("plain.pem", None), ("aes.pem", Some("test-only")), ("des3.pem", Some("test-only"))] {
            let pem = std::fs::read_to_string(tmp.path().join(file)).unwrap();
            // A password field drops line breaks.
            for pem in [pem.clone(), pem.replace('\n', "")] {
                let key = private_key(&pem, pass).unwrap_or_else(|e| panic!("{file}: {e}"));
                assert_eq!(fingerprint(&key), format!("SHA256:{}", STANDARD.encode(Sha256::digest(&public))));
                let token = signed_token(&key, "ORG-ACC", "ME", 1_700_000_000).unwrap();
                let (signed, signature) = token.rsplit_once('.').unwrap();
                let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(signed.split('.').nth(1).unwrap()).unwrap()).unwrap();
                assert_eq!(claims, json!({"iss": format!("ORG-ACC.ME.{}", fingerprint(&key)), "sub": "ORG-ACC.ME", "iat": 1_700_000_000, "exp": 1_700_003_540}));
                std::fs::write(tmp.path().join("signed"), signed).unwrap();
                std::fs::write(tmp.path().join("signature"), URL_SAFE_NO_PAD.decode(signature).unwrap()).unwrap();
                assert!(openssl("dgst -sha256 -verify public.der -keyform DER -signature signature signed").unwrap().status.success());
            }
        }
        let aes = std::fs::read_to_string(tmp.path().join("aes.pem")).unwrap();
        assert!(private_key(&aes, None).unwrap_err().to_string().contains("passphrase"));
        assert!(private_key(&aes, Some("wrong")).unwrap_err().to_string().contains("passphrase"));
    }

    #[test]
    fn moments_are_read_to_the_microsecond() {
        assert_eq!(moment("1616173619.000001999"), Some(1_616_173_619_000_001));
        assert_eq!(moment("-1.500000000"), Some(-1_500_000));
        assert_eq!(moment("-0.000000001"), Some(-1));
        assert_eq!(moment("1616173619.000000000 1500"), Some(1_616_173_619_000_000));
    }
}
