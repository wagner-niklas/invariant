//! Ask: everyday language to a query. A question is matched locally against concept pages and
//! entities. Without a model, a template query is built from the typed links. With one (see
//! `llm.rs`), only definitions and links are sent, after the person approves the preview.
//! A question that names a metric gets its reviewed calculation.
//! Either way the query is shown and runs read-only; rows never leave the server.

mod ways;

use crate::app::App;
use crate::catalog::ColumnFilter;
use crate::discovery::EntityType;
use crate::discovery::types::inside;
use crate::recover::plural;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, TableRef, inv, skos};
use invariant_query::hybrid::{HybridEngine, Params, QueryResult};
use invariant_semantic::mapping;
use invariant_semantic::metrics::Calculation;
use invariant_semantic::oxigraph::model::{NamedNode, NamedOrBlankNode, Term};
use invariant_semantic::pages::PageInfo;
use invariant_semantic::resolve::normalize;
use invariant_semantic::semantics::{column_ref_from_iri, singular, table_ref_from_iri};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use ways::{Map, Way};

#[derive(Clone, Debug, Serialize)]
pub struct PageMatch {
    pub iri: String,
    pub title: String,
    pub definition: String,
    pub matched: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ColumnUse {
    pub iri: String,
    pub table: String,
    pub column: String,
    #[serde(skip)]
    pub table_ref: Option<TableRef>,
    /// It only points at a column with such values, as the vendor of an order does.
    #[serde(skip)]
    pub points: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct EntityMatch {
    pub iri: String,
    pub label: String,
    pub matched: String,
    /// Columns with approved values that denote this entity.
    pub columns: Vec<ColumnUse>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub language: String,
    pub query: String,
    pub explanation: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AskResult {
    pub question: String,
    pub pages: Vec<PageMatch>,
    pub entities: Vec<EntityMatch>,
    pub plan: Option<Plan>,
    pub result: Option<QueryResult>,
    pub note: Option<String>,
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

pub fn table_sql(t: &TableRef) -> String {
    format!("{}.{}.{}", quote(&t.source), quote(&t.schema), quote(&t.table))
}

/// Columns holding values that denote the entity (an approved mapping).
fn columns_of(app: &App, entity: &str) -> Vec<ColumnUse> {
    let v = app.ks.read();
    let Ok(e) = NamedNode::new(entity) else { return vec![] };
    let mut cols = BTreeSet::new();
    for q in v.store.quads_for_pattern(None, Some(inv::DENOTES), Some(e.as_ref().into()), None).flatten() {
        let NamedOrBlankNode::NamedNode(fv) = q.subject else { continue };
        for f in v.store.quads_for_pattern(Some(fv.as_ref().into()), Some(inv::FIELD), None, None).flatten() {
            if let Term::NamedNode(c) = f.object {
                cols.insert(c.into_string());
            }
        }
    }
    let points: BTreeSet<String> = cols.iter().flat_map(|c| mapping::referrers(v.store, c)).filter(|c| !cols.contains(c) && v.store.iri(c, inv::USES_CODE_LIST).is_none()).collect();
    cols.into_iter()
        .map(|c| (c, false))
        .chain(points.into_iter().map(|c| (c, true)))
        .filter_map(|(iri, points)| {
            let c = column_ref_from_iri(&app.ks.iris, &iri)?;
            Some(ColumnUse { iri, table: c.table.sql_name(), column: c.column.clone(), table_ref: Some(c.table), points })
        })
        .collect()
}

/// The rows of a table whose columns mean one of the entities, as joins and conditions.
fn only<'a>(filters: impl Iterator<Item = (&'a String, &'a (String, Vec<&'a EntityMatch>))>, further: &str) -> String {
    let (mut joins, mut conditions) = (further.to_string(), vec![]);
    for (i, (iri, (column, es))) in filters.enumerate() {
        let column = format!("t.{}", quote(column));
        if es.iter().any(|e| e.columns.iter().any(|c| c.iri == *iri && c.points)) {
            conditions.push(format!("ENTITY({column}) IN ({})", es.iter().map(|e| format!("'{}'", e.iri)).collect::<Vec<_>>().join(", ")));
        } else {
            joins.push_str(&meaning_join(&format!("g{i}"), iri, es, &column));
        }
    }
    if conditions.is_empty() { joins } else { format!("{joins}\nWHERE {}", conditions.join("\n  AND ")) }
}

fn words_of(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '\'')).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

