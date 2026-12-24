//! Lakehouse adapter for open table files (Parquet and CSV) on local or mounted storage.
//!
//! Layout: `<root>/<schema>/<table>.parquet|csv` or `<root>/<schema>/<table>/*.parquet`.
//! DataFusion reads the files in place with projection, predicate and row-group pruning.
//! Optional sidecar `<root>/<schema>/_meta.json` supplies comments, primary and foreign
//! keys (Parquet has no constraint metadata).
//!
//! Uploaded files (`crate::uploads`) are read the same way; there a manifest says which file
//! holds which version of which table, and they may be in an object storage.

use super::*;
use anyhow::anyhow;
use datafusion::arrow::array::BooleanArray;
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use datafusion::catalog::Session;
use datafusion::datasource::TableType;
use datafusion::datasource::file_format::csv::CsvFormat;
use datafusion::datasource::file_format::parquet::ParquetFormat;
use datafusion::datasource::listing::{ListingOptions, ListingTable, ListingTableConfig, ListingTableUrl};
use datafusion::logical_expr::{Expr, TableProviderFilterPushDown};
use datafusion::physical_plan::ExecutionPlan;
use datafusion::prelude::SessionContext;
use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_core::when::When;
use invariant_semantic::model::*;
use invariant_semantic::things::Pairs;
use std::path::PathBuf;

pub struct LakehouseSource {
    cfg: SourceConfig,
    root: PathBuf,
    ctx: SessionContext,
    /// Where uploaded files are.
    storage: Option<crate::storage::Storage>,
    /// The types of the columns of a CSV file, as long as the file is the same.
    csv: parking_lot::Mutex<std::collections::HashMap<PathBuf, (Option<std::time::SystemTime>, u64, SchemaRef)>>,
}

/// How many rows say what type a column of a CSV file has.
const TYPED_BY: usize = 100_000;

impl LakehouseSource {
    pub fn new(cfg: SourceConfig) -> Result<Self> {
        let root = PathBuf::from(cfg.settings.get("path").ok_or_else(|| anyhow!("lakehouse path is required"))?);
        Ok(LakehouseSource { cfg, root, ctx: SessionContext::new(), storage: None, csv: Default::default() })
    }

    /// The tables made of uploaded files.
    pub fn uploaded(cfg: SourceConfig, storage: crate::storage::Storage) -> Result<Self> {
        let mut s = LakehouseSource::new(cfg)?;
        storage.register(&s.ctx.runtime_env());
        s.storage = Some(storage);
        Ok(s)
    }

    /// Queries of their own, with the files within reach.
    fn session(&self) -> SessionContext {
        let ctx = SessionContext::new();
        if let Some(s) = &self.storage {
            s.register(&ctx.runtime_env())
        }
        ctx
    }

