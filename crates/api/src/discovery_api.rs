//! What the business is about: types of entities, their records, and how they belong together.

use crate::auth::Scope;
use crate::openapi::{get, post, put};
use crate::state::{ApiError, ApiResult, AppState, Caller};
use axum::Json;
use axum::extract::{Path, Query, State};
use invariant_core::identity::Strategy;
use invariant_engine::discovery::alignment::{self, Seek};
use invariant_engine::discovery::directory::EntryFilter;
use invariant_engine::discovery::extraction::{As, ExtractFilter};
use invariant_engine::discovery::properties::Spec;
use invariant_engine::discovery::questions::Want;
use invariant_engine::discovery::relationships::Wording;
use invariant_engine::discovery::{Chosen, Key, Listed};
use invariant_engine::names::Sees;
use serde::Deserialize;
use serde_json::{Value, json};

pub fn routes() -> crate::openapi::Api {
    crate::openapi::Api::new()
        .route("/api/entity-types", get(types).post(create))
        .route("/api/entity-types/find", post(find))
        .route("/api/entity-types/{slug}", get(one).put(choose))
        .route("/api/entity-types/{slug}/properties", get(properties).post(define))
        .route("/api/entity-types/{slug}/properties/remove", post(remove_property))
        .route("/api/entity-types/{slug}/properties/decline", post(decline_property))
        .route("/api/entity-types/{slug}/ways", post(ways))
        .route("/api/entity-types/{slug}/meanings", get(meanings).post(find_meanings))
        .route("/api/entity-types/{slug}/meanings/choose", post(choose_meanings))
        .route("/api/columns/properties", get(column_properties))
        .route("/api/columns/property", post(assign_column))
        .route("/api/entity-types/{slug}/groups", get(groups))
        .route("/api/entity-types/{slug}/questions", get(questions))
        .route("/api/entity-types/{slug}/decide", post(decide))
        .route("/api/entity-types/{slug}/propose", post(propose))
        .route("/api/discover", get(first_page))
        .route("/api/discovery", get(steps).post(build))
        .route("/api/extraction", get(extraction).post(extract))
        .route("/api/entities", get(entities))
        .route("/api/entities/same", post(same))
        .route("/api/entity", get(entity))
        .route("/api/entity/related", get(related))
        .route("/api/entity/history", get(history))
        .route("/api/entity/rows", get(rows))
        .route("/api/entity/count", get(count))
        .route("/api/entity/way", get(way))
        .route("/api/graph/knowledge", get(knowledge_graph))
        .route("/api/questions", get(list_questions))
        .route("/api/questions/parts", get(question_parts))
        .route("/api/questions/write", post(write_question))
        .route("/api/query/basis", post(basis))
        .route("/api/knowledge/providers", get(providers))
        .route("/api/knowledge/links", get(links).post(find_links))
        .route("/api/knowledge/links/accept", post(accept_links))
        .route("/api/relationships/meaning", get(relationships))
        .route("/api/relationships/wording", put(word))
}

/// Compared names are values of the data: only who may query sees whether somebody compared them.
async fn types(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let types = s.app.all_types();
    let last: std::collections::BTreeMap<_, _> = types.iter().filter_map(|t| Some((t.slug.clone(), s.app.entity_counts(&t.slug)?))).collect();
    Ok(Json(json!({"types": types, "last": last, "counts": s.app.entities_by_list(c.sees()), "fits": s.app.columns_to_assign(&types), "progress": s.app.entity_progress()})))
}

