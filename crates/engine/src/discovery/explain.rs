//! What an answer rests on: the tables it read, which values it counted as the same thing, the
//! knowledge that was used, and what nobody has explained yet.
//!
//! It is worked out from the plan of the query. No source is asked.

use crate::app::App;
use anyhow::Result;
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, inv};
use invariant_query::hybrid::{HybridEngine, Params};
use invariant_query::plan::Seen;
use invariant_query::sources::SourceConfig;
use invariant_semantic::mapping;
use invariant_semantic::rules::label_of;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Debug, Default, Serialize)]
pub struct Basis {
    pub tables: Vec<TableRead>,
    pub views: Vec<String>,
    pub metrics: Vec<Knowledge>,
    /// Conditions, with every way of writing that counts.
    pub included: Vec<Included>,
    /// Lists with which columns were read.
    pub lists: Vec<ListUsed>,
    pub joins: Vec<JoinUsed>,
    /// The graph was asked as well.
    pub graph: bool,
    /// The state of the knowledge. The tables are read as they are now.
    pub revision: u64,
    pub published_at: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TableRead {
    pub iri: String,
    pub name: String,
    pub title: String,
    pub source: String,
    /// Rows are read from the source for every answer.
    pub live: bool,
    /// When its columns were last looked at.
    pub structure_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Knowledge {
    pub iri: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Included {
    pub column: String,
    /// What is meant, and the values that say it.
    pub meanings: Vec<(Knowledge, Vec<String>)>,
    /// Values that nothing says anything about.
    pub plain: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ListUsed {
    pub column: String,
    pub column_iri: String,
    pub list: Option<Knowledge>,
    pub known: usize,
    /// Values that were seen and that nobody has explained. Their rows have no name.
    pub unresolved: usize,
    pub examples: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct JoinUsed {
    pub from: String,
    pub to: String,
    /// The graph says that they belong together.
    pub known: bool,
}

impl App {
    /// What the answer to a query rests on, for somebody who reads with this engine.
    pub async fn basis(&self, engine: &HybridEngine, language: &str, query: &str, params: &Params) -> Result<Basis> {
        let mut seen = Seen::default();
        if language == "sparql" {
            seen.graph = true;
            let mut all = engine.check_sparql(query, params).await?;
            all.extend(invariant_query::hybrid::sql_tables_in(query)?);
            for sql in all {
                engine.seen(&sql, params, &mut seen).await?;
            }
        } else {
            engine.seen(query, params, &mut seen).await?;
        }
        let titles = self.table_titles();
        let configs: HashMap<String, SourceConfig> = self.source_configs().into_iter().map(|c| (c.id.clone(), c)).collect();
        let at: HashMap<String, Option<String>> = self.source_status().into_iter().map(|s| (s.config.id, s.discovered_at)).collect();
        let kinds = self.kinds_by_list();
        let iris = &self.ks.iris;
        let revision = self.ks.head();
        let lists: HashMap<String, Option<String>> = seen.read.iter().map(|c| (c.clone(), self.list_of_column(c))).collect();
        let pages = self.pages();
        let v = self.ks.read();
        let knowledge = |iri: String| Knowledge { title: kinds.get(&iri).map_or_else(|| label_of(v.store, &iri), |k| k.title.clone()), iri };
        let shown = |c: &ColumnRef| format!("{}.{}", c.table.table, c.column);
        let tables = seen
            .tables
            .iter()
            .map(|t| {
                let iri = iris.table(t).into_string();
                TableRead {
                    title: titles.get(&iri).cloned().unwrap_or_else(|| t.table.clone()),
                    name: t.sql_name(),
                    source: configs.get(&t.source).map_or_else(|| t.source.clone(), |c| c.title.clone()),
                    live: true,
                    structure_at: at.get(&t.source).cloned().flatten(),
                    iri,
                }
            })
            .collect();
        let included: Vec<Included> = seen
            .values
            .iter()
            .filter_map(|(c, values)| {
                let known: HashMap<String, String> = invariant_query::labels::read_as(v.store, iris.column(c).as_str()).into_iter().collect();
                let mut meanings: BTreeMap<Knowledge, Vec<String>> = BTreeMap::new();
                let mut plain = vec![];
                for value in values {
                    match known.get(value) {
                        Some(e) => meanings.entry(knowledge(e.clone())).or_default().push(value.clone()),
                        None => plain.push(value.clone()),
                    }
                }
                (!values.is_empty()).then(|| Included {
                    column: shown(c),
                    meanings: meanings
                        .into_iter()
                        .take(50)
                        .map(|(k, mut v)| {
                            v.truncate(50);
                            (k, v)
                        })
                        .collect(),
                    plain: plain.into_iter().take(50).collect(),
                })
            })
            .collect();
        let lists = seen
            .read
            .iter()
            .filter_map(|iri| {
                let c = invariant_semantic::semantics::column_ref_from_iri(iris, iri)?;
                let known = invariant_query::labels::read_as(v.store, iri).len();
                let mut open: Vec<String> = v.store.subjects(inv::FIELD, iri).into_iter().filter(|x| v.store.iri(x, inv::DENOTES).is_none()).filter_map(|x| v.store.text(&x, inv::VALUE)).collect();
                open.sort();
                open.dedup();
                Some(ListUsed {
                    column: shown(&c),
                    column_iri: iri.clone(),
                    list: lists.get(iri).cloned().flatten().map(knowledge),
                    known,
                    unresolved: open.len(),
                    examples: open.into_iter().take(8).collect(),
                })
            })
            .collect();
        let joins = seen
            .joins
            .iter()
            .filter(|(a, b)| a != b)
            .map(|(a, b)| {
                let (x, y) = (iris.column(a).into_string(), iris.column(b).into_string());
                let points = |x: &str, y: &str| mapping::targets(v.store, x).iter().any(|k| k == y);
                let to = |x: &str| mapping::targets(v.store, x).into_iter().chain(v.store.iri(x, inv::USES_CODE_LIST)).collect::<BTreeSet<_>>();
                JoinUsed { from: shown(a), to: shown(b), known: points(&x, &y) || points(&y, &x) || !to(&x).is_disjoint(&to(&y)) }
            })
            .collect();
        let low = query.to_ascii_lowercase();
        let metrics = pages
            .iter()
            .filter_map(|p| p.metric.as_ref())
            .filter(|m| low.contains(&format!("metric({})", m.name.to_ascii_lowercase())))
            .map(|m| Knowledge { title: m.name.clone(), iri: m.iri.clone() })
            .collect();
        let views = seen.views.into_iter().collect();
        let published_at = self.ks.revisions().last().map(|r| r.created_at.clone());
        let graph = seen.graph || !seen.read.is_empty() || included.iter().any(|i| !i.meanings.is_empty());
        Ok(Basis { tables, views, metrics, included, lists, joins, graph, revision, published_at })
    }
}
