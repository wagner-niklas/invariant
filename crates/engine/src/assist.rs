//! Help while a query is written, without a model: what can be queried, examples from what is
//! connected, a check that reads no rows, and hints about answers that would surprise.

use crate::app::App;
use anyhow::{Result, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{TableRef, enc, inv};
use invariant_query::hybrid::Params;
use invariant_query::labels::{is_measured, read_as};
use invariant_query::tables::prefixes;
use invariant_query::terms::Terms;
use invariant_query::writing::{Known, Problem, UNFINISHED, ident, params_of, table_sql};
use invariant_semantic::mapping;
use invariant_semantic::oxigraph::model::Term;
use invariant_semantic::rules::label_of;
use invariant_semantic::semantics::column_ref_from_iri;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize)]
pub struct NamedColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub data_type: String,
    /// The IRI of the column when its values have a dictionary, so `LABEL` and `ENTITY` read
    /// what they mean.
    pub values: Option<String>,
    /// A measure of a metric view, read with `MEASURE`.
    pub measure: bool,
    /// The table and column it refers to.
    pub to: Option<(String, String)>,
}

/// A table or view with every way to write it.
#[derive(Clone, Debug, Serialize)]
pub struct NamedTable {
    pub iri: String,
    pub name: String,
    pub view: bool,
    /// Where it is: the source and schema.
    pub place: String,
    /// The full name in SQL, and the shortest one that is not taken twice.
    pub sql: String,
    pub short: String,
    pub prefix: String,
    /// A metric view: its measures need groups, which SPARQL has not.
    pub measured: bool,
}

/// The columns of a table, or some of them.
#[derive(Clone, Debug, Serialize)]
pub struct NamedColumns {
    pub iri: String,
    pub columns: Vec<NamedColumn>,
    /// Tables that refer to this one: the table, its column and the column here.
    pub used_by: Vec<(String, String, String)>,
}

/// The most tables a search for a column, or the list of tables that refer to one, gives.
const FOUND: usize = 80;

#[derive(Clone, Debug, Serialize)]
pub struct NamedMetric {
    pub name: String,
    pub title: String,
    pub query: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Example {
    pub title: String,
    pub query: String,
}

#[derive(Debug, Serialize)]
pub struct Vocabulary {
    pub revision: u64,
    pub tables: Vec<NamedTable>,
    pub metrics: Vec<NamedMetric>,
    pub prefixes: Vec<(String, String)>,
    pub terms: Arc<Terms>,
}

/// What a query would do, found out without reading a row.
#[derive(Debug, Default, Serialize)]
pub struct Checked {
    pub problem: Option<Problem>,
    pub notes: Vec<Problem>,
    /// Names written `$name`, which need a value.
    pub params: Vec<String>,
    pub columns: Vec<(String, String)>,
}

impl App {
    /// Every table and view with its names, without the columns: there can be thousands.
    fn names(&self) -> Vec<(Known, NamedTable)> {
        let known = self.engine.known();
        let unique = |ways: fn(&Known) -> Vec<String>| {
            let mut taken: HashMap<String, usize> = HashMap::new();
            known.iter().flat_map(ways).for_each(|w| *taken.entry(w.to_lowercase()).or_default() += 1);
            move |k: &Known| ways(k).into_iter().find(|w| taken[&w.to_lowercase()] == 1).unwrap_or_else(|| ways(k).pop().unwrap_or_default())
        };
        let short = unique(|k| match k {
            Known::Table(t) => vec![ident(&t.table), format!("{}.{}", ident(&t.schema), ident(&t.table)), table_sql(t)],
            Known::View(v) => vec![ident(v), k.sql()],
        });
        let prefix = unique(prefixes);
        let measured: HashSet<TableRef> = self.metas.read().values().flat_map(|m| &m.tables).filter(|t| is_measured(t)).map(|t| t.table.clone()).collect();
        let mut tables: Vec<(Known, NamedTable)> = known
            .iter()
            .map(|k| {
                let (view, place, measured) = match k {
                    Known::Table(t) => (false, format!("{}.{}", t.source, t.schema), measured.contains(t)),
                    Known::View(_) => (true, "views".into(), false),
                };
                (k.clone(), NamedTable { iri: self.engine.known_iri(k), name: k.name().into(), view, place, sql: k.sql(), short: short(k), prefix: prefix(k), measured })
            })
            .collect();
        tables.sort_by(|(_, a), (_, b)| (b.view, &a.place, &a.name).cmp(&(a.view, &b.place, &b.name)));
        tables
    }

