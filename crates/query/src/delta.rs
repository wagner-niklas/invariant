//! The log of a Delta table, so that Databricks, Spark, Power BI and DuckDB can read what was
//! uploaded without asking this server (<https://github.com/delta-io/delta/blob/master/PROTOCOL.md>).
//!
//! The log is written by delta-rs, which also reads it back before each change: it refuses what
//! it could not read, and a version that somebody else wrote meanwhile. This module only says what
//! each version holds. Every upload replaces all rows, so version 0 makes the table, and each
//! version after it adds one file and takes the one before away.

use crate::uploads::{CsvColumn, Kind};
use anyhow::{Context, Result, bail};
use deltalake_core::DeltaTable;
use deltalake_core::kernel::Action;
use deltalake_core::kernel::transaction::{CommitBuilder, CommitData, TableReference};
use deltalake_core::logstore::{CommitOrBytes, LogStoreRef, StorageConfig, default_logstore};
use deltalake_core::protocol::{DeltaOperation, SaveMode};
use object_store::ObjectStore;
use object_store::prefix::PrefixStore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use url::Url;

/// What the log said so far.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Table {
    pub id: String,
    pub version: u64,
    /// Times without a time zone, and names that Parquet readers do not take otherwise. What a
    /// table needed once it keeps.
    #[serde(default, skip_serializing_if = "is_false")]
    pub local_times: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mapped: bool,
    /// The last number that was given to a column.
    #[serde(default)]
    pub columns: usize,
}

fn is_false(b: &bool) -> bool {
    !b
}

pub struct File<'a> {
    /// Its name in the folder of the table.
    pub name: &'a str,
    pub bytes: u64,
    pub rows: u64,
}

fn kind(k: Kind) -> &'static str {
    match k {
        Kind::Text => "string",
        Kind::Integer => "long",
        Kind::Number => "double",
        Kind::Boolean => "boolean",
        Kind::Date => "date",
        Kind::Timestamp => "timestamp_ntz",
        Kind::Moment => "timestamp",
    }
}

/// Where the entry of a version is, in the folder of the table.
pub fn entry(version: u64) -> String {
    format!("_delta_log/{version:020}.json")
}

fn actions(all: &[Value]) -> Result<Vec<Action>> {
    all.iter().map(|v| serde_json::from_value(v.clone()).context("describing a Delta table")).collect()
}

/// The log of the table in the folder at `url`, which `store` holds from its root.
fn log_of(store: Arc<dyn ObjectStore>, url: &Url) -> Result<LogStoreRef> {
    let folder = object_store::path::Path::from_url_path(url.path())?;
    let own: Arc<dyn ObjectStore> = Arc::new(PrefixStore::new(store.clone(), folder));
    Ok(default_logstore(own, store, url, &StorageConfig::default()))
}

/// Writes one version, or nothing: the entry of a version that is there already is never
/// replaced. Returns its number.
async fn commit(log: LogStoreRef, table: Option<&DeltaTable>, actions: Vec<Action>, operation: DeltaOperation, note: Option<&Value>, mapped: bool) -> Result<u64> {
    let state = table.map(|t| t.snapshot()).transpose()?;
    let mut about: HashMap<String, Value> = [("engineInfo".to_string(), Value::from(engine()))].into();
    about.extend(note.map(|n| ("userMetadata".to_string(), Value::from(n.to_string()))));
    // delta-rs does not write data into tables with column mapping yet, and so refuses to commit
    // to one. The data is written here; the entry still goes through its log store.
    if mapped && let Some(table) = table {
        let next = table.version().context("the table has no version")? + 1;
        let bytes = CommitData::new(actions, operation, about, vec![]).get_bytes()?;
        log.write_commit_entry(next, CommitOrBytes::LogBytes(bytes), uuid::Uuid::new_v4()).await?;
        return Ok(next);
    }
    let builder = CommitBuilder::default().with_actions(actions).with_max_retries(0).with_app_metadata(about);
    let done = builder.build(state.map(|s| s as &dyn TableReference), log, operation).await?;
    Ok(done.version())
}

impl Table {
    pub fn new() -> Table {
        Table { id: uuid::Uuid::new_v4().to_string(), ..Default::default() }
    }

    fn protocol(&self) -> Value {
        let features: Vec<&str> = [(self.mapped, "columnMapping"), (self.local_times, "timestampNtz")].into_iter().filter(|f| f.0).map(|f| f.1).collect();
        if features.is_empty() {
            json!({"protocol": {"minReaderVersion": 1, "minWriterVersion": 2}})
        } else {
            json!({"protocol": {"minReaderVersion": 3, "minWriterVersion": 7, "readerFeatures": features, "writerFeatures": features}})
        }
    }

    fn described(&mut self, name: &str, columns: &[CsvColumn], at: i64) -> Value {
        let fields: Vec<Value> = columns
            .iter()
            .map(|c| {
                let mut about = json!({});
                if self.mapped {
                    self.columns += 1;
                    about = json!({"delta.columnMapping.id": self.columns, "delta.columnMapping.physicalName": c.name});
                }
                json!({"name": c.name, "type": kind(c.kind), "nullable": true, "metadata": about})
            })
            .collect();
        let settings = if self.mapped { json!({"delta.columnMapping.mode": "name", "delta.columnMapping.maxColumnId": self.columns.to_string()}) } else { json!({}) };
        json!({"metaData": {"id": self.id, "name": name, "format": {"provider": "parquet", "options": {}}, "schemaString": json!({"type": "struct", "fields": fields}).to_string(), "partitionColumns": [], "configuration": settings, "createdTime": at}})
    }

