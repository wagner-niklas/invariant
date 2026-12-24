//! Help with a query a person wrote: explain it, or propose a fix for the error it gave.
//!
//! The model gets the query with what it touches: tables, columns, definitions, metrics and the
//! names of the IRIs in it. Rows never go out, and plain parameter values stay here. The text is
//! previewed and approved like every other request (see `llm.rs`).

use crate::app::App;
use crate::llm::DisclosedItem;
use anyhow::{Result, bail};
use invariant_core::vocab::{dct, rdfs, skos, sparql_prologue};
use invariant_query::hybrid::{Param, Params};
use invariant_semantic::oxigraph::model::{NamedNode, Term};
use invariant_semantic::semantics::{column_ref_from_iri, table_ref_from_iri};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(schemars::JsonSchema, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HelpTask {
    Explain,
    Fix,
}

impl HelpTask {
    pub fn slug(self) -> &'static str {
        match self {
            HelpTask::Explain => "explain",
            HelpTask::Fix => "fix",
        }
    }
}

pub struct HelpRequest {
    pub task: HelpTask,
    /// "sql" or "sparql".
    pub language: String,
    pub query: String,
    pub params: Params,
    /// What running it said. Needed for a fix.
    pub error: String,
}

/// What the model answered.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct QueryHelp {
    /// Markdown.
    pub explanation: String,
    /// The corrected query, when a fix was asked for and found. It has not been run.
    #[serde(default)]
    pub query: Option<String>,
}

pub struct Prepared {
    pub system: String,
    pub user: String,
    pub items: Vec<DisclosedItem>,
    pub withheld: Vec<String>,
}

const DIALECT: &str = "SQL is the Apache DataFusion dialect; tables are named source.schema.table, or by their \
last part when only one is called so. In SQL, a dot after a column follows its relationship \
or its meaning without a join: customer_id.name, customer_id.region_id.name, country.label. SPARQL_TABLE('SELECT ...') is a table read from the knowledge graph, \
METRIC(name) is a reviewed calculation that is only valid over the metric's own table, which comes first in FROM, and \
LABEL(column) and ENTITY(column) read the name and the IRI of the dictionary entry a value denotes, and \
PROPERTY(column, 'Name') a property of that entry. In SPARQL, the name \
of a table is a prefix and its columns are properties of its rows: ?row shipments:status ?x. The variable of a column \
that refers to another table can be used as a row there, as in shipments:customer_id/customers:name, and a column with \
a dictionary leads to its entry, as in shipments:country/skos:prefLabel. SQL_TABLE(\"SELECT ...\") binds the columns of \
live rows to variables of the same name. A pattern outside GRAPH reads all published graphs. \
The usual prefixes (inv, rdf, rdfs, owl, xsd, skos, prov, dcat, dct, sh, wd, dbr, gn, ent, graph, concept) are \
added automatically. Parameters are written $name. Queries are read-only. ";

const EXPLAIN: &str = "You explain a query to a colleague who knows the business but may not write queries. You \
receive the query and what it touches; you never see rows. Say first, in one or two sentences, what question the \
query answers. Then list the steps that matter: which rows are read, how they are joined, filtered and grouped, \
and what each result column means, in the words of the definitions given. End with anything that could surprise the \
reader, such as rows left out by a join, only if the query shows it. Do not guess at data. ";

const FIX: &str = "You repair a query that failed. You receive the query, the error and what the query touches; you \
never see rows. Change as little as possible, keep its meaning, formatting, comments and parameters, and use only \
table and column names that are given, written exactly so. If the information does not show what was meant, do not \
invent it: leave the query empty and say what is missing. ";

const EXPLAIN_REPLY: &str = "Reply with one JSON object and nothing else: {\"explanation\":\"short Markdown, no headings\"}";
const FIX_REPLY: &str = "Reply with one JSON object and nothing else: {\"explanation\":\"what was wrong and what you \
changed, one or two sentences\",\"query\":\"the whole corrected query, or empty\"}";

const TABLES: usize = 20;
const NAMES: usize = 200;
const PAGES: usize = 30;

