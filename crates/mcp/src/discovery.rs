use anyhow::{Result, anyhow, ensure};
use invariant_api::api;
use invariant_api::auth::Scope;
use invariant_api::state::{AppState, Caller};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{dct, inv, rdfs, rr};
use invariant_engine::app::App;
use invariant_engine::ask::table_sql;
use invariant_engine::find::Tier;
use invariant_semantic::mapping;
use invariant_semantic::model::Sensitivity;
use invariant_semantic::pages::PageInfo;
use invariant_semantic::rules::label_of;
use invariant_semantic::semantics::table_ref_from_iri;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

/// The most joins `describe` lists; `joins_total` says how many there are.
const JOINS: usize = 50;

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Concept,
    Metric,
    Table,
    View,
    Entity,
    Document,
    Layer,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Search {
    /// The things to look for, each a name or a few words. Ask for all of them at once. Omit to browse.
    #[serde(default)]
    #[schemars(length(max = 10))]
    queries: Vec<String>,
    kind: Option<Kind>,
    /// Restrict concepts, metrics and tables to a business domain.
    domain: Option<String>,
    /// The most results for each query.
    #[serde(default = "default_limit")]
    #[schemars(range(min = 1, max = 100))]
    limit: usize,
    #[serde(default)]
    offset: usize,
}

fn default_limit() -> usize {
    10
}

/// The most things one call looks for.
const QUERIES: usize = 10;

/// An IRI of this server without its beginning, which `describe` and `export` take back.
pub(super) fn id_of<'a>(s: &AppState, iri: &'a str) -> &'a str {
    iri.strip_prefix(&s.app.ks.iris.base).unwrap_or(iri)
}

pub(super) fn iri_of(s: &AppState, id: String) -> String {
    if id.contains(':') { id } else { format!("{}{id}", s.app.ks.iris.base) }
}

impl Search {
    pub(super) fn run(self, s: &AppState, c: &Caller) -> Result<Value> {
        ensure!((1..=100).contains(&self.limit), "limit must be between 1 and 100");
        ensure!(self.queries.len() <= QUERIES, "at most {QUERIES} queries in one call");
        ensure!(self.domain.is_none() || matches!(self.kind, None | Some(Kind::Metric | Kind::Concept | Kind::Table)), "domain filters concepts, metrics and tables only");
        let revision = s.app.ks.head();
        let mut queries: Vec<&str> = self.queries.iter().map(|q| q.trim()).filter(|q| !q.is_empty()).collect();
        let mut seen = HashSet::new();
        queries.retain(|q| seen.insert(q.to_lowercase()));
        if queries.is_empty() {
            queries.push("");
        }
        if self.kind == Some(Kind::Layer) {
            return Ok(self.layers(s, c, &queries, revision));
        }
        let kind = self.kind.map(|k| match k {
            Kind::Concept => "page",
            Kind::Metric => "metric",
            Kind::Table => "table",
            Kind::View => "view",
            Kind::Entity => "entity",
            Kind::Document => "document",
            Kind::Layer => unreachable!(),
        });
        let index = s.app.current_index()?;
        let may_query = c.0.allows(Scope::Query);
        let mut results: Vec<Value> = vec![];
        let (mut counts, mut total, mut more) = (vec![], 0, false);
        let mut namesakes = vec![];
        for q in &queries {
            let found = index.find(q, kind, self.domain.as_deref(), self.offset..self.offset.saturating_add(self.limit))?;
            total += found.len();
            more |= found.len() > self.offset + self.limit;
            counts.push(json!({"query": q, "total": found.len()}));
            let same: Vec<&str> = found.iter().filter(|f| !q.is_empty() && f.tier == Tier::Exact && f.entry.kind == "page").map(|f| f.entry.domains.first().map_or("", String::as_str)).collect();
            if same.len() > 1 {
                namesakes.push(format!("\"{q}\" means several things ({}).", same.join(", ")));
            }
            for f in found.into_iter().skip(self.offset).take(self.limit) {
                let e = f.entry;
                let kind = if e.metric {
                    "metric"
                } else if e.kind == "page" {
                    "concept"
                } else {
                    e.kind
                };
                let mut item = json!({"id": id_of(s, &e.iri), "type": kind, "name": e.title});
                if let Some(domain) = e.domains.first() {
                    item["domain"] = json!(domain);
                }
                if e.domains.len() > 1 {
                    item["also_in"] = json!(e.domains[1..]);
                }
                if let Some(status) = &e.status {
                    item["status"] = json!(status);
                }
                // What a document says needs the right to read data.
                let readable = e.kind != "document" || may_query;
                item["summary"] = json!(if readable { e.summary.as_str() } else { "" });
                item["can_query"] = json!(may_query && e.queryable);
                if !q.is_empty() {
                    item["match"] = json!(f.tier);
                    if let Some(by) = f.by {
                        item["matched"] = json!(by);
                    }
                    if readable && let Some(snippet) = f.snippet {
                        item["matched"] = json!(snippet);
                    }
                }
                if let Some(name) = &e.in_query {
                    item[if e.metric { "use" } else { "sql_name" }] = json!(name);
                }
                // Which of them this answers: the same thing can fit two, each in its own way.
                if queries.len() > 1 {
                    item["query"] = json!(q);
                }
                results.push(item);
            }
        }
        let mut out = json!({"results": results, "total": total, "next_offset": more.then(|| self.offset + self.limit), "revision": revision});
        if queries.len() > 1 {
            out["queries"] = json!(counts);
        }
        if !namesakes.is_empty() {
            out["hint"] = json!(format!("{} Unless the conversation says which one is meant, ask the person.", namesakes.join(" ")));
        }
        Ok(out)
    }

