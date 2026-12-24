//! Design A: Oxigraph (RocksDB) for the graph + Apache DataFusion for relational work, joined
//! at an Arrow boundary (what Invariant ships).
//! Design B: RDF Fusion, SPARQL compiled to DataFusion plans over Delta Lake quad tables.
//! Both run the same SPARQL text over the same quads; the relational side (live rows) is the
//! same DataFusion code for both, so the graph engine and its storage are the variable.

use crate::dataset::{self, Spec, BASE};
use crate::stats::{ms, summarize, Summary};
use anyhow::{Context, Result, anyhow, bail};
use datafusion::arrow::array::{Array, Float64Array, Int64Array, StringArray};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::datasource::MemTable;
use datafusion::execution::SessionStateBuilder;
use datafusion::prelude::SessionContext;
use futures::StreamExt;
use invariant_semantic::resolve::ResolverIndex;
use invariant_semantic::store::{Changeset, KnowledgeStore, RevisionKind};
use oxigraph::model::*;
use rdf_fusion::encoding::QuadStorageEncodingName;
use rdf_fusion::execution::results::QueryResults;
use rdf_fusion::store::Store as FusionStore;
use rdf_fusion_execution::{RdfFusionContextBuilder, session_config_from_env_for_rdf_fusion};
use rdf_fusion_storage::delta::{DeltaQuadsStorageBuilder, LoadMode};
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PRE: &str = "PREFIX inv: <https://w3id.org/invariant/ns#>\nPREFIX skos: <http://www.w3.org/2004/02/skos/core#>\n";

pub fn encoding_name(s: &str) -> Result<QuadStorageEncodingName> {
    Ok(match s {
        "object_id" => QuadStorageEncodingName::ObjectId,
        "plain_term" => QuadStorageEncodingName::PlainTerm,
        "string" => QuadStorageEncodingName::String,
        _ => bail!("unknown encoding {s}"),
    })
}

/// Opens (or creates) a Delta Lake-backed RDF Fusion store in `dir` on the local disk.
pub async fn open_b(dir: &Path, enc: QuadStorageEncodingName) -> Result<FusionStore> {
    use deltalake::logstore::{IORuntime, StorageConfig, logstore_with};
    use object_store::ObjectStore;
    use object_store::local::LocalFileSystem;
    std::fs::create_dir_all(dir)?;
    let dir = dir.canonicalize()?;
    let os: Arc<dyn ObjectStore> = Arc::new(LocalFileSystem::new());
    let url = url::Url::from_directory_path(&dir).map_err(|_| anyhow!("bad dir"))?;
    let log = logstore_with(os, &url, StorageConfig::default().with_io_runtime(IORuntime::RT(tokio::runtime::Handle::current())))
        .context("delta log store")?;
    let storage = DeltaQuadsStorageBuilder::new()
        .with_log_store(log)
        .with_encoding(enc)
        .with_load_mode(LoadMode::Load(Box::new(
            // The loader reads storage settings (single-node object ids) from this session.
            SessionStateBuilder::new().with_config(session_config_from_env_for_rdf_fusion()?.into()).build(),
        )))
        .build()
        .await
        .map_err(|e| anyhow!("delta storage: {e}"))?;
    let ctx = RdfFusionContextBuilder::new(Arc::new(storage))
        .with_session_config(Some(session_config_from_env_for_rdf_fusion()?))
        .build()?;
    Ok(FusionStore::new(ctx))
}

/// A SELECT result as plain strings (lexical forms), for comparing engines.
pub type Rows = Vec<Vec<String>>;

fn lex(t: Option<&Term>) -> String {
    match t {
        Some(Term::NamedNode(n)) => n.as_str().to_string(),
        Some(Term::Literal(l)) => l.value().to_string(),
        Some(Term::BlankNode(b)) => format!("_:{}", b.as_str()),
        _ => String::new(),
    }
}

pub fn q_a(ks: &KnowledgeStore, q: &str, vars: &[&str]) -> Result<Rows> {
    let t = ks.sparql(&format!("{PRE}{q}"), &[])?.table()?;
    let idx: Vec<Option<usize>> = vars.iter().map(|v| t.variables.iter().position(|x| x == v)).collect();
    Ok(t.rows.iter().map(|r| idx.iter().map(|i| lex(i.and_then(|i| r[i].as_ref()))).collect()).collect())
}

