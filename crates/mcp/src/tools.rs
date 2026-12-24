use super::discovery::{Describe, Search, iri_of};
use anyhow::{Result, bail, ensure};
use invariant_api::api;
use invariant_api::auth::Scope;
use invariant_api::state::{AppState, Caller};
use invariant_semantic::export::{ExportRequest, Format};
use invariant_semantic::store::SparqlOutput;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Debug)]
pub(super) struct ScopeRequired(pub Scope, String);

impl std::fmt::Display for ScopeRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}

impl std::error::Error for ScopeRequired {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Resolve {
    value: String,
    /// Qualified source.schema.table.column, when known.
    field: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Language {
    Sql,
    Sparql,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Query {
    /// The outer query language. Embedded queries use the same parameters.
    language: Language,
    query: String,
    /// Bind values by name, without the SQL $ or SPARQL ? prefix.
    #[serde(default)]
    params: BTreeMap<String, Value>,
    /// The most rows or graph statements to return. The answer says when there are more. Use LIMIT
    /// to restrict execution.
    #[serde(default = "default_rows")]
    #[schemars(range(min = 1))]
    max_rows: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Explain {
    language: Language,
    query: String,
    #[serde(default)]
    params: BTreeMap<String, Value>,
}

fn default_rows() -> usize {
    500
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ExportFormat {
    JsonLd,
    Trig,
    NQuads,
    YamlLd,
    Ossie,
    R2rml,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Export {
    domain: Option<String>,
    #[serde(default)]
    graphs: Vec<String>,
    #[serde(default)]
    subjects: Vec<String>,
    format: Option<ExportFormat>,
}

struct Tool {
    name: &'static str,
    scope: Scope,
    title: &'static str,
    description: &'static str,
    schema: fn() -> Value,
}

fn schema<T: JsonSchema>() -> Value {
    let mut settings = schemars::generate::SchemaSettings::default();
    settings.inline_subschemas = true;
    let mut schema = settings.into_generator().into_root_schema_for::<T>();
    schema.remove("$schema");
    schema.remove("title");
    json!(schema)
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "search",
        scope: Scope::Read,
        title: "Search and browse",
        schema: schema::<Search>,
        description: "Find published business definitions, metrics, tables, views, entities and documents. Put every term you need into queries in one call, e.g. [\"active customer\", \"revenue\", \"Germany\"], or omit it to browse. Results come best first and say how they matched: exact (the name), synonym (another name, code or SQL name), spelling (accents, punctuation, plural), words, prefix, fuzzy (typos), partial (only some words), text (only in the definition or content). Do not treat fuzzy, partial or text as the thing that was asked for without checking. total 0 for a query means nothing is published for it. Pass a result id to describe; use and sql_name go straight into query.",
    },
    Tool {
        name: "describe",
        scope: Scope::Read,
        title: "Describe published knowledge",
        schema: schema::<Describe>,
        description: "Give one exact name (including synonyms and qualified SQL names) or a result id. Returns the concept page and rules, table or view columns, or entity details. For an entity these are its keys in every table, what is known about it, what it is related to, and queries that are ready to run. Request provenance for graph statements and incoming links.",
    },
    Tool {
        name: "resolve",
        scope: Scope::Read,
        title: "Resolve a value",
        schema: schema::<Resolve>,
        description: "Map a raw code or name to an entity. Supply field to disambiguate values that mean something else in another column.",
    },
    Tool {
        name: "query",
        scope: Scope::Query,
        title: "Query data and knowledge",
        schema: schema::<Query>,
        description: "Run one read-only query. SQL names tables source.schema.table, or by the last part when it is unique, in any case. A dot after a column goes on over published relationships and meanings, so no JOIN is needed: customer_id.name, customer_id.region_id.name, country.label, town.population; rows without a partner stay. METRIC(name) needs its base first in FROM, MEASURE(column) works on metric views without joins, LABEL(column) and ENTITY(column) read the name and IRI a value denotes, PROPERTY(column, 'Name of the property') a property of it, and SPARQL_TABLE('SELECT ...') reads graph bindings. In SPARQL a table name is a prefix for live rows: ?row a_table:a_column ?x ; a_table:another_column/skos:prefLabel ?name ; a_table:reference/other_table:name ?other. Patterns outside GRAPH read all published graphs; SQL_TABLE(\"SELECT ...\") binds live rows. Prefixes include inv:, skos:, rdfs:, owl:, prov:, dcat:, dct:, ent:, concept:, graph:. Read notes in the answer: they say when rows with other spellings are left out.",
    },
    Tool {
        name: "explain",
        scope: Scope::Query,
        title: "Explain an answer",
        schema: schema::<Explain>,
        description: "Say what the answer to a query rests on, without reading a row: its tables and columns, the relationships and dictionaries it uses, and how its metrics are defined. Use it before giving a number that matters, or when somebody asks where one comes from.",
    },
    Tool {
        name: "export",
        scope: Scope::Query,
        title: "Export knowledge",
        schema: schema::<Export>,
        description: "Export the published graph or selected domain, graphs or subjects with dependencies and validation. Defaults to JSON-LD.",
    },
];

pub(super) fn tools(c: &Caller) -> Vec<Value> {
    TOOLS
        .iter()
        .filter(|t| c.0.allows(t.scope))
        .map(|t| {
            json!({
                "name": t.name, "title": t.title, "description": t.description, "inputSchema": (t.schema)(),
                "_meta": {"securitySchemes": [{"type": "oauth2", "scopes": [t.scope.as_str()]}]},
                "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
            })
        })
        .collect()
}

/// What to use instead, if there is no such tool.
pub(super) fn unknown(name: &str) -> Option<&'static str> {
    if TOOLS.iter().any(|t| t.name == name) {
        return None;
    }
    Some(match name {
        "ask" => "find definitions with search and describe, resolve values, then use query",
        "sql" | "sparql" => "use query with language and query",
        "page" => "use describe with name or iri",
        "metrics" | "concepts" | "list_layers" => "use search with kind metric, concept or layer",
        _ => "see tools/list",
    })
}

pub(super) async fn call(s: &AppState, c: &Caller, name: &str, args: Value) -> Result<Value> {
    let Some(tool) = TOOLS.iter().find(|t| t.name == name) else { bail!("unknown tool {name}") };
    c.require(tool.scope).map_err(|e| ScopeRequired(tool.scope, e.message))?;
    match name {
        "search" => serde_json::from_value::<Search>(args)?.run(s, c),
        "describe" => serde_json::from_value::<Describe>(args)?.run(s, c),
        "resolve" => {
            let input: Resolve = serde_json::from_value(args)?;
            ensure!(!input.value.trim().is_empty(), "value is required");
            Ok(json!(s.app.resolve(&input.value, input.field.as_deref())))
        }
        "query" => serde_json::from_value::<Query>(args)?.run(s, c).await,
        "explain" => {
            let input: Explain = serde_json::from_value(args)?;
            ensure!(!input.query.trim().is_empty(), "query is required");
            let params = api::params_from(&input.params).map_err(|e| anyhow::anyhow!(e.message))?;
            s.app.ready_for(&input.query).await?;
            let language = match input.language {
                Language::Sql => "sql",
                Language::Sparql => "sparql",
            };
            let mut out = json!(s.app.basis(&c.engine(&s.app), language, &input.query, &params).await?);
            out["revision"] = json!(s.app.ks.head());
            Ok(out)
        }
        "export" => serde_json::from_value::<Export>(args)?.run(s),
        _ => unreachable!("registered tool without a handler"),
    }
}

impl Query {
    async fn run(self, s: &AppState, c: &Caller) -> Result<Value> {
        ensure!(!self.query.trim().is_empty(), "query is required");
        ensure!(self.max_rows > 0, "max_rows must be 1 or more");
        let params = api::params_from(&self.params).map_err(|e| anyhow::anyhow!(e.message))?;
        s.app.ready_for(&self.query).await?;
        let engine = c.engine(&s.app).reusing();
        match self.language {
            Language::Sql => {
                let r = engine.sql(&self.query, &params, self.max_rows, false).await?;
                let mut out = json!(r);
                out["language"] = json!("sql");
                out["returned"] = json!(r.rows.len());
                Ok(out)
            }
            Language::Sparql => {
                let a = engine.sparql_answer(&self.query, &params).await?;
                let (mut output, source_calls, graph_calls, notes) = (a.out, a.source_calls, a.graph_calls, a.notes);
                let revision = graph_calls.last().map(|g| g.revision).unwrap_or_else(|| s.app.ks.head());
                let (count, truncated) = output.first(self.max_rows);
                let returned = count.min(self.max_rows);
                let result = match &output {
                    SparqlOutput::Graph { nquads, .. } => json!({"count": returned, "nquads": nquads}),
                    _ => output.to_json(),
                };
                Ok(json!({"language": "sparql", "result": result, "revision": revision,
                    "row_count": count, "returned": returned, "truncated": truncated,
                    "source_calls": source_calls, "graph_calls": graph_calls, "notes": notes}))
            }
        }
    }
}

impl Export {
    fn run(self, s: &AppState) -> Result<Value> {
        let format = match self.format.unwrap_or(ExportFormat::JsonLd) {
            ExportFormat::JsonLd => Format::JsonLd,
            ExportFormat::Trig => Format::Trig,
            ExportFormat::NQuads => Format::NQuads,
            ExportFormat::YamlLd => Format::YamlLd,
            ExportFormat::Ossie => Format::Ossie,
            ExportFormat::R2rml => Format::R2rml,
        };
        let req = ExportRequest {
            revision: None,
            domain: self.domain,
            graphs: self.graphs,
            subjects: self.subjects.into_iter().map(|id| iri_of(s, id)).collect(),
            include_dependencies: true,
            format: Some(format),
        };
        let res = s.app.export(&req)?;
        let file = res.files.first().ok_or_else(|| anyhow::anyhow!("nothing to export"))?;
        Ok(
            json!({"name": file.name, "media_type": file.media_type, "content": String::from_utf8_lossy(&file.bytes), "validation": res.validation, "losses": res.losses, "revision": res.plan.revision}),
        )
    }
}
