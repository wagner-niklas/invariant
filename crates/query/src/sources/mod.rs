//! Source adapters. Each adapter respects its source: it reads catalogue metadata through
//! the source's own interfaces, keeps native identifiers, executes queries where the data
//! lives and never writes.

pub mod databricks;
pub mod federated;
pub mod grouped;
pub mod lakehouse;
pub mod live;
pub mod mssql;
pub mod mysql;
mod patient;
pub mod pg_tls;
pub mod postgres;
pub mod rdf_endpoint;
mod scan;
pub mod snowflake;
pub mod sqlite;

use crate::marks::{self, Look, Pick, Seen};
use crate::meter::{Allowance, Meter};
use anyhow::Result;
use async_trait::async_trait;
use datafusion::catalog::TableProvider;
use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_core::when::When;
use invariant_semantic::model::{SourceKind, SourceMeta, ValueSample};
use invariant_semantic::things::Pairs;
use parking_lot::Mutex;
use patient::Patient;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// Non-secret source configuration (stored in `sources.json`, shown in the UI).
#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize)]
pub struct SourceConfig {
    pub id: String,
    pub kind: SourceKind,
    pub title: String,
    /// Default business domain for this source's tables.
    pub domain: String,
    /// Domain overrides by schema name.
    #[serde(default)]
    pub schema_domains: BTreeMap<String, String>,
    /// Schemas to include (empty = all non-system schemas).
    #[serde(default)]
    pub schemas: Vec<String>,
    /// None selects all tables (including for configurations created before table selection).
    /// Some selects only the listed table identities; an empty list selects none.
    #[serde(default)]
    pub selected_tables: Option<Vec<TableRef>>,
    /// Columns of selected tables that are left out everywhere: the graph, SQL, value
    /// dictionaries, agents and models. New columns of a selected table are included.
    #[serde(default)]
    pub excluded_columns: Vec<ColumnRef>,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
}

impl SourceConfig {
    /// Where its password or token is sent, and how it is protected on the way.
    pub fn destination(&self) -> (SourceKind, Vec<&str>) {
        let at = ["url", "host", "port", "account", "endpoint", "oauth_token_url", "tls", "tls_ca"];
        (self.kind.clone(), at.iter().map(|k| self.settings.get(*k).map(|v| v.trim()).filter(|v| !(v.is_empty() || *k == "tls" && *v == "auto")).unwrap_or_default()).collect())
    }

    pub fn domain_of(&self, t: &TableRef) -> String {
        self.schema_domains.get(&t.schema).cloned().unwrap_or_else(|| self.domain.clone())
    }

    pub fn selects_table(&self, t: &TableRef) -> bool {
        self.selected_tables.as_ref().is_none_or(|v| v.contains(t))
    }

    fn excludes(&self, t: &TableRef, column: &str) -> bool {
        self.excluded_columns.iter().any(|c| c.column == column && c.table == *t)
    }

    pub fn selects_column(&self, t: &TableRef, column: &str) -> bool {
        self.selects_table(t) && !self.excludes(t, column)
    }

    /// Only what is selected. A key that needs an excluded column is no key any more.
    pub fn select(&self, mut meta: SourceMeta) -> SourceMeta {
        if let Some(chosen) = &self.selected_tables {
            let chosen: HashSet<&TableRef> = chosen.iter().collect();
            meta.tables.retain(|t| chosen.contains(&t.table));
            meta.lineage.retain(|e| chosen.contains(&e.upstream) && chosen.contains(&e.downstream));
        }
        if self.excluded_columns.is_empty() {
            return meta;
        }
        for t in &mut meta.tables {
            let table = t.table.clone();
            let out = |c: &String| self.excludes(&table, c);
            t.columns.retain(|c| !out(&c.name));
            if t.primary_key.iter().any(out) {
                t.primary_key.clear();
            }
            t.foreign_keys.retain(|fk| !fk.columns.iter().any(out) && !fk.referenced_columns.iter().any(|c| self.excludes(&fk.references, c)));
            // Constraints are text; one that names an excluded column would give it away.
            t.constraints
                .retain(|text| !self.excluded_columns.iter().any(|c| text.split(|x: char| !x.is_alphanumeric() && x != '_').any(|w| w == c.column) || text.contains(&format!("\"{}\"", c.column))));
        }
        meta
    }
}

/// Secrets are held apart from configuration and never leave the server: the API returns
/// only which keys are set, MCP clients never see them, and logs never print them.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SourceSecrets {
    #[serde(default)]
    pub values: BTreeMap<String, String>,
}