    /// The columns of these tables, in their order.
    fn columns_named(&self, names: &[(Known, NamedTable)], of: &[&Known]) -> Vec<Vec<NamedColumn>> {
        let short: HashMap<&str, &str> = names.iter().map(|(_, t)| (t.iri.as_str(), t.short.as_str())).collect();
        let metas = self.tables_named(&of.iter().filter_map(|k| if let Known::Table(t) = k { Some(t.clone()) } else { None }).collect());
        let views: HashMap<String, _> = if of.iter().any(|k| matches!(k, Known::View(_))) { self.views().into_iter().map(|v| (v.name.clone(), v)).collect() } else { HashMap::new() };
        let v = self.ks.read();
        of.iter()
            .map(|k| {
                let columns: Vec<(String, String, bool)> = match k {
                    Known::Table(t) => metas.get(t).map(|m| m.columns.iter().map(|c| (c.name.clone(), c.data_type.clone(), c.is_measure())).collect()).unwrap_or_default(),
                    Known::View(v) => views.get(v).map(|v| v.columns.iter().map(|c| (c.name.clone(), c.data_type.clone(), false)).collect()).unwrap_or_default(),
                };
                columns
                    .into_iter()
                    .map(|(name, data_type, measure)| {
                        let iri = self.engine.column_iri(k, &name);
                        let to = mapping::targets(v.store, &iri).iter().find_map(|to| {
                            let to = column_ref_from_iri(&self.ks.iris, to)?;
                            Some((short.get(self.ks.iris.table(&to.table).as_str())?.to_string(), to.column))
                        });
                        NamedColumn { to, values: v.store.iri(&iri, inv::USES_CODE_LIST).map(|_| iri), measure, name, data_type }
                    })
                    .collect()
            })
            .collect()
    }

    /// Everything a query can name. The columns come table by table, from [`App::named_table`].
    pub fn vocabulary(&self) -> Vocabulary {
        Vocabulary {
            revision: self.ks.head(),
            metrics: self.named_metrics().collect(),
            prefixes: self.engine.sparql_prefixes(),
            terms: self.engine.terms(),
            tables: self.names().into_iter().map(|(_, t)| t).collect(),
        }
    }

    fn named_metrics(&self) -> impl Iterator<Item = NamedMetric> + use<> {
        self.metrics().into_iter().filter_map(|p| Some((p.title, p.metric?))).filter(|(_, m)| m.broken.is_none()).filter_map(|(title, m)| {
            let base = invariant_semantic::metrics::Calculation::parse(&m.sql).ok()?.base.iter().map(|p| ident(p)).collect::<Vec<_>>().join(".");
            Some(NamedMetric { query: format!("SELECT METRIC({})\nFROM {base}", m.name), name: m.name, title })
        })
    }

    /// The columns of a table or view, and the tables that refer to it.
    pub fn named_table(&self, iri: &str) -> Option<NamedColumns> {
        let names = self.names();
        let (known, _) = names.iter().find(|(_, t)| t.iri == iri)?;
        let columns = self.columns_named(&names, &[known]).pop()?;
        let used_by = match known {
            Known::Table(t) => {
                let short: HashMap<&str, &str> = names.iter().map(|(_, t)| (t.iri.as_str(), t.short.as_str())).collect();
                self.relations_of(t)
                    .into_iter()
                    .filter(|r| r.to.table == *t && r.from.table != *t)
                    .filter_map(|r| Some((short.get(self.ks.iris.table(&r.from.table).as_str())?.to_string(), r.from.column, r.to.column)))
                    .take(FOUND)
                    .collect()
            }
            Known::View(_) => vec![],
        };
        Some(NamedColumns { iri: iri.into(), columns, used_by })
    }