    fn needs(&mut self, columns: &[CsvColumn]) {
        self.local_times |= columns.iter().any(|c| c.kind == Kind::Timestamp);
        self.mapped |= columns.iter().any(|c| c.name.contains([' ', ',', ';', '{', '}', '(', ')', '\n', '\t', '=']));
    }

    /// Version 0: the table without rows.
    pub async fn begin(&mut self, store: Arc<dyn ObjectStore>, url: &Url, name: &str, columns: &[CsvColumn], at: i64) -> Result<()> {
        self.needs(columns);
        let said = actions(&[self.protocol(), self.described(name, columns, at)])?;
        let (Some(Action::Protocol(protocol)), Some(Action::Metadata(metadata))) = (said.first(), said.get(1)) else { bail!("a Delta table needs a protocol and a description") };
        let operation = DeltaOperation::Create { mode: SaveMode::ErrorIfExists, location: url.clone(), protocol: protocol.clone(), metadata: metadata.clone() };
        let version = commit(log_of(store, url)?, None, said.clone(), operation, None, false).await?;
        if version != 0 {
            bail!("there is a table at {url} already");
        }
        Ok(())
    }

    /// The next version: `new` in place of `old`. `note` says where it comes from.
    #[allow(clippy::too_many_arguments)]
    pub async fn next(&mut self, store: Arc<dyn ObjectStore>, url: &Url, name: &str, columns: &[CsvColumn], old: Option<&File<'_>>, new: &File<'_>, note: &Value, at: i64) -> Result<()> {
        let mut table = DeltaTable::new(log_of(store, url)?);
        table.load().await.with_context(|| format!("reading the Delta table at {url}"))?;
        let there = table.version();
        if there != Some(self.version) {
            bail!("the Delta table at {url} is at version {there:?}, not {}: does another server write into the same folder?", self.version);
        }
        let before = self.protocol();
        self.needs(columns);
        let mut all = vec![];
        if self.protocol() != before {
            all.push(self.protocol());
        }
        all.push(self.described(name, columns, at));
        if let Some(o) = old {
            all.push(json!({"remove": {"path": o.name, "deletionTimestamp": at, "dataChange": true, "extendedFileMetadata": true, "partitionValues": {}, "size": o.bytes}}));
        }
        all.push(json!({"add": {"path": new.name, "partitionValues": {}, "size": new.bytes, "modificationTime": at, "dataChange": true, "stats": json!({"numRecords": new.rows}).to_string()}}));
        let operation = DeltaOperation::Write { mode: SaveMode::Overwrite, partition_by: Some(vec![]), predicate: None };
        self.version = commit(table.log_store(), Some(&table), actions(&all)?, operation, Some(note), self.mapped).await?;
        Ok(())
    }
}

fn engine() -> String {
    format!("Invariant/{}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_table_only_asks_of_a_reader_what_it_needs() {
        let column = |name: &str, kind| CsvColumn { name: name.into(), kind };
        let store: Arc<dyn ObjectStore> = Arc::new(object_store::memory::InMemory::new());
        let url = Url::parse("memory:///orders").unwrap();
        let read = async |version: u64| -> Vec<Value> {
            use object_store::ObjectStoreExt;
            let bytes = store.get(&format!("orders/{}", entry(version)).into()).await.unwrap().bytes().await.unwrap();
            std::str::from_utf8(&bytes).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
        };
        let said = |lines: &[Value], what: &str| lines.iter().find(|l| !l[what].is_null()).map(|l| l[what].clone());
        let file = |name| File { name, bytes: 9, rows: 2 };

        let mut t = Table::new();
        t.begin(store.clone(), &url, "orders", &[column("id", Kind::Integer)], 1).await.unwrap();
        assert_eq!(said(&read(0).await, "protocol").unwrap(), json!({"minReaderVersion": 1, "minWriterVersion": 2}));
        t.next(store.clone(), &url, "orders", &[column("id", Kind::Integer)], None, &file("a.parquet"), &json!({}), 2).await.unwrap();
        let same = read(1).await;
        assert!(said(&same, "protocol").is_none() && said(&same, "remove").is_none());
        t.next(store.clone(), &url, "orders", &[column("Order no", Kind::Integer), column("at", Kind::Timestamp)], Some(&file("a.parquet")), &file("b.parquet"), &json!({}), 3).await.unwrap();
        let odd = read(2).await;
        let features = said(&odd, "protocol").unwrap()["readerFeatures"].to_string();
        assert!(features.contains("columnMapping") && features.contains("timestampNtz"), "{features}");
        assert_eq!(said(&odd, "metaData").unwrap()["configuration"]["delta.columnMapping.maxColumnId"], "2");
        assert_eq!((said(&odd, "remove").unwrap()["path"].as_str(), said(&odd, "add").unwrap()["path"].as_str()), (Some("a.parquet"), Some("b.parquet")));

        // Somebody who did not see the last version cannot write over it.
        let mut behind = Table { version: 1, ..t.clone() };
        assert!(behind.next(store.clone(), &url, "orders", &[column("id", Kind::Integer)], None, &file("x.parquet"), &json!({}), 4).await.is_err());
        // It never takes back what a reader has to know.
        t.next(store.clone(), &url, "orders", &[column("id", Kind::Integer)], None, &file("c.parquet"), &json!({}), 4).await.unwrap();
        assert!(t.mapped && t.local_times && t.version == 3 && t.columns == 3 && entry(3) == "_delta_log/00000000000000000003.json");
    }
}