    /// Schema, table and kind of every table.
    fn tables(&self) -> Result<Vec<(String, String, String)>> {
        if self.storage.is_some() {
            return Ok(crate::uploads::manifest(&self.root)?.into_keys().map(|t| (crate::uploads::SCHEMA.into(), t, "UPLOADED FILE".into())).collect());
        }
        let mut out = vec![];
        let mut schemas: Vec<_> = std::fs::read_dir(&self.root)?.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).collect();
        schemas.sort_by_key(|e| e.file_name());
        for s in schemas {
            let schema = s.file_name().to_string_lossy().to_string();
            if !self.cfg.schemas.is_empty() && !self.cfg.schemas.contains(&schema) {
                continue;
            }
            let mut entries: Vec<_> = std::fs::read_dir(s.path())?.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let p = e.path();
                if p.is_dir() {
                    out.push((schema.clone(), e.file_name().to_string_lossy().to_string(), "PARQUET DATASET".into()));
                } else if let Some(x) = p.extension().and_then(|x| x.to_str()).filter(|x| ["parquet", "csv"].contains(x)) {
                    out.push((schema.clone(), p.file_stem().unwrap().to_string_lossy().to_string(), format!("{} FILE", x.to_uppercase())));
                }
            }
        }
        Ok(out)
    }

    fn catalog(&self) -> String {
        self.cfg.settings.get("catalog").cloned().unwrap_or_else(|| self.root.file_name().and_then(|s| s.to_str()).unwrap_or("lake").to_string())
    }

    fn locate(&self, t: &TableRef) -> Result<(PathBuf, &'static str)> {
        let dir = self.root.join(&t.schema);
        for (ext, kind) in [("parquet", "parquet"), ("csv", "csv")] {
            let f = dir.join(format!("{}.{ext}", t.table));
            if f.exists() {
                return Ok((f, kind));
            }
        }
        let d = dir.join(&t.table);
        if d.is_dir() {
            return Ok((d, "parquet"));
        }
        Err(anyhow!("no files for {}", t.sql_name()))
    }

    /// The file of an uploaded table, now or at another time.
    /// Where the file of a version is, and which version it is.
    fn upload(&self, storage: &crate::storage::Storage, t: &TableRef, when: Option<When>) -> Result<(ListingTableUrl, String)> {
        let f = crate::uploads::manifest(&self.root)?.remove(&t.table).ok_or_else(|| anyhow!("no uploaded file for {}", t.sql_name()))?;
        let f = f.at(&t.table, when)?;
        Ok((ListingTableUrl::parse(storage.url(&format!("{}/{}", self.cfg.id, f.file)))?, format!("delta:{}", f.version())))
    }

    async fn listing(&self, t: &TableRef) -> Result<ListingTable> {
        Ok(self.listing_at(t, None).await?.0)
    }

    async fn listing_at(&self, t: &TableRef, when: Option<When>) -> Result<(ListingTable, Option<String>)> {
        if let Some(s) = &self.storage {
            let (url, version) = self.upload(s, t, when)?;
            let opts = ListingOptions::new(Arc::new(ParquetFormat::default())).with_file_extension(".parquet");
            let schema = opts.infer_schema(&self.ctx.state(), &url).await.map_err(|e| anyhow!("the file of {} cannot be read from {}: {e}", t.sql_name(), s.place()))?;
            return Ok((ListingTable::try_new(ListingTableConfig::new(url).with_listing_options(opts).with_schema(schema))?, Some(version)));
        }
        let (path, kind) = self.locate(t)?;
        let mut url = path.canonicalize()?.to_string_lossy().to_string();
        if path.is_dir() && !url.ends_with('/') {
            url.push('/');
        }
        let url = ListingTableUrl::parse(&url)?;
        let opts = match kind {
            "csv" => ListingOptions::new(Arc::new(CsvFormat::default().with_has_header(true))).with_file_extension(".csv"),
            _ => ListingOptions::new(Arc::new(ParquetFormat::default())).with_file_extension(".parquet"),
        };
        let schema = if kind == "csv" { self.typed(&path, &url, &opts).await? } else { opts.infer_schema(&self.ctx.state(), &url).await? };
        Ok((ListingTable::try_new(ListingTableConfig::new(url).with_listing_options(opts).with_schema(schema))?, None))
    }

    /// The types of a CSV file. A number that starts with a zero is the name of something: read as a
    /// number it would lose the zero, and `01002000` and `1002000` could not be told apart.
    async fn typed(&self, path: &std::path::Path, url: &ListingTableUrl, opts: &ListingOptions) -> Result<SchemaRef> {
        let about = std::fs::metadata(path)?;
        let now = (about.modified().ok(), about.len());
        if let Some((at, size, schema)) = self.csv.lock().get(path)
            && (*at, *size) == now
        {
            return Ok(schema.clone());
        }
        let schema = opts.infer_schema(&self.ctx.state(), url).await?;
        let numbers: Vec<usize> = (0..schema.fields().len()).filter(|i| schema.field(*i).data_type().is_numeric()).collect();
        let mut fields: Vec<Field> = schema.fields().iter().map(|f| f.as_ref().clone()).collect();
        if !numbers.is_empty() {
            let text = Arc::new(Schema::new(fields.iter().map(|f| Field::new(f.name(), DataType::Utf8, true)).collect::<Vec<_>>()));
            let ctx = SessionContext::new();
            ctx.register_table("t", Arc::new(ListingTable::try_new(ListingTableConfig::new(url.clone()).with_listing_options(opts.clone()).with_schema(text))?))?;
            let coded: Vec<String> = numbers.iter().map(|i| format!("coalesce(bool_or(regexp_like(\"{}\", '^[+-]?0[0-9]')), false)", fields[*i].name().replace('"', "\"\""))).collect();
            let found = ctx.sql(&format!("SELECT {} FROM (SELECT * FROM t LIMIT {TYPED_BY})", coded.join(", "))).await?.collect().await?;
            if let Some(b) = found.first().filter(|b| b.num_rows() > 0) {
                for (c, i) in numbers.iter().enumerate() {
                    if b.column(c).as_any().downcast_ref::<BooleanArray>().is_some_and(|v| v.value(0)) {
                        fields[*i] = Field::new(fields[*i].name(), DataType::Utf8, true);
                    }
                }
            }
        }
        let schema: SchemaRef = Arc::new(Schema::new(fields));
        self.csv.lock().insert(path.to_path_buf(), (now.0, now.1, schema.clone()));
        Ok(schema)
    }

    fn sidecar(&self, schema: &str) -> serde_json::Value {
        std::fs::read(self.root.join(schema).join("_meta.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
}

#[async_trait]
impl SourceAdapter for LakehouseSource {
    fn config(&self) -> &SourceConfig {
        &self.cfg
    }

    async fn discover(&self) -> Result<SourceMeta> {
        let catalog = self.catalog();
        let mut tables = vec![];
        let mut sides: std::collections::BTreeMap<String, serde_json::Value> = Default::default();
        for (schema, name, kind) in self.tables()? {
            let side = sides.entry(schema.clone()).or_insert_with(|| self.sidecar(&schema));
            let tref = TableRef::new(&self.cfg.id, &catalog, &schema, &name);
            let lt = self.listing(&tref).await?;
            let arrow = lt.schema();
            // Given as text, a name would be read as SQL and lose its capitals.
            let exact = datafusion::common::TableReference::bare(name.as_str());
            self.ctx.deregister_table(exact.clone()).ok();
            self.ctx.register_table(exact, Arc::new(lt))?;
            let tside = &side["tables"][&name];
            let mut columns = vec![];
            for (i, f) in arrow.fields().iter().enumerate() {
                let textual = matches!(f.data_type(), DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8);
                let distinct = if textual {
                    let df = self.ctx.sql(&format!("SELECT approx_distinct(\"{}\") FROM \"{}\"", f.name().replace('"', "\"\""), name.replace('"', "\"\""))).await?;
                    let b = df.collect().await?;
                    b.first().and_then(|b| b.column(0).as_any().downcast_ref::<datafusion::arrow::array::UInt64Array>().map(|a| a.value(0) as i64))
                } else {
                    None
                };
                columns.push(ColumnMeta {
                    name: f.name().clone(),
                    data_type: f.data_type().to_string(),
                    nullable: f.is_nullable(),
                    ordinal: i as i32 + 1,
                    comment: tside["columns"][f.name()].as_str().map(str::to_string),
                    distinct_estimate: distinct,
                    tags: vec![],
                });
            }
            let rows = self.ctx.sql(&format!("SELECT count(*) FROM \"{}\"", name.replace('"', "\"\""))).await?.collect().await?;
            let row_estimate = rows.first().and_then(|b| b.column(0).as_any().downcast_ref::<datafusion::arrow::array::Int64Array>().map(|a| a.value(0)));
            let pk: Vec<String> = tside["primary_key"].as_array().cloned().unwrap_or_default().iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
            let fks = tside["foreign_keys"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .filter_map(|fk| {
                    let r: Vec<&str> = fk["references"].as_str()?.split('.').collect();
                    Some(ForeignKey {
                        name: fk["name"].as_str().unwrap_or("fk").into(),
                        columns: fk["columns"].as_array()?.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
                        references: TableRef::new(&self.cfg.id, &catalog, r.first()?, r.get(1)?),
                        referenced_columns: fk["referenced_columns"].as_array()?.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
                    })
                })
                .collect();
            tables.push(TableMeta {
                table: tref,
                native_id: if self.storage.is_some() {
                    format!("upload:{}/{name}", self.cfg.id)
                } else {
                    format!("file://{}", self.locate(&TableRef::new(&self.cfg.id, &catalog, &schema, &name))?.0.canonicalize()?.display())
                },
                kind,
                comment: tside["comment"].as_str().map(str::to_string),
                row_estimate,
                columns,
                primary_key: pk,
                foreign_keys: fks,
                constraints: vec![],
                tags: vec![],
            });
        }
        Ok(SourceMeta {
            id: self.cfg.id.clone(),
            kind: self.cfg.kind.clone(),
            title: self.cfg.title.clone(),
            description: Some(if self.storage.is_some() { "Uploaded files".into() } else { format!("Open table files under {}", self.root.display()) }),
            tables,
            lineage: vec![],
        })
    }

    async fn distinct_values(&self, col: &ColumnRef, limit: i64) -> Result<ValueSample> {
        let lt = self.listing(&col.table).await?;
        let ctx = self.session();
        ctx.register_table("t", Arc::new(lt))?;
        let c = format!("\"{}\"", col.column.replace('"', "\"\""));
        let df = ctx.sql(&format!("SELECT CAST({c} AS VARCHAR) AS v, count(*) AS n FROM t WHERE {c} IS NOT NULL GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT {}", limit + 1)).await?;
        let batches = df.collect().await?;
        let mut values = vec![];
        for b in batches {
            let v = datafusion::arrow::compute::cast(b.column(0), &DataType::Utf8)?;
            let v = v.as_any().downcast_ref::<datafusion::arrow::array::StringArray>().unwrap().clone();
            let n = b.column(1).as_any().downcast_ref::<datafusion::arrow::array::Int64Array>().unwrap().clone();
            for i in 0..b.num_rows() {
                values.push((v.value(i).to_string(), n.value(i)));
            }
        }
        let truncated = values.len() as i64 > limit;
        values.truncate(limit as usize);
        let n = values.len() as i64;
        Ok(ValueSample { column: col.clone(), values, truncated, distinct_total: if truncated { None } else { Some(n) } })
    }

    async fn pairs(&self, key: &ColumnRef, name: &ColumnRef, limit: i64) -> Result<Option<Pairs>> {
        use datafusion::arrow::{
            array::{Array, Int64Array, StringArray},
            compute::cast,
        };
        let ctx = self.session();
        ctx.register_table("t", Arc::new(self.listing(&key.table).await?))?;
        let [k, n] = [key, name].map(|c| format!("\"{}\"", c.column.replace('"', "\"\"")));
        let df = ctx.sql(&format!("SELECT CAST({k} AS VARCHAR) AS k, CAST({n} AS VARCHAR) AS v, count(*) AS n FROM t WHERE {k} IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2 LIMIT {}", limit + 1)).await?;
        let mut values = vec![];
        for b in df.collect().await? {
            let [k, v] = [cast(b.column(0), &DataType::Utf8)?, cast(b.column(1), &DataType::Utf8)?];
            let [k, v] = [&k, &v].map(|c| c.as_any().downcast_ref::<StringArray>().unwrap());
            let n = b.column(2).as_any().downcast_ref::<Int64Array>().unwrap();
            values.extend((0..b.num_rows()).map(|i| (k.value(i).to_string(), (!v.is_null(i)).then(|| v.value(i).to_string()), n.value(i))));
        }
        let truncated = values.len() as i64 > limit;
        values.truncate(limit as usize);
        Ok(Some(Pairs { values, truncated }))
    }

    async fn marks(&self, table: &TableRef, columns: &[Pick], look: &Look) -> Result<Option<Seen>> {
        use datafusion::arrow::{
            array::{Array, StringArray},
            compute::cast,
        };
        use futures::StreamExt;
        let ctx = self.session();
        ctx.register_table("t", Arc::new(self.listing(table).await?))?;
        let mut keep = marks::Keeper::new(columns, look);
        let names: Vec<_> = keep.columns.iter().enumerate().map(|(i, c)| format!("CAST(\"{}\" AS VARCHAR) AS c{i}", c.replace('"', "\"\""))).collect();
        let limit = look.rows.map(|n| format!(" LIMIT {n}")).unwrap_or_default();
        let mut read = ctx.sql(&format!("SELECT {} FROM t{limit}", names.join(", "))).await?.execute_stream().await?;
        while let Some(b) = read.next().await {
            let b = b?;
            let all = b.columns().iter().map(|c| cast(c, &DataType::Utf8)).collect::<Result<Vec<_>, _>>()?;
            let all: Vec<&StringArray> = all.iter().map(|v| v.as_any().downcast_ref().unwrap()).collect();
            for r in 0..b.num_rows() {
                keep.row(|c| all[c].is_valid(r).then(|| all[c].value(r)));
            }
        }
        Ok(Some(keep.done()))
    }

    async fn table_provider(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        let (table, version) = self.listing_at(t, None).await?;
        Ok(Arc::new(LoggedTable { inner: Arc::new(table), version, source: self.cfg.id.clone(), name: t.sql_name(), storage: self.storage.clone(), log }))
    }

    async fn table_at(&self, t: &TableRef, when: When, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        if self.storage.is_none() {
            return Err(no_history(&self.cfg));
        }
        let name = format!("{} {when}", t.sql_name());
        let (table, version) = self.listing_at(t, Some(when)).await?;
        Ok(Arc::new(LoggedTable { inner: Arc::new(table), version, source: self.cfg.id.clone(), name, storage: self.storage.clone(), log }))
    }

    async fn permissions(&self) -> Result<PermissionReport> {
        if let Some(s) = &self.storage {
            return Ok(PermissionReport {
                read_only_enforced: true,
                mechanism: format!("The files are kept on {}. Only uploading a new version or deleting a table changes them; queries cannot.", s.place()),
                warnings: vec![],
            });
        }
        Ok(PermissionReport { read_only_enforced: true, mechanism: "Files are opened for reading only; Invariant never writes to the lakehouse path.".into(), warnings: vec![] })
    }

    async fn ping(&self) -> Result<String> {
        if self.storage.is_some() {
            return Ok(format!("{} uploaded files", crate::uploads::manifest(&self.root)?.len()));
        }
        Ok(format!("{} ({} schemas)", self.root.display(), std::fs::read_dir(&self.root)?.count()))
    }
}

/// Records which filters reach the file scan.
#[derive(Debug)]
pub struct LoggedTable {
    inner: Arc<dyn TableProvider>,
    source: String,
    name: String,
    version: Option<String>,
    storage: Option<crate::storage::Storage>,
    log: Arc<QueryLog>,
}

#[async_trait]
impl TableProvider for LoggedTable {
    fn schema(&self) -> datafusion::arrow::datatypes::SchemaRef {
        self.inner.schema()
    }
    fn table_type(&self) -> TableType {
        TableType::Base
    }
    fn supports_filters_pushdown(&self, f: &[&Expr]) -> datafusion::error::Result<Vec<TableProviderFilterPushDown>> {
        self.inner.supports_filters_pushdown(f)
    }
    async fn scan(&self, state: &dyn Session, projection: Option<&Vec<usize>>, filters: &[Expr], limit: Option<usize>) -> datafusion::error::Result<Arc<dyn ExecutionPlan>> {
        self.log.push(SourceCall {
            data_version: self.version.clone(),
            account: None,
            read_at: None,
            source: self.source.clone(),
            statement: format!("scan {} columns={:?} limit={:?}", self.name, projection.map(|p| p.iter().map(|&i| self.inner.schema().field(i).name().clone()).collect::<Vec<_>>()), limit),
            params: vec![],
            rows: 0,
            millis: 0.0,
            pushed_filters: filters.iter().map(|f| f.to_string()).collect(),
            join_filter: None,
        });
        if let Some(s) = &self.storage {
            s.register(state.runtime_env())
        }
        self.inner.scan(state, projection, filters, limit).await
    }
}