    fn layers(&self, s: &AppState, c: &Caller, queries: &[&str], revision: u64) -> Value {
        let catalog = api::layers_value(s, c.sees());
        let asked: Vec<String> = queries.iter().map(|q| q.to_lowercase()).collect();
        let found: Vec<&Value> =
            catalog["layers"].as_array().into_iter().flatten().filter(|layer| layer["layer"].as_str().is_some_and(|name| asked.iter().any(|q| name.contains(q.as_str())))).collect();
        let results: Vec<Value> = found
            .iter()
            .skip(self.offset)
            .take(self.limit)
            .map(|layer| {
                let mut item = (*layer).clone();
                item["type"] = json!("layer");
                item
            })
            .collect();
        let next = (found.len() > self.offset + self.limit).then(|| self.offset + self.limit);
        json!({"results": results, "total": found.len(), "next_offset": next, "revision": revision})
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Describe {
    name: Option<String>,
    /// The `id` of a search result, or a full IRI.
    #[serde(alias = "iri")]
    id: Option<String>,
    /// Include raw named graph statements and inbound links.
    #[serde(default)]
    provenance: bool,
}

impl Describe {
    pub(super) fn run(self, s: &AppState, c: &Caller) -> Result<Value> {
        let app = &s.app;
        let iri = match (self.name, self.id) {
            (None, Some(id)) => iri_of(s, id),
            (Some(name), None) => {
                let name = name.trim();
                ensure!(!name.is_empty(), "name is required");
                let index = app.current_index()?;
                let mut hits = index.named(name, 21)?;
                if hits.is_empty()
                    && let Some((parent, column)) = name.rsplit_once('.')
                {
                    let parents = index.named(parent, 21)?;
                    let view = app.ks.read();
                    for table in parents {
                        for predicate in [dct::IS_PART_OF, dct::IS_PART_OF] {
                            for iri in view.store.subjects(predicate, &table.iri) {
                                if view.store.text(&iri, rdfs::LABEL).is_some_and(|n| n.eq_ignore_ascii_case(column)) {
                                    hits.push(invariant_engine::search::Hit { kind: "column".into(), iri, title: name.into(), snippet: String::new() });
                                }
                            }
                        }
                    }
                }
                hits.sort_by(|a, b| a.iri.cmp(&b.iri));
                hits.dedup_by(|a, b| a.iri == b.iri);
                ensure!(!hits.is_empty(), "no exact match for {name}. Use search to find a published IRI");
                if hits.len() > 1 {
                    let pages = app.pages();
                    let domain = |iri: &str| pages.iter().find(|p| p.iri == iri).map(|p| p.domain.clone());
                    let choices: Vec<_> = hits.iter().take(20).map(|h| json!({"id": id_of(s, &h.iri), "title": h.title, "kind": h.kind, "domain": domain(&h.iri)})).collect();
                    return Ok(json!({"status": "ambiguous", "candidates": choices, "truncated": hits.len() > 20,
                        "hint": "The name means several things. Unless the conversation says which one is meant, ask the person, naming the domains. Then call describe again with that id.", "revision": app.ks.head()}));
                }
                hits.remove(0).iri
            }
            _ => return Err(anyhow!("provide exactly one of name or id")),
        };
        let mut result = api::resource_value(app, &iri).map_err(|e| anyhow!(e.message))?;
        let page = app.pages().into_iter().find(|p| p.iri == iri || p.metric.as_ref().is_some_and(|m| m.iri == iri));
        if let Some(page) = page {
            result["kind"] = json!(if page.metric.is_some() { "metric" } else { "concept" });
            result["rules"] = rules(app, &page);
            result["page"] = json!(page);
        } else if let Some(sql_name) = sql_name(app, &iri) {
            let documentation = app.documentation();
            let view = app.ks.read();
            let store = view.store;
            let is_view = store.is_a(&iri, rr::R2RML_VIEW);
            let mut columns = store.subjects(dct::IS_PART_OF, &iri);
            columns.sort_by_cached_key(|col| store.text(col, inv::ORDINAL).and_then(|v| v.parse::<usize>().ok()));
            result["kind"] = json!(if is_view { "view" } else { "table" });
            result["sql_name"] = json!(sql_name);
            result["source_kind"] = json!(store.text(&iri, dct::TYPE));
            // What nobody has confirmed yet is said too, and that it is a guess.
            let guesses: std::collections::HashMap<&str, _> = documentation.rows.iter().filter_map(|r| Some((r.iri.as_str(), r.suggestion.as_ref().filter(|m| !m.name.is_empty())?))).collect();
            let about = |iri: &str, out: &mut Value| {
                for (key, value) in [("title", store.text(iri, dct::TITLE)), ("description", store.description(iri))] {
                    if let Some(v) = value.filter(|v| !v.trim().is_empty()) {
                        out[key] = json!(v);
                    }
                }
                if let Some(m) = guesses.get(iri) {
                    out["probably"] = json!({"name": m.name, "because": m.because, "sure": m.sure});
                }
            };
            result["columns"] = json!(
                columns
                    .iter()
                    .map(|col| {
                        let mut out = json!({
                            "iri": col, "name": store.text(col, rdfs::LABEL), "data_type": store.text(col, inv::DATA_TYPE),
                            "measure": store.is_a(col, inv::MEASURE), "primary_key": store.text(col, inv::PRIMARY_KEY).as_deref() == Some("true"),
                            "references": mapping::targets(store, col), "concepts": store.iris(col, dct::SUBJECT)
                        });
                        about(col, &mut out);
                        // What it says about a thing, such as the population of a municipality.
                        let maps_to: Vec<Value> =
                            mapping::properties(store, col).iter().map(|p| json!({"iri": p, "title": label_of(store, p), "of": store.iri(p, rdfs::DOMAIN).map(|c| label_of(store, &c))})).collect();
                        if !maps_to.is_empty() {
                            out["maps_to"] = json!(maps_to);
                        }
                        if let Some(s) = store.text(col, inv::SENSITIVITY).and_then(|s| Sensitivity::parse(&s)).filter(|s| s.protected()) {
                            out["sensitivity"] = json!(s);
                            out["readable"] = json!(c.sees().may_read(&s));
                        }
                        out
                    })
                    .collect::<Vec<_>>()
            );
            about(&iri, &mut result);
            result["concepts"] = json!(store.iris(&iri, dct::SUBJECT));
            drop(view);
            // Columns that hold the keys of another table, in both directions, as SQL names.
            if let Some(table) = table_ref_from_iri(&app.ks.iris, &iri) {
                let name = |c: &invariant_core::vocab::ColumnRef| json!({"table": table_sql(&c.table), "column": c.column});
                // What it points to comes first: a central table can be used by thousands.
                let mut joins = app.relations_of(&table);
                joins.sort_by_key(|r| r.from.table != table);
                result["joins"] = json!(
                    joins
                        .iter()
                        .take(JOINS)
                        .map(|r| {
                            let mut j = json!({"from": name(&r.from), "to": name(&r.to)});
                            if !r.with.is_empty() {
                                // Each of these has to be the same too, or the join returns wrong rows.
                                j["and"] = json!(r.with.iter().map(|(a, b)| json!({"from": a, "to": b})).collect::<Vec<_>>());
                            }
                            j
                        })
                        .collect::<Vec<_>>()
                );
                result["joins_total"] = json!(joins.len());
            }
        } else if !result["entity"].is_null() {
            result["kind"] = json!("entity");
            for (k, v) in result["places"].as_object().cloned().unwrap_or_default() {
                result[k] = v;
            }
            // What it is connected to, what others say about it, and queries that are ready to run.
            if let Ok(page) = app.entity_page(&iri, c.sees()) {
                result["related"] = json!(
                    page.related
                        .iter()
                        .map(|r| json!({"property": r.property, "title": r.title, "incoming": r.incoming, "to": r.to.as_ref().map(|k| &k.title), "total": r.total,
                    "entries": r.entries.iter().take(5).collect::<Vec<_>>()}))
                        .collect::<Vec<_>>()
                );
                result["elsewhere"] = json!(page.elsewhere);
                result["properties"] = json!(page.facts);
                if !page.missing.is_empty() {
                    result["not_known"] = json!(page.missing);
                }
                if !page.doubts.is_empty() {
                    result["may_be_the_same_as"] = json!(page.doubts);
                }
                if c.require(Scope::Query).is_ok() {
                    result["ready_queries"] = json!(page.questions);
                }
            }
        } else {
            // Column and arbitrary RDF resources retain their statements by default.
            return Ok(result);
        }
        if !self.provenance {
            for field in ["graphs", "incoming", "omitted_statements", "names", "places"] {
                result.as_object_mut().unwrap().remove(field);
            }
        }
        Ok(result)
    }
}

fn sql_name(app: &App, iri: &str) -> Option<String> {
    if let Some(table) = table_ref_from_iri(&app.ks.iris, iri) {
        return Some(table_sql(&table));
    }
    let view = app.ks.read();
    view.store.is_a(iri, rr::R2RML_VIEW).then(|| view.store.text(iri, dct::IDENTIFIER)).flatten().map(|name| format!("views.{name}"))
}

fn rules(app: &App, page: &PageInfo) -> Value {
    let rules = app
        .rules()
        .into_iter()
        .filter(|(r, _)| r.applies_to.iter().any(|t| t.iri == page.iri || page.held_in.iter().any(|h| h.iri == t.iri)))
        .map(|(r, st)| json!({"title": r.title, "definition": r.definition, "severity": r.severity, "violations": st.and_then(|s| s.violations)}))
        .collect::<Vec<_>>();
    json!(rules)
}
