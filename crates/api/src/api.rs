//! REST API used by the UI. Every route needs a bearer token; each names the scope it needs.

use crate::auth::Scope;
use crate::graph_view;
use crate::openapi::{delete, get, post, put};
use crate::state::{ApiError, ApiResult, AppState, Caller};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use invariant_core::graph::Lookup;
use invariant_core::vocab::{Layer, inv, rdfs, skos};
use invariant_engine::llm::{ProviderConfig, ProviderKind, SuggestRequest};
use invariant_query::hybrid::{Param, Params};
use invariant_query::limits;
use invariant_query::sources::{SourceConfig, SourceSecrets};
use invariant_query::uploads::UploadRequest;
use invariant_semantic::export::{self, ExportRequest, Format};
use invariant_semantic::oxigraph::model::{GraphName, NamedNode, NamedOrBlankNode, Term};
use invariant_semantic::review::{ProposalKind, Status};
use invariant_semantic::store::SparqlOutput;
use invariant_semantic::{shacl, store};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::convert::Infallible;

pub fn routes() -> crate::openapi::Api {
    crate::openapi::Api::new()
        .route("/api/me", get(me))
        .route("/api/status", get(status))
        .route("/api/events", get(events))
        .route("/api/activity", get(activity))
        .route("/api/layers", get(layers))
        .route("/api/graph", get(graph))
        .route("/api/resource", get(resource))
        .route("/api/search", get(search))
        .route("/api/resolve", get(resolve))
        .route("/api/sources", get(list_sources).post(save_source))
        .route("/api/sources/{id}", delete(remove_source))
        .route("/api/sources/{id}/discover", post(discover))
        .route("/api/sources/{id}/connect", post(connect))
        .route("/api/sources/{id}/files", get(uploaded_files).post(upload_csv).any_size())
        .route("/api/sources/{id}/files/{table}", get(original_file).delete(remove_upload))
        .route("/api/owners", get(owners).put(set_owners))
        .route("/api/results", get(results).post(save_result))
        .route("/api/results/{id}", get(result).delete(remove_result))
        .route("/api/results/{id}/approve", post(approve_result))
        .route("/api/results/{id}/compare", post(compare_result))
        .route("/api/results/{id}/reproduce", post(reproduce_result))
        .route("/api/audit", get(audit))
        .route("/api/data", get(data_catalog))
        .route("/api/data/sources/{id}/selection", put(select_tables))
        .route("/api/extract", post(extract))
        .route("/api/maintain", post(maintain))
        .route("/api/proposals", get(proposals))
        .route("/api/proposals/{id}", get(proposal))
        .route("/api/proposals/{id}/decide", post(decide))
        .route("/api/proposals/bulk", post(bulk_decide))
        .route("/api/proposals/publish", post(approve_and_publish))
        .route("/api/aliases", post(propose_alias))
        .route("/api/publish", post(publish))
        .route("/api/revisions", get(revisions))
        .route("/api/revisions/{n}", get(revision))
        .route("/api/rollback", post(rollback))
        .route("/api/sql", post(sql))
        .route("/api/sql/download", post(sql_download))
        .route("/api/sparql/download", post(sparql_download))
        .route("/api/sparql", post(sparql))
        .route("/api/query/check", post(check_query))
        .route("/api/query/names", get(query_names))
        .route("/api/query/columns", get(query_columns))
        .route("/api/query/examples", get(query_examples))
        .route("/api/query/values", get(query_values))
        .route("/api/export/plan", post(export_plan))
        .route("/api/export", post(export_run))
        .route("/api/archive", get(archive))
        .route("/api/import", post(import).at_most(limits::body()))
        .route("/api/tokens", get(list_tokens).post(issue_token))
        .route("/api/tokens/{id}", delete(revoke_token))
        .route("/api/llm/providers", get(llm_providers))
        .route("/api/llm/providers/{kind}", put(llm_configure))
        .route("/api/llm/providers/{kind}/models", post(llm_models))
        .route("/api/llm/providers/{kind}/default", post(llm_default))
        .route("/api/llm/disclosures", get(llm_disclosures).post(llm_prepare))
        .route("/api/llm/disclosures/{id}/approve", post(llm_approve))
        .route("/api/llm/disclosures/{id}/deny", post(llm_deny))
        .route("/api/conformance", get(conformance))
        .route("/api/validation/shapes", get(validation_shapes).put(replace_validation_shapes))
}

async fn me(c: Caller) -> Json<Value> {
    Json(json!({"name": c.0.name, "email": c.0.login, "scopes": c.0.scopes, "origin": c.0.origin, "expires_at": c.0.expires_at,
        // The largest table and the largest other file that may be uploaded; none for as large as the disk allows.
        "max_table_bytes": limits::upload(), "max_file_bytes": limits::body()}))
}

async fn status(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let idx = s.app.resolver.get();
    let st = idx.stats.clone();
    Ok(Json(json!({
        "revision": s.app.ks.head(),
        "quads": s.app.ks.len(),
        "review": s.app.review.counts(),
        "sources": s.app.source_status(),
        "resolver": st,
        "base_iri": s.app.ks.iris.base,
        "public_url": s.public_url,
        "started_at": s.started_at,
        "postgres": s.postgres,
        "uptime_s": s.started.elapsed().as_secs(),
        "version": env!("CARGO_PKG_VERSION"),
    })))
}

/// Server-sent events: revision, review and source changes. Read it with fetch (it needs the
/// Authorization header, which EventSource cannot send).
async fn events(State(s): State<AppState>, c: Caller) -> ApiResult<Response> {
    c.require(Scope::Read)?;
    let mut rx = s.app.events.subscribe();
    let mut closing = s.closing.clone();
    let stream = async_stream::stream! {
        yield Ok::<_, Infallible>(Event::default().event("hello").data(json!({"revision": s.app.ks.head()}).to_string()));
        loop {
            let event = tokio::select! { e = rx.recv() => e, _ = closing.wait_for(|c| *c) => break };
            // Somebody who was removed meanwhile learns nothing more.
            if !s.auth.still(&c.0) {
                break;
            }
            match event {
                Ok(v) => yield Ok(Event::default().event("update").data(v.to_string())),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    };
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()).into_response())
}