impl std::fmt::Debug for SourceSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SourceSecrets({:?})", self.values.keys().collect::<Vec<_>>())
    }
}

impl SourceSecrets {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.values.get(k).map(|s| s.as_str())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PermissionReport {
    pub read_only_enforced: bool,
    pub mechanism: String,
    pub warnings: Vec<String>,
}

/// One call made to a source, recorded so every answer can show what was sent where.
#[derive(Clone, Debug, Serialize)]
pub struct SourceCall {
    pub source: String,
    pub statement: String,
    pub params: Vec<String>,
    pub rows: usize,
    pub millis: f64,
    pub pushed_filters: Vec<String>,
    pub join_filter: Option<String>,
    /// Which state of the data was read, where the source can name it: the version of a Delta
    /// table, or the snapshot of a database.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_version: Option<String>,
    /// With whose rights it ran: a role of the person who asked, or the service account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// When it was made, if that was for an earlier question.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// What a statement is labelled with that did not run in somebody's name.
pub const SERVICE_ACCOUNT: &str = "service account";

/// The setting of a source that says whose rights a question has there: `user` for the rights of
/// whoever asks. Without it every question reads with the account the source was connected with.
pub const RUN_AS: &str = "run_as";

pub fn runs_as_user(cfg: &SourceConfig) -> bool {
    cfg.settings.get(RUN_AS).is_some_and(|v| v.trim() == "user")
}

/// A source can only be asked in somebody's name where it knows how to take their place.
pub fn check_run_as(cfg: &SourceConfig) -> Result<()> {
    match cfg.settings.get(RUN_AS).map(|v| v.trim()).filter(|v| !v.is_empty()) {
        None | Some("service") => Ok(()),
        Some("user") if cfg.kind == SourceKind::Postgres => Ok(()),
        Some("user") => anyhow::bail!("Only PostgreSQL can run a question with the rights of whoever asks. This source reads with its own account"),
        Some(other) => anyhow::bail!("run_as is \"user\" or \"service\", not {other}"),
    }
}

/// For whom a question is asked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Actor {
    /// The server itself: reading a source to describe it.
    #[default]
    Server,
    /// Somebody who asked, by the address they sign in with where they have one.
    Person(Option<String>),
}

#[derive(Default, Debug)]
pub struct QueryLog {
    pub actor: Actor,
    pub calls: Mutex<Vec<SourceCall>>,
    /// The most rows that one statement may bring here from these sources.
    pub most: HashMap<String, usize>,
}

impl QueryLog {
    /// Fails when more rows came than may. A part of them would be a wrong answer.
    pub fn check(&self, source: &str, rows: usize) -> datafusion::error::Result<()> {
        match self.most.get(source) {
            Some(most) if rows > *most => Err(datafusion::error::DataFusionError::External(format!(
                "{source} would send more than {most} rows here to answer this. Add a condition, or let it count and add up: group by columns of one of its tables before you join. An administrator can change this limit at the source").into())),
            _ => Ok(()),
        }
    }
    /// Every statement says with whose rights it ran.
    pub fn push(&self, mut c: SourceCall) {
        c.account.get_or_insert_with(|| SERVICE_ACCOUNT.to_string());
        self.calls.lock().push(c);
    }
    pub fn take(&self) -> Vec<SourceCall> {
        std::mem::take(&mut *self.calls.lock())
    }
}

#[async_trait]
pub trait SourceAdapter: Send + Sync {
    fn config(&self) -> &SourceConfig;
    /// Catalogues, schemas, tables, columns, types, keys, constraints, lineage.
    async fn discover(&self) -> Result<SourceMeta>;
    /// The same when the server starts and knows what was there before: a source that is paid by
    /// use is not woken for it.
    async fn resume(&self, _known: SourceMeta) -> Result<SourceMeta> {
        self.discover().await
    }
    /// Goes on with what is known, without asking the source. Whether it can be reached shows
    /// with the first query.
    async fn remember(&self, _known: SourceMeta) {}
    /// Bounded distinct values with counts. Never returns rows.
    async fn distinct_values(&self, col: &ColumnRef, limit: i64) -> Result<ValueSample>;
    /// Bounded distinct codes with the name beside them, for two columns of one table. Nothing
    /// where the source has no such columns.
    async fn pairs(&self, _key: &ColumnRef, _name: &ColumnRef, _limit: i64) -> Result<Option<Pairs>> {
        Ok(None)
    }
    /// The smallest marks of the values of some columns of a table, read at once, for
    /// the search for relationships: no value leaves the source. A source stops by itself when nobody waits
    /// any more ([`crate::limits::look`]). Nothing where the source has no such columns.
    async fn marks(&self, _table: &TableRef, _columns: &[Pick], _look: &Look) -> Result<Option<Seen>> {
        Ok(None)
    }
    /// A live, read-only table for federated SQL.
    async fn table_provider(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>>;
    /// The same table as it was, where the source keeps that.
    async fn table_at(&self, _t: &TableRef, _when: When, _log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        Err(no_history(self.config()))
    }
    async fn permissions(&self) -> Result<PermissionReport>;
    /// Runs a read-only statement natively (used by SQL pass-through tests and health).
    async fn ping(&self) -> Result<String>;
}

/// Said by a source that only knows how its tables are now.
pub(crate) fn no_history(cfg: &SourceConfig) -> anyhow::Error {
    anyhow::anyhow!("{} only has its tables as they are now. Earlier states can be asked of Databricks, Snowflake and uploaded files; for others, save the result of a query to keep it", cfg.title)
}

pub type DynSource = Arc<dyn SourceAdapter>;

pub fn build(cfg: SourceConfig, secrets: SourceSecrets, meter: &Arc<Meter>) -> Result<DynSource> {
    let allowance = |cfg: &SourceConfig| Allowance::new(meter.clone(), cfg);
    Ok(match cfg.kind {
        SourceKind::Postgres => Arc::new(Patient::new(postgres::PostgresSource::new(cfg, secrets)?)),
        SourceKind::MySql => Arc::new(Patient::new(mysql::MySqlSource::new(cfg, secrets)?)),
        SourceKind::SqlServer => Arc::new(Patient::new(mssql::SqlServerSource::new(cfg, secrets)?)),
        SourceKind::Sqlite => Arc::new(sqlite::SqliteSource::new(cfg)?),
        SourceKind::Snowflake => Arc::new({
            let a = allowance(&cfg)?;
            snowflake::SnowflakeSource::new(cfg, secrets, a)?
        }),
        SourceKind::Databricks => Arc::new({
            let a = allowance(&cfg)?;
            databricks::DatabricksSource::new(cfg, secrets, a)?
        }),
        SourceKind::Csv => anyhow::bail!("uploaded files are read from their storage"),
        SourceKind::Lakehouse => Arc::new(lakehouse::LakehouseSource::new(cfg)?),
        SourceKind::RdfEndpoint => Arc::new(rdf_endpoint::RdfEndpointSource::new(cfg)?),
        SourceKind::DocumentStore => anyhow::bail!("document store adapters are designed (see docs/adapters.md) but not implemented in this release"),
    })
}

/// Only plain queries may reach a source. This is checked before anything is sent,
/// independently of the source's own permissions.
pub fn assert_read_only_sql(sql: &str) -> Result<()> {
    assert_read_only(sql, &datafusion::sql::sqlparser::dialect::GenericDialect {})
}

pub fn assert_read_only(sql: &str, dialect: &dyn datafusion::sql::sqlparser::dialect::Dialect) -> Result<()> {
    use datafusion::sql::sqlparser::{ast::Statement, parser::Parser};
    let stmts = Parser::parse_sql(dialect, sql).map_err(|e| anyhow::anyhow!("SQL syntax error: {e}"))?;
    if stmts.len() != 1 {
        anyhow::bail!("exactly one statement is allowed");
    }
    match &stmts[0] {
        Statement::Query(_) => Ok(()),
        Statement::Explain { .. } => Ok(()),
        other => anyhow::bail!("only read-only queries are allowed, not {}", other.to_string().split_whitespace().next().unwrap_or("this statement")),
    }
}

/// A source and how it is doing.
#[derive(Clone, Debug, Serialize)]
pub struct SourceStatus {
    pub config: SourceConfig,
    pub secrets_set: Vec<String>,
    pub connected: bool,
    /// An attempt is running or about to: until it ends, not being connected is no failure.
    pub connecting: bool,
    pub error: Option<String>,
    pub tables: usize,
    pub columns: usize,
    pub discovered_at: Option<String>,
    pub permissions: Option<PermissionReport>,
    /// Why the graph does not show the selected tables as they are now.
    pub graph_error: Option<String>,
    /// What a source that is paid by use did today, and may do.
    #[serde(default)]
    pub today: Option<crate::meter::Today>,
}
