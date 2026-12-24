//! Concept pages, asset pages, views, metrics, rules, documents, entity sets, search and Ask.
//! Every change is a proposal and waits in Review. Uploads publish directly, as facts about a
//! file.

use crate::auth::Scope;
use crate::openapi::{delete, get, post, put};
use crate::state::{ApiError, ApiResult, AppState, Caller};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use invariant_engine::catalog::{ColumnFilter, SetChoice};
use invariant_engine::domains::{DomainChange, Place};
use invariant_engine::llm::ProviderKind;
use invariant_engine::names::Filter;
use invariant_engine::query_help::{HelpRequest, HelpTask};
use invariant_query::limits;
use invariant_semantic::documentation::Change;
use invariant_semantic::edits::EditSpec;
use invariant_semantic::glossary::Entry;
use invariant_semantic::metrics::MetricSpec;
use invariant_semantic::pages::{AssetSpec, PageSpec};
use invariant_semantic::rules::RuleSpec;
use invariant_semantic::semantics::ValueMeaning;
use invariant_semantic::views::ViewSpec;
use serde::Deserialize;
use serde_json::{Value, json};

pub fn routes() -> crate::openapi::Api {
    crate::openapi::Api::new()
        .route("/api/pages", get(pages).post(propose_page))
        .route("/api/pages/get", get(page))
        .route("/api/semantic-resources", get(semantic_resources).post(propose_semantic_resource))
        .route("/api/edit", get(edit_details).post(propose_edit))
        .route("/api/edit/delete", post(propose_removal))
        .route("/api/proposals/{id}/edit", get(waiting_details).post(correct_proposal))
        .route("/api/pages/status", post(propose_page_status))
        .route("/api/pages/retire", post(retire_page))
        .route("/api/asset-page", get(asset_page).post(propose_asset_page))
        .route("/api/views", get(views).post(propose_view))
        .route("/api/views/preview", post(preview_view))
        .route("/api/views/retire", post(retire_view))
        .route("/api/metrics", get(metrics).post(propose_metric))
        .route("/api/metrics/preview", post(preview_metric))
        .route("/api/metrics/retire", post(retire_metric))
        .route("/api/rules", get(rules).post(propose_rule))
        .route("/api/rules/retire", post(retire_rule))
        .route("/api/rules/check", post(check_rules))
        .route("/api/documents", get(documents).post(upload).at_most(limits::body()))
        .route("/api/documents/{id}", delete(remove_document))
        .route("/api/documents/{id}/text", get(document_text))
        .route("/api/documents/{id}/file", get(document_file))
        .route("/api/domains", get(domains).post(create_domain))
        .route("/api/domains/{slug}", put(update_domain).delete(delete_domain))
        .route("/api/domains/{slug}/items", post(assign))
        .route("/api/places", put(set_domains))
        .route("/api/columns", get(columns))
        .route("/api/columns/matching", post(set_matching))
        .route("/api/columns/values", get(column_values).post(set_value_meaning))
        .route("/api/proposals/{id}/entity-set", post(change_entity_set))
        .route("/api/entity-sets", get(entity_sets))
        .route("/api/entity-sets/members", get(members))
        .route("/api/relations", get(relations).post(propose_relation))
        .route("/api/relations/find", post(find_relations))
        .route("/api/relations/stop", post(stop_relations))
        .route("/api/relations/accept", post(accept_relations))
        .route("/api/relations/remove", post(remove_relation))
        .route("/api/names", get(names).post(write_names))
        .route("/api/names/accept", post(accept_names))
        .route("/api/names/file", get(names_file).post(read_names_file).at_most(limits::body()))
        .route("/api/glossary", get(glossary).post(write_glossary))
        .route("/api/readiness", get(readiness))
        .route("/api/find", get(find))
        .route("/api/ask", post(ask))
        .route("/api/llm/ask", post(llm_ask))
        .route("/api/llm/query", post(llm_query))
        .route("/api/llm/draft", post(llm_draft))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Iri {
    iri: String,
}

async fn pages(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"pages": s.app.pages()})))
}

async fn page(State(s): State<AppState>, c: Caller, Query(q): Query<Iri>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let p = s.app.page(&q.iri).ok_or_else(|| ApiError::not_found("no such page"))?;
    Ok(Json(json!(p)))
}

async fn propose_page(State(s): State<AppState>, c: Caller, Json(spec): Json<PageSpec>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_page(spec, &c.who())?;
    Ok(Json(json!(p)))
}