async fn activity(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!(s.app.activity())))
}

/// The graph layers with their named graphs.
async fn layers(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(layers_value(&s, c.sees())))
}

pub fn layers_value(s: &AppState, sees: invariant_engine::names::Sees) -> Value {
    let app = &s.app;
    let counts = app.totals(sees);
    let items = graph_view::items(app, &s.graph.get(app), counts.entities);
    let v = app.ks.read();
    let base = &app.ks.iris.base;
    let mut by_layer: BTreeMap<usize, Vec<Value>> = BTreeMap::new();
    for g in v.store.named_graphs().flatten() {
        let NamedOrBlankNode::NamedNode(g) = g else { continue };
        let Some(rest) = g.as_str().strip_prefix(&format!("{base}graph/")) else { continue };
        let mut it = rest.splitn(2, '/');
        let (Some(layer), Some(name)) = (it.next(), it.next()) else { continue };
        let Some(l) = Layer::from_slug(layer) else { continue };
        let one = |p: invariant_semantic::oxigraph::model::NamedNodeRef| {
            v.store
                .quads_for_pattern(Some(g.as_ref().into()), Some(p), None, Some(g.as_ref().into()))
                .flatten()
                .find_map(|q| if let Term::Literal(l) = q.object { Some(l.value().to_string()) } else { None })
        };
        let count = v.store.quads_for_pattern(None, None, None, Some(g.as_ref().into())).count();
        by_layer.entry(l.index()).or_default().push(json!({
            "iri": g.as_str(), "name": name, "domain": one(inv::DOMAIN), "title": one(invariant_core::vocab::dct::TITLE), "quads": count,
        }));
    }
    let out: Vec<Value> = Layer::ALL
        .iter()
        .map(|l| {
            let graphs = by_layer.remove(&l.index()).unwrap_or_default();
            let quads: u64 = graphs.iter().map(|g| g["quads"].as_u64().unwrap_or(0)).sum();
            json!({"layer": l.slug(), "title": l.title(), "index": l.index(), "graphs": graphs, "quads": quads, "items": items.get(l.slug())})
        })
        .collect();
    json!({"revision": app.ks.head(), "layers": out, "counts": counts})
}

#[derive(schemars::JsonSchema, Deserialize)]
struct GraphQ {
    domain: Option<String>,
    focus: Option<String>,
    /// `everything`, `tables` or `domains`; left out, as much as can be read at once.
    detail: Option<graph_view::Detail>,
    /// The IRIs of nodes that are opened, with a space between them: each is drawn with what is
    /// behind it. One that is there twice gives twice as much.
    open: Option<String>,
}

async fn graph(State(s): State<AppState>, c: Caller, Query(q): Query<GraphQ>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let some = |v: &Option<String>| v.clone().filter(|v| !v.is_empty());
    let graph = tokio::task::spawn_blocking(move || {
        let open: Vec<&str> = q.open.as_deref().unwrap_or_default().split_whitespace().collect();
        s.graph.get(&s.app).render(some(&q.domain).as_deref(), some(&q.focus).as_deref(), q.detail, &open)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(graph))
}

#[derive(schemars::JsonSchema, Deserialize)]
pub struct IriQ {
    pub(crate) iri: String,
}

/// Everything published about one resource, grouped by named graph, plus incoming links.
async fn resource(State(s): State<AppState>, c: Caller, Query(q): Query<IriQ>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(resource_value(&s.app, &q.iri)?))
}

pub fn resource_value(app: &invariant_engine::app::App, iri: &str) -> ApiResult<Value> {
    let n = NamedNode::new(iri.to_string()).map_err(|_| ApiError::bad("not an IRI"))?;
    let description = crate::iri::describe(app, iri).map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let v = app.ks.read();
    let system = format!("{}graph/system/", app.ks.iris.base);
    let mut out: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let described = description.is_some();
    const DISPLAY_LIMIT: usize = 500;
    let omitted_statements = description.as_ref().map_or(0, |quads| quads.len().saturating_sub(DISPLAY_LIMIT));
    for qd in description.into_iter().flatten().take(DISPLAY_LIMIT) {
        let g = graph_name(&qd.graph_name);
        let subject = match qd.subject {
            NamedOrBlankNode::NamedNode(n) => n.into_string(),
            NamedOrBlankNode::BlankNode(b) => format!("_:{b}", b = b.as_str()),
        };
        out.entry(g).or_default().push(json!({"s": subject, "p": qd.predicate.as_str(), "o": store::term_json(&qd.object)}));
    }
    let mut incoming = vec![];
    for qd in v.store.quads_for_pattern(None, None, Some(n.as_ref().into()), None).flatten().take(200) {
        let g = graph_name(&qd.graph_name);
        if g.starts_with(&system) {
            continue;
        }
        incoming.push(json!({"s": qd.subject.to_string().trim_matches(['<', '>']), "p": qd.predicate.as_str(), "g": g}));
    }
    if !described && incoming.is_empty() {
        return Err(ApiError::not_found("nothing is published about this IRI"));
    }
    let idx = app.resolver.get();
    // What the IRIs of this organisation are called, for people.
    let mut names = BTreeMap::new();
    let mentioned = out.values().flatten().flat_map(|s| [s["p"].as_str(), s["o"]["value"].as_str(), s["s"].as_str()]).chain(incoming.iter().map(|s| s["s"].as_str()));
    for other in mentioned.flatten().filter(|o| o.starts_with(app.ks.iris.base.as_str())) {
        if let Some(name) = [skos::PREF_LABEL, rdfs::LABEL].into_iter().find_map(|p| v.store.text(other, p)) {
            names.insert(other.to_string(), name);
        }
    }
    let revision = v.head;
    drop(v);
    let entity = idx.entity(iri);
    let places = entity.is_some().then(|| app.places_of(iri, 100));
    Ok(json!({"iri": iri, "graphs": out, "incoming": incoming, "names": names, "places": places, "omitted_statements": omitted_statements, "entity": entity, "revision": revision}))
}

