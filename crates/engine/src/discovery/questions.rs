//! Queries that are ready to run, for everything that can be asked about an entity, a type or a
//! relationship, and one builder that writes them.
//!
//! All of them are ordinary SQL or SPARQL that a person can read and change. A condition names
//! what is meant and not how a table writes it: `LABEL(country) = 'Germany'` finds "DE" too.
//! Knowledge is joined by value with one row for each, so no join repeats the rows of a table.

use super::entity::{Held, Related};
use super::types::inside;
use crate::app::App;
use crate::ask::table_sql;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{inv, skos};
use invariant_semantic::mapping;
use invariant_semantic::resolve::{EntityInfo, normalize};
use invariant_semantic::semantics::{column_ref_from_iri, table_ref_from_iri};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Question {
    pub title: String,
    pub language: &'static str,
    pub query: String,
    /// The tables it reads. Without any it only asks the graph.
    pub tables: Vec<String>,
}

pub(crate) fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
fn text(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// How a condition names an entity.
pub(crate) enum Value {
    Label(String),
    Iri(String),
}
pub(crate) fn value_of(iri: &str) -> Value {
    Value::Iri(iri.into())
}

fn is(column: &str, v: &Value) -> String {
    match v {
        Value::Label(l) => format!("LABEL({column}) = {}", text(l)),
        Value::Iri(i) => format!("ENTITY({column}) = {}", text(i)),
    }
}

fn from(h: &Held) -> String {
    full(&h.table)
}
fn full(table: &str) -> String {
    let mut parts = table.splitn(3, '.');
    [parts.next(), parts.next(), parts.next()].into_iter().flatten().map(quoted).collect::<Vec<_>>().join(".")
}

/// The rows that belong to an entity: those that name it, or that point at rows that do.
/// Pointing is asked as a condition, so no row comes twice.
fn where_(h: &Held, v: &Value) -> String {
    match &h.way {
        None => format!("FROM {}\nWHERE {}", from(h), is(&quoted(&h.column), v)),
        Some(w) => format!("FROM {} a\nWHERE EXISTS (\n  SELECT 1 FROM {} b\n  WHERE {} AND {}\n)", from(h), full(&w.table), w.on, is(&format!("b.{}", quoted(&w.column)), v)),
    }
}

pub(crate) fn rows_with(h: &Held, v: &Value, limit: usize) -> String {
    format!("SELECT *\n{}\nLIMIT {limit}", where_(h, v))
}

pub(crate) fn count_with(h: &Held, v: &Value) -> String {
    format!("SELECT COUNT(*) AS number_of_rows\n{}", where_(h, v))
}

fn sql(title: String, query: String, tables: Vec<String>) -> Question {
    Question { title, language: "sql", query, tables }
}
fn sparql(title: String, query: String) -> Question {
    Question { title, language: "sparql", query, tables: vec![] }
}

/// A column that something is asked about.
#[derive(schemars::JsonSchema, Clone, Debug, Deserialize)]
pub struct Only {
    pub column: String,
    /// The things that are meant, by their addresses.
    pub entities: Vec<String>,
}

/// Something the graph knows about what a column names.
#[derive(schemars::JsonSchema, Clone, Debug, Deserialize)]
pub struct Add {
    pub column: String,
    pub property: String,
}

/// A question in parts, from which the query is written.
#[derive(schemars::JsonSchema, Clone, Debug, Default, Deserialize)]
pub struct Want {
    /// The table whose rows are asked for.
    pub table: String,
    #[serde(default)]
    pub only: Vec<Only>,
    #[serde(default)]
    pub add: Vec<Add>,
    /// Columns to count or add up by.
    #[serde(default)]
    pub by: Vec<String>,
    /// `count`, `sum:<column>`, `average:<column>` or `metric:<name>`. Without one the rows are
    /// listed.
    #[serde(default)]
    pub measure: Option<String>,
}

/// What can be asked about a table.
#[derive(Clone, Debug, Serialize)]
pub struct Parts {
    pub table: String,
    pub title: String,
    pub columns: Vec<Part>,
    pub metrics: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Part {
    pub iri: String,
    pub name: String,
    pub title: String,
    pub number: bool,
    /// The list its values are read with.
    pub list: Option<String>,
    pub list_title: Option<String>,
    /// What is known about those things: (property, name, where it comes from).
    pub knows: Vec<(String, String, String)>,
}

impl App {
    /// The column whose values say what the values of this one mean: itself, or the key it
    /// points at.
    fn meaning_column(&self, column: &str) -> Option<String> {
        let v = self.ks.read();
        if v.store.pointing(inv::FIELD, column).next().is_some() {
            return Some(column.into());
        }
        // Numbers that are written with fewer zeros are not the same text.
        let short = mapping::padded_targets(v.store, column);
        mapping::targets(v.store, column).into_iter().find(|k| !short.contains(k) && v.store.pointing(inv::FIELD, k).next().is_some())
    }

    /// The list that the values of a column are in.
    pub(crate) fn list_of_column(&self, column: &str) -> Option<String> {
        let of = self.meaning_column(column)?;
        let v = self.ks.read();
        if let Some(l) = v.store.iri(&of, inv::USES_CODE_LIST) {
            return Some(l);
        }
        let value = v.store.subjects(inv::FIELD, &of).into_iter().find_map(|x| v.store.iri(&x, inv::DENOTES))?;
        v.store.iri(&value, skos::IN_SCHEME)
    }

    fn named_by(&self, e: &EntityInfo) -> Value {
        let index = self.resolver.get();
        let several = index.named(&normalize(&e.label)).filter(|o| o.label == e.label && o.schemes.iter().any(|s| e.schemes.contains(s))).count() > 1;
        if several { Value::Iri(e.iri.clone()) } else { Value::Label(e.label.clone()) }
    }

    pub(crate) fn entity_questions_for(&self, e: &EntityInfo, held: &[Held], beyond: &[Held], related: &[Related]) -> Vec<Question> {
        let (name, by) = (&e.label, self.named_by(e));
        let mut out: Vec<Question> = vec![];
        for h in held.iter().filter(|h| h.record).take(6) {
            out.push(sql(format!("{name} in {} ({})", h.table_title, h.source_title), rows_with(h, &by, 100), vec![h.table.clone()]));
        }
        for h in held.iter().filter(|h| !h.record).take(8) {
            let said = invariant_semantic::things::words(&h.column).join(" ");
            out.push(sql(format!("{} where {} is {name}", h.table_title, if said.is_empty() { &h.column } else { &said }), rows_with(h, &by, 100), vec![h.table.clone()]));
        }
        for h in beyond.iter().take(6) {
            let Some(w) = &h.way else { continue };
            let title = if w.record { format!("{} of {name}", h.table_title) } else { format!("{} by way of {}, for {name}", h.table_title, w.title) };
            out.push(sql(title, rows_with(h, &by, 100), vec![h.table.clone(), w.table.clone()]));
        }
        let around: Vec<&Held> = held.iter().filter(|h| !h.record).chain(beyond).take(12).collect();
        if around.len() > 1 {
            let parts: Vec<String> = around
                .iter()
                .map(|h| format!("SELECT {} AS rows_of, {} AS over, COUNT(*) AS number_of_rows\n{}", text(&h.table_title), text(h.way.as_ref().map_or(&h.column, |w| &w.title)), where_(h, &by)))
                .collect();
            out.push(sql(
                format!("How many rows belong to {name}"),
                parts.join("\nUNION ALL\n"),
                around.iter().flat_map(|h| [Some(&h.table), h.way.as_ref().map(|w| &w.table)]).flatten().cloned().collect::<BTreeSet<_>>().into_iter().collect(),
            ));
        }
        if held.len() > 1 {
            let parts: Vec<String> = held
                .iter()
                .take(12)
                .map(|h| {
                    format!(
                        "SELECT {} AS found_in, CAST({} AS VARCHAR) AS written_as, COUNT(*) AS number_of_rows\nFROM {}\nWHERE {}\nGROUP BY {}",
                        text(&format!("{}.{}", h.table, h.column)),
                        quoted(&h.column),
                        from(h),
                        is(&quoted(&h.column), &by),
                        quoted(&h.column)
                    )
                })
                .collect();
            out.push(sql(format!("How every table writes {name}"), parts.join("\nUNION ALL\n"), held.iter().take(12).map(|h| h.table.clone()).collect::<BTreeSet<_>>().into_iter().collect()));
        }
        for r in related.iter().filter(|r| r.incoming && r.total > 0).take(6) {
            let Some(to) = &r.to else { continue };
            out.push(sparql(
                format!("{} whose {} is {name}", to.title, inside(&r.title)),
                format!("SELECT DISTINCT ?name ?entity WHERE {{\n  ?entity <{}> <{}> ;\n    skos:inScheme <{}> ;\n    skos:prefLabel ?name .\n}}\nORDER BY ?name", r.property, e.iri, to.list),
            ));
        }
        out
    }

    /// What can be asked about all entities of a type or list.
    pub fn list_questions(&self, list: &str) -> Vec<Question> {
        let Some(kind) = self.kinds_by_list().remove(list) else { return vec![] };
        let (title, lower) = (kind.title.clone(), inside(&kind.title));
        let mut out = vec![
            sparql(format!("All {lower}"), format!("SELECT DISTINCT ?name ?entity WHERE {{\n  ?entity skos:inScheme <{list}> ;\n    skos:prefLabel ?name .\n}}\nORDER BY ?name\nLIMIT 1000")),
            sparql(
                format!("{title} that several columns name"),
                format!(
                    "SELECT ?name (COUNT(DISTINCT ?column) AS ?columns) ?entity WHERE {{\n  ?value inv:denotes ?entry ;\n    inv:field ?column .\n  ?entry skos:inScheme <{list}> ;\n    skos:prefLabel ?name .\n  BIND(?entry AS ?entity)\n}}\nGROUP BY ?entity ?name\nHAVING(COUNT(DISTINCT ?column) > 1)\nORDER BY DESC(?columns) ?name\nLIMIT 100"
                ),
            ),
        ];
        for r in self.relationship_types().into_iter().filter(|r| r.published > 0) {
            if r.from_list == list {
                out.push(sparql(format!("{title} by {}", inside(&r.title)), format!("SELECT ?{v} (COUNT(DISTINCT ?entity) AS ?number) WHERE {{\n  ?entity skos:inScheme <{list}> ;\n    <{}> ?other .\n  ?other skos:prefLabel ?{v} .\n  FILTER(LANG(?{v}) IN (\"\", \"en\"))\n}}\nGROUP BY ?{v}\nORDER BY DESC(?number)", r.iri, v = variable(&r.title))));
            }
        }
        for t in self.entity_types().into_iter().filter(|t| t.list == list) {
            for l in t.on().filter_map(|l| table_ref_from_iri(&self.ks.iris, &l.table)).take(4) {
                out.push(sql(format!("{title} in {}", l.sql_name()), format!("SELECT *\nFROM {}\nLIMIT 100", table_sql(&l)), vec![l.sql_name()]));
            }
        }
        out
    }

    /// What can be asked about one kind of relationship.
    pub fn relationship_questions(&self, iri: &str) -> Vec<Question> {
        let Some(r) = self.relationship_types().into_iter().find(|r| r.iri == iri && r.published > 0) else { return vec![] };
        let (a, b) = (variable(&r.from_title), format!("{}_", variable(&r.title)));
        let mut out = vec![sparql(
            format!("{} with their {}", r.from_title, inside(&r.title)),
            format!(
                "SELECT DISTINCT ?{a} ?{b} WHERE {{\n  ?x <{iri}> ?y ;\n    skos:inScheme <{}> ;\n    skos:prefLabel ?{a} .\n  ?y skos:prefLabel ?{b} .\n}}\nORDER BY ?{a}\nLIMIT 1000",
                r.from_list
            ),
        )];
        for c in r.columns.iter().filter_map(|o| column_ref_from_iri(&self.ks.iris, &o.column)).take(4) {
            out.push(sql(
                format!("Rows of {} by {}", c.table.table, inside(&r.title)),
                format!(
                    "SELECT LABEL({0}) AS {1}, COUNT(*) AS number_of_rows\nFROM {2}\nGROUP BY ALL\nORDER BY number_of_rows DESC",
                    quoted(&c.column),
                    quoted(&inside(&r.title)),
                    table_sql(&c.table)
                ),
                vec![c.table.sql_name()],
            ));
        }
        out
    }

    /// What a table can be asked: its columns, what they mean and what is known about that.
    pub fn question_parts(&self, table: &str, all_of_it: bool) -> Result<Parts> {
        let t = self.table_by_iri(table).ok_or_else(|| anyhow!("this table is not connected"))?;
        let kinds = self.kinds_by_list();
        let documentation = self.documentation();
        let title = |iri: &str| documentation.rows.iter().find(|r| r.iri == iri).map(|r| r.title.clone()).filter(|t| !t.trim().is_empty());
        let all: std::collections::HashSet<String> = t.columns.iter().map(|c| self.ks.iris.column(&t.column_ref(&c.name)).into_string()).collect();
        let hidden = if all_of_it { Default::default() } else { self.protected(&all) };
        let relations = self.relationship_types();
        let columns = t
            .columns
            .iter()
            .filter(|c| !c.is_measure())
            .filter_map(|c| {
                let iri = self.ks.iris.column(&t.column_ref(&c.name)).into_string();
                if hidden.contains(&iri) {
                    return None;
                }
                let list = self.list_of_column(&iri);
                let mut knows = vec![];
                if let Some(l) = &list {
                    knows.extend(relations.iter().filter(|r| r.from_list == *l && r.published > 0).map(|r| (r.iri.clone(), r.title.clone(), "your graph".to_string())));
                    knows.dedup_by(|a, b| a.0 == b.0);
                    knows.extend(self.linked_facts(l).facts.into_iter().map(|f| (f.property, invariant_semantic::glossary::capital(&f.label), "linked knowledge".to_string())));
                }
                let kind = c.data_type.to_lowercase();
                let number = ["int", "decimal", "numeric", "double", "float", "real", "number", "bigint"].iter().any(|k| kind.contains(k));
                Some(Part {
                    title: title(&iri).unwrap_or_else(|| c.name.clone()),
                    name: c.name.clone(),
                    number,
                    list_title: list.as_ref().and_then(|l| kinds.get(l)).map(|k| k.title.clone()),
                    list,
                    knows,
                    iri,
                })
            })
            .collect();
        let metrics = self.pages().iter().filter_map(|p| p.metric.as_ref()).filter(|m| m.broken.is_none() && m.base.iri == table).map(|m| m.name.clone()).collect();
        Ok(Parts { table: table.into(), title: title(table).unwrap_or_else(|| t.table.table.clone()), columns, metrics })
    }

    /// Writes the query for a question in parts. It is checked, but not run.
    pub fn write_question(&self, w: &Want) -> Result<String> {
        let t = self.table_by_iri(&w.table).ok_or_else(|| anyhow!("this table is not connected"))?;
        let index = self.resolver.get();
        let name = |iri: &str| -> Result<String> {
            let c = column_ref_from_iri(&self.ks.iris, iri).filter(|c| c.table == t.table).ok_or_else(|| anyhow!("{iri} is no column of this table"))?;
            t.columns.iter().find(|x| x.name == c.column).map(|c| c.name.clone()).ok_or_else(|| anyhow!("{} is no column of this table", c.column))
        };
        let mut taken: BTreeSet<String> = t.columns.iter().map(|c| c.name.to_lowercase()).collect();
        let mut wheres = vec![];
        for o in &w.only {
            let column = name(&o.column)?;
            if o.entities.is_empty() {
                continue;
            }
            if self.meaning_column(&o.column).is_none() && self.list_of_column(&o.column).is_none() {
                bail!("nothing says yet what the values of {column} mean");
            }
            let mut labels = vec![];
            let mut iris = vec![];
            for e in &o.entities {
                let e = index.entity(e).ok_or_else(|| anyhow!("{e} is no entity"))?;
                match self.named_by(e) {
                    Value::Label(l) => labels.push(l),
                    Value::Iri(i) => iris.push(i),
                }
            }
            // One way of writing for all of them.
            let (f, all) = if iris.is_empty() { ("LABEL", labels) } else { ("ENTITY", o.entities.clone()) };
            wheres.push(match &all[..] {
                [one] => format!("{f}(t.{}) = {}", quoted(&column), text(one)),
                _ => format!("{f}(t.{}) IN ({})", quoted(&column), all.iter().map(|a| text(a)).collect::<Vec<_>>().join(", ")),
            });
        }
        let (mut joins, mut added) = (vec![], vec![]);
        let parts = if w.add.is_empty() { vec![] } else { self.question_parts(&w.table, true)?.columns };
        for (n, a) in w.add.iter().enumerate() {
            let column = name(&a.column)?;
            let of = self.meaning_column(&a.column).ok_or_else(|| anyhow!("nothing says yet what the values of {column} mean"))?;
            let knows = parts
                .iter()
                .find(|c| c.iri == a.column)
                .into_iter()
                .flat_map(|c| c.knows.clone())
                .find(|k| k.0 == a.property)
                .ok_or_else(|| anyhow!("nothing is known about {column} by that name"))?;
            let mut alias = variable(&knows.1);
            while !taken.insert(alias.clone()) {
                alias.push('_')
            }
            // One row for each value, whatever the graph says.
            let (own, item) = if knows.2 == "your graph" { ("", "?entry") } else { ("\n    GRAPH ?l { ?entry skos:exactMatch ?item }", "?item") };
            joins.push(format!("LEFT JOIN SPARQL_TABLE('\n  SELECT ?value (SAMPLE(?known) AS ?x) WHERE {{\n    GRAPH ?m {{ ?v inv:field <{of}> ; inv:value ?value ; inv:denotes ?entry }}{own}\n    GRAPH ?g {{ {item} <{}> ?said }}\n    OPTIONAL {{ GRAPH ?n {{ ?said skos:prefLabel|rdfs:label ?name FILTER(LANG(?name) IN (\"\", \"en\")) }} }}\n    BIND(COALESCE(?name, ?said) AS ?known)\n  }} GROUP BY ?value') k{n} ON k{n}.value = CAST(t.{} AS VARCHAR)", a.property, quoted(&column)));
            added.push((format!("k{n}.x"), alias));
        }
        let mut by = vec![];
        for b in &w.by {
            let column = name(b)?;
            by.push(if self.meaning_column(b).is_some() { format!("LABEL(t.{0}) AS {0}", quoted(&column)) } else { format!("t.{}", quoted(&column)) });
        }
        let from = table_sql(&t.table);
        let tail =
            format!("FROM {from} t{}{}", joins.iter().map(|j| format!("\n{j}")).collect::<String>(), if wheres.is_empty() { String::new() } else { format!("\nWHERE {}", wheres.join("\n  AND ")) });
        let Some(measure) = w.measure.as_deref().filter(|m| !m.is_empty()) else {
            if !by.is_empty() {
                bail!("choose what to count or add up");
            }
            let more: String = added.iter().map(|(x, n)| format!(", {x} AS {}", quoted(n))).collect();
            return Ok(format!("SELECT t.*{more}\n{tail}\nLIMIT 100"));
        };
        let (said, title) = match measure.split_once(':') {
            None if measure == "count" => ("COUNT(*)".to_string(), "number_of_rows".to_string()),
            Some((f @ ("sum" | "average"), c)) => {
                let c = t.columns.iter().find(|x| x.name == c || self.ks.iris.column(&t.column_ref(&x.name)).as_str() == c).ok_or_else(|| anyhow!("{c} is no column of this table"))?;
                (format!("{}(t.{})", if f == "sum" { "SUM" } else { "AVG" }, quoted(&c.name)), format!("{f}_{}", variable(&c.name)))
            }
            Some(("metric", m)) if m.chars().all(|c| c.is_alphanumeric() || c == '_') => (format!("METRIC({m})"), m.to_string()),
            _ => bail!("{measure} is no way to count"),
        };
        by.extend(added.iter().map(|(x, n)| format!("{x} AS {}", quoted(n))));
        let group = if by.is_empty() { "" } else { "\nGROUP BY ALL" };
        let order = if by.is_empty() { String::new() } else { format!("\nORDER BY {} DESC", quoted(&title)) };
        Ok(format!("SELECT {}{said} AS {}\n{tail}{group}{order}", by.iter().map(|b| format!("{b}, ")).collect::<String>(), quoted(&title)))
    }
}

/// A name that both languages accept without quotes.
fn variable(s: &str) -> String {
    let v: String = normalize(s).chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let v = v.trim_matches('_').to_string();
    if v.is_empty() || v.starts_with(|c: char| c.is_ascii_digit()) { format!("x{v}") } else { v }
}
