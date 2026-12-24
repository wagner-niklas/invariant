//! RDF endpoint adapter (SPARQL 1.1 Protocol). Classes become tables, their predicates
//! become columns, and queries run on the remote endpoint. Used for organisational RDF
//! stores and for refreshing local reference copies of public Linked Data.

use super::*;
use anyhow::{anyhow, bail};
use datafusion::arrow::array::{ArrayRef, StringArray};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::datasource::MemTable;
use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_semantic::model::*;
use serde_json::Value;
use std::time::Duration;

/// As many classes are read of an endpoint until somebody says how many.
const CLASSES: usize = 100;

pub struct RdfEndpointSource {
    cfg: SourceConfig,
    endpoint: String,
    http: reqwest::Client,
}

fn local(iri: &str) -> String {
    iri.rsplit(['#', '/']).find(|s| !s.is_empty()).unwrap_or(iri).to_string()
}

fn iri_ok(s: &str) -> bool {
    s.starts_with("http") && !s.contains(['<', '>', '"', ' ', '{', '}', '`', '\\'])
}

/// An answer as a table.
fn rows_of(v: &Value) -> (Vec<String>, Vec<Vec<Option<String>>>) {
    let vars: Vec<String> = v["head"]["vars"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
    let rows = v["results"]["bindings"].as_array().into_iter().flatten().map(|b| vars.iter().map(|k| b[k]["value"].as_str().map(str::to_string)).collect()).collect();
    (vars, rows)
}

impl RdfEndpointSource {
    pub fn new(cfg: SourceConfig) -> Result<Self> {
        let endpoint = cfg.settings.get("endpoint").ok_or_else(|| anyhow!("SPARQL endpoint URL is required"))?.clone();
        Ok(RdfEndpointSource { cfg, endpoint, http: reqwest::Client::builder().timeout(Duration::from_secs(60)).user_agent("Invariant/0.1 (SPARQL client)").build()? })
    }

    /// The answer, and how many rows the endpoint gives at most if it kept some back. Many of them
    /// cut a long answer without saying so in the body.
    async fn ask(&self, query: &str) -> Result<(Value, Option<usize>)> {
        let r = self.http.post(&self.endpoint).header("Accept", "application/sparql-results+json").form(&[("query", query)]).send().await?;
        if !r.status().is_success() {
            bail!("endpoint returned {}", r.status());
        }
        let said = |name: &str| r.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        // It ran out of time and gives what it had by then.
        if said("x-sql-state").is_some_and(|s| s == "S1TAT") {
            bail!("the endpoint stopped before its answer was complete");
        }
        let most = said("x-sparql-maxrows").and_then(|m| m.trim().parse::<usize>().ok()).filter(|m| *m > 0);
        let v: Value = r.json().await?;
        let rows = v["results"]["bindings"].as_array().map_or(0, Vec::len);
        Ok((v, most.filter(|m| rows >= *m)))
    }

    /// The whole answer to a query without an order of its own. If the endpoint gives only so many
    /// rows at once, the others are asked for in pages.
    async fn whole(&self, query: &str) -> Result<Value> {
        let (first, most) = self.ask(query).await?;
        let Some(most) = most else { return Ok(first) };
        let order: Vec<String> = first["head"]["vars"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).map(|v| format!("?{v}")).collect();
        let (mut all, mut rows) = (first, vec![]);
        loop {
            let (mut page, _) = self.ask(&format!("{query} ORDER BY {} LIMIT {most} OFFSET {}", order.join(" "), rows.len())).await?;
            let Some(more) = page["results"]["bindings"].as_array_mut().map(std::mem::take).filter(|m| !m.is_empty()) else { break };
            rows.extend(more);
        }
        all["results"]["bindings"] = Value::Array(rows);
        Ok(all)
    }

    /// Each row with the types and languages of its values.
    pub async fn bindings(&self, query: &str) -> Result<Vec<Value>> {
        Ok(self.whole(query).await?["results"]["bindings"].as_array_mut().map(std::mem::take).unwrap_or_default())
    }

    pub async fn select(&self, query: &str) -> Result<(Vec<String>, Vec<Vec<Option<String>>>)> {
        Ok(rows_of(&self.whole(query).await?))
    }

    fn class_of(&self, t: &TableRef) -> String {
        self.cfg.settings.get(&format!("class:{}", t.table)).cloned().unwrap_or_default()
    }
}

#[async_trait]
impl SourceAdapter for RdfEndpointSource {
    fn config(&self) -> &SourceConfig {
        &self.cfg
    }

    async fn discover(&self) -> Result<SourceMeta> {
        // Each class is a table and one more query. Whoever wants more of them, or fewer, says so.
        let limit: usize = self.cfg.settings.get("class_limit").and_then(|s| s.trim().parse().ok()).unwrap_or(CLASSES);
        let (_, mut classes) = self.select("SELECT ?c (COUNT(?s) AS ?n) WHERE { ?s a ?c } GROUP BY ?c").await?;
        let there = classes.len();
        let size = |r: &Vec<Option<String>>| r.get(1).cloned().flatten().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        classes.sort_by(|a, b| size(b).cmp(&size(a)).then(a[0].cmp(&b[0])));
        classes.truncate(limit);
        let left = there - classes.len();
        let mut tables = vec![];
        for row in classes {
            let Some(c) = row[0].clone().filter(|c| iri_ok(c)) else { continue };
            let n: i64 = row.get(1).cloned().flatten().and_then(|s| s.parse().ok()).unwrap_or(0);
            let (_, preds) = self.select(&format!("SELECT DISTINCT ?p WHERE {{ ?s a <{c}> ; ?p ?o }}")).await?;
            let mut columns =
                vec![ColumnMeta { name: "subject".into(), data_type: "iri".into(), nullable: false, ordinal: 1, comment: Some("Resource IRI".into()), distinct_estimate: Some(n), tags: vec![] }];
            for (i, p) in preds.into_iter().filter_map(|r| r[0].clone()).filter(|p| iri_ok(p)).enumerate() {
                columns.push(ColumnMeta { name: local(&p), data_type: "string".into(), nullable: true, ordinal: i as i32 + 2, comment: Some(p), distinct_estimate: None, tags: vec![] });
            }
            tables.push(TableMeta {
                table: TableRef::new(&self.cfg.id, "rdf", "classes", &local(&c)),
                native_id: c,
                kind: "RDF CLASS".into(),
                comment: None,
                row_estimate: Some(n),
                columns,
                primary_key: vec!["subject".into()],
                foreign_keys: vec![],
                constraints: vec![],
                tags: vec![],
            });
        }
        Ok(SourceMeta {
            id: self.cfg.id.clone(),
            kind: SourceKind::RdfEndpoint,
            title: self.cfg.title.clone(),
            description: Some(format!("SPARQL endpoint {}{}", self.endpoint, if left > 0 { format!(". Its {limit} largest classes are read, {left} more are there") } else { String::new() })),
            tables,
            lineage: vec![],
        })
    }

    async fn distinct_values(&self, col: &ColumnRef, limit: i64) -> Result<ValueSample> {
        let c = self.class_of(&col.table);
        let p = self.cfg.settings.get(&format!("predicate:{}.{}", col.table.table, col.column)).cloned().unwrap_or_default();
        if !iri_ok(&c) || !iri_ok(&p) {
            bail!("configure class and predicate IRIs for {}", col.display());
        }
        let (v, most) = self.ask(&format!("SELECT (STR(?v) AS ?x) (COUNT(*) AS ?n) WHERE {{ ?s a <{c}> ; <{p}> ?v }} GROUP BY ?v ORDER BY DESC(?n) LIMIT {}", limit + 1)).await?;
        let (_, rows) = rows_of(&v);
        let truncated = most.is_some() || rows.len() as i64 > limit;
        let values: Vec<(String, i64)> = rows.into_iter().take(limit as usize).filter_map(|r| Some((r[0].clone()?, r[1].clone()?.parse().ok()?))).collect();
        Ok(ValueSample { column: col.clone(), values, truncated, distinct_total: None })
    }

    async fn table_provider(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        let c = self.class_of(t);
        if !iri_ok(&c) {
            bail!("class IRI for {} is not configured", t.sql_name());
        }
        let q = format!("SELECT ?subject WHERE {{ ?subject a <{c}> }}");
        let t0 = std::time::Instant::now();
        let (_, rows) = self.select(&q).await?;
        log.push(SourceCall {
            data_version: None,
            account: None,
            read_at: None,
            source: self.cfg.id.clone(),
            statement: q,
            params: vec![],
            rows: rows.len(),
            millis: t0.elapsed().as_secs_f64() * 1000.0,
            pushed_filters: vec![],
            join_filter: None,
        });
        let schema = Arc::new(Schema::new(vec![Field::new("subject", DataType::Utf8, true)]));
        let col: ArrayRef = Arc::new(StringArray::from_iter(rows.into_iter().map(|r| r.into_iter().next().flatten())));
        let batch = RecordBatch::try_new(schema.clone(), vec![col])?;
        Ok(Arc::new(MemTable::try_new(schema, vec![vec![batch]])?))
    }

    async fn permissions(&self) -> Result<PermissionReport> {
        Ok(PermissionReport { read_only_enforced: true, mechanism: "Only SPARQL SELECT queries are sent over the SPARQL 1.1 Protocol.".into(), warnings: vec![] })
    }

    async fn ping(&self) -> Result<String> {
        self.ask("ASK { ?s ?p ?o }").await.map(|_| format!("{} reachable", self.endpoint))
    }
}