async fn one(State(s): State<AppState>, c: Caller, Path(slug): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let t = s.app.entity_type(&slug)?;
    let (entities, records) = s.app.published_entities(&slug);
    Ok(Json(
        json!({"type": t, "progress": s.app.entity_progress(), "last": s.app.entity_counts(&slug), "published": {"entities": entities, "records": records}, "waiting": s.app.entities_wait(&slug)}),
    ))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Choice {
    title: Option<String>,
    tables: Option<Vec<Listed>>,
    strategy: Option<Strategy>,
    #[serde(default)]
    off: bool,
}

impl From<Choice> for Chosen {
    fn from(c: Choice) -> Chosen {
        Chosen { title: c.title, tables: c.tables, strategy: c.strategy, off: c.off }
    }
}

#[derive(schemars::JsonSchema, Deserialize)]
struct New {
    title: String,
    /// The columns that say which thing a row is about. No table has to list them.
    #[serde(default)]
    columns: Vec<String>,
    /// The column with what they are called, if there is one.
    label: Option<String>,
    /// Tables that list them, for who knows them already.
    tables: Option<Vec<Listed>>,
    strategy: Option<Strategy>,
}

/// What was found waits in Review: who may read the columns starts that right away, unless it
/// costs something.
async fn create(State(s): State<AppState>, c: Caller, Json(b): Json<New>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    let slug = match b.tables {
        Some(tables) => s.app.choose_entity_type(None, Chosen { title: Some(b.title), tables: Some(tables), strategy: b.strategy, off: false })?,
        None => s.app.new_type(&b.title, &b.columns, b.label.as_deref())?,
    };
    let t = s.app.entity_type(&slug)?;
    let reading = c.require(Scope::Query).is_ok() && !t.paid && t.refused.is_none() && s.app.start_entities(vec![slug.clone()], Some(c.who())).is_ok();
    Ok(Json(json!({"slug": slug, "reading": reading})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Columns {
    columns: Vec<String>,
}

/// Which identifier of its table each column can belong to, where there are several.
async fn ways(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Json(b): Json<Columns>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"ways": s.app.column_ways(&slug, &b.columns)?})))
}

async fn choose(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Json(b): Json<Choice>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    s.app.choose_entity_type(Some(&slug), b.into())?;
    one(State(s), c, Path(slug)).await
}

/// What is known about the things of a type, and the columns that say it or seem to.
async fn properties(State(s): State<AppState>, c: Caller, Path(slug): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"properties": s.app.properties(&slug)?, "paid": s.app.property_costs(&slug, &[])?})))
}

/// Defining a property reads its columns, so it needs what a query needs.
fn may_define(s: &AppState, c: &Caller, slug: &str, columns: &[String], paid: bool) -> ApiResult<()> {
    c.require(Scope::Review)?;
    c.require(Scope::Query)?;
    if !paid && s.app.property_costs(slug, columns)? {
        return Err(ApiError::bad("this reads a source that is paid by use; agree to that first"));
    }
    Ok(())
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Define {
    property: Spec,
    /// Somebody agreed that sources which are paid by use are read.
    #[serde(default)]
    paid: bool,
}

async fn define(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Json(b): Json<Define>) -> ApiResult<Json<Value>> {
    may_define(&s, &c, &slug, &b.property.columns, b.paid)?;
    Ok(Json(json!(s.app.propose_property(&slug, b.property, &c.who()).await?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct OfColumn {
    property: String,
    #[serde(default)]
    column: String,
}

async fn remove_property(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Json(b): Json<OfColumn>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!({"id": s.app.propose_no_property(&slug, &b.property, &c.who())?.map(|p| p.id)})))
}

/// What a type and its properties are called elsewhere, as far as the graph can tell.
async fn meanings(State(s): State<AppState>, c: Caller, Path(slug): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!(s.app.alignment(&slug)?)))
}

/// Looks for a class or property in another vocabulary, with the words a person typed.
async fn find_meanings(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Json(b): Json<Seek>) -> ApiResult<Json<Value>> {
    // Words that leave the server need the same permission as names that do.
    let tells = b.provider != "graph" && s.app.may_ask().iter().any(|a| a.provider == b.provider && a.tells);
    c.require(if tells { Scope::Admin } else { Scope::Review })?;
    Ok(Json(json!({"found": s.app.find_meanings(&slug, &b, &c.who()).await?})))
}

async fn choose_meanings(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Json(b): Json<alignment::Same>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!(s.app.propose_meaning(&slug, b, &c.who())?)))
}