pub async fn q_b(st: &FusionStore, q: &str, vars: &[&str]) -> Result<Rows> {
    let res = st.query(&format!("{PRE}{q}")).await.map_err(|e| anyhow!("{e}"))?;
    let QueryResults::Solutions(mut s) = res else { bail!("not a SELECT") };
    let mut out = vec![];
    while let Some(sol) = s.next().await {
        let sol = sol.map_err(|e| anyhow!("{e}"))?;
        out.push(vars.iter().map(|v| lex(sol.get(*v))).collect());
    }
    Ok(out)
}

fn sorted(mut r: Rows) -> Rows {
    r.sort();
    r
}

#[derive(Serialize, Default)]
pub struct Side {
    pub ok: bool,
    pub error: Option<String>,
    pub latency: Option<Summary>,
    pub rows: Option<usize>,
    pub extra: serde_json::Value,
}

#[derive(Serialize)]
pub struct Workload {
    pub name: String,
    pub what: String,
    pub a: Side,
    pub b: Side,
    pub results_agree: Option<bool>,
}

fn side(samples: &[Duration], rows: usize) -> Side {
    Side { ok: true, error: None, latency: Some(summarize(samples)), rows: Some(rows), extra: serde_json::Value::Null }
}
fn failed(e: anyhow::Error) -> Side {
    Side { ok: false, error: Some(format!("{e:#}")), ..Default::default() }
}

async fn compare<FA, FB, FutA, FutB>(name: &str, what: &str, runs: usize, mut fa: FA, mut fb: FB) -> Workload
where
    FA: FnMut(usize) -> FutA,
    FutA: std::future::Future<Output = Result<Rows>>,
    FB: FnMut(usize) -> FutB,
    FutB: std::future::Future<Output = Result<Rows>>,
{
    let mut ta = vec![];
    let mut ra = None;
    let mut a = Side::default();
    for k in 0..runs + 1 {
        let t = Instant::now();
        match fa(k).await {
            Ok(r) => {
                if k > 0 {
                    ta.push(t.elapsed());
                }
                ra.get_or_insert(sorted(r));
            }
            Err(e) => {
                a = failed(e);
                break;
            }
        }
    }
    if a.error.is_none() {
        a = side(&ta, ra.as_ref().map(|r| r.len()).unwrap_or(0));
    }
    let mut tb = vec![];
    let mut rb = None;
    let mut b = Side::default();
    for k in 0..runs + 1 {
        let t = Instant::now();
        match fb(k).await {
            Ok(r) => {
                if k > 0 {
                    tb.push(t.elapsed());
                }
                rb.get_or_insert(sorted(r));
            }
            Err(e) => {
                b = failed(e);
                break;
            }
        }
    }
    if b.error.is_none() {
        b = side(&tb, rb.as_ref().map(|r| r.len()).unwrap_or(0));
    }
    let agree = match (&ra, &rb) {
        (Some(x), Some(y)) if a.ok && b.ok => Some(x == y),
        _ => None,
    };
    eprintln!("  {name}: A {:?} µs p50, B {:?} µs p50, agree {:?}", a.latency.as_ref().map(|s| s.p50_us as u64), b.latency.as_ref().map(|s| s.p50_us as u64), agree);
    Workload { name: name.into(), what: what.into(), a, b, results_agree: agree }
}

fn shipments(spec: &Spec, rows: usize) -> Result<RecordBatch> {
    let mut ids = Vec::with_capacity(rows);
    let mut to = Vec::with_capacity(rows);
    let mut w = Vec::with_capacity(rows);
    for k in 0..rows {
        ids.push(format!("SHP-{k:07}"));
        if k % 20 == 19 {
            to.push(format!("unmapped-{}", k % 97));
        } else {
            to.push(dataset::field_value(spec, 0, (k * 31) % spec.values_per_field).1);
        }
        w.push(((k * 37) % 1000) as f64 / 10.0);
    }
    let schema = Arc::new(Schema::new(vec![
        Field::new("shipment_id", DataType::Utf8, false),
        Field::new("ship_to", DataType::Utf8, false),
        Field::new("weight", DataType::Float64, false),
    ]));
    Ok(RecordBatch::try_new(schema, vec![Arc::new(StringArray::from(ids)), Arc::new(StringArray::from(to)), Arc::new(Float64Array::from(w))])?)
}