fn cut(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Dotted names in a query, in lower case and without quotes.
fn names_in(query: &str) -> BTreeSet<String> {
    query.to_lowercase().replace(['"', '`', '\\'], "").split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).map(|w| w.trim_matches('.').to_string()).filter(|w| !w.is_empty()).collect()
}

/// IRIs written in full in a query.
fn iris_in(query: &str) -> BTreeSet<String> {
    query.split('<').skip(1).filter_map(|s| s.split_once('>')).map(|(iri, _)| iri).filter(|i| i.contains("://") && !i.contains(char::is_whitespace)).map(str::to_string).collect()
}

fn iri_meaning(app: &App, iri: &str) -> Option<String> {
    if let Some(p) = app.page(iri) {
        return Some(format!("concept {}: {}", p.title, cut(&p.definition, 400)));
    }
    if let Some(c) = column_ref_from_iri(&app.ks.iris, iri) {
        return Some(format!("column {}.{}", c.table.sql_name(), c.column));
    }
    if let Some(t) = table_ref_from_iri(&app.ks.iris, iri) {
        return Some(format!("table {}", t.sql_name()));
    }
    let index = app.resolver.get();
    let entity = index.entity(iri).or_else(|| index.entities().iter().find(|e| e.links.iter().any(|l| l.target == iri)));
    if let Some(e) = entity {
        return Some(format!("entity {}", e.label));
    }
    // Anything else published under a name, such as a class or a Wikidata item.
    let node = NamedNode::new(iri).ok()?;
    let v = app.ks.read();
    let mut names: Vec<(bool, String)> = [skos::PREF_LABEL, rdfs::LABEL, dct::TITLE]
        .into_iter()
        .flat_map(|p| v.store.quads_for_pattern(Some(node.as_ref().into()), Some(p), None, None).flatten())
        .filter_map(|q| if let Term::Literal(l) = q.object { Some((!matches!(l.language(), None | Some("en")), l.value().to_string())) } else { None })
        .collect();
    names.sort_by_key(|(foreign, _)| *foreign);
    names.into_iter().next().map(|(_, name)| format!("resource named {}", cut(&name, 200)))
}