async fn decline_property(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Json(b): Json<OfColumn>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    s.app.entity_type(&slug)?;
    s.app.decline_property(&b.property, &b.column)?;
    Ok(Json(json!({"declined": true})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct OfTable {
    table: String,
}

/// What the columns of a table say about things, and everything they could say.
async fn column_properties(State(s): State<AppState>, c: Caller, Query(q): Query<OfTable>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let t = s.app.listed_table(&q.table)?;
    let columns: Vec<String> = t.columns.iter().map(|c| s.app.ks.iris.column(&t.column_ref(&c.name)).into_string()).collect();
    let (asked, (properties, columns)) = (columns.clone(), s.app.column_properties(&columns));
    Ok(Json(json!({"properties": properties, "closed": s.app.closed_columns(&asked), "columns": columns})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Assign {
    slug: String,
    property: String,
    column: String,
    on: bool,
    /// The identifier next to it that it belongs to.
    about: Option<String>,
    #[serde(default)]
    paid: bool,
}

async fn assign_column(State(s): State<AppState>, c: Caller, Json(b): Json<Assign>) -> ApiResult<Json<Value>> {
    may_define(&s, &c, &b.slug, std::slice::from_ref(&b.column), b.paid)?;
    Ok(Json(json!(s.app.assign_column(&b.slug, &b.property, &b.column, b.on, b.about.as_deref(), b.paid, &c.who()).await?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Find {
    types: Vec<String>,
    /// Put what is sure into Review right away. The rest stays a question.
    #[serde(default)]
    review: bool,
}

/// Reads the chosen tables, so whoever starts it may query.
async fn find(State(s): State<AppState>, c: Caller, Json(b): Json<Find>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    c.require(Scope::Review)?;
    s.app.start_entities(b.types, b.review.then(|| c.who()))?;
    Ok(Json(json!({"running": true})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Filter {
    #[serde(default)]
    q: String,
    /// Only those with more than one record.
    #[serde(default)]
    several: bool,
    why: Option<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default = "a_page")]
    limit: usize,
}

fn a_page() -> usize {
    50
}

async fn groups(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Query(f): Query<Filter>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    let (groups, total) = s.app.entity_groups(&slug, &f.q, f.several, f.offset, f.limit.min(200))?;
    Ok(Json(json!({"groups": groups, "total": total})))
}

async fn questions(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Query(f): Query<Filter>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    let (questions, total) = s.app.entity_questions(&slug, f.why.as_deref(), f.offset, f.limit.min(200))?;
    Ok(Json(json!({"questions": questions, "total": total})))
}

#[derive(schemars::JsonSchema, Deserialize)]
#[serde(untagged)]
enum Decide {
    Pairs {
        pairs: Vec<(Key, Key)>,
        same: bool,
    },
    /// All with one reason, and how many the person saw.
    Kind {
        why: String,
        seen: usize,
        same: bool,
    },
    Out {
        take_out: Key,
    },
}

async fn decide(State(s): State<AppState>, c: Caller, Path(slug): Path<String>, Json(b): Json<Decide>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    c.require(Scope::Review)?;
    Ok(Json(json!(match b {
        Decide::Pairs { pairs, same } => s.app.decide_entities(&slug, &pairs, same, &c.who()).await?,
        Decide::Kind { why, seen, same } => s.app.decide_entity_kind(&slug, &why, seen, same, &c.who()).await?,
        Decide::Out { take_out } => s.app.take_out(&slug, &take_out, &c.who()).await?,
    })))
}

/// The entities of the last search wait in Review from now on.
async fn propose(State(s): State<AppState>, c: Caller, Path(slug): Path<String>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    Ok(Json(json!({"proposal": s.app.propose_entities(&slug, &c.who())?.id})))
}

/// What can say more about the organisation's things, and what each would get to know.
async fn providers(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"providers": s.app.providers()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct With {
    list: String,
    #[serde(default)]
    provider: String,
}

/// What a search would compare or send, how far a running one is, and what is published.
async fn links(State(s): State<AppState>, c: Caller, Query(q): Query<With>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let job = s.app.link_job(&q.list);
    let provider = if q.provider.is_empty() { job.as_ref().map(|j| j.provider.clone()).unwrap_or_default() } else { q.provider };
    Ok(Json(json!({"plan": s.app.link_plan(&q.list, &provider)?, "job": job, "known": s.app.linked_facts(&q.list)})))
}

/// What a person agreed to send. Nothing leaves without this call.
#[derive(schemars::JsonSchema, Deserialize)]
struct LinkSearch {
    list: String,
    #[serde(default)]
    provider: String,
    #[serde(flatten)]
    what: invariant_engine::linking::Search,
}

async fn find_links(State(s): State<AppState>, c: Caller, Json(b): Json<LinkSearch>) -> ApiResult<Json<Value>> {
    // Sending names away needs the same permission as sending anything to a model.
    let outside = s.app.provider(&b.provider)?.about(&s.app).host.is_some();
    c.require(if outside { Scope::Admin } else { Scope::Review })?;
    Ok(Json(json!(s.app.find_links(&b.list, &b.provider, &b.what, &c.who())?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Publish {
    #[serde(default)]
    publish: bool,
}

/// Whoever accepts them saw each pair, so with the right to publish that is the review.
async fn accept_links(State(s): State<AppState>, c: Caller, Query(q): Query<Publish>, Json(b): Json<invariant_engine::linking::Accept>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    if q.publish {
        c.require(Scope::Publish)?;
    }
    let p = s.app.accept_links(&b, &c.who())?;
    if q.publish {
        s.app.publish_now(&p.id, &c.who()).await?;
    }
    Ok(Json(json!(s.app.review.get(&p.id).unwrap_or(p))))
}

async fn relationships(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"relationships": s.app.relationship_types()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Word {
    columns: Vec<String>,
    #[serde(flatten)]
    to: Wording,
}

async fn word(State(s): State<AppState>, c: Caller, Json(b): Json<Word>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    c.require(Scope::Review)?;
    s.app.word_relationship(&b.columns, b.to, &c.who()).await?;
    relationships(State(s), c).await
}

async fn first_page(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"page": s.app.discover_page(c.sees()), "attention": s.app.attention()})))
}

async fn steps(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"stages": s.app.discovery_stages(), "progress": s.app.entity_progress(), "paid": s.app.costly_sources()})))
}

#[derive(schemars::JsonSchema, Default, Deserialize)]
struct Build {
    /// Somebody agreed that sources which are paid by use are read.
    #[serde(default)]
    paid: bool,
}

async fn build(State(s): State<AppState>, c: Caller, Json(b): Json<Build>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    c.require(Scope::Review)?;
    s.app.start_building(b.paid, &c.who())?;
    Ok(Json(json!({"running": true})))
}

async fn extraction(State(s): State<AppState>, c: Caller, Query(mut f): Query<ExtractFilter>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    // The page of a source needs all of its columns.
    f.limit = Some(f.limit.unwrap_or(50).min(50_000));
    let (columns, total, counts) = s.app.extraction(&f);
    Ok(Json(json!({"columns": columns, "total": total, "counts": counts, "progress": s.app.entity_progress()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Extracting {
    /// All suggested ones where it is empty.
    #[serde(default)]
    columns: Vec<String>,
    /// For one column: what a person chose. Otherwise each is read as suggested.
    #[serde(rename = "as")]
    to: Option<As>,
    #[serde(default)]
    paid: bool,
}

/// What it gives waits in Review. Types and places read whole columns in the background.
async fn extract(State(s): State<AppState>, c: Caller, Json(b): Json<Extracting>) -> ApiResult<Json<Value>> {
    c.require(Scope::Review)?;
    if let ([one], Some(to)) = (&b.columns[..], b.to) {
        if s.app.extract_of(one)?.paid && to != As::Nothing && !b.paid {
            return Err(ApiError::bad("this source is paid by use; agree to that first"));
        }
        if s.app.extracts_at_once(one, to)? {
            return Ok(Json(json!(s.app.extract_as(one, to, &c.who()).await?)));
        }
    } else if b.to.is_some() {
        return Err(ApiError::bad("choose one column"));
    }
    c.require(Scope::Query)?;
    s.app.start_extraction(&b.columns, b.to, b.paid, &c.who())?;
    Ok(Json(json!({"running": true})))
}

async fn entities(State(s): State<AppState>, c: Caller, Query(mut f): Query<EntryFilter>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    f.limit = Some(f.limit.unwrap_or(50).min(500));
    Ok(Json(json!(s.app.entities(&f, c.sees()))))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Same {
    entities: Vec<String>,
    same: bool,
}

async fn same(State(s): State<AppState>, c: Caller, Json(b): Json<Same>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    c.require(Scope::Review)?;
    Ok(Json(json!(s.app.same_entities(&b.entities, b.same, &c.who()).await?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct One {
    iri: String,
}

/// Nothing where the address is no entity, so that a page can show it as something else.
async fn entity(State(s): State<AppState>, c: Caller, Query(q): Query<One>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"entity": s.app.entity_page(&q.iri, c.sees()).ok()})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Others {
    iri: String,
    property: String,
    #[serde(default)]
    incoming: bool,
    list: Option<String>,
    #[serde(default)]
    q: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "a_page")]
    limit: usize,
}

async fn related(State(s): State<AppState>, c: Caller, Query(q): Query<Others>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let (entries, total) = s.app.related_page(&q.iri, &q.property, q.incoming, q.list.as_deref(), &q.q, q.offset, q.limit);
    Ok(Json(json!({"entries": entries, "total": total})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Since {
    iri: String,
    before: Option<u64>,
}

async fn history(State(s): State<AppState>, c: Caller, Query(q): Query<Since>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let (changes, before) = s.app.entity_history(&q.iri, q.before)?;
    Ok(Json(json!({"changes": changes, "before": before})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct RowsOf {
    iri: String,
    column: String,
}

async fn rows(State(s): State<AppState>, c: Caller, Query(q): Query<RowsOf>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    let (sql, rows) = s.app.entity_rows(&c.engine(&s.app), c.sees(), &q.iri, &q.column, 50).await?;
    Ok(Json(json!({"sql": sql, "rows": rows})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct CountOf {
    iri: String,
    of: String,
    /// The reader said yes to what it costs.
    #[serde(default)]
    pay: bool,
}

async fn count(State(s): State<AppState>, c: Caller, Query(q): Query<CountOf>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!(s.app.entity_count(&c.engine(&s.app), c.sees(), &q.iri, &q.of, q.pay).await?)))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Between {
    from: String,
    to: String,
}

async fn way(State(s): State<AppState>, c: Caller, Query(q): Query<Between>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!({"steps": s.app.way(&q.from, &q.to)?})))
}

async fn knowledge_graph(State(s): State<AppState>, c: Caller) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!(s.app.knowledge_graph(c.sees()))))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct About {
    list: Option<String>,
    relationship: Option<String>,
}

async fn list_questions(State(s): State<AppState>, c: Caller, Query(q): Query<About>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    let questions = match (&q.list, &q.relationship) {
        (Some(l), _) => s.app.list_questions(l),
        (_, Some(r)) => s.app.relationship_questions(r),
        _ => return Err(ApiError::bad("name a list or a relationship")),
    };
    Ok(Json(json!({"questions": questions})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Table {
    table: String,
}

async fn question_parts(State(s): State<AppState>, c: Caller, Query(q): Query<Table>) -> ApiResult<Json<Value>> {
    c.require(Scope::Read)?;
    Ok(Json(json!(s.app.question_parts(&q.table, c.sees() != Sees::Open)?)))
}

async fn write_question(State(s): State<AppState>, c: Caller, Json(b): Json<Want>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    Ok(Json(json!({"sql": s.app.write_question(&b)?})))
}

#[derive(schemars::JsonSchema, Deserialize)]
struct Explained {
    language: String,
    query: String,
    #[serde(default)]
    params: std::collections::BTreeMap<String, Value>,
}

/// What an answer rests on. No source is asked for it.
async fn basis(State(s): State<AppState>, c: Caller, Json(b): Json<Explained>) -> ApiResult<Json<Value>> {
    c.require(Scope::Query)?;
    let params = crate::api::params_from(&b.params)?;
    Ok(Json(json!(s.app.basis(&c.engine(&s.app), &b.language, &b.query, &params).await?)))
}