    /// Tables and views with a column of this name, and those columns.
    pub fn columns_like(&self, text: &str) -> Vec<NamedColumns> {
        let wanted = text.trim().to_lowercase();
        if wanted.is_empty() {
            return vec![];
        }
        let is = |name: &str| name.to_lowercase().contains(&wanted);
        let mut with: HashSet<TableRef> = HashSet::new();
        {
            let (configs, metas) = (self.configs.read(), self.metas.read());
            for m in metas.values() {
                let config = configs.iter().find(|c| c.id == m.id);
                with.extend(m.tables.iter().filter(|t| t.columns.iter().any(|c| is(&c.name) && config.is_none_or(|x| x.selects_column(&t.table, &c.name)))).take(FOUND).map(|t| t.table.clone()));
            }
        }
        let views: HashSet<String> = self.views().into_iter().filter(|v| v.columns.iter().any(|c| is(&c.name))).map(|v| v.name).collect();
        let names = self.names();
        let found: Vec<&(Known, NamedTable)> = names
            .iter()
            .filter(|(k, _)| match k {
                Known::Table(t) => with.contains(t),
                Known::View(v) => views.contains(v),
            })
            .take(FOUND)
            .collect();
        let columns = self.columns_named(&names, &found.iter().map(|(k, _)| k).collect::<Vec<_>>());
        found.into_iter().zip(columns).map(|((_, t), columns)| NamedColumns { iri: t.iri.clone(), columns: columns.into_iter().filter(|c| is(&c.name)).collect(), used_by: vec![] }).collect()
    }