pub fn prepare(app: &App, r: &HelpRequest) -> Result<Prepared> {
    let query = r.query.trim();
    if !["sql", "sparql"].contains(&r.language.as_str()) {
        bail!("unknown query language {}", r.language);
    }
    if query.is_empty() {
        bail!("write a query first");
    }
    if query.len() > 20_000 {
        bail!("the query is too long to send to a model (at most 20,000 characters)");
    }
    let fix = r.task == HelpTask::Fix;
    if fix && r.error.trim().is_empty() {
        bail!("there is no error to fix");
    }

    let mut iris = iris_in(query);
    let mut withheld = vec!["Row data and column values are never included".to_string()];
    let mut out = format!("{} query:\n{query}\n", r.language.to_uppercase());
    if !r.params.is_empty() {
        out.push_str("\nParameters:\n");
        for (name, value) in &r.params {
            let kind = match value {
                Param::Iri { iri } => {
                    iris.insert(iri.clone());
                    out.push_str(&format!("- {name}: <{iri}>\n"));
                    continue;
                }
                Param::Bool(_) => "true or false",
                Param::Int(_) => "whole number",
                Param::Float(_) => "number",
                Param::Text(_) => "text",
            };
            out.push_str(&format!("- {name}: {kind}\n"));
            withheld.push(format!("The value of the parameter {name}"));
        }
    }
    let mut items = vec![DisclosedItem { kind: "query".into(), label: "Your query, as written".into(), count: 1 }];
    if fix {
        out.push_str(&format!("\nError:\n{}\n", r.error.trim().chars().take(4000).collect::<String>()));
        if r.language == "sparql" && !query.to_ascii_uppercase().contains("PREFIX INV:") {
            out.push_str(&format!("(Line numbers in the error count {} lines of prefixes placed before the query.)\n", sparql_prologue(&app.ks.iris).lines().count()));
        }
        items.push(DisclosedItem { kind: "error".into(), label: "Error message, which can quote a value".into(), count: 1 });
    }

    let names = names_in(query);
    let written = |sql_name: &str| names.contains(&sql_name.to_lowercase().replace('"', ""));
    // A column is used when its name appears, alone or after an alias.
    let used = |column: &str| {
        let c = column.to_lowercase();
        names.iter().any(|n| *n == c || n.rsplit('.').next() == Some(c.as_str()))
    };
    let metas = app.metas();
    let all: Vec<_> = metas.iter().flat_map(|m| &m.tables).collect();
    let views = app.views();
    let mut tables: Vec<_> = all.iter().filter(|t| written(&t.table.sql_name())).copied().collect();
    // A table name may be the mistake: a full name that is neither a table nor a column of one.
    let plain = |t: &str| t.to_lowercase().replace('"', "");
    let unknown = names.iter().any(|n| n.matches('.').count() == 2 && !all.iter().any(|t| *n == plain(&t.table.sql_name())));
    // A query over the graph alone has no use for tables.
    let reads_tables = r.language == "sql" || query.to_ascii_uppercase().contains("SQL_TABLE");
    if fix && reads_tables && (unknown || tables.is_empty()) {
        // Tables with the same last part first, then from the same place.
        let close = |t: &str| names.iter().any(|n| n.rsplit('.').next() == t.rsplit('.').next());
        let near = |t: &str| names.iter().any(|n| n.contains('.') && n.split('.').next() == t.split('.').next());
        let mut rest: Vec<_> = all.iter().filter(|t| !written(&t.table.sql_name())).copied().collect();
        rest.sort_by_key(|t| {
            let n = plain(&t.table.sql_name());
            (!close(&n), !near(&n))
        });
        let wanted = if tables.is_empty() { TABLES } else { tables.len() + 5 };
        tables.extend(rest.into_iter().take(wanted.saturating_sub(tables.len())));
    }
    tables.truncate(TABLES);

    let columns = app.columns();
    let mut touched: BTreeSet<String> = BTreeSet::new();
    let mut n_columns = 0;
    if !tables.is_empty() {
        out.push_str("\nTables:\n");
    }
    for t in &tables {
        out.push_str(&t.table.sql_name());
        if let Some(c) = t.comment.as_deref().filter(|c| !c.trim().is_empty()) {
            out.push_str(&format!(": {}", cut(c, 300)));
        }
        out.push('\n');
        if written(&t.table.sql_name()) {
            touched.insert(app.ks.iris.table(&t.table).into_string());
        }
        for c in &t.columns {
            n_columns += 1;
            let iri = app.ks.iris.column(&t.column_ref(&c.name)).into_string();
            out.push_str(&format!("  - {} {}", c.name, c.data_type));
            if let Some((_, set)) = columns.iter().find(|x| x.iri == iri).and_then(|x| x.scheme.as_ref()) {
                out.push_str(&format!(", holds {set}, column IRI <{iri}>"));
            }
            if let Some(note) = c.comment.as_deref().filter(|c| !c.trim().is_empty()) {
                out.push_str(&format!(": {}", cut(note, 200)));
            }
            out.push('\n');
            if used(&c.name) {
                touched.insert(iri);
            }
        }
    }
    let used_views: Vec<_> = views.iter().filter(|v| written(&format!("views.{}", v.name))).collect();
    for v in &used_views {
        n_columns += v.columns.len();
        touched.insert(v.iri.clone());
        out.push_str(&format!("\nView views.{}: {} {}\n  defined as {}\n", v.name, v.title, cut(&v.description, 300), cut(&v.sql, 2000)));
        for c in &v.columns {
            out.push_str(&format!("  - {} {}\n", c.name, c.data_type));
        }
    }
    if fix && reads_tables {
        let more: Vec<String> = all
            .iter()
            .filter(|t| !tables.iter().any(|x| x.table == t.table))
            .map(|t| t.table.sql_name())
            .chain(views.iter().filter(|v| !used_views.iter().any(|u| u.iri == v.iri)).map(|v| format!("views.{}", v.name)))
            .take(NAMES)
            .collect();
        if !more.is_empty() {
            out.push_str(&format!("\nOther tables that exist: {}\n", more.join(", ")));
            items.push(DisclosedItem { kind: "table".into(), label: "Names of other tables".into(), count: more.len() });
        }
    }
    if n_columns > 0 {
        items.push(DisclosedItem { kind: "column".into(), label: "Column names, types and comments of the tables involved".into(), count: n_columns });
    }

    touched.extend(iris.iter().cloned());
    let mut pages = 0;
    for p in app.pages() {
        let metric = p.metric.as_ref().filter(|m| p.status != "deprecated" && used(&m.name));
        if pages >= PAGES || !(metric.is_some() || p.held_in.iter().any(|h| touched.contains(&h.iri))) {
            continue;
        }
        if pages == 0 {
            out.push_str("\nDefinitions:\n");
        }
        pages += 1;
        out.push_str(&format!("- {}: {}\n", p.title, cut(&p.definition, 600)));
        let held: Vec<&str> = p.held_in.iter().filter(|h| touched.contains(&h.iri)).map(|h| h.label.as_str()).collect();
        if !held.is_empty() {
            out.push_str(&format!("  held in {}\n", held.join(", ")));
        }
        if let Some(m) = metric {
            out.push_str(&format!("  METRIC({}) from {}: {}\n", m.name, m.base.label, cut(&m.sql, 1000)));
        }
    }
    if pages > 0 {
        items.push(DisclosedItem { kind: "page".into(), label: "Definitions of the concepts it uses".into(), count: pages });
    }
    let known: Vec<String> = iris.iter().filter_map(|i| Some(format!("- <{i}> is the {}\n", iri_meaning(app, i)?))).collect();
    if !known.is_empty() {
        out.push_str(&format!("\nIRIs in the query:\n{}", known.concat()));
        items.push(DisclosedItem { kind: "entity".into(), label: "Names of the IRIs in it".into(), count: known.len() });
    }
    let system = if fix { format!("{FIX}{DIALECT}{FIX_REPLY}") } else { format!("{EXPLAIN}{DIALECT}{EXPLAIN_REPLY}") };
    Ok(Prepared { system, user: out, items, withheld })
}