/// The relational half, identical for both designs: graph bindings arrive as an Arrow table
/// and DataFusion joins them with the live rows.
async fn join_with_live(ctx: &SessionContext, bindings: &Rows) -> Result<Rows> {
    let schema = Arc::new(Schema::new(vec![Field::new("raw", DataType::Utf8, false), Field::new("label", DataType::Utf8, false)]));
    let raw: Vec<&str> = bindings.iter().map(|r| r[0].as_str()).collect();
    let label: Vec<&str> = bindings.iter().map(|r| r[1].as_str()).collect();
    let batch = RecordBatch::try_new(schema.clone(), vec![Arc::new(StringArray::from(raw)), Arc::new(StringArray::from(label))])?;
    let _ = ctx.deregister_table("g");
    ctx.register_table("g", Arc::new(MemTable::try_new(schema, vec![vec![batch]])?))?;
    let df = ctx
        .sql("SELECT g.label, COUNT(*) AS n, ROUND(SUM(s.weight), 1) AS kg FROM shipments s JOIN g ON s.ship_to = g.raw GROUP BY g.label ORDER BY n DESC, g.label LIMIT 10")
        .await?;
    batches_to_rows(&df.collect().await?)
}

/// Join keys pushed to the source as an IN list (what the hybrid engine sends to PostgreSQL).
async fn pushed_count(ctx: &SessionContext, keys: &Rows) -> Result<Rows> {
    if keys.is_empty() {
        return Ok(vec![]);
    }
    let list = keys.iter().map(|r| format!("'{}'", r[0].replace('\'', "''"))).collect::<Vec<_>>().join(", ");
    let df = ctx.sql(&format!("SELECT COUNT(*) AS n, ROUND(SUM(weight), 1) AS kg FROM shipments WHERE ship_to IN ({list})")).await?;
    batches_to_rows(&df.collect().await?)
}

fn batches_to_rows(b: &[RecordBatch]) -> Result<Rows> {
    let mut out = vec![];
    for batch in b {
        for i in 0..batch.num_rows() {
            let mut row = vec![];
            for c in batch.columns() {
                let s = datafusion::arrow::util::display::array_value_to_string(c, i)?;
                row.push(s);
            }
            out.push(row);
        }
        let _ = batch.column(0).as_any().downcast_ref::<Int64Array>();
    }
    Ok(out)
}

#[derive(Serialize)]
pub struct DesignReport {
    pub quads: usize,
    pub encoding_b: String,
    pub load: serde_json::Value,
    pub workloads: Vec<Workload>,
    pub incremental: serde_json::Value,
    pub recovery: serde_json::Value,
    pub disk_mib: serde_json::Value,
}

fn dir_mib(p: &Path) -> f64 {
    fn walk(p: &Path) -> u64 {
        std::fs::read_dir(p)
            .map(|rd| rd.flatten().map(|e| {
                let m = e.metadata().ok();
                if m.as_ref().map(|m| m.is_dir()).unwrap_or(false) { walk(&e.path()) } else { m.map(|m| m.len()).unwrap_or(0) }
            }).sum())
            .unwrap_or(0)
    }
    walk(p) as f64 / 1048576.0
}