fn graph_name(g: &GraphName) -> String {
    match g {
        GraphName::NamedNode(n) => n.as_str().to_string(),
        GraphName::BlankNode(b) => format!("_:{}", b.as_str()),
        _ => String::new(),
    }
}

#[derive(schemars::JsonSchema, Deserialize)]
struct SearchQ {
    q: String,
    limit: Option<usize>,
}

async fn search(State(s): State<AppState>, c: Caller, Query(q): Query<SearchQ>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!(graph_view::search(&s.app, &q.q, q.limit.unwrap_or(20).min(100)))))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct ResolveQ {
    value: String,
    field: Option<String>,
}

async fn resolve(State(s): State<AppState>, c: Caller, Query(q): Query<ResolveQ>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let t0 = std::time::Instant::now();
    let r = s.app.resolve(&q.value, q.field.as_deref());
    Ok(Json(json!({"result": r, "micros": t0.elapsed().as_secs_f64() * 1e6})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct SourcesQ {
    /// With the columns of every table of this source.
    source: Option<String>,
    /// Only this table, with all that is known about its columns.
    table: Option<String>,
}

/// The sources and their tables. Columns only for the source or table that is asked for.
async fn list_sources(State(s): State<AppState>, c: Caller, Query(q): Query<SourcesQ>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let only = q.table.is_some();
    let configs = s.app.source_configs();
    let metas: BTreeMap<String, Value> = s
        .app
        .available_metas()
        .into_iter()
        .filter(|m| q.source.as_ref().is_none_or(|x| *x == m.id))
        .map(|mut m| {
            let config = configs.iter().find(|c| c.id == m.id);
            m.tables.retain(|t| q.table.as_ref().is_none_or(|x| *x == s.app.ks.iris.table(&t.table).as_str()));
            if !only && q.source.is_none() {
                m.tables.iter_mut().for_each(|t| t.columns.clear());
            }
            // What people call the tables and columns, before what the source says.
            s.app.annotate(&mut m, true);
            let tables: Vec<Value> = m
                .tables
                .iter()
                .map(|t| {
                    let cols: Vec<Value> = t
                        .columns
                        .iter()
                        .map(|col| {
                            let mut out = json!({"name": col.name, "selected": config.is_none_or(|c| c.selects_column(&t.table, &col.name)), "type": col.data_type, "measure": col.is_measure(), "comment": col.comment});
                            if only {
                                out["distinct"] = json!(col.distinct_estimate);
                                out["extraction"] = json!(invariant_semantic::model::extraction_decision(t, col, &s.app.policy));
                                out["sensitivity"] = json!(invariant_semantic::model::classify_sensitivity(col));
                            }
                            out
                        })
                        .collect();
                    json!({"table_ref": t.table, "name": t.table.sql_name(), "kind": t.kind, "comment": t.comment, "rows": t.row_estimate, "native_id": t.native_id,
                           "primary_key": t.primary_key, "foreign_keys": t.foreign_keys, "columns": cols, "domain": s.app.domain_of(&t.table)})
                })
                .collect();
            (m.id.clone(), json!({"tables": tables, "lineage": m.lineage}))
        })
        .collect();
    Ok(Json(json!({"sources": s.app.source_status(), "metadata": metas})))
}

async fn data_catalog(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let statuses = s.app.source_status();
    let history = s.app.sync_history();
    let mut assets = Vec::new();
    for meta in s.app.available_metas() {
        let Some(status) = statuses.iter().find(|st| st.config.id == meta.id) else { continue };
        let last = history.iter().find(|record| record.source == meta.id && record.connected).map(|r| r.at.clone());
        for table in meta.tables {
            let selected = status.config.selects_table(&table.table);
            assets.push(invariant_semantic::model::DataAsset {
                id: s.app.ks.iris.table(&table.table).as_str().to_owned(),
                kind: "table".into(),
                name: table.table.sql_name(),
                source: Some(meta.id.clone()),
                location: Some(table.native_id),
                representation: "sql".into(),
                selected,
                status: if status.connected { "available" } else { "offline" }.into(),
                last_synchronized: last.clone(),
                table_ref: Some(table.table),
            });
        }
    }
    let views = s.app.views();
    for view in &views {
        assets.push(invariant_semantic::model::DataAsset {
            id: view.iri.clone(),
            kind: "view".into(),
            name: view.name.clone(),
            source: None,
            location: None,
            representation: "sql".into(),
            selected: true,
            status: "published".into(),
            last_synchronized: None,
            table_ref: None,
        });
    }
    let documents = s.app.documents();
    for d in &documents {
        assets.push(invariant_semantic::model::DataAsset {
            id: d.iri.clone(),
            kind: "document".into(),
            name: d.title.clone(),
            source: None,
            location: None,
            representation: "document".into(),
            selected: true,
            status: "published".into(),
            last_synchronized: Some(d.created.clone()),
            table_ref: None,
        });
    }
    Ok(Json(json!({"assets": assets, "sources": statuses, "history": history, "views": views, "documents": documents})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct TableSelection {
    tables: Vec<invariant_core::vocab::TableRef>,
    /// Columns of these tables to leave out. Absent: as they are.
    excluded_columns: Option<Vec<invariant_core::vocab::ColumnRef>>,
}

async fn select_tables(State(s): State<AppState>, c: Caller, Path(id): Path<String>, Json(selection): Json<TableSelection>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    let done = s.app.set_table_selection(&id, selection.tables, selection.excluded_columns).await?;
    s.app.start_relations(true);
    Ok(Json(json!(done)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct SaveSource {
    config: SourceConfig,
    /// Write-only. An empty string removes a stored secret.
    #[serde(default)]
    secrets: BTreeMap<String, String>,
}

async fn save_source(State(s): State<AppState>, c: Caller, Json(b): Json<SaveSource>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    let secrets = if b.secrets.is_empty() { None } else { Some(SourceSecrets { values: b.secrets }) };
    let st = s.app.upsert_source(b.config, secrets).await?;
    s.app.start_relations(true);
    Ok(Json(json!(st)))
}

async fn remove_source(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    s.app.remove_source(&id).await?;
    Ok(Json(json!({"removed": id})))
}

async fn uploaded_files(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"files": s.app.uploaded_files(&id)?, "max_bytes": limits::upload(), "used": s.app.uploads_used()?, "place": s.app.storage().place()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct UploadCsv {
    name: String,
    /// The table that gets a new version; none adds a table.
    replace: Option<String>,
    /// Replace although columns or types go away.
    #[serde(default)]
    accept: bool,
    /// The sheet of a workbook that has several.
    sheet: Option<String>,
}

/// The body is the file: CSV, an Excel workbook or Parquet. It goes to the disk as it arrives, and away again if it stops halfway.
async fn upload_csv(State(s): State<AppState>, c: Caller, Path(id): Path<String>, Query(q): Query<UploadCsv>, headers: HeaderMap, body: axum::body::Body) -> ApiResult<Json<Value>> {
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;
    c.require(Scope::Admin)?;
    if let Some(n) = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse().ok()) {
        limits::check_upload(n)?;
    }
    let kept = s.app.incoming(&id)?;
    let stored = |e: std::io::Error| ApiError::bad(format!("the file could not be stored: {e}"));
    let mut file = tokio::io::BufWriter::new(tokio::fs::File::from_std(kept.reopen().map_err(stored)?));
    let (mut body, mut size) = (body.into_data_stream(), 0);
    while let Some(piece) = body.next().await {
        let piece = piece.map_err(|e| ApiError::bad(format!("the file did not arrive completely: {e}")))?;
        size += piece.len();
        limits::check_upload(size)?;
        file.write_all(&piece).await.map_err(stored)?;
    }
    file.flush().await.map_err(stored)?;
    let request = UploadRequest { name: &q.name, replace: q.replace.as_deref(), sheet: q.sheet.as_deref(), accept: q.accept, who: &c.who() };
    let done = s.app.upload(&id, kept.path(), request).await?;
    s.app.start_relations(true);
    Ok(Json(json!(done)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Original {
    /// An earlier version; none for the one that is used.
    version: Option<u64>,
}

/// The file as it was uploaded, with all of its columns.
async fn original_file(State(s): State<AppState>, c: Caller, Path((id, table)): Path<(String, String)>, Query(q): Query<Original>) -> ApiResult<Response> {
    c.require(Scope::Admin)?;
    let (parts, _) = s.app.original_file(&id, &table, q.version).await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], axum::body::Body::from_stream(parts)).into_response())
}

async fn owners(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let mut owners = s.app.owners();
    if !c.0.allows(Scope::Admin) {
        owners.people.values_mut().for_each(Vec::clear);
    }
    Ok(Json(json!(owners)))
}

async fn set_owners(State(s): State<AppState>, c: Caller, Json(b): Json<invariant_engine::owners::Owners>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    s.app.set_owners(b)?;
    s.app.log("owners", format!("{} changed who decides for the owners", c.who()));
    Ok(Json(json!(s.app.owners())))
}

fn given(v: &Value) -> anyhow::Result<Params> {
    let m: BTreeMap<String, Value> = serde_json::from_value(v.clone())?;
    params_from(&m).map_err(|_| anyhow::anyhow!("a parameter of this result cannot be read"))
}

async fn results(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!({"results": s.app.results(c.sees())})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct SaveResult {
    title: String,
    #[serde(default)]
    note: String,
    sql: String,
    #[serde(default)]
    params: BTreeMap<String, Value>,
}

async fn save_result(State(s): State<AppState>, c: Caller, Json(b): Json<SaveResult>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    let p = params_from(&b.params)?;
    s.app.ready_for(&b.sql).await?;
    Ok(Json(json!(s.app.save_result(&b.title, &b.note, &b.sql, &p, json!(b.params), &c.who(), c.sees()).await?)))
}

async fn result(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!(s.app.result_for(&id, given, c.sees()).await?)))
}

async fn approve_result(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    c.require(Scope::Query)?;
    s.app.result_for(&id, given, c.sees()).await?;
    Ok(Json(json!(s.app.approve_result(&id, &c.who(), c.sees())?)))
}

async fn compare_result(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    s.app.ready_for(&s.app.result(&id, c.sees())?.sql).await?;
    Ok(Json(json!(s.app.compare_result(&id, given, c.sees()).await?)))
}

async fn reproduce_result(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    s.app.ready_for(&s.app.result(&id, c.sees())?.sql).await?;
    Ok(Json(json!(s.app.reproduce_result(&id, given, c.sees()).await?)))
}

/// The receipts of what was asked, the newest first.
async fn audit(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    Ok(Json(json!({"receipts": s.app.engine.audit().recent(500)})))
}

async fn remove_result(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    s.app.remove_result(&id, &c.who())?;
    Ok(Json(json!({"removed": id})))
}

async fn remove_upload(State(s): State<AppState>, c: Caller, Path((id, table)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    Ok(Json(json!(s.app.remove_upload(&id, &table, &c.who()).await?)))
}

async fn connect(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let st = s.app.connect(&id).await?;
    s.app.start_relations(true);
    Ok(Json(json!(st)))
}

async fn discover(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let done = s.app.discover(&id).await?;
    s.app.start_relations(true);
    Ok(Json(done))
}

async fn extract(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(s.app.extract(None).await?))
}

async fn maintain(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(s.app.maintain().await?))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct ProposalsQ {
    status: Option<Status>,
    kind: Option<ProposalKind>,
    /// Only what was found (`true`; relationships have a list of their own) or only what people
    /// and agents asked for (`false`).
    found: Option<bool>,
    /// Only this one.
    id: Option<String>,
}

async fn proposals(State(s): State<AppState>, c: Caller, Query(q): Query<ProposalsQ>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let mut list = s.app.proposals_of(q.kind, q.status);
    list.retain(|p| q.id.as_ref().is_none_or(|id| p.id == *id));
    list.retain(|p| q.found.is_none_or(|found| p.found() == found && !(found && p.kind == ProposalKind::Relationship)));
    list.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.title.cmp(&b.title)));
    let out: Vec<Value> = list
        .iter()
        .map(|p| {
            let mut v = json!(p);
            let o = v.as_object_mut().unwrap();
            let (added, removed) = p.size();
            o.insert("added_count".into(), json!(added));
            o.insert("removed_count".into(), json!(removed));
            o.remove("added");
            o.remove("removed");
            v
        })
        .collect();
    Ok(Json(json!({"proposals": out, "counts": s.app.review.counts()})))
}

async fn proposal(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let p = s.app.review.get(&id).ok_or_else(|| ApiError::not_found("no such proposal"))?;
    // Of a large one enough to see what it looks like. One that was published is in its revision.
    let mut whole = s.app.review.whole(&p).unwrap_or(p);
    // What it would do to the graph of now, so not once it is part of it.
    let effect = if whole.status == Status::Published { None } else { whole.changeset().ok().map(|cs| s.app.effect(&cs)) };
    for text in [&mut whole.added, &mut whole.removed] {
        if let Some((at, _)) = text.match_indices('\n').nth(STATEMENTS) {
            text.truncate(at);
        }
    }
    let mut out = json!(whole);
    out["effect"] = json!(effect);
    Ok(Json(out))
}

/// The most statements of one proposal that are shown.
const STATEMENTS: usize = 1_000;

#[derive(schemars::JsonSchema, Deserialize)]
struct PublishThese {
    ids: Vec<String>,
    message: Option<String>,
}

/// Approves what was looked at and publishes it in the same step.
async fn approve_and_publish(State(s): State<AppState>, c: Caller, Json(b): Json<PublishThese>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    c.require(Scope::Publish)?;
    Ok(Json(json!(s.app.approve_and_publish(&b.ids, &c.who(), b.message.filter(|m| !m.trim().is_empty())).await?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Decide {
    approve: bool,
    note: Option<String>,
    link_type: Option<String>,
}

async fn decide(State(s): State<AppState>, c: Caller, Path(id): Path<String>, Json(b): Json<Decide>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.decide(&id, b.approve, &c.who(), b.note, b.link_type)?;
    Ok(Json(json!(p)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Bulk {
    ids: Vec<String>,
    approve: bool,
}

async fn bulk_decide(State(s): State<AppState>, c: Caller, Json(b): Json<Bulk>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let (done, errors) = s.app.decide_all(&b.ids, b.approve, &c.who())?;
    Ok(Json(json!({"decided": done, "errors": errors})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct AliasReq {
    entity: String,
    alias: String,
    #[serde(default = "default_lang")]
    lang: String,
}
fn default_lang() -> String {
    "en".into()
}

async fn propose_alias(State(s): State<AppState>, c: Caller, Json(b): Json<AliasReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    if b.alias.trim().is_empty() || b.alias.len() > 200 {
        return Err(ApiError::bad("the alias must be 1 to 200 characters"));
    }
    let p = s.app.propose_alias(&b.entity, b.alias.trim(), &b.lang, &c.who())?;
    Ok(Json(json!(p)))
}

#[derive(schemars::JsonSchema, Deserialize, Default)]
struct PublishReq {
    message: Option<String>,
}

async fn publish(State(s): State<AppState>, c: Caller, body: Option<Json<PublishReq>>) -> ApiResult<Json<Value>> {
    c.require(Scope::Publish)?;
    let msg = body.and_then(|b| b.0.message).filter(|m| !m.trim().is_empty());
    let r = s.app.publish(&c.who(), msg).await?;
    Ok(Json(json!(r)))
}

async fn revisions(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let mut r = s.app.ks.revisions();
    r.reverse();
    Ok(Json(json!({"head": s.app.ks.head(), "revisions": r})))
}

async fn revision(State(s): State<AppState>, c: Caller, Path(n): Path<u64>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let meta = s.app.ks.revisions().into_iter().find(|r| r.number == n).ok_or_else(|| ApiError::not_found("no such revision"))?;
    let cs = s.app.ks.read_changeset(n)?;
    let mut graphs: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for q in &cs.added {
        graphs.entry(graph_name(&q.graph_name)).or_default().0 += 1;
    }
    for q in &cs.removed {
        graphs.entry(graph_name(&q.graph_name)).or_default().1 += 1;
    }
    let sample = |v: &[invariant_semantic::oxigraph::model::Quad]| v.iter().take(200).map(|q| q.to_string()).collect::<Vec<_>>();
    Ok(Json(json!({
        "revision": meta,
        "graphs": graphs.iter().map(|(g, (a, r))| json!({"graph": g, "added": a, "removed": r})).collect::<Vec<_>>(),
        "added_sample": sample(&cs.added),
        "removed_sample": sample(&cs.removed),
    })))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct RollbackReq {
    target: u64,
}

async fn rollback(State(s): State<AppState>, c: Caller, Json(b): Json<RollbackReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Publish)?;
    Ok(Json(json!(s.app.rollback_as(b.target, &c.who(), c.sees())?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct SqlReq {
    sql: String,
    #[serde(default)]
    params: BTreeMap<String, Value>,
    #[serde(default)]
    explain: bool,
    /// Reads the sources, also if the same was asked a moment ago.
    #[serde(default)]
    fresh: bool,
    max_rows: Option<usize>,
}

pub fn params_from(m: &BTreeMap<String, Value>) -> ApiResult<Params> {
    let mut p = Params::new();
    for (k, v) in m {
        if !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || k.is_empty() {
            return Err(ApiError::bad(format!("bad parameter name {k}")));
        }
        p.insert(k.clone(), Param::from_json(v)?);
    }
    Ok(p)
}

async fn sql(State(s): State<AppState>, c: Caller, Json(b): Json<SqlReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    let p = params_from(&b.params)?;
    s.app.ready_for(&b.sql).await?;
    let engine = c.engine(&s.app);
    let engine = if b.fresh { engine.renewing() } else { engine.reusing() };
    let r = engine.sql(&b.sql, &p, b.max_rows.unwrap_or(1000), b.explain).await?;
    Ok(Json(json!(r)))
}

/// All rows of a query as a CSV file. They are written as they come, so there is no limit to how
/// many there are. Where the source fails halfway, the connection breaks off: a file that looks
/// complete is complete.
async fn sql_download(State(s): State<AppState>, c: Caller, Json(b): Json<SqlReq>) -> ApiResult<Response> {
    use futures::StreamExt;
    c.require(Scope::Query)?;
    let p = params_from(&b.params)?;
    s.app.ready_for(&b.sql).await?;
    let mut rows = c.engine(&s.app).sql_stream(&b.sql, &p).await?.peekable();
    // What goes wrong before the first row is still an answer of its own.
    if std::pin::Pin::new(&mut rows).peek().await.is_some_and(|r| r.is_err())
        && let Some(Err(e)) = rows.next().await
    {
        return Err(e.into());
    }
    let mut head = true;
    let lines = rows.map(move |batch| -> anyhow::Result<Vec<u8>> {
        let (columns, _, rows) = invariant_query::hybrid::batches_to_rows(&[batch?])?;
        let mut out = vec![];
        if std::mem::take(&mut head) {
            csv_line(&mut out, columns.into_iter())
        }
        for r in rows {
            csv_line(
                &mut out,
                r.into_iter().map(|v| match v {
                    Value::Null => String::new(),
                    Value::String(s) => s,
                    v => v.to_string(),
                }),
            );
        }
        Ok(out)
    });
    Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8"), (header::CONTENT_DISPOSITION, "attachment; filename=\"invariant-result.csv\"")], axum::body::Body::from_stream(lines)).into_response())
}

fn csv_line(out: &mut Vec<u8>, cells: impl Iterator<Item = String>) {
    for (n, c) in cells.enumerate() {
        if n > 0 {
            out.push(b',')
        }
        if c.contains([',', '"', '\n', '\r']) { out.extend(format!("\"{}\"", c.replace('"', "\"\"")).into_bytes()) } else { out.extend(c.into_bytes()) }
    }
    out.push(b'\n');
}

#[derive(schemars::JsonSchema, Deserialize)]
struct SparqlReq {
    query: String,
    /// Reads the sources, also if the same was asked a moment ago.
    #[serde(default)]
    fresh: bool,
    #[serde(default)]
    params: BTreeMap<String, Value>,
    /// The most rows or statements to send; none for all. The answer says how many there are.
    max_rows: Option<usize>,
}

/// All of an answer as a file: CSV for a table, N-Quads for a graph.
async fn sparql_download(State(s): State<AppState>, c: Caller, Json(b): Json<SparqlReq>) -> ApiResult<Response> {
    c.require(Scope::Query)?;
    let p = params_from(&b.params)?;
    s.app.ready_for(&b.query).await?;
    let (kind, file, body) = match c.engine(&s.app).sparql_answer(&b.query, &p).await?.out {
        SparqlOutput::Graph { nquads, .. } => ("application/n-quads", "invariant-result.nq", nquads.into_bytes()),
        out => (
            "text/csv; charset=utf-8",
            "invariant-result.csv",
            crate::protocol::written(&out, invariant_semantic::oxigraph::sparql::results::QueryResultsFormat::Csv).map_err(|e| ApiError::bad(e.to_string()))?,
        ),
    };
    Ok(([(header::CONTENT_TYPE, kind.to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\""))], body).into_response())
}

async fn sparql(State(s): State<AppState>, c: Caller, Json(b): Json<SparqlReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    let p = params_from(&b.params)?;
    let t0 = std::time::Instant::now();
    s.app.ready_for(&b.query).await?;
    let engine = c.engine(&s.app);
    let engine = if b.fresh { engine.renewing() } else { engine.reusing() };
    let a = engine.sparql_answer(&b.query, &p).await?;
    let (mut out, rewritten) = (a.out, a.rewritten);
    let (count, truncated) = out.first(b.max_rows.unwrap_or(usize::MAX));
    let result = match &out {
        SparqlOutput::Graph { nquads, .. } => json!({"type": "graph", "count": count, "nquads": nquads, "truncated": truncated}),
        _ => json!({"type": "results", "json": out.to_json(), "count": count, "truncated": truncated}),
    };
    Ok(Json(json!({
        "result": result,
        "source_calls": a.source_calls,
        "graph_calls": a.graph_calls,
        // With tables as prefixes, the SQL says more than the text with full IRIs.
        "rewritten": if rewritten != b.query && a.sql.is_empty() { Some(rewritten) } else { None },
        "sql": a.sql,
        "notes": a.notes,
        "millis": t0.elapsed().as_secs_f64() * 1000.0,
        "revision": s.app.ks.head(),
    })))
}

/// Looks a query over while it is written: what is wrong, what would surprise and what it
/// returns. No rows are read.
async fn check_query(State(s): State<AppState>, c: Caller, Json(b): Json<CheckReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!(s.app.check_query(&c.engine(&s.app), &b.language, &b.query, &params_from(&b.params)?).await?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct CheckReq {
    language: String,
    query: String,
    #[serde(default)]
    params: BTreeMap<String, Value>,
}

/// Everything a query can name: tables, columns, metrics, classes and properties.
async fn query_names(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!(s.app.vocabulary())))
}

/// The columns of one table (`table`, an IRI), or of all tables with a column like `q`.
async fn query_columns(State(s): State<AppState>, c: Caller, Query(q): Query<ColumnsOf>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    match q.table {
        Some(t) => Ok(Json(json!(s.app.named_table(&t).ok_or_else(|| ApiError::not_found("no such table"))?))),
        None => Ok(Json(json!(s.app.columns_like(&q.q)))),
    }
}

#[derive(schemars::JsonSchema, Deserialize)]
struct ColumnsOf {
    table: Option<String>,
    #[serde(default)]
    q: String,
}

async fn query_examples(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!(s.app.examples().await)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct ValuesReq {
    column: String,
    #[serde(default)]
    q: String,
    /// What the values mean instead of the values.
    #[serde(default)]
    labels: bool,
}

async fn query_values(State(s): State<AppState>, c: Caller, axum::extract::Query(q): axum::extract::Query<ValuesReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!(s.app.values_like(&q.column, q.labels, &q.q))))
}

async fn export_plan(State(s): State<AppState>, c: Caller, Json(req): Json<ExportRequest>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    let plan = s.app.export_plan(&req)?;
    Ok(Json(json!(plan)))
}

async fn export_run(State(s): State<AppState>, c: Caller, Json(req): Json<ExportRequest>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    let res = s.app.export(&req)?;
    let files: Vec<Value> = res
        .files
        .iter()
        .map(|f| {
            let text = if f.media_type.starts_with("application/zip") { None } else { String::from_utf8(f.bytes.clone()).ok() };
            json!({"name": f.name, "media_type": f.media_type, "size": f.size,
                   "preview": text.as_ref().map(|t| t.chars().take(20_000).collect::<String>()),
                   "base64": base64::engine::general_purpose::STANDARD.encode(&f.bytes)})
        })
        .collect();
    s.app.log("export", format!("{} exported revision {} as {:?}: {} quads", c.who(), res.plan.revision, res.format, res.plan.quad_count));
    Ok(Json(json!({"format": res.format, "plan": res.plan, "files": files, "validation": res.validation, "losses": res.losses})))
}

/// A file as an answer, a piece at a time.
fn file_body(file: std::fs::File) -> axum::body::Body {
    use std::io::Read;
    let parts = futures::stream::try_unfold(file, |mut f| async move {
        tokio::task::spawn_blocking(move || {
            let mut part = Vec::with_capacity(1 << 20);
            let n = (&mut f).take(1 << 20).read_to_end(&mut part)?;
            Ok::<_, std::io::Error>((n > 0).then_some((part, f)))
        })
        .await
        .map_err(std::io::Error::other)?
    });
    axum::body::Body::from_stream(parts)
}

/// Everything as one file: the history, reviews, sources and uploads, but no secrets.
async fn archive(State(s): State<AppState>, c: Caller) -> ApiResult<Response> {
    c.require(Scope::Admin)?;
    let (file, revision) = s.app.archive().await?;
    s.app.log("export", format!("{} downloaded an archive of everything at revision {revision}", c.who()));
    let size = file.metadata().map_err(anyhow::Error::from)?.len();
    let name = format!("attachment; filename=\"invariant-everything-r{revision}.zip\"");
    Ok(([(header::CONTENT_TYPE, "application/zip".to_string()), (header::CONTENT_LENGTH, size.to_string()), (header::CONTENT_DISPOSITION, name)], file_body(file)).into_response())
}

async fn import(State(s): State<AppState>, c: Caller, headers: HeaderMap, body: axum::body::Bytes) -> ApiResult<Json<Value>> {
    c.require(Scope::Publish)?;
    let ct = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/ld+json");
    let name = headers.get("x-filename").and_then(|v| v.to_str().ok()).map_or_else(|| ct.to_string(), invariant_core::vocab::dec);
    let quads = export::read_any(&body, &name).or_else(|e| export::read_any(&body, ct).map_err(|_| e))?;
    let n = quads.len();
    let rev = s.app.import_rdf_as(quads, &c.who(), &format!("Imported {n} quads from {name}"), c.sees())?;
    Ok(Json(json!(rev)))
}

async fn list_tokens(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    let list: Vec<Value> = s
        .auth
        .list()
        .into_iter()
        .map(|(t, active)| {
            let mut v = json!(t);
            v.as_object_mut().unwrap().remove("hash");
            v["active"] = json!(active);
            v
        })
        .collect();
    Ok(Json(json!({"tokens": list, "scopes": Scope::ALL})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct IssueReq {
    name: String,
    scopes: Vec<Scope>,
    ttl_days: Option<i64>,
}

async fn issue_token(State(s): State<AppState>, c: Caller, Json(b): Json<IssueReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    if b.name.trim().is_empty() {
        return Err(ApiError::bad("name the token after who or what will use it"));
    }
    let issued = s.auth.issue(&b.name, b.scopes, &c.who(), b.ttl_days.filter(|d| *d > 0), "app")?;
    s.auth.record("token", format!("{} issued token \"{}\"", c.who(), issued.record.name));
    s.app.log("token", format!("{} issued token \"{}\" ({})", c.who(), issued.record.name, issued.record.scopes.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
    let mut rec = json!(issued.record);
    rec.as_object_mut().unwrap().remove("hash");
    Ok(Json(json!({"token": issued.token, "record": rec})))
}

async fn revoke_token(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    if id == c.0.id {
        return Err(ApiError::bad("you cannot revoke the token you are signed in with"));
    }
    let t = s.auth.revoke(&id)?;
    s.auth.record("token", format!("{} revoked token \"{}\"", c.who(), t.name));
    s.app.log("token", format!("{} revoked token \"{}\"", c.who(), t.name));
    Ok(Json(json!({"revoked": t.id})))
}

async fn llm_providers(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"providers": s.llm.providers()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct LlmConfigReq {
    enabled: bool,
    model: String,
    endpoint: Option<String>,
    /// Write-only. Omit to keep, empty to remove.
    api_key: Option<String>,
}

fn provider_kind(name: &str) -> ApiResult<ProviderKind> {
    ProviderKind::parse(name).ok_or_else(|| ApiError::bad("unknown provider"))
}

/// Settings to try before they are stored; what is left out is taken from the stored ones.
#[derive(schemars::JsonSchema, Deserialize)]
struct LlmModelsReq {
    api_key: Option<String>,
    endpoint: Option<String>,
}

async fn llm_models(State(s): State<AppState>, c: Caller, Path(kind): Path<String>, Json(b): Json<LlmModelsReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    Ok(Json(json!({"models": s.llm.models(provider_kind(&kind)?, b.api_key, b.endpoint).await?})))
}

async fn llm_default(State(s): State<AppState>, c: Caller, Path(kind): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    let kind = provider_kind(&kind)?;
    s.llm.set_default(kind)?;
    s.app.log("llm", format!("{} made {} the default model provider", c.who(), kind.title()));
    Ok(Json(json!({"providers": s.llm.providers()})))
}

async fn llm_configure(State(s): State<AppState>, c: Caller, Path(kind): Path<String>, Json(b): Json<LlmConfigReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    let kind = provider_kind(&kind)?;
    s.llm.configure(ProviderConfig { kind, enabled: b.enabled, model: b.model.trim().to_string(), endpoint: b.endpoint, default: false }, b.api_key)?;
    s.app.log("llm", format!("{} updated {} settings", c.who(), kind.title()));
    Ok(Json(json!({"providers": s.llm.providers()})))
}

async fn llm_disclosures(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!({"disclosures": s.llm.disclosures()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct PrepareReq {
    provider: ProviderKind,
    #[serde(flatten)]
    request: SuggestRequest,
}

async fn llm_prepare(State(s): State<AppState>, c: Caller, Json(b): Json<PrepareReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!(s.llm.prepare(&s.app, b.provider, &b.request, &c.who())?)))
}

async fn llm_approve(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    // Disclosing data to a third party is an administrative decision.
    c.require(Scope::Admin)?;
    Ok(Json(json!(s.llm.approve_and_send(&s.app, &c.engine(&s.app), &id, &c.who()).await?)))
}

async fn llm_deny(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!(s.llm.deny(&s.app, &id, &c.who())?)))
}

const CONFORMANCE: &str = include_str!("../../../docs/conformance.json");

/// The tested specification matrix plus a live SHACL validation of the published dataset.
async fn conformance(State(s): State<AppState>, c: Caller) -> ApiResult<Response> {
    c.require(Scope::Read)?;
    let matrix: Value = serde_json::from_str(CONFORMANCE).map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let view = s.app.ks.read();
    let report = shacl::validate_published(view.store, &s.app.ks.iris)?;
    let skos = invariant_semantic::skos::validate_published(view.store, &s.app.ks.iris)?;
    Ok(Json(json!({"matrix": matrix, "shacl": report, "skos": skos, "revision": view.head, "format_ids": [Format::JsonLd, Format::Trig, Format::NQuads, Format::TurtlePerGraph, Format::YamlLd, Format::Ossie, Format::R2rml, Format::Okf]})).into_response())
}

async fn validation_shapes(State(s): State<AppState>, c: Caller) -> ApiResult<Response> {
    use invariant_semantic::oxigraph::io::{RdfFormat, RdfSerializer};

    c.require(Scope::Read)?;
    let graph = shacl::active_shapes_graph(&s.app.ks.iris);
    let serializer = RdfSerializer::from_format(RdfFormat::Turtle).for_writer(Vec::new());
    let mut serializer = serializer;
    let view = s.app.ks.read();
    for q in view.store.quads_for_pattern(None, None, None, Some(graph.as_ref().into())) {
        serializer.serialize_triple(&invariant_semantic::oxigraph::model::Triple::from(q.map_err(anyhow::Error::from)?)).map_err(anyhow::Error::from)?;
    }
    let bytes = serializer.finish().map_err(anyhow::Error::from)?;
    Ok(([(header::CONTENT_TYPE, "text/turtle"), (header::CACHE_CONTROL, "private, no-store")], bytes).into_response())
}

async fn replace_validation_shapes(State(s): State<AppState>, c: Caller, headers: HeaderMap, body: axum::body::Bytes) -> ApiResult<Json<Value>> {
    c.require(Scope::Publish)?;
    let turtle =
        headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).is_some_and(|value| value.split(';').next().is_some_and(|media| media.trim().eq_ignore_ascii_case("text/turtle")));
    if !turtle {
        return Err(ApiError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Active SHACL shapes require text/turtle"));
    }
    Ok(Json(json!(s.app.replace_shapes(&body, &c.who())?)))
}