/// Reads the reply. Small models often answer in plain Markdown instead of JSON, which is as
/// good for a person to read.
pub fn read_reply(fix: bool, original: &str, reply: &str) -> Result<QueryHelp> {
    let json = reply.find('{').zip(reply.rfind('}')).filter(|(a, b)| a < b).and_then(|(a, b)| serde_json::from_str::<QueryHelp>(&reply[a..=b]).ok());
    let mut help = json.unwrap_or_else(|| match reply.split_once("```").filter(|_| fix) {
        Some((before, rest)) => {
            let (block, after) = rest.split_once("```").unwrap_or((rest, ""));
            // The rest of the opening line names the language.
            let code = block.split_once('\n').map_or("", |(_, code)| code);
            QueryHelp { explanation: format!("{}\n\n{}", before.trim(), after.trim()), query: Some(code.to_string()) }
        }
        None => QueryHelp { explanation: reply.to_string(), query: None },
    });
    help.explanation = help.explanation.trim().to_string();
    help.query = help.query.map(|q| q.trim().to_string()).filter(|q| fix && !q.is_empty() && q != original.trim());
    if help.explanation.is_empty() && help.query.is_none() {
        bail!("the model returned no answer");
    }
    Ok(help)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_json_markdown_and_unchanged_queries() {
        let json = read_reply(true, "SELECT 1", r#"Sure: {"explanation":"Typo.","query":"SELECT 2"}"#).unwrap();
        assert_eq!((json.explanation.as_str(), json.query.as_deref()), ("Typo.", Some("SELECT 2")));
        let markdown = read_reply(true, "SELECT 1", "It had a typo.\n```sql\nSELECT 2\n```").unwrap();
        assert_eq!((markdown.explanation.as_str(), markdown.query.as_deref()), ("It had a typo.", Some("SELECT 2")));
        assert_eq!(read_reply(true, "SELECT 1", r#"{"explanation":"Nothing to change.","query":"SELECT 1"}"#).unwrap().query, None);
        assert_eq!(read_reply(false, "SELECT 1", "Reads one.").unwrap().explanation, "Reads one.");
        assert!(read_reply(false, "SELECT 1", " ").is_err());
    }
}