async fn semantic_resources(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let view = s.app.ks.read();
    let resources = invariant_semantic::ontology::list(view.store, &s.app.ks.iris);
    Ok(Json(json!({"resources": resources, "revision": view.head})))
}

async fn propose_semantic_resource(State(s): State<AppState>, c: Caller, Json(spec): Json<invariant_semantic::ontology::ResourceSpec>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_semantic_resource(spec, &c.who())?;
    Ok(Json(json!(p)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Related {
    /// The IRI of a table.
    table: Option<String>,
    /// Part of the name of a table or column.
    #[serde(default)]
    q: String,
    /// The most rows of each list.
    limit: Option<usize>,
    /// Without a table: the suggestions of all tables, the surest first.
    #[serde(default)]
    waiting: bool,
    /// Without a table: those in use between all tables.
    #[serde(default)]
    in_use: bool,
}

/// How tables belong together. There can be tens of thousands of relationships, so every list has
/// its first rows and its total. Without a table and a list to read, the answer has numbers only.
async fn relations(State(s): State<AppState>, c: Caller, Query(q): Query<Related>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let search = s.app.relations.progress();
    let limit = q.limit.unwrap_or(20).min(1000);
    let wanted = q.q.trim().to_lowercase();
    let is = |text: &str| text.to_lowercase().contains(&wanted);
    let list = |rows: Vec<Value>, total: usize| json!({"rows": rows, "total": total});
    let suggested = |table: Option<&invariant_core::vocab::TableRef>| {
        // What a colleague sent is in Review; the page of a table shows both.
        let all: Vec<_> = s.app.waiting_relations(table).into_iter().filter(|p| table.is_some() || p.found()).filter(|p| is(&p.subject) || is(&p.object)).collect();
        let rows = all.iter().take(limit)
            .map(|p| json!({"id": p.id, "title": p.title, "confidence": p.confidence, "from": p.payload["from"], "to": p.payload["to"], "with": p.payload["with"], "subject": p.subject, "object": p.object, "flags": p.flags, "why": p.evidence.first().map(|e| &e.detail), "by": p.proposed_by})).collect();
        list(rows, all.len())
    };
    if q.table.is_none() && q.waiting {
        return Ok(Json(suggested(None)));
    }
    if q.table.is_none() && q.in_use {
        let mut all: Vec<_> = s.app.relations().into_iter().filter(|r| is(&r.from.display()) || is(&r.to.display())).collect();
        all.sort_by(|a, b| (&a.from_iri, &a.to_iri).cmp(&(&b.from_iri, &b.to_iri)));
        return Ok(Json(list(all.iter().take(limit).map(|r| json!(r)).collect(), all.len())));
    }
    let Some(iri) = q.table else {
        return Ok(Json(
            json!({"in_use": s.app.relations_count(), "waiting": s.app.review.counts().connections, "likely": s.app.likely_relations(None).len(), "plan": if search.running { None } else { s.app.relation_plan() }, "search": search}),
        ));
    };
    let table = invariant_semantic::semantics::table_ref_from_iri(&s.app.ks.iris, &iri).ok_or_else(|| ApiError::not_found("no such table"))?;
    let known: Vec<_> = s.app.relations_of(&table).into_iter().filter(|r| is(&r.from.display()) || is(&r.to.display())).collect();
    let (points_to, used_by): (Vec<_>, Vec<_>) = known.iter().partition(|r| r.from.table == table);
    let known = |all: Vec<_>| list(all.iter().take(limit).map(|r| json!(r)).collect(), all.len());
    Ok(Json(json!({"points_to": known(points_to), "used_by": known(used_by), "waiting": suggested(Some(&table)), "likely": s.app.likely_relations(Some(&table)).len(), "search": search})))
}

/// Starts a search in all sources. It goes on by itself; `GET /api/relations` says how far it is.
async fn find_relations(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    s.app.start_relations(false);
    Ok(Json(json!(s.app.relations.progress())))
}

/// Ends the search that runs. What it has read counts, and the next one goes on from there.
async fn stop_relations(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    s.app.relations.stop();
    Ok(Json(json!(s.app.relations.progress())))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Accept {
    #[serde(default)]
    ids: Vec<String>,
    /// All likely ones, of `table` or everywhere. The number is the one the person saw, so
    /// nothing is added that came in between.
    likely: Option<usize>,
    table: Option<String>,
}

async fn accept_relations(State(s): State<AppState>, c: Caller, Json(mut b): Json<Accept>) -> ApiResult<Json<Value>> {
    // Whoever accepts it here saw what it says and why, so that is the review.
    c.require(Scope::Review)?;
    c.require(Scope::Publish)?;
    if let Some(seen) = b.likely {
        let table = b.table.as_deref().map(|t| invariant_semantic::semantics::table_ref_from_iri(&s.app.ks.iris, t).ok_or_else(|| ApiError::not_found("no such table"))).transpose()?;
        b.ids = s.app.likely_relations(table.as_ref()).into_iter().map(|p| p.id).collect();
        if b.ids.len() != seen {
            return Err(anyhow::anyhow!("the suggestions changed meanwhile; look again").into());
        }
    }
    Ok(Json(json!({"revision": s.app.accept_relations(&b.ids, &c.who()).await?})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Pair {
    from: String,
    to: String,
    /// More columns that belong to the key: the names in both tables.
    #[serde(default)]
    with: Vec<(String, String)>,
    /// The key of several columns to take back.
    join: Option<String>,
}

async fn propose_relation(State(s): State<AppState>, c: Caller, Json(b): Json<Pair>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_relation(&b.from, &b.to, &b.with, &c.who())?;
    Ok(Json(json!(p)))
}

async fn remove_relation(State(s): State<AppState>, c: Caller, Json(b): Json<Pair>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_unrelate(&b.from, &b.to, b.join.as_deref(), &c.who())?;
    Ok(Json(json!(p)))
}

/// What can be edited about the glossary, a dictionary, an entry, a class, a property or an entity.
async fn edit_details(State(s): State<AppState>, c: Caller, Query(q): Query<Iri>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"details": s.app.edit_details(&q.iri)})))
}

async fn propose_edit(State(s): State<AppState>, c: Caller, Json(spec): Json<EditSpec>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_edit(&spec, &c.who())?;
    Ok(Json(json!(p)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Removal {
    iri: String,
    expected: Option<String>,
}

async fn propose_removal(State(s): State<AppState>, c: Caller, Json(b): Json<Removal>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_removal(&b.iri, b.expected.as_deref(), &c.who())?;
    Ok(Json(json!(p)))
}

/// The name and description in a change that still waits for approval.
async fn waiting_details(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let p = s.app.review.get(&id).ok_or_else(|| ApiError::not_found("no such proposal"))?;
    Ok(Json(json!({"details": invariant_semantic::edits::waiting(s.app.ks.read().store, &s.app.ks.iris, &p)})))
}

async fn correct_proposal(State(s): State<AppState>, c: Caller, Path(id): Path<String>, Json(spec): Json<EditSpec>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!(s.app.correct_proposal(&id, &spec, &c.who())?)))
}

async fn retire_page(State(s): State<AppState>, c: Caller, Json(b): Json<Iri>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.retire_page(&b.iri, &c.who())?;
    Ok(Json(json!(p)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct PageStatus {
    iri: String,
    status: String,
    expected: Option<String>,
}

async fn propose_page_status(State(s): State<AppState>, c: Caller, Json(b): Json<PageStatus>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_page_status(&b.iri, &b.status, b.expected.as_deref(), &c.who())?;
    Ok(Json(json!(p)))
}

async fn asset_page(State(s): State<AppState>, c: Caller, Query(q): Query<Iri>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!(s.app.asset_page(&q.iri))))
}

async fn propose_asset_page(State(s): State<AppState>, c: Caller, Json(spec): Json<AssetSpec>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_asset_page(spec, &c.who())?;
    Ok(Json(json!(p)))
}

async fn views(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"views": s.app.views()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Sql {
    sql: String,
}

/// Tables and columns with their names, descriptions and suggestions.
async fn names(State(s): State<AppState>, c: Caller, Query(f): Query<Filter>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let (rows, total, counts) = s.app.descriptions(&f)?;
    let rows: Vec<Value> = rows
        .iter()
        .map(|r| {
            let mut out = json!(r);
            out["table"] = json!(r.table.sql_name());
            out["source"] = json!(r.table.source);
            out["table_iri"] = json!(s.app.ks.iris.table(&r.table).as_str());
            out
        })
        .collect();
    Ok(Json(json!({"rows": rows, "total": total, "counts": counts})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Changes {
    changes: Vec<Change>,
}

/// Or somebody could mark a column as open and then read it.
fn may_change(s: &AppState, c: &Caller, changes: &[Change]) -> ApiResult<()> {
    match s.app.opens(changes, c.sees()) {
        Some(column) => Err(ApiError::new(axum::http::StatusCode::FORBIDDEN, format!("{column} holds a secret that you may not read, so you cannot change who may read it"))),
        None => Ok(()),
    }
}

/// What somebody wrote waits in Review. Who may read a column is no knowledge but protection, so
/// that counts at once for whoever may publish.
async fn write_names(State(s): State<AppState>, c: Caller, Json(b): Json<Changes>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    may_change(&s, &c, &b.changes)?;
    let mut out = json!({"changed": b.changes.len()});
    let (mut access, mut words) = (vec![], vec![]);
    for change in b.changes {
        let written = change.title.is_some() || change.description.is_some();
        if change.sensitivity.is_some() && c.require(Scope::Publish).is_ok() {
            access.push(Change { title: None, description: None, ..change.clone() });
            if written {
                words.push(Change { sensitivity: None, ..change })
            }
        } else {
            words.push(change);
        }
    }
    if !access.is_empty() {
        out["revision"] = json!(s.app.write_names(&access, &c.who()).await?);
    }
    if !words.is_empty() {
        out["proposal"] = json!(s.app.propose_names(&words, &c.who())?.id);
    }
    Ok(Json(out))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct AcceptNames {
    source: Option<String>,
    table: Option<String>,
    /// The number the person saw, so that nothing is accepted that came in between.
    seen: usize,
}

async fn accept_names(State(s): State<AppState>, c: Caller, Json(b): Json<AcceptNames>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let changes = s.app.suggested(b.source.as_deref(), b.table.as_deref())?;
    if changes.len() != b.seen {
        return Err(anyhow::anyhow!("the suggestions changed meanwhile; look again").into());
    }
    may_change(&s, &c, &changes)?;
    // Accepting what is shown is the review, for whoever may publish.
    Ok(Json(if c.require(Scope::Publish).is_ok() {
        json!({"revision": s.app.write_names(&changes, &c.who()).await?, "changed": changes.len()})
    } else {
        json!({"proposal": s.app.propose_names(&changes, &c.who())?.id, "changed": changes.len()})
    }))
}

async fn names_file(State(s): State<AppState>, c: Caller, Query(f): Query<Filter>) -> ApiResult<Response> {
    c.require(Scope::Read)?;
    let file = s.app.names_csv(&f)?;
    Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8"), (header::CONTENT_DISPOSITION, "attachment; filename=\"names.csv\"")], file).into_response())
}

/// Says what a file would change. The changes are sent back to `/api/names` to be written.
async fn read_names_file(State(s): State<AppState>, c: Caller, body: Bytes) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!(s.app.read_names(&body)?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Within {
    source: Option<String>,
}

async fn glossary(State(s): State<AppState>, c: Caller, Query(q): Query<Within>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let mut unknown = s.app.unknown_words(q.source.as_deref());
    let total = unknown.len();
    unknown.truncate(200);
    Ok(Json(json!({"entries": s.app.glossary().entries(), "unknown": unknown, "unknown_total": total})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Entries {
    entries: Vec<Entry>,
}

async fn write_glossary(State(s): State<AppState>, c: Caller, Json(b): Json<Entries>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!({"proposal": s.app.propose_glossary(&b.entries, &c.who())?.id})))
}

/// How far each source is, and one of them table by table.
async fn readiness(State(s): State<AppState>, c: Caller, Query(q): Query<Within>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let all = s.app.readiness();
    let tables = q.source.as_ref().and_then(|id| all.get(id)).map(|x| &x.1);
    Ok(Json(json!({"sources": all.iter().map(|(id, (r, _))| (id, r)).collect::<std::collections::BTreeMap<_, _>>(), "tables": tables})))
}

async fn preview_view(State(s): State<AppState>, c: Caller, Json(b): Json<Sql>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!(s.app.preview_view(&c.engine(&s.app), &b.sql).await?)))
}

async fn propose_view(State(s): State<AppState>, c: Caller, Json(spec): Json<ViewSpec>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_view(spec, &c.who()).await?;
    Ok(Json(json!(p)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Name {
    name: String,
}

async fn retire_view(State(s): State<AppState>, c: Caller, Json(b): Json<Name>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.retire_view(&b.name, &c.who())?;
    Ok(Json(json!(p)))
}

async fn metrics(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"metrics": s.app.metrics()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct MetricSql {
    sql: String,
    /// A published metric to compare with.
    name: Option<String>,
}

async fn preview_metric(State(s): State<AppState>, c: Caller, Json(b): Json<MetricSql>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!(s.app.preview_metric(&c.engine(&s.app), &b.sql, b.name.as_deref()).await?)))
}

async fn propose_metric(State(s): State<AppState>, c: Caller, Json(spec): Json<MetricSpec>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_metric(spec, &c.who()).await?;
    Ok(Json(json!(p)))
}

async fn retire_metric(State(s): State<AppState>, c: Caller, Json(b): Json<Name>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.retire_metric(&b.name, &c.who())?;
    Ok(Json(json!(p)))
}

async fn rules(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let list: Vec<Value> = s
        .app
        .rules()
        .into_iter()
        .map(|(r, st)| {
            let mut v = json!(r);
            v["status"] = json!(st);
            v
        })
        .collect();
    Ok(Json(json!({"rules": list})))
}

async fn propose_rule(State(s): State<AppState>, c: Caller, Json(spec): Json<RuleSpec>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_rule(spec, &c.who())?;
    Ok(Json(json!(p)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Slug {
    slug: String,
}

async fn retire_rule(State(s): State<AppState>, c: Caller, Json(b): Json<Slug>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.retire_rule(&b.slug, &c.who())?;
    Ok(Json(json!(p)))
}

async fn check_rules(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!({"checked": s.app.check_rules()?.len()})))
}

async fn documents(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"documents": s.app.documents(), "max_bytes": limits::body()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Upload {
    name: String,
    #[serde(default)]
    domain: String,
}

async fn upload(State(s): State<AppState>, c: Caller, Query(q): Query<Upload>, body: Bytes) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!(s.app.upload_document(&q.name, body.to_vec(), &q.domain, &c.who()).await?)))
}

async fn remove_document(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Admin)?;
    s.app.remove_document(&id, &c.who())?;
    Ok(Json(json!({"removed": id})))
}

/// Document contents are source data, like rows: they need the query scope.
async fn document_text(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!({"text": s.app.document_text(&id)?})))
}

async fn document_file(State(s): State<AppState>, c: Caller, Path(id): Path<String>) -> ApiResult<Response> {
    c.require(Scope::Query)?;
    let (d, bytes) = s.app.document_bytes(&id)?;
    let safe: String = d.title.chars().map(|ch| if ch.is_ascii_alphanumeric() || " ._-".contains(ch) { ch } else { '_' }).collect();
    Ok(([(header::CONTENT_TYPE, "application/octet-stream".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{safe}\""))], bytes).into_response())
}

async fn columns(State(s): State<AppState>, c: Caller, Query(q): Query<ColumnFilter>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let (columns, total) = s.app.find_columns(&q);
    Ok(Json(json!({"columns": columns, "total": total})))
}

async fn entity_sets(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"sets": s.app.entity_sets()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Members {
    iri: String,
    #[serde(default)]
    q: String,
    limit: Option<usize>,
}

async fn members(State(s): State<AppState>, c: Caller, Query(q): Query<Members>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let (members, total) = s.app.entity_set_part(&q.iri, &q.q, q.limit.unwrap_or(1000).min(10_000));
    Ok(Json(json!({"members": members, "total": total})))
}

async fn domains(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"domains": s.app.domains(), "tables": s.app.table_domains(), "waiting": s.app.waiting_domains()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct DomainReq {
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    parent: Option<String>,
}

impl DomainReq {
    fn parent(&self) -> Option<String> {
        self.parent.clone().filter(|p| !p.is_empty())
    }
}

/// Every change of the domains waits in Review.
fn change_domain(s: &AppState, c: &Caller, change: DomainChange) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let p = s.app.propose_domain(change, &c.who())?;
    Ok(Json(json!({"slug": p.domain, "proposal": p.id})))
}

async fn create_domain(State(s): State<AppState>, c: Caller, Json(b): Json<DomainReq>) -> ApiResult<Json<Value>> {
    change_domain(&s, &c, DomainChange::Create { parent: b.parent(), title: b.title, description: b.description })
}

async fn update_domain(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Json(b): Json<DomainReq>) -> ApiResult<Json<Value>> {
    change_domain(&s, &c, DomainChange::Update { slug, parent: b.parent(), title: b.title, description: b.description })
}

async fn delete_domain(State(s): State<AppState>, c: Caller, Path(slug): Path<String>) -> ApiResult<Json<Value>> {
    change_domain(&s, &c, DomainChange::Delete { slug })
}

#[derive(schemars::JsonSchema, Deserialize)]
struct AssignReq {
    #[serde(default)]
    items: Vec<String>,
    /// Include them here too, instead of moving them away from where they are.
    #[serde(default)]
    add: bool,
    /// What is no longer in this domain.
    #[serde(default)]
    leave: Vec<String>,
}

async fn assign(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Json(b): Json<AssignReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let mut proposals = vec![];
    if !b.items.is_empty() {
        let (items, slug) = (b.items, slug.clone());
        proposals.push(s.app.propose_domain(if b.add { DomainChange::Include { items, slug } } else { DomainChange::Move { items, slug } }, &c.who())?.id);
    }
    if !b.leave.is_empty() {
        proposals.push(s.app.propose_domain(DomainChange::Leave { items: b.leave, slug }, &c.who())?.id);
    }
    Ok(Json(json!({"proposals": proposals})))
}

/// All domains of one thing: the one that looks after it and the others that include it.
#[derive(schemars::JsonSchema, Deserialize)]
struct PlaceReq {
    iri: String,
    home: String,
    #[serde(default)]
    also: Vec<String>,
}

async fn set_domains(State(s): State<AppState>, c: Caller, Json(b): Json<PlaceReq>) -> ApiResult<Json<Value>> {
    change_domain(&s, &c, DomainChange::Place { iri: b.iri, to: Place { home: b.home, also: b.also } })
}

#[derive(schemars::JsonSchema, Deserialize)]
struct MatchingReq {
    column: String,
    on: bool,
}

async fn set_matching(State(s): State<AppState>, c: Caller, Json(b): Json<MatchingReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!(s.app.set_matching(&b.column, b.on, &c.who()).await?)))
}

/// What the column's observed values mean. They are published statements, like a dictionary's
/// entries, so reading them needs no more than reading the graph.
async fn column_values(State(s): State<AppState>, c: Caller, Query(q): Query<Iri>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"values": s.app.column_values(&q.iri)})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct MeaningReq {
    column: String,
    /// They all get this meaning, as one change.
    values: Vec<String>,
    meaning: ValueMeaning,
}

async fn set_value_meaning(State(s): State<AppState>, c: Caller, Json(b): Json<MeaningReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!({"proposal": s.app.set_value_meaning(&b.column, &b.values, b.meaning, &c.who())?.id})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct SetReq {
    set: SetChoice,
}

async fn change_entity_set(State(s): State<AppState>, c: Caller, Path(id): Path<String>, Json(b): Json<SetReq>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!(s.app.change_entity_set(&id, b.set, &c.who()).await?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Find {
    q: String,
    limit: Option<usize>,
}

async fn find(State(s): State<AppState>, c: Caller, Query(q): Query<Find>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let mut hits = s.app.search(&q.q, q.limit.unwrap_or(30).clamp(1, 100))?;
    // Document text is source data: without the query scope, show the match but not the text.
    if c.require(Scope::Query).is_err() {
        hits.iter_mut().filter(|h| h.kind == "document").for_each(|h| h.snippet.clear());
    }
    Ok(Json(json!({"hits": hits})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Question {
    question: String,
}

async fn ask(State(s): State<AppState>, c: Caller, Json(b): Json<Question>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!(s.app.ask(&c.engine(&s.app), &b.question, true).await?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct LlmAsk {
    provider: ProviderKind,
    question: String,
}

async fn llm_ask(State(s): State<AppState>, c: Caller, Json(b): Json<LlmAsk>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!(s.llm.prepare_ask(&s.app, b.provider, &b.question, &c.who())?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct LlmQuery {
    provider: ProviderKind,
    task: HelpTask,
    language: String,
    query: String,
    #[serde(default)]
    params: std::collections::BTreeMap<String, Value>,
    #[serde(default)]
    error: String,
}

async fn llm_query(State(s): State<AppState>, c: Caller, Json(b): Json<LlmQuery>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    let request = HelpRequest { task: b.task, language: b.language, query: b.query, params: crate::api::params_from(&b.params)?, error: b.error };
    Ok(Json(json!(s.llm.prepare_help(&s.app, b.provider, &request, &c.who())?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct LlmDraft {
    provider: ProviderKind,
    document: String,
}

async fn llm_draft(State(s): State<AppState>, c: Caller, Json(b): Json<LlmDraft>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!(s.llm.prepare_draft(&s.app, b.provider, &b.document, &c.who())?)))
}