pub fn matches(app: &App, question: &str) -> (Vec<PageMatch>, Vec<EntityMatch>) {
    let words = words_of(question);
    let pages = app.pages();
    let mut page_labels: BTreeMap<String, usize> = BTreeMap::new();
    for (i, p) in pages.iter().enumerate() {
        for l in std::iter::once(&p.title).chain(&p.synonyms) {
            page_labels.entry(normalize(l)).or_insert(i);
            page_labels.entry(normalize(&singular(l))).or_insert(i);
        }
    }
    let idx = app.resolver.get();
    let schemes: HashSet<String> = app.entity_sets().into_iter().map(|s| s.iri).collect();
    // The entities with a name, and how the name is written there.
    let entity_labels = |key: &str| -> Vec<(String, String)> {
        let v = app.ks.read();
        idx.named(key)
            .filter(|e| e.schemes.iter().any(|sc| schemes.contains(sc)))
            .flat_map(|e| {
                [skos::PREF_LABEL, skos::ALT_LABEL, skos::NOTATION]
                    .into_iter()
                    .flat_map(|p| {
                        v.store
                            .objects(&e.iri, p)
                            .filter_map(|t| match t {
                                Term::Literal(l) => Some(l.value().to_string()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                    })
                    .filter(|l| normalize(l) == key)
                    .map(|l| (e.iri.clone(), l))
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let classes = app.classes();
    let mut found_pages: Vec<PageMatch> = vec![];
    let mut found: Vec<EntityMatch> = vec![];
    let mut used = vec![false; words.len()];
    for n in (1..=5usize.min(words.len())).rev() {
        for i in 0..=words.len() - n {
            if used[i..i + n].iter().any(|u| *u) {
                continue;
            }
            let phrase = words[i..i + n].join(" ");
            let key = normalize(&phrase);
            let mut hit = false;
            if let Some(p) = page_labels.get(&key).or_else(|| page_labels.get(&normalize(&singular(&phrase)))) {
                let p = &pages[*p];
                if !found_pages.iter().any(|x| x.iri == p.iri) {
                    found_pages.push(PageMatch { iri: p.iri.clone(), title: p.title.clone(), definition: p.definition.clone(), matched: phrase.clone() });
                }
                hit = true;
            }
            // "Solar modules" are a kind of things, also where a company is called Solar.
            let kind = !hit && classes.called(&phrase).is_some();
            let list = if kind { vec![] } else { entity_labels(&key) };
            if !list.is_empty() {
                // Short codes ("DE", "US") only match when written exactly like the code, so
                // that words such as "in" or "is" never become countries.
                let candidates: Vec<&(String, String)> = list.iter().filter(|(_, raw)| raw.len() > 3 || *raw == phrase && phrase.chars().any(|c| c.is_uppercase())).collect();
                if candidates.is_empty() {
                    continue;
                }
                let mut with_data: Vec<EntityMatch> = candidates
                    .iter()
                    .map(|(iri, _)| EntityMatch { iri: iri.clone(), label: idx.entity(iri).map(|e| e.label.clone()).unwrap_or_default(), matched: phrase.clone(), columns: columns_of(app, iri) })
                    .collect();
                // Prefer entities that actually occur in the data.
                with_data.sort_by_key(|m| std::cmp::Reverse(m.columns.len()));
                with_data.truncate(1);
                for m in with_data {
                    if !found.iter().any(|x| x.iri == m.iri) {
                        found.push(m);
                    }
                }
                hit = true;
            }
            if hit || kind {
                used[i..i + n].iter_mut().for_each(|u| *u = true);
            }
        }
    }
    (found_pages, found)
}

/// The tables a question names, as the source calls them or as a person did.
fn named_tables(app: &App, question: &str, pages: &[PageMatch], entities: &[EntityMatch]) -> Vec<TableRef> {
    let (known, classes) = (app.documentation(), app.classes());
    let mut names: BTreeMap<String, Vec<&TableRef>> = BTreeMap::new();
    for r in known.rows.iter().filter(|r| r.column.is_none()) {
        let class = classes.of_table(&r.table, &r.title);
        let called: Vec<String> = class.iter().flat_map(|c| &c.names).flat_map(|n| [n.clone(), plural(n)]).collect();
        for name in [r.table.table.as_str(), &r.title].into_iter().chain(called.iter().map(String::as_str)).filter(|n| !n.is_empty()) {
            for key in [normalize(name), normalize(&singular(name))].into_iter().collect::<BTreeSet<_>>() {
                let all = names.entry(key).or_default();
                if !all.contains(&&*r.table) {
                    all.push(&r.table);
                }
            }
        }
    }
    let words: Vec<&str> = question.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).filter(|w| !w.is_empty()).collect();
    let taken: BTreeSet<String> = pages.iter().map(|p| &p.matched).chain(entities.iter().map(|e| &e.matched)).map(|m| normalize(m)).collect();
    let mut found: Vec<TableRef> = vec![];
    let mut used = vec![false; words.len()];
    // "Denver International Airport" is one airport and does not name the table of them.
    for name in entities.iter().map(|e| words_of(&e.matched)).filter(|n| n.len() > 1) {
        for i in 0..(words.len() + 1).saturating_sub(name.len()) {
            if words[i..i + name.len()].iter().zip(&name).all(|(a, b)| a == b) {
                used[i..i + name.len()].fill(true);
            }
        }
    }
    for n in (1..=6usize.min(words.len())).rev() {
        for i in 0..=words.len() - n {
            let phrase = words[i..i + n].join(" ");
            let key = normalize(&phrase);
            // `IN` is a word before it is a table.
            if used[i..i + n].iter().any(|u| *u) || taken.contains(&key) || FILLER.contains(&phrase.as_str()) {
                continue;
            }
            if let Some(tables) = names.get(&key).or_else(|| names.get(&normalize(&singular(&phrase)))) {
                used[i..i + n].iter_mut().for_each(|u| *u = true);
                for t in tables {
                    if !found.contains(t) {
                        found.push((*t).clone());
                    }
                }
            }
        }
    }
    found
}

/// The words of a question that say something and are not yet explained, one form for each.
fn unexplained(question: &str, explained: &[&str]) -> Vec<String> {
    let known: HashSet<String> = explained.iter().flat_map(|m| words_of(m)).map(|w| w.to_lowercase()).collect();
    let mut out: Vec<String> = vec![];
    for w in words_of(question) {
        let w = w.to_lowercase();
        if !known.contains(&w) && !FILLER.contains(&w.trim_end_matches("'s")) && !ASKING.contains(&w.as_str()) && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// The tables whose name, title and description have all these words.
fn described_tables(app: &App, words: &[String]) -> Vec<TableRef> {
    let form = |w: &str| normalize(&singular(&w.to_lowercase()));
    let classes = app.classes();
    let wanted: HashSet<String> = words.iter().flat_map(|w| words_of(&w.replace('_', " "))).map(|w| form(&w)).collect();
    app.documentation()
        .rows
        .iter()
        .filter(|r| r.column.is_none())
        .filter(|r| {
            let has: HashSet<String> = [r.table.table.as_str(), &r.title, &r.description]
                .into_iter()
                .chain(classes.of_table(&r.table, &r.title).iter().flat_map(|c| &c.names).map(String::as_str))
                .flat_map(|t| words_of(&t.replace('_', " ")))
                .map(|w| form(&w))
                .collect();
            wanted.is_subset(&has)
        })
        .map(|r| (*r.table).clone())
        .collect()
}

fn is_count(q: &str) -> bool {
    let q = q.to_lowercase();
    ["how many", "count", "number of", "wie viele", "anzahl"].iter().any(|m| q.contains(m))
}

/// Rows of a column whose value means one of the entities. One row per value, whatever number
/// of graphs says it.
fn meaning_join(alias: &str, column_iri: &str, es: &[&EntityMatch], on: &str) -> String {
    let values = es.iter().map(|e| format!("<{}>", e.iri)).collect::<Vec<_>>().join(" ");
    format!(
        "\nJOIN SPARQL_TABLE('SELECT DISTINCT ?raw WHERE {{ VALUES ?e {{ {values} }} GRAPH ?m {{ ?fv inv:field <{column_iri}> ; inv:value ?raw ; inv:denotes ?e }} }}') {alias}\n  ON {on} = {alias}.raw"
    )
}

fn means<'a>(filters: impl Iterator<Item = &'a (String, Vec<&'a EntityMatch>)>) -> String {
    filters.map(|(c, es)| format!("{c} means {}", es.iter().map(|e| e.label.as_str()).collect::<Vec<_>>().join(" or "))).collect::<Vec<_>>().join(" and ")
}

/// Words that ask for a number without saying which.
const FILLER: [&str; 58] = [
    "a", "an", "the", "is", "are", "was", "were", "what", "which", "whats", "how", "much", "many", "high", "big", "large", "our", "we", "do", "does", "did", "have", "has", "of", "in", "for", "from",
    "to", "on", "at", "with", "and", "by", "per", "each", "every", "show", "me", "give", "tell", "please", "total", "current", "wie", "hoch", "ist", "war", "die", "der", "das", "den", "dem",
    "unsere", "in", "im", "nach", "pro", "je",
];

/// Words that ask for a count or a list.
const ASKING: [&str; 32] = [
    "count", "number", "list", "find", "rows", "records", "entries", "there", "all", "sum", "can", "i", "it", "its", "they", "their", "them", "that", "this", "these", "be", "been", "being", "had",
    "viele", "anzahl", "zeige", "von", "für", "gibt", "es", "ihre",
];

/// Words before what an answer is grouped by.
const GROUPING: [&str; 7] = ["by", "per", "each", "every", "nach", "pro", "je"];

/// What a count is asked by: the column, what it is called, and the words that said so.
type Group = (String, String, Vec<String>);

/// The published metric a question names, over the rows and groups it names.
async fn metric_plan(app: &App, question: &str, page: &PageInfo, pages: &[PageMatch], entities: &[EntityMatch]) -> Result<Plan> {
    let metric = page.metric.as_ref().ok_or_else(|| anyhow!("no metric"))?;
    let calc = Calculation::parse(&metric.sql)?;
    let base = calc.base_sql();
    // Nothing can be joined to a metric view, so its values are compared as they are written.
    let metric_view = app.metas().iter().flat_map(|m| &m.tables).any(|t| t.is_metric_view() && t.table.sql_name() == calc.base.join("."));
    // View columns that repeat a source column are read with that column's values.
    let columns: Vec<(String, Option<String>)> = app.engine.origins(&base).await?.into_iter().map(|(c, from)| (c, from.map(|f| app.ks.iris.column(&f).into_string()))).collect();
    let mut filters: BTreeMap<String, (String, Vec<&EntityMatch>)> = BTreeMap::new();
    for e in entities {
        let held = columns.iter().find_map(|(c, iri)| iri.as_ref().filter(|i| e.columns.iter().any(|u| u.iri == **i)).map(|i| (c, i)));
        let Some((column, iri)) = held else {
            // A number for everything would look like the answer.
            bail!("{} is calculated from {base}, which has no column that holds {}", page.title, e.label);
        };
        filters.entry(iri.clone()).or_insert_with(|| (column.clone(), vec![])).1.push(e);
    }
    let words: Vec<String> = words_of(question).iter().map(|w| w.to_lowercase()).collect();
    let mut known: BTreeSet<String> =
        entities.iter().map(|e| &e.matched).chain(pages.iter().filter(|p| p.iri == page.iri).map(|p| &p.matched)).flat_map(|m| words_of(m)).map(|w| w.to_lowercase()).collect();
    // "by country": a page that a column of the metric's table holds.
    let all = app.pages();
    let mut group: Option<(String, String, Option<String>)> = None;
    for m in pages.iter().filter(|m| m.iri != page.iri) {
        let phrase: Vec<String> = words_of(&m.matched).iter().map(|w| w.to_lowercase()).collect();
        let asked = words.windows(phrase.len() + 1).any(|w| GROUPING.contains(&w[0].as_str()) && w[1..] == phrase[..]);
        let held: Vec<String> = all.iter().find(|p| p.iri == m.iri).map(|p| p.held_in.iter().map(|h| h.iri.clone()).collect()).unwrap_or_default();
        let view_column = |c: &str| calc.base.first().filter(|b| *b == "views").and(calc.base.get(1)).map(|v| app.ks.iris.view_column(v, c).into_string());
        let column = columns.iter().find(|(c, from)| from.as_ref().is_some_and(|i| held.contains(i)) || view_column(c).is_some_and(|i| held.contains(&i)));
        match column {
            Some((c, from)) if asked && group.is_none() => group = Some((m.title.clone(), c.clone(), from.clone())),
            None if asked => bail!("{} is calculated from {base}, which has no column that holds {}", page.title, m.title),
            _ if !asked => continue,
            _ => {}
        }
        known.extend(phrase);
    }
    // "by carrier": without such a page, the one column with that name.
    if group.is_none()
        && let Some(i) = (1..words.len()).find(|i| GROUPING.contains(&words[i - 1].as_str()) && !known.contains(&words[*i]) && !FILLER.contains(&words[*i].as_str()))
    {
        let named = |phrase: &[String]| -> Vec<&(String, Option<String>)> {
            let parts = |c: &str| words_of(&c.replace('_', " ")).iter().map(|w| w.to_lowercase()).collect::<Vec<_>>();
            let exact: Vec<_> = columns.iter().filter(|(c, _)| parts(c) == phrase).collect();
            if exact.is_empty() { columns.iter().filter(|(c, _)| parts(c).ends_with(phrase)).collect() } else { exact }
        };
        let found = (i + 1..=words.len().min(i + 4)).rev().map(|end| (end, named(&words[i..end]))).find(|(_, c)| !c.is_empty());
        match found {
            Some((end, c)) if c.len() == 1 => {
                group = Some((c[0].0.clone(), c[0].0.clone(), c[0].1.clone()));
                known.extend(words[i..end].iter().cloned());
            }
            Some((end, c)) => {
                bail!("{} is calculated from {base}, which has several columns for \"{}\": {}", page.title, words[i..end].join(" "), c.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>().join(", "))
            }
            // One number for everything would look like the answer.
            None => bail!("{} is calculated from {base}, which has no column for \"{}\"", page.title, words[i]),
        }
    }

    let mut sql = String::from("SELECT ");
    let mut groups = String::new();
    let mut joins = String::new();
    if let Some((title, column, from)) = &group {
        let col = format!("t.{}", quote(column));
        let read = from.as_ref().filter(|_| !metric_view).filter(|i| app.find_columns(&ColumnFilter { iri: Some(i.to_string()), ..Default::default() }).0.iter().any(|c| c.scheme.is_some()));
        if let Some(iri) = read {
            joins.push_str(&format!("\nLEFT JOIN SPARQL_TABLE('SELECT ?raw (SAMPLE(?e) AS ?entry) (COALESCE(SAMPLE(?l), STR(SAMPLE(?e))) AS ?label) WHERE {{ GRAPH ?m {{ ?fv inv:field <{iri}> ; inv:value ?raw ; inv:denotes ?e }} OPTIONAL {{ ?e skos:prefLabel ?l FILTER(LANG(?l) IN (\"\", \"en\")) }} }} GROUP BY ?raw') n\n  ON {col} = n.raw"));
            let shown = format!("COALESCE(n.label, 'not explained: ' || {col})");
            sql.push_str(&format!("{shown} AS {}, ", quote(title)));
            groups = format!("\nGROUP BY n.entry, {shown}");
        } else {
            sql.push_str(&format!("{col} AS {}, ", quote(title)));
            groups = format!("\nGROUP BY {col}");
        }
        groups.push_str("\nORDER BY 2 DESC NULLS LAST");
    }
    sql.push_str(&format!("METRIC({}) AS {}\nFROM {base} t{joins}", metric.name, quote(&metric.name)));
    for (i, (iri, (column, es))) in filters.iter().enumerate().filter(|_| metric_view) {
        let values: Vec<String> =
            app.column_values(iri).into_iter().filter(|v| v.entry.as_ref().is_some_and(|(e, _)| es.iter().any(|m| m.iri == *e))).map(|v| format!("'{}'", v.value.replace('\'', "''"))).collect();
        if values.is_empty() {
            bail!("no value of {base} means {}", means(std::iter::once(&(column.clone(), es.clone()))));
        }
        sql.push_str(&format!("\n{} t.{} IN ({})", if i == 0 { "WHERE" } else { "AND" }, quote(column), values.join(", ")));
    }
    if !metric_view {
        sql.push_str(&only(filters.iter(), ""));
    }
    sql.push_str(&groups);

    let mut explanation = format!("{}{} as published: {}", page.title, if metric.unit.is_empty() { String::new() } else { format!(" ({})", metric.unit) }, metric.sql);
    if let Some((title, ..)) = &group {
        explanation.push_str(&format!(". One number per {title}"));
    }
    explanation.push_str(&if filters.is_empty() { ". Over all rows".to_string() } else { format!(". Only where {}", means(filters.values())) });
    let ignored: Vec<String> = words.into_iter().filter(|w| !known.contains(w) && !FILLER.contains(&w.trim_end_matches("'s"))).collect();
    if !ignored.is_empty() {
        explanation.push_str(&format!(". Not used from the question: {}", ignored.join(", ")));
    }
    Ok(Plan { language: "sql".into(), query: sql, explanation })
}

/// The column of a table that a count is asked by: "by country" is the one that is called so in
/// the source or by a person, or that holds the page of that name. With what it is called and
/// the words that said it.
fn grouped_by(app: &App, question: &str, table: &TableRef, pages: &[PageMatch], all: &[PageInfo]) -> Result<Option<Group>> {
    let parts = |c: &str| words_of(&c.replace('_', " ")).iter().map(|w| invariant_semantic::semantics::singular(&w.to_lowercase())).collect::<Vec<_>>();
    let words: Vec<String> = words_of(question).iter().map(|w| w.to_lowercase()).collect();
    let docs = app.documentation();
    let columns: Vec<(&String, &str)> = docs.rows.iter().filter(|r| *r.table == *table).filter_map(|r| Some((r.column.as_ref()?, r.title.as_str()))).collect();
    if let Some(i) = (1..words.len()).find(|i| GROUPING.contains(&words[i - 1].as_str()) && !FILLER.contains(&words[*i].as_str())) {
        let map = Map::new(app);
        for end in (i + 1..=words.len().min(i + 4)).rev() {
            let phrase = parts(&words[i..end].join(" "));
            let held: Vec<&String> = pages
                .iter()
                .filter(|m| parts(&m.matched) == phrase)
                .filter_map(|m| all.iter().find(|p| p.iri == m.iri))
                .flat_map(|p| &p.held_in)
                .filter_map(|h| column_ref_from_iri(&app.ks.iris, &h.iri))
                .filter(|c| c.table == *table)
                .filter_map(|c| columns.iter().find(|x| *x.0 == c.column).map(|x| x.0))
                .collect();
            let lists = map.lists_called(&words[i..end].join(" "));
            let read = columns.iter().map(|c| c.0).filter(|c| !lists.is_empty() && map.read_with(&ColumnRef::new(table.clone(), c)).is_some_and(|l| lists.contains(&l))).collect();
            let named = |fits: &dyn Fn(&[String]) -> bool| columns.iter().filter(|(c, title)| fits(&parts(c)) || !title.is_empty() && fits(&parts(title))).map(|c| c.0).collect::<Vec<_>>();
            // Exactly so, or with more before or behind: `country_code` for the country.
            let found = [held, read, named(&|p| p == phrase), named(&|p| p.ends_with(&phrase)), named(&|p| p.starts_with(&phrase))].into_iter().find(|f| !f.is_empty()).unwrap_or_default();
            match found[..] {
                [] => {}
                [column] => {
                    let title = columns.iter().find(|c| c.0 == column).map(|c| c.1).filter(|t| !t.is_empty()).map(String::from);
                    let list = map.read_with(&ColumnRef::new(table.clone(), column)).filter(|l| lists.contains(l)).map(|l| inside(&map.title(&l)));
                    return Ok(Some((column.clone(), title.or(list).unwrap_or_else(|| column.clone()), words[i..end].to_vec())));
                }
                _ => bail!("{} has several columns for \"{}\": {}", table.sql_name(), words[i..end].join(" "), found.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(", ")),
            }
        }
        // One number for everything would look like the answer.
        bail!("no column of {} is called \"{}\". Give it that name under Data, Names", table.sql_name(), words[i]);
    }
    Ok(None)
}

/// How the rows of a table lead to what a question wants one number for each of, what that is
/// called and the words that said it.
fn further_group(app: &App, question: &str, table: &TableRef, pages: &[PageMatch], used: &[String]) -> Result<Option<(Way, String, Vec<String>)>> {
    let phrases = ways::asked_per(question);
    if phrases.is_empty() {
        return Ok(None);
    }
    let map = Map::new(app);
    for phrase in phrases {
        let lists = map.lists_called(&phrase.join(" "));
        if lists.is_empty() {
            continue;
        }
        let counted = naming_words(app, question, table, pages);
        let open: Vec<String> = unexplained(question, &[]).into_iter().filter(|w| !phrase.contains(w) && !counted.contains(w) || used.contains(w)).collect();
        if let Some((way, words)) = map.choose(map.ways(table, &lists), &open, &phrase.join(" "), table)? {
            let title = inside(&map.title(&way.list));
            return Ok(Some((way, title, [phrase, words].concat())));
        }
    }
    Ok(None)
}

/// The values of a column are read as entities: with a dictionary, as the keys of things, or
/// because it points to such a column.
fn names_entities(app: &App, table: &TableRef, column: &str) -> bool {
    let v = app.ks.read();
    let iri = app.ks.iris.column(&ColumnRef { table: table.clone(), column: column.into() }).into_string();
    let read = |c: &str| v.store.iri(c, inv::USES_CODE_LIST).is_some() || v.store.subjects(inv::FIELD, c).iter().any(|value| v.store.iri(value, inv::DENOTES).is_some());
    read(&iri) || mapping::targets(v.store, &iri).iter().any(|t| read(t))
}

/// The column holds whole numbers that point at the rows of another table.
fn numbers_only(app: &App, table: &TableRef, column: &str) -> bool {
    let number = app.tables_named(&HashSet::from([table.clone()])).get(table).and_then(|m| m.column(column)).is_some_and(|c| c.data_type.to_lowercase().contains("int"));
    let v = app.ks.read();
    number && !mapping::targets(v.store, app.ks.iris.column(&ColumnRef::new(table.clone(), column)).as_str()).is_empty()
}

/// "Batches per machine" names two tables: the rows of the first are counted, by the one column of
/// it that says which of the second. Several tables can list the same things, and the column can
/// have their names instead of pointing at one. The things that are counted can be in several tables too.
/// Each with the group as [`grouped_by`] says it.
fn counted_per(app: &App, question: &str, pages: &[PageMatch], entities: &[EntityMatch]) -> Option<Vec<(TableRef, Group)>> {
    let words = words_of(question);
    let at = words.iter().position(|w| GROUPING.contains(&w.to_lowercase().as_str()))?;
    let named = |w: &[String]| named_tables(app, &w.join(" "), pages, entities);
    // "Per phase of flight at airports in Canada" asks for phases, not for airports.
    let small = |w: &String| FILLER.contains(&w.to_lowercase().as_str());
    let asked: Vec<String> = words[at + 1..].iter().skip_while(|w| small(w)).take_while(|w| !small(w)).cloned().collect();
    let (counted, per) = (named(&words[..at]), named(&asked));
    if counted.is_empty() || counted.len() > 1 && one_type(app, &counted).is_none() {
        return None;
    }
    let first = per.first()?;
    let listing: HashSet<String> = per.iter().map(|t| app.ks.iris.table(t).into_string()).collect();
    let types: Vec<_> = app.entity_types().into_iter().filter(|t| !t.off && t.on().any(|l| listing.contains(&l.table))).collect();
    // Tables of different things: a person has to say which.
    if per.len() > 1 && !matches!(&types[..], [one] if listing.iter().all(|t| one.on().any(|l| l.table == *t))) {
        return None;
    }
    let docs = app.documentation();
    let v = app.ks.read();
    let points = |r: &str| -> bool {
        mapping::targets(v.store, r).iter().any(|t| column_ref_from_iri(&app.ks.iris, t).is_some_and(|t| per.contains(&t.table)))
            || v.store.iri(r, inv::USES_CODE_LIST).is_some_and(|l| types.iter().any(|t| t.list == l))
    };
    let said = asked.iter().map(|w| w.to_lowercase()).filter(|w| described_tables(app, std::slice::from_ref(w)).iter().any(|t| per.contains(t))).collect::<Vec<_>>();
    let by = |counted: &TableRef| {
        let columns = docs.rows.iter().filter(|r| *r.table == *counted).filter_map(|r| r.column.as_ref());
        let mut to: Vec<&String> = columns.filter(|c| points(app.ks.iris.column(&ColumnRef { table: counted.clone(), column: (*c).clone() }).as_str())).collect();
        // Two numbers of the same thing, one of them read as the thing.
        if to.len() > 1 {
            to.retain(|c| names_entities(app, counted, c));
        }
        let [column] = to[..] else { return None };
        let title = if let [one] = &types[..] { inside(&one.title) } else { first.table.clone() };
        Some((counted.clone(), (column.clone(), title, said.clone())))
    };
    let found: Vec<_> = counted.iter().filter_map(by).collect();
    (!found.is_empty()).then_some(found)
}

/// What a question says about the rows of one table.
struct About<'a> {
    /// The columns that hold what was named, by their IRI.
    by_column: BTreeMap<String, (String, Vec<&'a EntityMatch>)>,
    /// What the rows lead to in several steps, as joins and in words.
    joins: String,
    said: Vec<String>,
    /// What somebody has to know about the number.
    notes: Vec<String>,
    /// The words that said which of several columns or ways is meant.
    words: Vec<String>,
    /// What nothing here leads to.
    missing: Vec<&'a EntityMatch>,
}

fn about<'a>(app: &App, question: &str, table: &TableRef, pages: &[PageMatch], entities: &'a [EntityMatch]) -> Result<About<'a>> {
    let mut out = About { by_column: BTreeMap::new(), joins: String::new(), said: vec![], notes: vec![], words: vec![], missing: vec![] };
    let explained: Vec<&str> = pages.iter().map(|p| p.matched.as_str()).chain(entities.iter().map(|e| e.matched.as_str())).collect();
    let counted = naming_words(app, question, table, pages);
    let open: Vec<String> = unexplained(question, &explained).into_iter().chain(pages.iter().flat_map(|p| words_of(&p.matched)).map(|w| w.to_lowercase())).filter(|w| !counted.contains(w)).collect();
    let mut far: BTreeMap<String, Vec<&EntityMatch>> = BTreeMap::new();
    for e in entities {
        let mut held: Vec<&ColumnUse> = e.columns.iter().filter(|c| c.table_ref.as_ref() == Some(table)).collect();
        if held.iter().any(|c| !c.points) {
            held.retain(|c| !c.points);
        }
        if held.is_empty() {
            let mut lists: Vec<String> = app.resolver.get().entity(&e.iri).map(|x| x.schemes.to_vec()).unwrap_or_default();
            lists.sort();
            far.entry(lists.join(" ")).or_default().push(e);
            continue;
        }
        // Where a flight starts is not where it lands.
        if held.len() > 1 {
            let fits = |c: &ColumnUse| {
                let docs = app.documentation();
                let title = docs.rows.iter().find(|r| r.iri == c.iri).map(|r| r.title.clone()).unwrap_or_default();
                let has = forms(&format!("{} {title}", c.column));
                open.iter().filter(|w| has.contains(&singular(w))).cloned().collect::<Vec<_>>()
            };
            let most = held.iter().map(|c| fits(c).len()).max().unwrap_or_default();
            held.retain(|c| fits(c).len() == most);
            if let [_, _, ..] = held[..] {
                bail!("{} has several columns that hold {}: {}. Write which one you mean", table.sql_name(), e.label, held.iter().map(|c| c.column.as_str()).collect::<Vec<_>>().join(", "));
            }
            out.words.extend(fits(held[0]));
        }
        out.by_column.entry(held[0].iri.clone()).or_insert_with(|| (held[0].column.clone(), vec![])).1.push(e);
    }
    if far.is_empty() {
        return Ok(out);
    }
    let map = Map::new(app);
    for (lists, es) in far {
        let labels = es.iter().map(|e| e.label.as_str()).collect::<Vec<_>>().join(" or ");
        let wanted: HashSet<String> = lists.split(' ').map(String::from).collect();
        match map.choose(map.ways(table, &wanted), &open, &labels, table)? {
            Some((way, words)) => {
                let things: Vec<&str> = es.iter().map(|e| e.iri.as_str()).collect();
                out.joins.push_str(&way.only(&format!("w{}", out.said.len()), &things));
                out.notes.extend(map.disputed(&way, &things));
                out.said.push(format!("{} means {labels}", way.said()));
                out.words.extend(words);
            }
            None => out.missing.extend(es),
        }
    }
    Ok(out)
}

fn conditions_said(by_column: &BTreeMap<String, (String, Vec<&EntityMatch>)>, further: &[String]) -> String {
    Some(means(by_column.values())).filter(|m| !m.is_empty()).into_iter().chain(further.iter().cloned()).collect::<Vec<_>>().join(" and ")
}

/// The tables that a question wants the number of, as it calls them or as the concept it names is held in.
fn counted_tables(app: &App, question: &str, pages: &[PageMatch], entities: &[EntityMatch], held_in: &dyn Fn(&PageMatch) -> Vec<TableRef>) -> Vec<TableRef> {
    let words = counted_words(question);
    let named = named_tables(app, &words.join(" "), pages, entities);
    if !named.is_empty() {
        return named;
    }
    pages.iter().filter(|p| words_of(&p.matched).iter().all(|w| words.contains(&w.to_lowercase()))).flat_map(held_in).collect()
}

/// The published type whose things all these tables list.
fn one_type(app: &App, tables: &[TableRef]) -> Option<EntityType> {
    let iris: Vec<String> = tables.iter().map(|t| app.ks.iris.table(t).into_string()).collect();
    app.entity_types().into_iter().find(|t| !t.off && t.entries > 0 && iris.iter().all(|i| t.on().any(|l| l.table == *i)))
}

/// Counts things and not rows: several tables have them, and each thing is one however many do.
/// Only tables that hold everything that was asked for can say something.
fn things_plan(app: &App, question: &str, of: &EntityType, tables: &[(TableRef, Option<Group>)], pages: &[PageMatch], entities: &[EntityMatch]) -> Result<Plan> {
    let (mut parts, mut read, mut conditions): (Vec<String>, Vec<&(TableRef, Option<Group>)>, BTreeSet<String>) = Default::default();
    let mut told: BTreeSet<String> = BTreeSet::new();
    let mut used: Vec<String> = tables.iter().filter_map(|t| t.1.as_ref()).flat_map(|g| g.2.clone()).collect();
    for at in tables {
        let (table, group) = at;
        let About { by_column, joins, said, notes, words, missing } = about(app, question, table, pages, entities)?;
        let held = missing.is_empty();
        let iri = app.ks.iris.table(table).into_string();
        let Some(key) = of.on().find(|l| l.table == iri).map(|l| &l.roles.key).filter(|_| held) else { continue };
        let by = group.as_ref().map(|(column, ..)| format!("t.{}", quote(column)));
        let by = by.map(|c| format!(", ENTITY({c}) AS part, COALESCE(LABEL({c}), CAST({c} AS VARCHAR)) AS shown")).unwrap_or_default();
        parts.push(format!("  SELECT ENTITY(t.{}) AS thing{by}\n  FROM {} t{}", quote(key), table_sql(table), only(by_column.iter(), &joins).replace('\n', "\n  ")));
        let where_ = conditions_said(&by_column, &said);
        if !where_.is_empty() {
            conditions.insert(where_);
        }
        used.extend(words);
        told.extend(notes);
        read.push(at);
    }
    if parts.is_empty() {
        bail!("no table of {} holds {}", of.title, entities.iter().map(|e| e.label.as_str()).collect::<Vec<_>>().join(", "));
    }
    let from = parts.join("\n  UNION\n");
    let group = read.iter().find_map(|(_, g)| g.as_ref());
    let query = match group {
        Some((_, title, _)) => format!("SELECT shown AS {}, COUNT(DISTINCT thing) AS n\nFROM (\n{from}\n) x\nGROUP BY part, shown\nORDER BY n DESC", quote(title)),
        None => format!("SELECT COUNT(DISTINCT thing) AS n\nFROM (\n{from}\n) x"),
    };
    let mut explanation = format!("Counts {} in {}, each once", of.title, read.iter().map(|(t, _)| t.sql_name()).collect::<Vec<_>>().join(" and "));
    if !conditions.is_empty() {
        explanation.push_str(&format!(", where {}", conditions.into_iter().collect::<Vec<_>>().join(" or ")));
    }
    if let Some((_, title, _)) = group {
        explanation.push_str(&format!(". One number per {title}. One that two tables have under different {title} is in both"));
    }
    let tables: Vec<TableRef> = read.iter().map(|(t, _)| t.clone()).collect();
    told.iter().for_each(|n| explanation.push_str(&format!(". {n}")));
    explanation.push_str(&not_used(app, question, &tables, &used, pages, entities)?);
    Ok(Plan { language: "sql".into(), query, explanation })
}

/// What of a question an answer from these tables leaves out. When that is what was to be counted,
/// a number of something else would look like the answer.
fn not_used(app: &App, question: &str, tables: &[TableRef], used: &[String], pages: &[PageMatch], entities: &[EntityMatch]) -> Result<String> {
    let explained: Vec<&str> = pages.iter().map(|p| p.matched.as_str()).chain(entities.iter().map(|e| e.matched.as_str())).collect();
    let ignored: Vec<String> =
        unexplained(question, &explained).into_iter().filter(|w| !used.contains(w) && described_tables(app, std::slice::from_ref(w)).iter().all(|t| !tables.contains(t))).collect();
    if ignored.is_empty() {
        return Ok(String::new());
    }
    if let Some(what) = counted_words(question).iter().find(|w| ignored.contains(w)) {
        bail!("{}", uncountable(what));
    }
    // What is left out may be what the question is about, and then it is the number of too many.
    if is_count(question) {
        bail!("nothing here says what \"{}\" means for {}, so the number would be for more than you asked", ignored.join(" "), tables.iter().map(|t| t.sql_name()).collect::<Vec<_>>().join(" and "));
    }
    Ok(format!(". Not used from the question: {}", ignored.join(", ")))
}

fn uncountable(what: &str) -> String {
    format!("nothing here says how to count \"{what}\": no table, metric or concept is called so. Publish a metric of that name, or give a table that name under Data, Names")
}

/// What a question wants the number of: `open orders` in "How many open orders are there per customer?"
fn counted_words(question: &str) -> Vec<String> {
    let words: Vec<String> = words_of(question).iter().map(|w| w.to_lowercase()).collect();
    let starts = |i: usize| match words[i].as_str() {
        "many" | "viele" => i > 0,
        "number" | "count" | "anzahl" => true,
        _ => false,
    };
    let Some(at) = (0..words.len()).find(|i| starts(*i)) else { return vec![] };
    let small = |w: &String| FILLER.contains(&w.as_str()) || ASKING.contains(&w.as_str());
    words[at + 1..].iter().skip_while(|w| small(w)).take_while(|w| !small(w)).cloned().collect()
}

/// The words of what is counted that name the table: `voyages` in "How many voyages end at Alma
/// Quay?". The others can still say which of its columns is meant.
fn naming_words(app: &App, question: &str, table: &TableRef, pages: &[PageMatch]) -> Vec<String> {
    let docs = app.documentation();
    let title = docs.rows.iter().find(|r| r.column.is_none() && *r.table == *table).map(|r| r.title.as_str()).unwrap_or_default();
    let mut names = forms(&format!("{} {title}", table.table));
    names.extend(pages.iter().flat_map(|p| forms(&p.matched)));
    names.extend(app.classes().of_table(table, title).iter().flat_map(|c| &c.names).flat_map(|n| forms(n)));
    counted_words(question).into_iter().filter(|w| names.contains(&singular(w))).collect()
}

/// The words of a name, one form for each.
fn forms(text: &str) -> HashSet<String> {
    words_of(&text.replace('_', " ")).iter().map(|w| singular(&w.to_lowercase())).collect()
}

/// What a term that the question is only about means, in the words of the vocabulary.
fn definition(app: &App, question: &str, entities: &[EntityMatch]) -> Option<String> {
    if entities.is_empty() {
        // Whoever asks what an inverter is asks about the class.
        let words = unexplained(question, &[]);
        let classes = app.classes();
        let class = classes.called(&words.join(" "))?;
        return Some(format!("{}: {}", class.label, class.comment.as_ref()?));
    }
    let [e] = entities else { return None };
    if !unexplained(question, &[&e.matched]).is_empty() {
        return None;
    }
    let v = app.ks.read();
    let said: Vec<_> = v.store.objects(&e.iri, skos::DEFINITION).filter_map(|t| if let Term::Literal(l) = t { Some(l) } else { None }).collect();
    let best = said.iter().find(|l| l.language().is_none_or(|l| l == "en")).or(said.first())?;
    Some(format!("{}: {}", e.label, best.value()))
}

/// "Systems by Berg per state" asks for those of Berg: a word that groups has a kind of things
/// behind it, and no name of one.
fn without_names_grouped(question: &str, entities: &[EntityMatch]) -> String {
    let words = words_of(question);
    let names: Vec<Vec<String>> = entities.iter().map(|e| words_of(&e.matched)).collect();
    let named = |i: usize| names.iter().any(|n| !n.is_empty() && words[i + 1..].starts_with(n));
    let grouped = (0..words.len()).filter(|i| GROUPING.contains(&words[*i].to_lowercase().as_str()) && named(*i)).collect::<Vec<_>>();
    if grouped.is_empty() {
        return question.to_string();
    }
    words.iter().enumerate().map(|(i, w)| if grouped.contains(&i) { "of" } else { w.as_str() }).collect::<Vec<_>>().join(" ")
}

/// A query built only from typed links: page → metric or table, entity → column.
pub async fn template(app: &App, question: &str, pages: &[PageMatch], entities: &[EntityMatch]) -> Result<Option<Plan>> {
    let question = &without_names_grouped(question, entities);
    let all = app.pages();
    let measured = pages.iter().filter_map(|m| all.iter().find(|p| p.iri == m.iri)).find(|p| p.status != "deprecated" && p.metric.is_some());
    if let Some(page) = measured {
        return metric_plan(app, question, page, pages, entities).await.map(Some);
    }
    // Tables the matched pages are held in (directly or through a column).
    let held_in = |m: &PageMatch| -> Vec<TableRef> {
        let held = all.iter().find(|p| p.iri == m.iri).into_iter().flat_map(|p| &p.held_in);
        held.filter_map(|h| table_ref_from_iri(&app.ks.iris, &h.iri).or_else(|| column_ref_from_iri(&app.ks.iris, &h.iri).map(|c| c.table))).collect()
    };
    let mut page_tables: Vec<TableRef> = vec![];
    for t in pages.iter().flat_map(held_in) {
        if !page_tables.contains(&t) {
            page_tables.push(t);
        }
    }
    let entity_tables = |t: &TableRef| entities.iter().filter(|e| e.columns.iter().any(|c| c.table_ref.as_ref() == Some(t))).count();
    let mut candidates: Vec<TableRef> = page_tables.clone();
    for e in entities {
        for c in &e.columns {
            if let Some(t) = &c.table_ref
                && !candidates.contains(t)
            {
                candidates.push(t.clone());
            }
        }
    }
    // Without a metric, a metric view has neither rows to list nor to count.
    let metas = app.metas();
    candidates.retain(|t| !metas.iter().flat_map(|m| &m.tables).any(|m| m.is_metric_view() && m.table == *t));
    if is_count(question) {
        let explained: Vec<&str> = pages.iter().map(|p| p.matched.as_str()).chain(entities.iter().map(|e| e.matched.as_str())).collect();
        let open = unexplained(question, &explained);
        // A word that is in the name of a column can say which one is meant. Whether it did is seen at the end.
        let columns: HashSet<String> = app.documentation().rows.iter().filter_map(|r| Some(forms(&format!("{} {}", r.column.as_ref()?, r.title)))).flatten().collect();
        let unknown = |w: &String| open.contains(w) && !columns.contains(&singular(w)) && described_tables(app, std::slice::from_ref(w)).is_empty();
        if let Some(what) = counted_words(question).iter().find(|w| unknown(w)) {
            bail!("{}", uncountable(what));
        }
    }
    // A table that is named is the one that is meant. A number from another would be wrong.
    let mut named = named_tables(app, question, pages, entities);
    let through = if is_count(question) { counted_per(app, question, pages, entities) } else { None };
    if let Some(all) = &through {
        named = all.iter().map(|(t, _)| t.clone()).collect();
        if let (true, Some(of)) = (all.len() > 1, one_type(app, &named)) {
            let tables: Vec<_> = all.iter().map(|(t, g)| (t.clone(), Some(g.clone()))).collect();
            return things_plan(app, question, &of, &tables, pages, entities).map(Some);
        }
    }
    // What is counted is what the question says so of. "Strikes at airports in Germany" are strikes,
    // whatever else is named on the way to them.
    let counted = match &through {
        Some(all) => all.iter().map(|(t, _)| t.clone()).collect(),
        None if is_count(question) => counted_tables(app, question, pages, entities, &held_in),
        None => vec![],
    };
    let mut counted: Vec<TableRef> = counted.into_iter().fold(vec![], |mut all, t| {
        if !all.contains(&t) {
            all.push(t)
        }
        all
    });
    if counted.len() > 1
        && let Some(of) = one_type(app, &counted)
    {
        let grouped = words_of(question).iter().any(|w| GROUPING.contains(&w.to_lowercase().as_str()));
        let mut tables: Vec<_> = counted.iter().map(|t| (t.clone(), if grouped { grouped_by(app, question, t, pages, &all).ok().flatten() } else { None })).collect();
        if grouped {
            // One that does not say it adds nothing to the numbers.
            tables.retain(|t| t.1.is_some());
            if tables.is_empty() {
                bail!("no table of {} says by what to count them. Give the column that name under Data, Names", of.title);
            }
        }
        return things_plan(app, question, &of, &tables, pages, entities).map(Some);
    }
    if counted.len() == 1 {
        named = counted.clone();
        candidates.clone_from(&counted);
        page_tables.retain(|t| counted.contains(t));
    } else {
        counted.clear();
    }
    let entity_words: Vec<&str> = entities.iter().map(|e| e.matched.as_str()).collect();
    let several = |t: &[TableRef]| format!("several tables fit: {}. Write the name of one of them", t.iter().take(5).map(|t| t.sql_name()).collect::<Vec<_>>().join(", "));
    if named.is_empty() && page_tables.is_empty() {
        let open = unexplained(question, &entity_words);
        if !open.is_empty() {
            named = described_tables(app, &open);
            // A number of whatever table has the entity would look like the answer.
            if named.is_empty() && !entities.is_empty() {
                bail!("no table, metric or concept here is called \"{}\". Give the table a title or description under Data, Names, or write its name", open.join(" "));
            }
        }
    }
    // Tables of a concept that is named are meant in the same way.
    if named.is_empty() && !entities.is_empty() {
        named = page_tables.clone();
    }
    if !named.is_empty() && counted.is_empty() {
        let connected: Vec<TableRef> = candidates.iter().filter(|t| named.contains(t)).cloned().collect();
        // Several lists of the same things, and nothing says by what.
        let fit = if connected.is_empty() && entities.is_empty() { &named } else { &connected };
        if is_count(question)
            && page_tables.is_empty()
            && fit.len() > 1
            && !words_of(question).iter().any(|w| GROUPING.contains(&w.to_lowercase().as_str()))
            && let Some(of) = one_type(app, fit)
        {
            let tables: Vec<_> = fit.iter().map(|t| (t.clone(), None)).collect();
            return things_plan(app, question, &of, &tables, pages, entities).map(Some);
        }
        let list = |t: &[TableRef]| t.iter().take(5).map(|t| t.sql_name()).collect::<Vec<_>>().join(", ");
        candidates = match (connected.is_empty(), entities.is_empty()) {
            (false, _) if connected.len() > 1 && page_tables.is_empty() => bail!("{}", several(&connected)),
            (false, _) => connected,
            (true, true) if named.len() == 1 => named,
            (true, true) => bail!("{}", several(&named)),
            (true, false) => bail!(
                "nothing says yet which column of {} holds {}: connect the table on its page, or accept the connection that was found under Data, Connections",
                list(&named),
                entities.iter().map(|e| e.label.as_str()).collect::<Vec<_>>().join(", ")
            ),
        };
    }
    let Some(base) =
        candidates.into_iter().max_by_key(|t| (entity_tables(t), page_tables.contains(t), entities.iter().any(|e| e.columns.iter().any(|c| !c.points && c.table_ref.as_ref() == Some(t)))))
    else {
        return Ok(None);
    };
    let count = is_count(question);
    // Entities grouped by the column that holds them: values in one column are alternatives.
    let mut facts = About { by_column: BTreeMap::new(), joins: String::new(), said: vec![], notes: vec![], words: vec![], missing: vec![] };
    if count {
        facts = about(app, question, &base, pages, entities)?;
    } else {
        for e in entities {
            match e.columns.iter().find(|c| c.table_ref.as_ref() == Some(&base)) {
                Some(c) => facts.by_column.entry(c.iri.clone()).or_insert_with(|| (c.column.clone(), vec![])).1.push(e),
                None => facts.missing.push(e),
            }
        }
    }
    let About { by_column, mut joins, said, notes, words: mut used, missing } = facts;
    let unused: Vec<String> = missing.iter().map(|e| e.label.clone()).collect();
    if count && !unused.is_empty() {
        bail!(
            "nothing says yet how {} leads to {}, so the number would be for more than you asked. Connect the table on its page, or accept the connection that was found under Data, Connections",
            base.sql_name(),
            unused.join(", ")
        );
    }
    let mut far: Option<(Way, String)> = None;
    let group = match &through {
        Some(all) if let Some((_, group)) = all.iter().find(|(t, _)| *t == base) => Some(group.clone()),
        _ if count => match grouped_by(app, question, &base, pages, &all) {
            Ok(group) => group,
            // No column of its own says it. What the rows lead to may.
            Err(e) => match further_group(app, question, &base, pages, &used)? {
                Some((way, title, words)) => {
                    joins.push_str(&way.each("k"));
                    used.extend(words);
                    far = Some((way, title));
                    None
                }
                None => return Err(e),
            },
        },
        _ => None,
    };
    used.extend(group.iter().flat_map(|g| g.2.clone()));
    // What the values mean, not how each source writes them: `DE` and `Germany` are one country.
    let read = group.as_ref().filter(|g| names_entities(app, &base, &g.0)).map(|g| {
        let column = format!("t.{}", quote(&g.0));
        // The number of a row in another table says nothing to anybody, unlike a code or a name.
        if numbers_only(app, &base, &g.0) {
            return (format!("COALESCE(LABEL({column}), 'not known')"), format!("CASE WHEN LABEL({column}) IS NOT NULL THEN ENTITY({column}) END"));
        }
        (format!("COALESCE(LABEL({column}), CAST({column} AS VARCHAR))"), format!("ENTITY({column})"))
    });
    let mut sql = match &group {
        Some((_, title, _)) if let Some((shown, _)) = &read => format!("SELECT {shown} AS {}, COUNT(*) AS n", quote(title)),
        Some((column, title, _)) => format!("SELECT t.{} AS {}, COUNT(*) AS n", quote(column), quote(title)),
        None if let Some((_, title)) = &far => format!("SELECT COALESCE(k.label, 'not known') AS {}, COUNT(*) AS n", quote(title)),
        None if count => "SELECT COUNT(*) AS n".to_string(),
        None => "SELECT t.*".to_string(),
    };
    sql.push_str(&format!("\nFROM {} t", table_sql(&base)));
    sql.push_str(&only(by_column.iter(), &joins));
    if far.is_some() {
        sql.push_str("\nGROUP BY k.y, k.label\nORDER BY n DESC");
    }
    if let Some((column, ..)) = &group {
        // Two things can have the same name, so the entity counts and not only its name.
        let by = read.as_ref().map_or_else(|| format!("t.{}", quote(column)), |(shown, entity)| format!("{entity}, {shown}"));
        sql.push_str(&format!("\nGROUP BY {by}\nORDER BY n DESC"));
    }
    if !count {
        sql.push_str("\nLIMIT 100");
    }
    let mut explanation = format!("{} rows of {}", if count { "Counts" } else { "Lists" }, base.sql_name());
    let conditions = conditions_said(&by_column, &said);
    if !conditions.is_empty() {
        explanation.push_str(&format!(" where {conditions}"));
    }
    if let Some((way, title)) = &far {
        explanation.push_str(&format!(". One number per {title}, by {}", way.said()));
        if way.told_twice() {
            explanation.push_str(&format!(". Where two systems name different {title}, the row is in both"));
        }
    }
    if let Some((column, title, _)) = &group {
        explanation.push_str(&format!(". One number per {title} ({column})"));
    }
    if !unused.is_empty() {
        explanation.push_str(&format!(". No column of this table holds {}; not applied", unused.join(", ")));
    }
    notes.iter().for_each(|n| explanation.push_str(&format!(". {n}")));
    explanation.push_str(&not_used(app, question, std::slice::from_ref(&base), &used, pages, entities)?);
    Ok(Some(Plan { language: "sql".into(), query: sql, explanation }))
}

impl App {
    /// Runs a query read-only with the rights of `engine` and returns its rows.
    pub(crate) async fn run_in(&self, engine: &HybridEngine, language: &str, query: &str) -> Result<QueryResult> {
        match language {
            "sql" => engine.sql(query, &Params::new(), 200, false).await,
            "sparql" => {
                let t0 = std::time::Instant::now();
                let invariant_query::hybrid::SparqlAnswer { out, source_calls, graph_calls, receipt, .. } = engine.sparql_answer(query, &Params::new()).await?;
                let table = out.table().map_err(|_| anyhow::anyhow!("only SELECT queries can be shown"))?;
                let rows: Vec<Vec<serde_json::Value>> = table
                    .rows
                    .iter()
                    .take(200)
                    .map(|r| r.iter().map(|t| t.as_ref().map(|t| serde_json::Value::String(invariant_semantic::store::term_plain(t))).unwrap_or(serde_json::Value::Null)).collect())
                    .collect();
                Ok(QueryResult {
                    types: table.variables.iter().map(|_| "rdf term".to_string()).collect(),
                    columns: table.variables.clone(),
                    row_count: table.rows.len(),
                    truncated: table.rows.len() > 200,
                    rows,
                    millis: t0.elapsed().as_secs_f64() * 1000.0,
                    revision: self.ks.head(),
                    source_calls,
                    graph_calls,
                    plan: None,
                    read_at: None,
                    read_as: None,
                    notes: vec![],
                    receipt,
                })
            }
            other => bail!("unknown query language {other}"),
        }
    }

    /// Matches the question locally and, when the links allow, runs a template query.
    pub async fn ask(&self, engine: &HybridEngine, question: &str, run: bool) -> Result<AskResult> {
        let question = question.trim();
        if question.is_empty() || question.len() > 2000 {
            bail!("ask a question of at most 2000 characters");
        }
        let (pages, entities) = matches(self, question);
        // Whoever asks what a term is wants its meaning, not the rows that have it.
        let asks_meaning = words_of(question).first().is_some_and(|w| w.eq_ignore_ascii_case("what"));
        let (plan, mut note) = match definition(self, question, &entities).filter(|_| asks_meaning) {
            Some(means) => (None, Some(means)),
            None => match template(self, question, &pages, &entities).await {
                Ok(plan) => (plan, None),
                Err(e) => (None, Some(format!("{e:#}"))),
            },
        };
        let mut result = None;
        match &plan {
            Some(p) if run => match self.run_in(engine, &p.language, &p.query).await {
                Ok(r) => result = Some(r),
                Err(e) => note = Some(format!("The query could not run: {e:#}")),
            },
            Some(_) => {}
            None if note.is_some() => {}
            None if let Some(means) = definition(self, question, &entities) => note = Some(means),
            None => {
                note = Some("No published concept page or mapped value matches this question yet. Add the concept, its synonyms and the columns that hold it, or ask with a language model.".into())
            }
        }
        Ok(AskResult { question: question.to_string(), pages, entities, plan, result, note })
    }
}