    /// Queries about what is connected here. Each of them can run.
    pub async fn examples(&self) -> BTreeMap<&'static str, Vec<Example>> {
        struct Table<'a> {
            name: &'a str,
            short: &'a str,
            prefix: &'a str,
            columns: Vec<NamedColumn>,
        }
        fn table((_, t): &(Known, NamedTable), columns: Vec<NamedColumn>) -> Table<'_> {
            Table { name: &t.name, short: &t.short, prefix: &t.prefix, columns }
        }
        let names = self.names();
        // Enough tables to find something to show; no one waits for all of them to be looked at.
        let some: Vec<&(Known, NamedTable)> = names.iter().filter(|(_, t)| !t.measured).take(200).collect();
        let columns = self.columns_named(&names, &some.iter().map(|(k, _)| k).collect::<Vec<_>>());
        let tables: Vec<Table> = some.into_iter().zip(columns).filter(|(_, c)| !c.is_empty()).map(|(t, c)| table(t, c)).collect();
        let is = |c: &NamedColumn, words: &[&str]| words.iter().any(|w| c.data_type.to_lowercase().contains(w));
        let text = |c: &NamedColumn| is(c, &["char", "text", "string", "utf8"]);
        let amount = |c: &NamedColumn| is(c, &["decimal", "numeric", "double", "float", "real", "number"]) && !c.name.to_lowercase().ends_with("id");
        let words = |s: &str| {
            let mut out = String::new();
            let mut lower = false;
            for c in s.chars() {
                if c == '_' || c == '-' || c.is_uppercase() && lower {
                    out.push(' ');
                }
                lower = c.is_lowercase();
                if c != '_' && c != '-' {
                    out.extend(c.to_lowercase());
                }
            }
            out
        };
        let title = |s: &str| {
            let w = words(s);
            w.chars().take(1).flat_map(char::to_uppercase).chain(w.chars().skip(1)).collect::<String>()
        };
        let var = |s: &str| s.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect::<String>();
        let (mut sql, mut sparql): (Vec<Example>, Vec<Example>) = (vec![], vec![]);
        let add = |to: &mut Vec<Example>, title: String, query: String| to.push(Example { title, query });

        if let Some((t, c)) = tables.iter().find_map(|t| Some((t, t.columns.iter().find(|c| c.values.is_some() && c.to.is_none())?))) {
            let (n, col) = (var(&words(&c.name).replace(' ', "_")), ident(&c.name));
            add(
                &mut sql,
                format!("{} by {}", title(t.name), words(&c.name)),
                format!("-- A dot reads what a value means, so every spelling counts as one.\nSELECT {col}.label AS {n}, COUNT(*) AS total\nFROM {}\nGROUP BY ALL\nORDER BY total DESC", t.short),
            );
            add(
                &mut sparql,
                format!("{} by {}", title(t.name), words(&c.name)),
                format!(
                    "# {p}: is the table. Its value leads to the entry in the graph.\nSELECT ?name (COUNT(?row) AS ?total) WHERE {{\n  ?row {p}:{} ?{n} .\n  ?{n} skos:prefLabel ?name\n}}\nGROUP BY ?name\nORDER BY DESC(?total)",
                    enc(&c.name),
                    p = t.prefix
                ),
            );
        }
        if let Some(t) = tables.first() {
            let some: Vec<&NamedColumn> = t.columns.iter().take(5).collect();
            add(&mut sql, format!("Rows of {}", words(t.name)), format!("SELECT {}\nFROM {}\nLIMIT 100", some.iter().map(|c| ident(&c.name)).collect::<Vec<_>>().join(", "), t.short));
            add(
                &mut sparql,
                format!("Rows of {}", words(t.name)),
                format!(
                    "SELECT {} WHERE {{\n  ?row a {}:\n{}}}\nLIMIT 100",
                    some.iter().map(|c| format!("?{}", var(&c.name))).collect::<Vec<_>>().join(" "),
                    t.prefix,
                    some.iter().map(|c| format!("  OPTIONAL {{ ?row {}:{} ?{} }}\n", t.prefix, enc(&c.name), var(&c.name))).collect::<String>()
                ),
            );
        }
        for t in &tables {
            let Some((c, (other, key))) = t.columns.iter().find_map(|c| Some((c, c.to.as_ref()?))) else { continue };
            let Some(o) = names.iter().find(|(_, o)| o.short == *other && !o.measured) else { continue };
            let o = table(o, self.columns_named(&names, &[&o.0]).pop().unwrap_or_default());
            let Some(shown) = o.columns.iter().find(|c| text(c) && c.name != *key && c.name.to_lowercase().contains("name")).or_else(|| o.columns.iter().find(|c| text(c) && c.name != *key)) else {
                continue;
            };
            let n = var(&shown.name);
            add(
                &mut sql,
                format!("{} per {}", title(t.name), words(o.name)),
                format!(
                    "-- A dot goes on to the row that a column refers to.\nSELECT {}.{s}, COUNT(*) AS total\nFROM {}\nGROUP BY ALL\nORDER BY total DESC\nLIMIT 20",
                    ident(&c.name),
                    t.short,
                    s = ident(&shown.name)
                ),
            );
            add(
                &mut sparql,
                format!("{} per {}", title(t.name), words(o.name)),
                format!(
                    "# The relationship between the tables is followed like a path.\nSELECT ?{n} (COUNT(?row) AS ?total) WHERE {{\n  ?row {}:{}/{}:{} ?{n}\n}}\nGROUP BY ?{n}\nORDER BY DESC(?total)\nLIMIT 20",
                    t.prefix,
                    enc(&c.name),
                    o.prefix,
                    enc(&shown.name)
                ),
            );
            break;
        }
        if let Some((t, d)) = tables.iter().find_map(|t| Some((t, t.columns.iter().find(|c| is(c, &["date", "timestamp"]))?))) {
            let sum = t.columns.iter().find(|c| amount(c));
            let more = sum.map_or(String::new(), |c| format!(", SUM({}) AS {}", ident(&c.name), var(&words(&c.name).replace(' ', "_"))));
            add(
                &mut sql,
                format!("{} per month", title(t.name)),
                format!("SELECT DATE_TRUNC('month', {}) AS month, COUNT(*) AS total{more}\nFROM {}\nGROUP BY ALL\nORDER BY month", ident(&d.name), t.short),
            );
        }
        if let Some((t, c)) = tables.iter().find_map(|t| Some((t, t.columns.iter().find(|c| text(c) && !c.values.is_some())?))) {
            let p = var(&words(&c.name).replace(' ', "_"));
            add(
                &mut sql,
                format!("{} with a parameter", title(t.name)),
                format!("-- $name asks for a value below. It is never pasted into the query.\nSELECT *\nFROM {}\nWHERE {} = ${p}\nLIMIT 100", t.short, ident(&c.name)),
            );
        }
        for m in self.named_metrics().take(2) {
            add(&mut sql, m.title, m.query);
        }
        let schemes: Vec<String> = {
            let v = self.ks.read();
            v.store.quads_for_pattern(None, Some(inv::USES_CODE_LIST), None, None).flatten().filter_map(|q| if let Term::NamedNode(n) = q.object { Some(n.into_string()) } else { None }).collect()
        };
        if let Some(s) = schemes.iter().min() {
            let name = {
                let v = self.ks.read();
                label_of(v.store, s)
            };
            add(&mut sparql, format!("Entries of {name}"), format!("SELECT ?entry ?name WHERE {{\n  ?entry skos:inScheme <{s}> ;\n    skos:prefLabel ?name\n}}\nORDER BY ?name"));
        }
        add(&mut sparql, "What the graph holds".into(), "SELECT ?class (COUNT(?thing) AS ?total) WHERE {\n  ?thing a ?class\n}\nGROUP BY ?class\nORDER BY DESC(?total)".into());

        let (mut good_sql, mut good_sparql) = (vec![], vec![]);
        for e in sql {
            if self.check_query(&self.engine, "sql", &e.query, &Params::new()).await.is_ok_and(|c| c.problem.is_none()) {
                good_sql.push(e);
            }
        }
        for e in sparql {
            if self.check_query(&self.engine, "sparql", &e.query, &Params::new()).await.is_ok_and(|c| c.problem.is_none()) {
                good_sparql.push(e);
            }
        }
        BTreeMap::from([("sql", good_sql), ("sparql", good_sparql)])
    }

    /// Looks a query over while it is written. No rows are read.
    pub async fn check_query(&self, engine: &invariant_query::hybrid::HybridEngine, language: &str, text: &str, params: &Params) -> Result<Checked> {
        let mut out = Checked { params: params_of(language, text), ..Default::default() };
        if text.trim().is_empty() {
            return Ok(out);
        }
        // Looking a query over runs what `SPARQL_TABLE` holds. What asks elsewhere waits for the run.
        let upper = text.to_ascii_uppercase();
        if language == "sql" && upper.contains("SPARQL_TABLE") && upper.contains("SERVICE") {
            return Ok(out);
        }
        let result = match language {
            "sql" => engine.check(text, params).await.map(|c| out.columns = c),
            "sparql" => engine.check_sparql(text, params).await.map(|_| ()),
            other => bail!("unknown query language {other}"),
        };
        match result {
            Ok(()) => {}
            Err(e) => match e.downcast::<Problem>() {
                // The page asks for it.
                Ok(p) if p.message.contains("has no value yet") => {}
                // Still being written. Running it says so.
                Ok(p) if p.message.starts_with(UNFINISHED) => return Ok(out),
                Ok(p) => {
                    out.problem = Some(p);
                    return Ok(out);
                }
                Err(e) => {
                    out.problem = Some(Problem::new(format!("{e:#}")));
                    return Ok(out);
                }
            },
        }
        out.notes = if language == "sql" { engine.sql_notes(text) } else { engine.sparql_notes(text) };
        Ok(out)
    }

    /// Values of a column to complete: as they are, or what they mean.
    pub fn values_like(&self, column: &str, labels: bool, start: &str) -> Vec<String> {
        let v = self.ks.read();
        let wanted = start.to_lowercase();
        let mut all: Vec<String> = read_as(v.store, column).into_iter().map(|(raw, e)| if labels { label_of(v.store, &e) } else { raw }).filter(|x| x.to_lowercase().contains(&wanted)).collect();
        all.sort_by_key(|x| (!x.to_lowercase().starts_with(&wanted), x.to_lowercase()));
        all.dedup();
        all.truncate(50);
        all
    }
}
