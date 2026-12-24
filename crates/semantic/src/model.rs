//! Source-neutral physical metadata, as every adapter reports it. Native identifiers are
//! kept verbatim (`native_id`), so the graph can always point back at the source object.

use invariant_core::vocab::{ColumnRef, TableRef};
use serde::{Deserialize, Serialize};

/// A catalog entry can represent assets from different source types.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DataAsset {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub source: Option<String>,
    pub location: Option<String>,
    pub representation: String,
    pub selected: bool,
    pub status: String,
    pub last_synchronized: Option<String>,
    pub table_ref: Option<TableRef>,
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Postgres,
    #[serde(rename = "mysql")]
    MySql,
    /// Microsoft SQL Server and Azure SQL.
    #[serde(rename = "sqlserver")]
    SqlServer,
    Sqlite,
    Databricks,
    Snowflake,
    Lakehouse,
    /// CSV files uploaded into Invariant.
    Csv,
    DocumentStore,
    RdfEndpoint,
}

impl SourceKind {
    pub fn slug(&self) -> &'static str {
        match self {
            SourceKind::Postgres => "postgres",
            SourceKind::MySql => "mysql",
            SourceKind::SqlServer => "sqlserver",
            SourceKind::Sqlite => "sqlite",
            SourceKind::Databricks => "databricks",
            SourceKind::Snowflake => "snowflake",
            SourceKind::Lakehouse => "lakehouse",
            SourceKind::Csv => "csv",
            SourceKind::DocumentStore => "document_store",
            SourceKind::RdfEndpoint => "rdf_endpoint",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceMeta {
    pub id: String,
    pub kind: SourceKind,
    pub title: String,
    pub description: Option<String>,
    pub tables: Vec<TableMeta>,
    #[serde(default)]
    pub lineage: Vec<LineageEdge>,
}

impl SourceMeta {
    pub fn column(&self, c: &ColumnRef) -> anyhow::Result<&ColumnMeta> {
        self.tables.iter().find(|t| t.table == c.table).and_then(|t| t.column(&c.column)).ok_or_else(|| anyhow::anyhow!("column {} not found", c.display()))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TableMeta {
    pub table: TableRef,
    pub native_id: String,
    pub kind: String,
    pub comment: Option<String>,
    pub row_estimate: Option<i64>,
    pub columns: Vec<ColumnMeta>,
    #[serde(default)]
    pub primary_key: Vec<String>,
    #[serde(default)]
    pub foreign_keys: Vec<ForeignKey>,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ColumnMeta {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub ordinal: i32,
    pub comment: Option<String>,
    #[serde(default)]
    pub distinct_estimate: Option<i64>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub references: TableRef,
    pub referenced_columns: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LineageEdge {
    pub upstream: TableRef,
    pub downstream: TableRef,
}

/// Tag of a column that is a calculation of a metric view: it has no value for a single row.
pub const MEASURE: &str = "measure";

impl ColumnMeta {
    pub fn is_measure(&self) -> bool {
        self.tags.iter().any(|t| t == MEASURE)
    }
}

impl TableMeta {
    /// A view whose measures are calculated for the groups a query asks for (Unity Catalog).
    pub fn is_metric_view(&self) -> bool {
        self.kind == "METRIC_VIEW"
    }
    /// Read by running a query, so that looking at every column costs something. A
    /// materialized view is stored like a table.
    pub fn is_computed(&self) -> bool {
        self.kind == "VIEW" || self.is_metric_view()
    }
    pub fn column(&self, name: &str) -> Option<&ColumnMeta> {
        self.columns.iter().find(|c| c.name == name)
    }
    pub fn column_ref(&self, name: &str) -> ColumnRef {
        ColumnRef::new(self.table.clone(), name)
    }
}

/// A bounded sample of distinct values from one approved field.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ValueSample {
    pub column: ColumnRef,
    pub values: Vec<(String, i64)>,
    /// True when the field had more distinct values than the bound.
    pub truncated: bool,
    pub distinct_total: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sensitivity {
    Public,
    Internal,
    Secret,
}

/// What is read without being asked: codes and labels, never secrets, and no column with more different
/// values than `max_distinct`. A person can choose such a column all the same.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExtractionPolicy {
    pub max_distinct: i64,
}

impl Default for ExtractionPolicy {
    fn default() -> Self {
        ExtractionPolicy { max_distinct: 500 }
    }
}

/// Secrets are known by their names. They are excluded from extraction unless a reviewer
/// explicitly approves them.
pub fn classify_sensitivity(col: &ColumnMeta) -> Sensitivity {
    if let Some(decided) = col.decided() {
        return decided;
    }
    let n = col.name.to_ascii_lowercase();
    if ["password", "secret", "token", "api_key"].iter().any(|p| n.contains(p)) {
        return Sensitivity::Secret;
    }
    Sensitivity::Internal
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ExtractionDecision {
    Extract,
    SkipSensitive { sensitivity: Sensitivity },
    SkipHighCardinality { distinct: i64 },
    SkipType { data_type: String },
    SkipKey,
}

/// Whether a person may choose this column for a value dictionary. How many values it has is no
/// reason against it, and neither is that its codes are numbers.
pub fn may_be_chosen(decision: &ExtractionDecision, col: &ColumnMeta) -> bool {
    match decision {
        ExtractionDecision::Extract | ExtractionDecision::SkipHighCardinality { .. } => true,
        ExtractionDecision::SkipType { data_type } => {
            let t = data_type.to_ascii_lowercase();
            !col.is_measure() && ["int", "bool", "serial", "long", "short", "uuid"].iter().any(|k| t.contains(k)) && !["interval", "point"].iter().any(|k| t.contains(k))
        }
        _ => false,
    }
}

pub fn extraction_decision(table: &TableMeta, col: &ColumnMeta, policy: &ExtractionPolicy) -> ExtractionDecision {
    let s = classify_sensitivity(col);
    if s == Sensitivity::Secret {
        return ExtractionDecision::SkipSensitive { sensitivity: s };
    }
    if col.is_measure() {
        return ExtractionDecision::SkipType { data_type: col.data_type.clone() };
    }
    let t = col.data_type.to_ascii_lowercase();
    let textual = ["char", "text", "string", "varchar", "enum", "citext", "utf8"].iter().any(|k| t.contains(k));
    if !textual {
        return ExtractionDecision::SkipType { data_type: col.data_type.clone() };
    }
    // Single-column primary keys identify rows (transactions); they stay at the source.
    if table.primary_key.len() == 1 && table.primary_key[0] == col.name {
        return ExtractionDecision::SkipKey;
    }
    if let Some(d) = col.distinct_estimate
        && d > policy.max_distinct
    {
        return ExtractionDecision::SkipHighCardinality { distinct: d };
    }
    ExtractionDecision::Extract
}