pub async fn run(spec: &Spec, quads: &[Quad], a_dir: &Path, b_dir: &Path, enc: &str, live_rows: usize) -> Result<DesignReport> {
    eprintln!("design A: loading {} quads into Oxigraph/RocksDB", quads.len());
    let t = Instant::now();
    let ks = KnowledgeStore::open(a_dir, BASE)?;
    if ks.len() == 0 {
        ks.publish(Changeset { added: quads.to_vec(), removed: vec![] }, RevisionKind::Import, "bench", "synthetic dataset", vec![])?;
    }
    let a_load = t.elapsed();
    let t = Instant::now();
    let mut ix = ResolverIndex::build(ks.raw(), ks.head(), BASE);
    let a_index = t.elapsed();
    eprintln!("design B: loading into RDF Fusion/Delta Lake ({enc})");
    let encn = encoding_name(enc)?;
    let t = Instant::now();
    let fs = open_b(b_dir, encn).await?;
    if fs.len().await.map_err(|e| anyhow!("{e}"))? == 0 {
        fs.extend(quads.iter().cloned()).await.map_err(|e| anyhow!("{e}"))?;
    }
    let b_load = t.elapsed();
    let b_len = fs.len().await.map_err(|e| anyhow!("{e}"))?;
    let load = serde_json::json!({
        "a_ms": ms(a_load), "a_index_ms": ms(a_index), "a_quads": ks.len(),
        "b_ms": ms(b_load), "b_quads": b_len,
    });

    let mut wl = vec![];
    let looks = dataset::lookups(spec, 200, 11).into_iter().filter(|l| l.kind == dataset::LookupKind::FieldMapping).collect::<Vec<_>>();
    let point = |k: usize| {
        let l = &looks[k % looks.len()];
        format!(
            "SELECT ?e ?label WHERE {{ VALUES (?field ?value) {{ (<{}> \"{}\") }} GRAPH ?g {{ ?fv inv:field ?field ; inv:value ?value ; inv:denotes ?e }} OPTIONAL {{ GRAPH ?g2 {{ ?e skos:prefLabel ?label FILTER(LANG(?label) = \"en\") }} }} }}",
            dataset::field(l.field).as_str(),
            l.value
        )
    };
    wl.push(compare("point_lookup", "Raw value + field -> entity and label (one bound literal)", 100, |k| std::future::ready(q_a(&ks, &point(k), &["e", "label"])), |k| { let q = point(k); let fs = &fs; async move { q_b(fs, &q, &["e", "label"]).await } }).await);

    // Graph-side filter pushdown: a selective FILTER inside one scheme
    let q_filter = format!("SELECT ?e ?n WHERE {{ GRAPH ?g {{ ?e skos:inScheme <{}> ; skos:notation ?n FILTER(STRSTARTS(?n, \"C000\")) }} }}", dataset::scheme(3).as_str());
    wl.push(compare("selective_filter", "Entities of one code list whose notation starts with C000 (FILTER on a bound pattern)", 10, |_| std::future::ready(q_a(&ks, &q_filter, &["e", "n"])), |_| { let q = q_filter.clone(); let fs = &fs; async move { q_b(fs, &q, &["e", "n"]).await } }).await);

    // Analytic aggregate over the mapping layer
    let q_agg = "SELECT ?s (COUNT(?fv) AS ?n) WHERE { GRAPH ?m { ?f inv:usesCodeList ?s } GRAPH ?g { ?fv inv:field ?f } } GROUP BY ?s";
    wl.push(compare("aggregate", "Field values per code list (GROUP BY over the whole mapping layer)", 5, |_| std::future::ready(q_a(&ks, q_agg, &["s", "n"])), |_| { let fs = &fs; async move { q_b(fs, q_agg, &["s", "n"]).await } }).await);

    // Mixed join: graph bindings x live rows
    let ctx = SessionContext::new();
    let live = shipments(spec, live_rows)?;
    ctx.register_table("shipments", Arc::new(MemTable::try_new(live.schema(), vec![vec![live]])?))?;
    let q_bind = format!(
        "SELECT ?raw ?label WHERE {{ GRAPH ?g {{ ?fv inv:field <{}> ; inv:value ?raw ; inv:denotes ?e }} GRAPH ?c {{ ?e skos:prefLabel ?label FILTER(LANG(?label) = \"en\") }} }}",
        dataset::field(0).as_str()
    );
    {
        let (ctx, q, ks) = (&ctx, &q_bind, &ks);
        wl.push(
            compare(
                "mixed_join",
                &format!("All spellings in one field -> entity label, joined with {live_rows} live rows, grouped (graph + Arrow hand-off + DataFusion join)"),
                5,
                |_| async move {
                    let b = q_a(ks, q, &["raw", "label"])?;
                    join_with_live(ctx, &b).await
                },
                |_| { let fs = &fs; async move { let b = q_b(fs, q, &["raw", "label"]).await?; join_with_live(ctx, &b).await } },
            )
            .await,
        );
    }
    // Join-key pushdown: one entity, every spelling, pushed to the source as IN (...)
    let (_, raw0) = dataset::field_value(spec, 0, 0);
    let target = {
        let (i, _) = dataset::field_value(spec, 0, 0);
        dataset::entity(dataset::field_scheme(spec, 0), i)
    };
    let q_keys = format!("SELECT ?raw WHERE {{ GRAPH ?g {{ ?fv inv:field <{}> ; inv:value ?raw ; inv:denotes <{}> }} }}", dataset::field(0).as_str(), target.as_str());
    let _ = raw0;
    {
        let (ctx, q, ks) = (&ctx, &q_keys, &ks);
        wl.push(
            compare(
                "key_pushdown",
                "One entity: graph finds every raw spelling, which is pushed to the live source as an IN list",
                10,
                |_| async move {
                    let k = q_a(ks, q, &["raw"])?;
                    pushed_count(ctx, &k).await
                },
                |_| { let fs = &fs; async move { let k = q_b(fs, q, &["raw"]).await?; pushed_count(ctx, &k).await } },
            )
            .await,
        );
    }

    // Incremental updates: 20 batches of 100 new aliases, then remove them again
    let ge = dataset::graph("entities");
    let batch = |b: usize| -> Vec<Quad> {
        (0..100)
            .map(|k| {
                let i = (b * 100 + k) % spec.per_scheme;
                Quad::new(dataset::entity(1, i), NamedNode::new_unchecked(format!("{}altLabel", dataset::SKOS)), Literal::new_language_tagged_literal_unchecked(format!("Bench alias {b}-{k}"), "en"), ge.clone())
            })
            .collect()
    };
    let probe = |b: usize| format!("SELECT ?e WHERE {{ GRAPH ?g {{ ?e skos:altLabel \"Bench alias {b}-0\"@en }} }}");
    let (mut a_add, mut a_ix, mut a_rm, mut b_add, mut b_rm) = (vec![], vec![], vec![], vec![], vec![]);
    let mut vis_ok = true;
    for b in 0..20 {
        let t = Instant::now();
        ks.publish(Changeset { added: batch(b), removed: vec![] }, RevisionKind::Publish, "bench", "aliases", vec![])?;
        a_add.push(t.elapsed());
        let t = Instant::now();
        ix = ResolverIndex::build(ks.raw(), ks.head(), BASE);
        a_ix.push(t.elapsed());
        vis_ok &= q_a(&ks, &probe(b), &["e"])?.len() == 1 && matches!(ix.resolve(&format!("Bench alias {b}-0"), None), invariant_semantic::resolve::Resolution::Resolved { .. });
        let t = Instant::now();
        fs.extend(batch(b)).await.map_err(|e| anyhow!("{e}"))?;
        b_add.push(t.elapsed());
        vis_ok &= q_b(&fs, &probe(b), &["e"]).await?.len() == 1;
    }
    for b in 0..20 {
        let t = Instant::now();
        ks.publish(Changeset { added: vec![], removed: batch(b) }, RevisionKind::Publish, "bench", "remove aliases", vec![])?;
        a_rm.push(t.elapsed());
        let data: String = batch(b).iter().map(|q| format!("GRAPH <{}> {{ {} {} {} }} ", ge.as_str(), q.subject, q.predicate, q.object)).collect();
        let t = Instant::now();
        fs.update(&format!("DELETE DATA {{ {data} }}")).await.map_err(|e| anyhow!("{e}"))?;
        b_rm.push(t.elapsed());
        vis_ok &= q_b(&fs, &probe(b), &["e"]).await?.is_empty() && q_a(&ks, &probe(b), &["e"])?.is_empty();
    }
    let incremental = serde_json::json!({
        "batches": 20, "quads_per_batch": 100,
        "a_publish_add": summarize(&a_add), "a_resolver_rebuild": summarize(&a_ix), "a_publish_remove": summarize(&a_rm),
        "b_insert": summarize(&b_add), "b_delete": summarize(&b_rm),
        "visible_immediately_and_removed": vis_ok,
        "note": "A publish = append to the revision log (fsync) + one RocksDB transaction; the lookup index is rebuilt after each publish. B = one Delta Lake commit per batch (Parquet files + JSON log entry).",
    });

    // Recovery: close both, reopen from disk, first correct answer
    let expect = q_a(&ks, &point(0), &["e", "label"])?;
    let head = ks.head();
    drop(ix);
    drop(ks);
    drop(fs);
    let t = Instant::now();
    let ks = KnowledgeStore::open(a_dir, BASE)?;
    let a_open = t.elapsed();
    let ix = ResolverIndex::build(ks.raw(), ks.head(), BASE);
    let a_ready = t.elapsed();
    let a_first = q_a(&ks, &point(0), &["e", "label"])?;
    let a_total = t.elapsed();
    let t = Instant::now();
    let fs = open_b(b_dir, encn).await?;
    let b_open = t.elapsed();
    let b_first = q_b(&fs, &point(0), &["e", "label"]).await;
    let b_total = t.elapsed();
    let b_ok = matches!(&b_first, Ok(r) if sorted(r.clone()) == sorted(expect.clone()));
    let recovery = serde_json::json!({
        "a_open_ms": ms(a_open), "a_index_ready_ms": ms(a_ready), "a_first_answer_ms": ms(a_total),
        "a_correct": sorted(a_first) == sorted(expect.clone()) && ks.head() == head,
        "a_revisions": head, "a_index_entities": ix.stats.entities,
        "b_open_ms": ms(b_open), "b_first_answer_ms": ms(b_total), "b_correct": b_ok,
        "b_error": b_first.err().map(|e| format!("{e:#}")),
        "b_commits": 1 + 40,
    });
    let disk = serde_json::json!({ "a": dir_mib(a_dir), "b": dir_mib(b_dir) });
    Ok(DesignReport { quads: quads.len(), encoding_b: enc.into(), load, workloads: wl, incremental, recovery, disk_mib: disk })
}
