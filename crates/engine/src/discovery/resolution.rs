//! Which records of a type are the same thing, and the one entity each of them becomes.
//!
//! The chosen tables are read when somebody asks for it. What [`invariant_core::identity`] is sure
//! about is put together, the rest is asked. People's answers are remembered by the keys of the
//! records, so a later run keeps them.
//!
//! What is published is one entity for each thing, also for one that is in a single record, so
//! that every number has a name: a `skos:Concept` like the entries of every other dictionary, with
//! a class. Each record's key denotes it. From then on `LABEL(KUNNR)` is the name of the customer
//! in SQL, a search for any of its spellings finds it, and an agent that asks for one gets the
//! keys of all systems.

use super::findings::number;
use super::{Decision, EntityType, Key, Listed};
use crate::app::App;
use crate::ask::table_sql;
use crate::waiting::{Finding, told};
use anyhow::{Context, Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::identity::{self, Decided, How, Ignore, Pair, Record, Strategy, names_nothing};
use invariant_core::vocab::{ColumnRef, Layer, TableRef, dct, inv, org, owl, rdf, rdfs, short_hash, skos};
use invariant_semantic::mapping;
use invariant_semantic::model::TableMeta;
use invariant_semantic::oxigraph::model::{Literal, NamedNode, NamedOrBlankNode, Quad, Term};
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::reference::graph_description;
use invariant_semantic::resolve::normalize;
use invariant_semantic::review::{Evidence, Proposal, ProposalKind, Status};
use invariant_semantic::semantics::{singular, title_case};
use invariant_semantic::store::Changeset;
use invariant_semantic::things::words;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const NOTHING_NEW: &str = "nothing changed since the last time";

/// Everything is published already.
pub(crate) fn nothing_new(e: &anyhow::Error) -> bool {
    e.to_string().contains(NOTHING_NEW)
}

/// A table of the last run.
#[derive(Clone, Debug)]
pub(crate) struct Read {
    pub table: TableRef,
    pub iri: String,
    pub key: String,
    /// Each row is one thing. Otherwise its rows are about things, and each value of the key is one.
    pub each: bool,
}

/// A column that names something else, with its value in each record that has one.
#[derive(Clone, Debug)]
pub(crate) struct Reference {
    pub table: usize,
    pub column: String,
    pub values: Vec<(usize, String)>,
}

/// The last run of a type.
#[derive(Clone)]
pub struct Found {
    at: String,
    pub(crate) strategy: Strategy,
    pub(crate) tables: Vec<Read>,
    pub(crate) records: Vec<Record>,
    /// What else a record is called, where its rows do not agree.
    also: Vec<(usize, String)>,
    pub(crate) of: Vec<usize>,
    open: Vec<Pair>,
    /// Why the records of a group are one.
    joined: Vec<Pair>,
    /// What people had decided by then. The same records with the same decisions are put
    /// together the same way.
    decided: Arc<Decided>,
    pub(crate) references: Arc<Vec<Reference>>,
    /// What could not be used, for the person who looks at it.
    notes: Vec<String>,
    /// Key columns of which only a part was read. What is missing there may still exist.
    partial: Arc<HashSet<String>>,
    /// The graph has it already.
    published: Arc<AtomicBool>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Shown {
    pub table: String,
    pub table_iri: String,
    pub key: String,
    pub name: String,
    /// What was compared, by the name of the property.
    pub traits: BTreeMap<String, String>,
}

/// One thing with its records.
#[derive(Clone, Debug, Serialize)]
pub struct Group {
    pub name: String,
    pub records: Vec<Shown>,
    pub systems: usize,
    pub because: Vec<Because>,
}

/// Why two records of a group are one, by their place in it.
#[derive(Clone, Debug, Serialize)]
pub struct Because {
    pub a: usize,
    pub b: usize,
    pub why: Arc<str>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Question {
    pub a: Shown,
    pub b: Shown,
    /// How many records are behind each of them.
    pub behind: (usize, usize),
    pub score: f64,
    pub why: Arc<str>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Counts {
    pub at: String,
    pub records: usize,
    pub entities: usize,
    /// Those with more than one record.
    pub several: usize,
    pub open: usize,
    /// The questions by their reason.
    pub kinds: BTreeMap<String, usize>,
    pub notes: Vec<String>,
    pub published: bool,
}

/// `leading zeros and case`
pub(crate) fn ignored(what: &[Ignore]) -> String {
    what.iter().map(|i| i.word()).collect::<Vec<_>>().join(" and ")
}

/// A title as the last part of an address: `Unit of measure` is `UnitOfMeasure`.
pub(crate) fn local_name(title: &str) -> String {
    words(title).iter().map(|w| title_case(w)).collect::<String>().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Says what the entries of a list are: each is a `City`. A list that has a class keeps it.
pub(crate) fn declare(iris: &invariant_core::vocab::Iris, cs: &mut Changeset, scheme: &NamedNode, class: Option<String>, one: &str, entries: &[NamedNode]) {
    let class = class.map_or_else(|| iris.ontology_term("entities", &local_name(one)), NamedNode::new_unchecked);
    let g = iris.graph(Layer::Entities, "shared");
    cs.add(scheme.clone(), inv::ENTITY_CLASS.into_owned(), class.clone(), &g);
    cs.add(class.clone(), rdf::TYPE.into_owned(), owl::CLASS.into_owned(), &g);
    cs.add(class.clone(), rdfs::LABEL.into_owned(), Literal::new_language_tagged_literal_unchecked(one, "en"), &g);
    entries.iter().for_each(|e| cs.add(e.clone(), rdf::TYPE.into_owned(), class.clone(), &g));
}

/// The class that all entities of a type have. A list that was published with a class of somebody
/// else's vocabulary keeps it.
pub(crate) fn class_of(app: &App, t: &EntityType) -> NamedNode {
    let iris = &app.ks.iris;
    let own = iris.ontology("entities").into_string();
    if let Some(c) = app.ks.read().store.iri(&t.list, inv::ENTITY_CLASS).filter(|c| !c.starts_with(&own)) {
        return NamedNode::new_unchecked(c);
    }
    let mut w = words(&t.title);
    if let Some(l) = w.last_mut() {
        *l = singular(l)
    }
    let name = local_name(&w.join(" "));
    iris.ontology_term("entities", &if name.is_empty() { t.slug.clone() } else { name })
}

/// An entity and one of its names.
pub(super) type Name = (String, String);
/// Up to which revision was looked, and whether the tables gave a name.
pub(super) type Given = (u64, HashMap<Name, bool>);

impl App {
    /// The columns of every row as text, and whether there were more rows than fit into the memory.
    pub(crate) async fn read_columns(&self, t: &TableRef, columns: &[Option<&String>]) -> Result<(Vec<Vec<String>>, bool)> {
        self.read_first(t, columns, None).await
    }

    pub(crate) async fn read_first(&self, t: &TableRef, columns: &[Option<&String>], first: Option<usize>) -> Result<(Vec<Vec<String>>, bool)> {
        self.ready(&t.source).await?;
        let quoted = |c: &str| format!("\"{}\"", c.replace('"', "\"\""));
        // A column that is not there is not asked for: a warehouse would be asked for nothing.
        let list = columns.iter().flatten().enumerate().map(|(i, c)| format!("CAST({} AS VARCHAR) AS c{i}", quoted(c))).collect::<Vec<_>>().join(", ");
        let (rows, cut) = self
            .engine
            .text_rows(&format!("SELECT {list} FROM {}{}", table_sql(t), first.map(|n| format!(" LIMIT {n}")).unwrap_or_default()))
            .await
            .with_context(|| format!("reading {}", t.sql_name()))?;
        if columns.iter().all(Option::is_some) {
            return Ok((rows, cut));
        }
        Ok((
            rows.into_iter()
                .map(|r| {
                    let mut r = r.into_iter();
                    columns.iter().map(|c| c.and_then(|_| r.next()).unwrap_or_default()).collect()
                })
                .collect(),
            cut,
        ))
    }

    /// The different values of a column that identifies things, each with what its rows call it: the
    /// name most of them have comes first.
    async fn read_identified(&self, t: &TableRef, key: &str, name: Option<&str>) -> Result<(Vec<(String, Vec<String>)>, bool)> {
        self.ready(&t.source).await?;
        let quoted = |c: &str| format!("\"{}\"", c.replace('"', "\"\""));
        let text = |c: &str| format!("CAST({} AS VARCHAR)", quoted(c));
        let sql = match name {
            // The inner query is one that a warehouse can answer itself.
            Some(n) => {
                format!("SELECT {}, {}, c FROM (SELECT {k}, {n}, COUNT(*) AS c FROM {} WHERE {k} IS NOT NULL GROUP BY {k}, {n}) AS x", text(key), text(n), table_sql(t), k = quoted(key), n = quoted(n))
            }
            None => format!("SELECT {} FROM (SELECT DISTINCT {} FROM {}) AS x", text(key), quoted(key), table_sql(t)),
        };
        let (rows, cut) = self.engine.text_rows(&sql).await.with_context(|| format!("reading {}", t.sql_name()))?;
        let mut all: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
        for row in rows {
            let count = row.get(2).and_then(|n| n.parse().ok()).unwrap_or(1);
            let mut row = row.into_iter();
            let (key, name) = (row.next().unwrap_or_default(), row.next().unwrap_or_default());
            if key.is_empty() {
                continue;
            }
            let names = all.entry(key).or_default();
            if !name.is_empty() {
                *names.entry(name).or_default() += count
            }
        }
        Ok((
            all.into_iter()
                .map(|(k, names)| {
                    let mut names: Vec<(String, u64)> = names.into_iter().collect();
                    names.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                    (k, names.into_iter().map(|n| n.0).collect())
                })
                .collect(),
            cut,
        ))
    }

    /// Whether a column is different in each row of its table.
    pub(crate) fn one_each(&self, meta: &TableMeta, column: &str) -> bool {
        meta.primary_key == [column] || self.facts().get(&meta.table.source).and_then(|f| f.get(self.ks.iris.column(&meta.column_ref(column)).as_str())).is_some_and(|f| f.key)
    }

    /// The columns that say something about a listed thing in words, besides its name.
    fn beside(&self, meta: &TableMeta, l: &Listed) -> Vec<String> {
        meta.columns
            .iter()
            .filter(|c| c.name != l.roles.key && (l.roles.names_in.is_some() || c.name != l.roles.name) && !c.is_measure())
            .filter(|c| self.fact(&meta.column_ref(&c.name)).is_some_and(|f| f.kind.as_deref() == Some("kind:words")))
            .map(|c| c.name.clone())
            .collect()
    }

    /// What people call a column, or its own name where nothing says it.
    fn title_of(&self, iri: &str, name: &str) -> String {
        let documentation = self.documentation();
        let row = documentation.rows.iter().find(|r| r.iri == iri);
        let said = row.into_iter().flat_map(|r| [r.title.as_str(), r.suggestion.as_ref().map_or("", |m| m.name.as_str())]).find(|t| !t.trim().is_empty());
        said.unwrap_or(name).to_string()
    }

    /// The names of things that are in a table of texts, in English where there are several, and
    /// whether not all of them were read.
    async fn read_texts(&self, l: &Listed) -> Result<Option<(HashMap<String, String>, bool)>> {
        let Some(n) = &l.roles.names_in else { return Ok(None) };
        let t = self.listed_table(&n.table)?;
        let (rows, cut) = self.read_columns(&t.table, &[Some(&n.key), Some(&l.roles.name), n.language.as_ref()]).await?;
        let mut used: HashMap<String, usize> = HashMap::new();
        rows.iter().for_each(|r| *used.entry(r[2].to_lowercase()).or_default() += 1);
        let rank = |language: &str| {
            let l = language.to_lowercase();
            (l == "e" || l.starts_with("en"), used.get(&l).copied().unwrap_or(0))
        };
        let mut out: HashMap<String, (String, String)> = HashMap::new();
        for mut r in rows {
            let (language, name, key) = (r.remove(2), r.remove(1), r.remove(0));
            if !key.is_empty() && !name.is_empty() && out.get(&key).is_none_or(|(l, _)| rank(&language) > rank(l)) {
                out.insert(key, (language, name));
            }
        }
        Ok(Some((out.into_iter().map(|(k, (_, n))| (k, n)).collect(), cut)))
    }

    /// Reads the tables of a type and compares their records.
    pub async fn find_entities(self: &Arc<Self>, slug: &str) -> Result<Counts> {
        let step = |s: String| self.discovery.progress.lock().step = s;
        let t = self.entity_type(slug)?;
        let wanted: Vec<&Listed> = t.on().collect();
        let (mut tables, mut records, mut notes, mut references): (Vec<Read>, Vec<Record>, Vec<String>, Vec<Reference>) = Default::default();
        let mut also: Vec<(usize, String)> = vec![];
        let mut partial: HashSet<String> = HashSet::new();
        let identifies: Vec<bool> = wanted.iter().map(|l| l.roles.identifies).collect();
        let mut read: Vec<usize> = vec![];
        let single = wanted.len() < 2;
        let facts: Vec<bool> = t.strategy.traits.values().map(|t| t.how == How::Fact).collect();
        let meanings = self.trait_lists(&t);
        let mut meant: HashMap<(usize, String), String> = HashMap::new();
        for (at, l) in wanted.into_iter().enumerate() {
            let meta = self.listed_table(&l.table)?;
            // What only some may read does not become a name that everybody sees.
            let iri = |c: &str| self.ks.iris.column(&meta.column_ref(c)).into_string();
            let (key, name) = self.key_and_name(l).ok_or_else(|| anyhow!("{} is not a table", l.table))?;
            let each = !l.roles.identifies || self.one_each(&meta, &l.roles.key);
            let pointing = if each { self.pointing_columns(&meta, &l.roles.key) } else { vec![] };
            let beside = if t.strategy.people || single { vec![] } else { self.beside(&meta, l) };
            let hidden = self.protected(&l.roles.traits.values().chain(&pointing).chain(&beside).map(|c| iri(c)).chain([key.clone(), name.clone()]).collect());
            if let Some(c) = [(&key, &l.roles.key), (&name, &l.roles.name)].into_iter().find(|c| hidden.contains(c.0)) {
                notes.push(format!("{} was left out: {} is marked as secret.", meta.table.sql_name(), c.1));
                continue;
            }
            let compared: Vec<Option<String>> = t.strategy.traits.keys().map(|k| l.roles.traits.get(k).filter(|c| !hidden.contains(&iri(c))).cloned()).collect();
            let pointing: Vec<String> = pointing.into_iter().filter(|c| !hidden.contains(&iri(c))).collect();
            // Another table can have in its names what this one says in words beside them.
            let beside: Vec<String> = beside.into_iter().filter(|c| !hidden.contains(&iri(c))).collect();
            let called_like_key = l.roles.name.is_empty() && self.fact(&meta.column_ref(&l.roles.key)).is_some_and(|f| f.kind.as_deref() == Some("kind:words"));
            step(format!("Reading {}", meta.table.sql_name()));
            if !each {
                let (all, cut) = self.read_identified(&meta.table, &l.roles.key, Some(l.roles.name.as_str()).filter(|n| !n.is_empty())).await?;
                if cut {
                    notes.push(format!("{} has more different values of {} than were read. {}.", meta.table.sql_name(), l.roles.key, invariant_query::limits::PART));
                    partial.insert(key.clone());
                }
                for (key, mut names) in all {
                    if names.is_empty() && called_like_key && !names_nothing(&key) {
                        names.push(key.clone());
                    }
                    let mut names = names.into_iter();
                    records.push(Record { table: tables.len(), key, name: names.next().unwrap_or_default(), traits: vec![String::new(); t.strategy.traits.len()], ..Default::default() });
                    also.extend(names.map(|n| (records.len() - 1, n)));
                }
                read.push(at);
                tables.push(Read { table: meta.table.clone(), iri: l.table.clone(), key: l.roles.key.clone(), each });
                continue;
            }
            let (names, short) = self.read_texts(l).await?.unzip();
            let columns: Vec<Option<&String>> = [Some(&l.roles.key), names.is_none().then_some(&l.roles.name).filter(|n| !n.is_empty())]
                .into_iter()
                .chain(compared.iter().map(Option::as_ref))
                .chain(beside.iter().map(Some))
                .chain(pointing.iter().map(Some))
                .collect();
            let (rows, cut) = self.read_columns(&meta.table, &columns).await?;
            if cut {
                notes.push(format!("{} has more records than were read. {}.", meta.table.sql_name(), invariant_query::limits::PART));
            } else if short == Some(true) {
                notes.push(format!("The table with the names of {} was not read to its end. {}.", meta.table.sql_name(), invariant_query::limits::PART));
            }
            if cut || short == Some(true) {
                partial.insert(key.clone());
            }
            let titles: Vec<Arc<str>> = beside.iter().map(|c| self.title_of(&iri(c), c).into()).collect();
            let mut seen = HashSet::new();
            let (n, before, mut nameless) = (tables.len(), records.len(), 0);
            let mut points: Vec<Reference> = pointing.iter().map(|c| Reference { table: n, column: c.clone(), values: vec![] }).collect();
            for r in rows {
                let mut r = r.into_iter();
                let (key, mut name) = (r.next().unwrap_or_default(), r.next().unwrap_or_default());
                if let Some(n) = &names {
                    name = n.get(&key).cloned().unwrap_or_default();
                }
                if name.is_empty() && called_like_key {
                    name = key.clone();
                }
                if names_nothing(&name) {
                    name.clear();
                }
                if key.is_empty() || name.is_empty() && !l.roles.identifies {
                    nameless += usize::from(!key.is_empty());
                    continue;
                }
                if !seen.insert(key.clone()) {
                    if l.roles.identifies {
                        continue;
                    }
                    records.truncate(before);
                    points.clear();
                    partial.insert(self.ks.iris.column(&meta.column_ref(&l.roles.key)).into_string());
                    notes.push(format!("{} was left out: {} is not different in each row.", meta.table.sql_name(), l.roles.key));
                    break;
                }
                let traits = meanings
                    .iter()
                    .enumerate()
                    .zip(&mut r)
                    .map(|((n, list), v)| match list {
                        // What says that there is none does not differ from anything.
                        _ if facts[n] && names_nothing(&v) => String::new(),
                        Some(l) if !v.is_empty() => meant.entry((n, v)).or_insert_with_key(|(_, v)| self.meant_in(l, v)).clone(),
                        _ => v,
                    })
                    .collect();
                let beside = titles.iter().cloned().zip(&mut r).filter(|(_, v)| !names_nothing(v)).collect();
                for (p, v) in points.iter_mut().zip(r).filter(|(_, v)| !v.is_empty()) {
                    p.values.push((records.len(), v));
                }
                records.push(Record { table: n, key, name, traits, beside, ..Default::default() });
            }
            if nameless > 0 {
                notes.push(format!("{nameless} rows of {} have no name and were left out.", meta.table.sql_name()));
            }
            references.extend(points);
            read.push(at);
            tables.push(Read { table: meta.table.clone(), iri: l.table.clone(), key: l.roles.key.clone(), each });
        }
        if records.is_empty() {
            bail!("{}", if notes.is_empty() { "the chosen tables are empty".to_string() } else { notes.join(" ") });
        }
        let keys: Vec<ColumnRef> = tables.iter().map(|t| ColumnRef::new(t.table.clone(), &t.key)).collect();
        let mut shared = self.shared_keys(&keys);
        // The columns that somebody said identify the things have one set of identifiers, with
        // every table that has the same numbers.
        let said: Vec<bool> = read.iter().map(|at| identifies[*at]).collect();
        let theirs: HashSet<usize> = shared.iter().zip(&said).filter(|(g, s)| **s && **g > 0).map(|x| *x.0).collect();
        shared.iter_mut().zip(&said).filter(|(g, s)| **s || theirs.contains(g)).for_each(|(g, _)| *g = usize::MAX);
        records.iter_mut().for_each(|r: &mut Record| (r.keys, r.said) = (shared[r.table], said[r.table]));
        // Two tables that were found to have the same numbers with and without zeros in front.
        let mut strategy = t.strategy.clone();
        {
            let v = self.ks.read();
            let iris: Vec<String> = keys.iter().map(|k| self.ks.iris.column(k).into_string()).collect();
            if !strategy.ignore.contains(&Ignore::LeadingZeros) && iris.iter().any(|k| mapping::padded_targets(v.store, k).iter().any(|to| iris.contains(to))) {
                strategy.ignore.push(Ignore::LeadingZeros);
            }
        }
        step(format!("Comparing {} records", records.len()));
        self.compare(
            slug,
            Found {
                at: String::new(),
                strategy,
                tables,
                records,
                also,
                of: vec![],
                open: vec![],
                joined: vec![],
                decided: Default::default(),
                references: Arc::new(references),
                notes,
                partial: Arc::new(partial),
                published: Default::default(),
            },
        )
        .await
    }

    /// Reads the columns that name something since a moment ago, for the records in memory: when
    /// these were read, nobody knew yet what such a column holds.
    pub(crate) async fn read_new_references(self: &Arc<Self>, with_paid: bool) -> Result<()> {
        for t in self.entity_types().into_iter().filter(|t| with_paid || !t.paid) {
            let Ok(f) = self.found(&t.slug) else { continue };
            let mut more = vec![];
            for (n, read) in f.tables.iter().enumerate().filter(|(_, r)| r.each) {
                let Ok(meta) = self.listed_table(&read.iri) else { continue };
                let iri = |c: &str| self.ks.iris.column(&meta.column_ref(c)).into_string();
                let new: Vec<String> = self.pointing_columns(&meta, &read.key).into_iter().filter(|c| !f.references.iter().any(|r| r.table == n && r.column == *c)).collect();
                let hidden = self.protected(&new.iter().map(|c| iri(c)).collect());
                let new: Vec<String> = new.into_iter().filter(|c| !hidden.contains(&iri(c))).collect();
                if new.is_empty() {
                    continue;
                }
                let at: HashMap<&str, usize> = f.records.iter().enumerate().filter(|(_, r)| r.table == n).map(|(i, r)| (r.key.as_str(), i)).collect();
                let columns: Vec<Option<&String>> = std::iter::once(&read.key).chain(&new).map(Some).collect();
                let mut points: Vec<Reference> = new.iter().map(|c| Reference { table: n, column: c.clone(), values: vec![] }).collect();
                let (rows, cut) = self.read_columns(&meta.table, &columns).await?;
                if cut {
                    self.log("discovery", format!("{} was read in part. {}", meta.table.sql_name(), invariant_query::limits::PART));
                }
                for r in rows {
                    let mut r = r.into_iter();
                    let Some(i) = r.next().and_then(|k| at.get(k.as_str()).copied()) else { continue };
                    for (p, v) in points.iter_mut().zip(r).filter(|(_, v)| !v.is_empty()) {
                        p.values.push((i, v));
                    }
                }
                more.extend(points);
            }
            if more.is_empty() {
                continue;
            }
            let mut all = self.discovery.found.lock();
            // Somebody may have compared them again meanwhile; those have the columns already.
            if let Some(now) = all.get_mut(&t.slug).filter(|now| now.at == f.at) {
                more.splice(0..0, f.references.iter().cloned());
                *now = Arc::new(Found { references: Arc::new(more), published: now.published.clone(), ..(*f).clone() });
            }
        }
        Ok(())
    }

    /// Which of these names came from the tables, and not from a person. The last revision that gave a
    /// name says so; where none does, it stays. An older revision is read once for each name.
    fn names_from_data(&self, names: HashSet<Name>, graph: &str) -> HashSet<Name> {
        if names.is_empty() {
            return names;
        }
        let mut given = self.discovery.given.lock();
        let (upto, known) = given.entry(graph.to_string()).or_default();
        let mut open: HashSet<Name> = names.iter().filter(|n| !known.contains_key(*n)).cloned().collect();
        let revisions = self.ks.revisions();
        let mut fresh: HashSet<Name> = HashSet::new();
        for r in revisions.iter().rev().filter(|r| r.graphs.iter().any(|g| g == graph)) {
            if open.is_empty() && r.number <= *upto {
                break;
            }
            let Ok(cs) = self.ks.read_changeset(r.number) else { break };
            let read = r.proposals.iter().any(|p| self.review.get(p).is_some_and(|p| p.kind == ProposalKind::Entities));
            for q in cs.added.iter().filter(|q| q.predicate == skos::PREF_LABEL || q.predicate == skos::ALT_LABEL) {
                let (NamedOrBlankNode::NamedNode(e), Term::Literal(l)) = (&q.subject, &q.object) else { continue };
                let name = (e.as_str().to_string(), l.value().to_string());
                let later = r.number > *upto && known.contains_key(&name) && fresh.insert(name.clone());
                if open.remove(&name) || later {
                    known.insert(name, read);
                }
            }
        }
        *upto = revisions.last().map_or(0, |r| r.number);
        names.into_iter().filter(|n| known.get(n) == Some(&true)).collect()
    }

    /// For each compared property the dictionary its values are read with: that of one of its columns,
    /// or the one that the search found to have them. `DE` and `Germany` are the same then. An identifier
    /// is compared as it is written, and nothing is read with the list that is made here: what is
    /// published would change what is found.
    fn trait_lists(&self, t: &EntityType) -> Vec<Option<String>> {
        let v = self.ks.read();
        t.strategy
            .traits
            .iter()
            .map(|(id, how)| {
                if how.how == How::Identifier {
                    return None;
                }
                let columns: Vec<ColumnRef> =
                    t.on().filter_map(|l| Some(ColumnRef::new(invariant_semantic::semantics::table_ref_from_iri(&self.ks.iris, &l.table)?, l.roles.traits.get(id)?))).collect();
                columns
                    .iter()
                    .filter_map(|c| v.store.iri(self.ks.iris.column(c).as_str(), inv::USES_CODE_LIST))
                    .chain(columns.iter().filter_map(|c| self.fact(c)?.list.map(|l| l.0)))
                    .find(|l| *l != t.list)
            })
            .collect()
    }

    /// The entry of a dictionary that a value means, or the value if it is none or several.
    fn meant_in(&self, list: &String, value: &str) -> String {
        let index = self.resolver.get();
        let found: BTreeSet<&str> = index.named(&normalize(value)).filter(|e| e.schemes.contains(list)).map(|e| e.iri.as_str()).collect();
        match found.into_iter().collect::<Vec<_>>()[..] {
            [one] => one.to_string(),
            _ => value.to_string(),
        }
    }

    async fn compare(&self, slug: &str, f: Found) -> Result<Counts> {
        let at: HashMap<Key, usize> = f.records.iter().enumerate().map(|(i, r)| ((f.tables[r.table].iri.clone(), r.key.clone()), i)).collect();
        let mut decided = Decided::default();
        for d in self.choices().decided {
            if let (Some(a), Some(b)) = (at.get(&d.a), at.get(&d.b)) {
                if d.same { &mut decided.same } else { &mut decided.different }.push((*a, *b));
            }
        }
        // What was published as one thing was reviewed as one.
        {
            let (v, list) = (self.ks.read(), self.ks.iris.code_list(slug));
            let mut first: HashMap<String, usize> = HashMap::new();
            for (i, r) in f.records.iter().enumerate() {
                let value = self.ks.iris.field_value(&ColumnRef::new(f.tables[r.table].table.clone(), &f.tables[r.table].key), &r.key);
                let Some(e) = v.store.iris(value.as_str(), inv::DENOTES).into_iter().find(|e| v.store.iris(e, skos::IN_SCHEME).iter().any(|s| s == list.as_str())) else { continue };
                match first.get(&e) {
                    Some(a) => decided.before.push((*a, i)),
                    None => {
                        first.insert(e, i);
                    }
                }
            }
        }
        let last = self.discovery.found.lock().get(slug).cloned();
        let f = tokio::task::spawn_blocking(move || {
            let at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            // Nothing that says who is who has changed, so neither has the answer.
            if let Some(l) = last.filter(|l| *l.decided == decided && l.strategy == f.strategy && l.records == f.records) {
                return Found { at, of: l.of.clone(), open: l.open.clone(), joined: l.joined.clone(), decided: l.decided.clone(), published: Default::default(), ..f };
            }
            let g = identity::group(&f.records, &f.strategy, &decided);
            Found { at, of: g.of, open: g.open, joined: g.joined, decided: Arc::new(decided), published: Default::default(), ..f }
        })
        .await?;
        self.discovery.found.lock().insert(slug.into(), Arc::new(f));
        self.discovery.chosen.fetch_add(1, Ordering::SeqCst);
        self.entity_counts(slug).ok_or_else(|| anyhow!("nothing was found"))
    }

    pub(crate) fn found(&self, slug: &str) -> Result<Arc<Found>> {
        self.discovery.found.lock().get(slug).cloned().ok_or_else(|| anyhow!("the records are not in memory; compare them again"))
    }

    /// What the last comparison found, if it is still in memory.
    pub fn entity_counts(&self, slug: &str) -> Option<Counts> {
        let f = self.discovery.found.lock().get(slug).cloned()?;
        let n = f.sizes();
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        f.open.iter().for_each(|p| *kinds.entry(p.why.to_string()).or_default() += 1);
        Some(Counts {
            at: f.at.clone(),
            records: f.records.len(),
            entities: n.len(),
            several: n.values().filter(|n| **n > 1).count(),
            open: f.open.len(),
            kinds,
            notes: f.notes.clone(),
            published: f.published.load(Ordering::Relaxed),
        })
    }

    /// Remembers what a person decided about pairs of records, and puts the groups together again.
    pub async fn decide_entities(&self, slug: &str, pairs: &[(Key, Key)], same: bool, by: &str) -> Result<Counts> {
        let f = self.found(slug)?;
        let one: HashSet<&str> = f.tables.iter().map(|t| t.iri.as_str()).collect();
        if let Some((a, _)) = pairs.iter().find(|(a, b)| a == b || !one.contains(a.0.as_str()) || !one.contains(b.0.as_str())) {
            bail!("{} is not a record of the last search", a.1);
        }
        self.choose(|c| {
            for (a, b) in pairs {
                c.decided.retain(|d| (&d.a, &d.b) != (a, b) && (&d.a, &d.b) != (b, a));
                c.decided.push(Decision { a: a.clone(), b: b.clone(), same, by: by.into() });
            }
        })?;
        let counts = self.compare(slug, (*f).clone()).await?;
        // The one that waits in Review says what is known now.
        if let Some(p) = self.review.find_key(&format!("entities:{slug}")).filter(|p| matches!(p.status, Status::Pending | Status::Approved)) {
            match self.propose_entities(slug, &p.proposed_by) {
                Err(e) if !nothing_new(&e) => return Err(e),
                _ => {}
            }
        }
        Ok(counts)
    }

    /// The same for all questions with one reason; `seen` is their number as the person saw it.
    pub async fn decide_entity_kind(&self, slug: &str, why: &str, seen: usize, same: bool, by: &str) -> Result<Counts> {
        let f = self.found(slug)?;
        let pairs: Vec<(Key, Key)> = f.open.iter().filter(|p| &*p.why == why).map(|p| (f.key(p.a), f.key(p.b))).collect();
        if pairs.is_empty() || pairs.len() != seen {
            bail!("the questions changed meanwhile; look again");
        }
        self.decide_entities(slug, &pairs, same, by).await
    }

    /// Takes a record out of the entity it was put to.
    pub async fn take_out(&self, slug: &str, record: &Key, by: &str) -> Result<Counts> {
        let f = self.found(slug)?;
        let at = (0..f.records.len()).find(|i| f.key(*i) == *record).ok_or_else(|| anyhow!("{} is not a record of the last search", record.1))?;
        let pairs: Vec<(Key, Key)> = (0..f.records.len()).filter(|i| *i != at && f.of[*i] == f.of[at]).map(|i| (record.clone(), f.key(i))).collect();
        if pairs.is_empty() {
            bail!("{} is the only record of its entity", record.1);
        }
        self.decide_entities(slug, &pairs, false, by).await
    }

    /// The pairs of records that only a person can decide, with the reason.
    pub(crate) fn open_pairs(&self, slug: &str) -> Result<Vec<(Key, Key, String)>> {
        let f = self.found(slug)?;
        Ok(f.open.iter().map(|p| (f.key(p.a), f.key(p.b), p.why.to_string())).collect())
    }

    fn shown(&self, f: &Found, i: usize) -> Shown {
        let r = &f.records[i];
        let label = |v: &String| if v.starts_with("http") { self.resolver.get().entity(v).map_or(v.clone(), |e| e.label.clone()) } else { v.clone() };
        Shown {
            table: f.tables[r.table].table.sql_name(),
            table_iri: f.tables[r.table].iri.clone(),
            key: r.key.clone(),
            name: r.name.clone(),
            traits: f.strategy.traits.values().zip(&r.traits).filter(|(_, v)| !v.is_empty()).map(|(t, v)| (t.name.clone(), label(v))).collect(),
        }
    }

    /// What is not sure, the likeliest first.
    pub fn entity_questions(&self, slug: &str, why: Option<&str>, offset: usize, limit: usize) -> Result<(Vec<Question>, usize)> {
        let f = self.found(slug)?;
        let open: Vec<&Pair> = f.open.iter().filter(|p| why.is_none_or(|w| &*p.why == w)).collect();
        let n = f.sizes();
        Ok((
            open.iter()
                .skip(offset)
                .take(limit)
                .map(|p| Question { a: self.shown(&f, p.a), b: self.shown(&f, p.b), behind: (n[&f.of[p.a]], n[&f.of[p.b]]), score: p.score, why: p.why.clone() })
                .collect(),
            open.len(),
        ))
    }

    /// The entities of the last search, those in the most systems first.
    pub fn entity_groups(&self, slug: &str, q: &str, several: bool, offset: usize, limit: usize) -> Result<(Vec<Group>, usize)> {
        let f = self.found(slug)?;
        let q = q.trim().to_lowercase();
        let systems = |g: &[usize]| g.iter().map(|i| f.records[*i].table).collect::<HashSet<_>>().len();
        let mut all: Vec<(Vec<usize>, usize)> = f
            .groups()
            .into_values()
            .filter(|g| {
                (!several || g.len() > 1)
                    && (q.is_empty()
                        || g.iter().any(|i| {
                            let r = &f.records[*i];
                            r.name.to_lowercase().contains(&q) || r.key.to_lowercase().contains(&q) || r.traits.iter().any(|t| t.to_lowercase() == q)
                        }))
            })
            .map(|g| {
                let s = systems(&g);
                (g, s)
            })
            .collect();
        all.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.len().cmp(&a.0.len())).then(a.0[0].cmp(&b.0[0])));
        let total = all.len();
        let page: Vec<(Vec<usize>, usize)> = all.into_iter().skip(offset).take(limit).collect();
        let mut because: HashMap<usize, Vec<&Pair>> = page.iter().map(|(g, _)| (f.of[g[0]], vec![])).collect();
        f.joined.iter().for_each(|p| {
            if let Some(b) = because.get_mut(&f.of[p.a]) {
                b.push(p)
            }
        });
        Ok((
            page.into_iter()
                .map(|(g, systems)| {
                    let at: HashMap<usize, usize> = g.iter().take(50).enumerate().map(|(n, i)| (*i, n)).collect();
                    let because = because[&f.of[g[0]]].iter().filter_map(|p| Some(Because { a: *at.get(&p.a)?, b: *at.get(&p.b)?, why: p.why.clone() })).collect();
                    Group { name: f.best_name(&g), records: g.iter().take(50).map(|i| self.shown(&f, *i)).collect(), systems, because }
                })
                .collect(),
            total,
        ))
    }

    /// Puts the entities of the last search into Review. Once published, an entity keeps its IRI,
    /// its name and what people added to it as long as most of its records are the same.
    /// The proposal with the entities of a type, while it waits in Review.
    pub fn entities_wait(&self, slug: &str) -> Option<String> {
        self.review.find_key(&format!("entities:{slug}")).filter(|p| matches!(p.status, Status::Pending | Status::Approved)).map(|p| p.id)
    }

    pub fn propose_entities(&self, slug: &str, who: &str) -> Result<Proposal> {
        self.propose_found(slug, who, true)
    }

    /// The same. What was not asked for and was rejected before is not proposed again.
    pub(crate) fn propose_found(&self, slug: &str, who: &str, asked: bool) -> Result<Proposal> {
        let (f, t) = (self.found(slug)?, self.entity_type(slug)?);
        let (cs, n, head) = self.entity_changeset(&f, &t);
        let key = format!("entities:{slug}");
        if !crate::effect::material(&cs) {
            f.published.store(true, Ordering::Relaxed);
            self.no_longer_waits(&key)?;
            bail!("{NOTHING_NEW}");
        }
        let mut rows = vec![0; f.tables.len()];
        f.records.iter().for_each(|r| rows[r.table] += 1);
        let mut evidence: Vec<Evidence> = f
            .tables
            .iter()
            .zip(&rows)
            .map(|(x, n)| {
                let why = t.tables.iter().find(|l| l.table == x.iri && l.roles.key == x.key).map(|l| l.because.trim()).filter(|b| !b.is_empty()).map(|b| format!(". {b}")).unwrap_or_default();
                told(
                    "Read from",
                    if x.each {
                        format!("{}: {} rows with the key {}{why}", x.table.sql_name(), number(*n), x.key)
                    } else {
                        format!("{}: {} different values of {}{why}", x.table.sql_name(), number(*n), x.key)
                    },
                )
            })
            .collect();
        let groups = f.groups();
        let mut several: Vec<&Vec<usize>> = groups.values().filter(|m| m.len() > 1).collect();
        evidence.push(told(
            "Put together",
            match (several.is_empty(), f.tables.iter().all(|t| t.each)) {
                (true, true) => "Each row is one thing of its own".to_string(),
                (true, false) => "Each value is one thing of its own".to_string(),
                (false, true) => format!("{} of them are in more than one row", number(several.len())),
                (false, false) => format!("{} of them are in more than one column", number(several.len())),
            },
        ));
        if !f.strategy.ignore.is_empty() {
            evidence.push(told("Compared", format!("Without {}. The values stay as they are", ignored(&f.strategy.ignore))));
        }
        let nameless = groups.values().filter(|m| f.best_name(m).is_empty()).count();
        if nameless > 0 {
            evidence.push(told(
                "Names",
                if nameless == groups.len() {
                    "Nothing says what they are called, so they are called like their identifier".to_string()
                } else {
                    format!("{} have no name and are called like their identifier", number(nameless))
                },
            ));
        }
        several.sort_by_key(|m| (std::cmp::Reverse(m.len()), m[0]));
        for m in several.iter().take(5) {
            let rows = m
                .iter()
                .take(4)
                .map(|i| {
                    let r = &f.records[*i];
                    format!("{} ({} {})", if r.name.is_empty() { &r.key } else { &r.name }, f.tables[r.table].table.table, r.key)
                })
                .collect::<Vec<_>>()
                .join(" = ");
            evidence.push(told("For example", if m.len() > 4 { format!("{rows} and {} more", m.len() - 4) } else { rows }));
        }
        if !f.open.is_empty() {
            evidence.push(told("Left open", format!("{} pairs that only a person can decide. They stay apart until then", number(f.open.len()))));
        }
        evidence.extend(f.notes.iter().map(|n| told("Note", n)));
        if t.entries > 0 {
            evidence.extend(self.why_entities(&f));
        }
        let domains: BTreeSet<String> = f.tables.iter().map(|x| self.domain_of(&x.table)).collect();
        let before = t.entries;
        let title = format!(
            "{}: {} {} from {}{}",
            t.title,
            number(n),
            if n == 1 { "entity" } else { "entities" },
            match &f.tables[..] {
                [one] => one.table.table.clone(),
                all => format!("{} tables", all.len()),
            },
            if before > 0 {
                format!(" ({})", Some(self.effect(&cs).sum(crate::effect::What::Entities)).filter(|s| !s.is_empty()).unwrap_or_else(|| "the same ones as before".into()))
            } else {
                String::new()
            }
        );
        let columns = t.on().filter_map(|l| self.key_and_name(l)).flat_map(|(k, n)| [k, n]).collect();
        self.put_forward(
            Finding {
                key,
                title,
                subject: t.list.clone(),
                evidence,
                columns,
                asked,
                domain: if let (1, Some(d)) = (domains.len(), domains.first()) { d.clone() } else { "shared".into() },
                more: serde_json::json!({"at": f.at, "slug": slug, "type": t.title, "paid": t.paid}),
            },
            &cs,
            head,
            who,
        )
    }

    /// Whether the source changed since the last time, or only how its rows are put together.
    fn why_entities(&self, f: &Found) -> Vec<Evidence> {
        let v = self.ks.read();
        let mut out = vec![];
        let mut same = true;
        for (n, t) in f.tables.iter().enumerate() {
            let column = ColumnRef::new(t.table.clone(), &t.key);
            let iri = self.ks.iris.column(&column).into_string();
            let known: HashSet<String> = v.store.subjects(inv::FIELD, &iri).into_iter().filter(|x| v.store.iri(x, inv::DENOTES).is_some()).collect();
            let now: HashSet<String> = f.records.iter().filter(|r| r.table == n).map(|r| self.ks.iris.field_value(&column, &r.key).into_string()).collect();
            let name = format!("{}.{}", t.table.table, t.key);
            if known.is_empty() {
                same = false;
                out.push(told("Why", format!("The graph does not know the values of {name} yet, or somebody switched the column off")));
                continue;
            }
            let (new, gone) = (now.difference(&known).count(), known.difference(&now).count());
            if new > 0 {
                same = false;
                out.push(told("Why", format!("{} new in {name}", number(new))));
            }
            if gone > 0 {
                same = false;
                out.push(told(
                    "Why",
                    if f.partial.contains(&iri) {
                        format!("{} of {name} were not read this time. What is known about them stays", number(gone))
                    } else {
                        format!("{} are no longer in {name}", number(gone))
                    },
                ));
            }
        }
        if same {
            out.push(told("Why", "The tables have the same rows as before. What changes is how they are called or put together"));
        }
        out
    }

    /// When the last search of a type was, if it is still in memory.
    pub(crate) fn found_at(&self, slug: &str) -> Option<String> {
        self.discovery.found.lock().get(slug).map(|f| f.at.clone())
    }

    /// What the last search changes in the graph of now.
    pub(crate) fn found_changeset(&self, slug: &str) -> Result<(Changeset, usize, u64)> {
        Ok(self.entity_changeset(&*self.found(slug)?, &self.entity_type(slug)?))
    }

    pub(crate) fn mark_found_published(&self, slug: &str, at: &str) {
        if let Some(f) = self.discovery.found.lock().get(slug).filter(|f| f.at == at) {
            f.published.store(true, Ordering::Relaxed);
        }
    }

    fn entity_changeset(&self, f: &Found, t: &EntityType) -> (Changeset, usize, u64) {
        let iris = &self.ks.iris;
        let kind = t.slug.as_str();
        let g = iris.graph(Layer::Entities, &t.slug);
        let scheme = iris.code_list(&t.slug);
        let class = class_of(self, t);
        let groups = f.groups();
        let column = |i: &usize| {
            let r = &f.tables[f.records[*i].table];
            ColumnRef::new(r.table.clone(), &r.key)
        };
        let value = |i: &usize| iris.field_value(&column(i), &f.records[*i].key);

        let v = self.ks.read();
        // Dictionaries that were made of the key of one of the tables become part of the type:
        // the same thing is not in two lists. Their entries keep their addresses.
        let mut former: BTreeSet<String> = f
            .tables
            .iter()
            .filter_map(|t| v.store.iri(iris.column(&ColumnRef::new(t.table.clone(), &t.key)).as_str(), inv::USES_CODE_LIST))
            .filter(|s| *s != scheme.as_str() && v.store.iri(s, inv::ENTITY_CLASS).is_none())
            .collect();
        // Before a table listed them, they can have been names in columns, read with a dictionary of
        // that name. One of the same name is the same one, if only one has it.
        let mut by_name: HashMap<String, Option<String>> = HashMap::new();
        let mut by_code: HashMap<usize, String> = HashMap::new();
        if let Some(list) = self.list_called(&t.title).filter(|l| *l != scheme.as_str()) {
            for (x, m) in &groups {
                m.iter().map(|i| normalize(&f.records[*i].name)).collect::<HashSet<_>>().into_iter().for_each(|n| {
                    by_name.entry(n).and_modify(|s| *s = None).or_insert_with(|| Some(x.to_string()));
                });
            }
            by_name.retain(|_, x| x.is_some());
            let index = self.resolver.get();
            by_name.iter_mut().for_each(|(n, e)| *e = index.named(n).find(|e| e.schemes.contains(&list)).map(|e| e.iri.clone()));
            by_code = by_the_code(v.store, &list, &f.records, &by_name);
            former.insert(list);
        }
        let ours = |e: &String| v.store.iris(e, skos::IN_SCHEME).iter().any(|s| s == scheme.as_str() || former.contains(s));
        // Who had these records before.
        let was: HashMap<usize, Option<String>> = (0..f.records.len())
            .map(|i| {
                (
                    i,
                    v.store
                        .iris(value(&i).as_str(), inv::DENOTES)
                        .into_iter()
                        .find(ours)
                        .or_else(|| by_code.get(&i).cloned())
                        .or_else(|| by_name.get(&normalize(&f.records[i].name)).cloned().flatten()),
                )
            })
            .collect();
        // An entity that no record names any more, such as after somebody switched its column off, is
        // still the same one. Its address tells which record it was made of, and otherwise its name.
        let alone: Vec<String> = v.store.subjects(skos::IN_SCHEME, scheme.as_str()).into_iter().filter(|e| v.store.pointing(inv::DENOTES, e).next().is_none()).collect();
        let by_address: HashMap<&str, &String> = alone.iter().filter_map(|e| Some((e.rsplit('/').next()?, e))).collect();
        let mut by_label: HashMap<String, Option<&String>> = HashMap::new();
        for e in &alone {
            if let Some(l) = v.store.text(e, skos::PREF_LABEL) {
                by_label.entry(normalize(&l)).and_modify(|x| *x = None).or_insert(Some(e));
            }
        }
        let mut called: HashMap<String, usize> = HashMap::new();
        if !by_label.is_empty() {
            f.records.iter().map(|r| normalize(&r.name)).for_each(|n| *called.entry(n).or_default() += 1);
        }
        let again = |members: &[usize], taken: &HashSet<String>| {
            members
                .iter()
                .find_map(|i| by_address.get(short_hash(value(i).as_str()).as_str()).copied())
                .or_else(|| members.iter().map(|i| normalize(&f.records[*i].name)).filter(|n| !n.is_empty() && called.get(n) == Some(&1)).find_map(|n| by_label.get(&n).copied().flatten()))
                .filter(|e| !taken.contains(*e))
                .cloned()
        };
        let mut taken: HashSet<String> = HashSet::new();
        let mut iri: BTreeMap<usize, String> = BTreeMap::new();
        let mut by_size: Vec<(&usize, &Vec<usize>)> = groups.iter().collect();
        by_size.sort_by_key(|(x, g)| (std::cmp::Reverse(g.len()), **x));
        for (x, members) in by_size {
            let mut had: BTreeMap<&String, usize> = BTreeMap::new();
            members.iter().filter_map(|i| was[i].as_ref()).for_each(|e| *had.entry(e).or_default() += 1);
            let mut had: Vec<(&String, usize)> = had.into_iter().collect();
            had.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            let old = had.into_iter().map(|h| h.0.clone()).find(|e| !taken.contains(e)).or_else(|| again(members, &taken));
            let mut own = old.unwrap_or_else(|| iris.entity(kind, &short_hash(members.iter().map(|i| value(i).into_string()).min().unwrap_or_default().as_str())).into_string());
            // The record that gave an entity its IRI can be with another one today.
            while !taken.insert(own.clone()) {
                own = iris.entity(kind, &short_hash(&own)).into_string();
            }
            iri.insert(*x, own);
        }
        // Different things have different names, or adding up by name would mix them.
        // What has no name is called like its identifier, until something says a better one.
        let had: HashMap<usize, String> = groups.keys().filter_map(|x| Some((*x, v.store.text(&iri[x], skos::PREF_LABEL)?))).collect();
        // A name that no record has any more was changed in the data, or somebody gave it.
        let still = |m: &[usize], l: &str| m.iter().map(|i| f.records[*i].name.as_str()).any(|n| !n.is_empty() && l.strip_prefix(n).is_some_and(|more| more.is_empty() || more.starts_with(" (")));
        let mut lost: HashSet<Name> = had.iter().filter(|(x, l)| !f.best_name(&groups[x]).is_empty() && !still(&groups[x], l)).map(|(x, l)| (iri[x].clone(), l.clone())).collect();
        let others: HashSet<(usize, &str)> = f.also.iter().map(|(i, n)| (f.of[*i], n.as_str())).collect();
        let other_names =
            |e: &str| v.store.quads_for_pattern(Some(invariant_semantic::oxigraph::model::NamedNodeRef::new_unchecked(e).into()), Some(skos::ALT_LABEL), None, None).flatten().collect::<Vec<_>>();
        for (x, m) in &groups {
            for q in other_names(&iri[x]).into_iter().filter(|q| q.graph_name == g.clone().into()) {
                let Term::Literal(l) = &q.object else { continue };
                if !m.iter().any(|i| f.records[*i].name == l.value()) && !others.contains(&(*x, l.value())) {
                    lost.insert((iri[x].clone(), l.value().to_string()));
                }
            }
        }
        let outdated = self.names_from_data(lost, g.as_str());
        let mut names: BTreeMap<usize, String> = groups
            .iter()
            .map(|(x, m)| {
                let (best, key) = (f.best_name(m), |l: &String| m.iter().any(|i| f.records[*i].key == *l));
                let had = had.get(x).cloned().filter(|l| best.is_empty() || !key(l) && !outdated.contains(&(iri[x].clone(), l.clone())));
                (*x, had.unwrap_or_else(|| if best.is_empty() { m.iter().map(|i| &f.records[*i].key).max_by_key(|k| (k.len(), std::cmp::Reverse(*k))).cloned().unwrap_or_default() } else { best }))
            })
            .collect();
        let mut also: HashMap<usize, Vec<&String>> = HashMap::new();
        f.also.iter().for_each(|(i, n)| also.entry(f.of[*i]).or_default().push(n));
        // What is known besides the name, to tell two of the same name apart.
        let beside: Vec<usize> = f.strategy.traits.values().enumerate().filter(|(_, t)| t.how != How::Identifier).map(|(i, _)| i).take(2).collect();
        let label = |value: String| if value.starts_with("http") { self.resolver.get().entity(&value).map_or(value.clone(), |e| e.label.clone()) } else { value };
        let first = |m: &[usize], at: usize| m.iter().map(|i| &f.records[*i].traits[at]).find(|t| !t.is_empty()).cloned().unwrap_or_default();
        let more_of = |m: &[usize]| beside.iter().map(|at| label(first(m, *at))).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ").chars().take(80).collect::<String>();
        for with in [|a: &str, _: &str| a.to_string(), |_: &str, b: &str| b.to_string()] {
            let mut same: HashMap<String, Vec<usize>> = HashMap::new();
            names.iter().for_each(|(x, n)| same.entry(n.to_lowercase()).or_default().push(*x));
            for x in same.into_values().filter(|s| s.len() > 1).flatten() {
                let m = &groups[&x];
                let more = with(&more_of(m), &f.records[m[0]].key);
                // It is told apart already, as far as it can be.
                let known = format!(" ({more})");
                if !more.is_empty() && names[&x] != more && !names[&x].ends_with(&known) {
                    names.get_mut(&x).expect("it is there").push_str(&known);
                }
            }
        }

        let text = |s: &str| Literal::new_simple_literal(s);
        let node = |s: &str| NamedNode::new_unchecked(s);
        let english = |s: &str| Literal::new_language_tagged_literal_unchecked(s, "en");
        let mut cs = graph_description(iris, Layer::Entities, &t.slug, "shared", &t.title);
        cs.add(scheme.clone(), rdf::TYPE.into_owned(), skos::CONCEPT_SCHEME.into_owned(), &g);
        cs.add(scheme.clone(), inv::ENTITY_CLASS.into_owned(), class.clone(), &g);
        if !v.store.about(scheme.as_str()).iter().any(|q| q.predicate == dct::TITLE && q.graph_name != g.clone().into()) {
            cs.add(scheme.clone(), dct::TITLE.into_owned(), english(&t.title), &g);
        }
        if class.as_str().starts_with(iris.ontology("entities").as_str()) {
            cs.add(class.clone(), rdf::TYPE.into_owned(), owl::CLASS.into_owned(), &g);
            let mut w = t.title.split_whitespace().map(String::from).collect::<Vec<_>>();
            if let Some(l) = w.last_mut() {
                *l = if l.chars().all(|c| !c.is_uppercase() || l.starts_with(c)) { invariant_semantic::glossary::capital(&singular(l)) } else { l.clone() }
            }
            cs.add(class.clone(), rdfs::LABEL.into_owned(), english(&w.join(" ")), &g);
        }
        let identifiers: Vec<usize> = f.strategy.traits.values().enumerate().filter(|(_, t)| t.how == How::Identifier).map(|(i, _)| i).collect();
        for (x, members) in &groups {
            let c = node(&iri[x]);
            cs.add(c.clone(), rdf::TYPE.into_owned(), skos::CONCEPT.into_owned(), &g);
            cs.add(c.clone(), rdf::TYPE.into_owned(), class.clone(), &g);
            cs.add(c.clone(), skos::IN_SCHEME.into_owned(), scheme.clone(), &g);
            cs.add(c.clone(), skos::PREF_LABEL.into_owned(), text(&names[x]), &g);
            for other in members.iter().map(|i| &f.records[*i].name).chain(also.get(x).into_iter().flatten().copied()).collect::<BTreeSet<_>>().into_iter().filter(|n| !n.is_empty() && **n != names[x])
            {
                cs.add(c.clone(), skos::ALT_LABEL.into_owned(), text(other), &g);
            }
            for at in &identifiers {
                for id in members.iter().map(|i| &f.records[*i].traits[*at]).filter(|t| !t.is_empty()).collect::<BTreeSet<_>>() {
                    cs.add(c.clone(), dct::IDENTIFIER.into_owned(), text(id), &g);
                    cs.add(c.clone(), skos::NOTATION.into_owned(), text(id), &g);
                }
            }
            let beside = more_of(members);
            if !beside.is_empty() {
                cs.add(c.clone(), skos::SCOPE_NOTE.into_owned(), text(&beside), &g);
            }
            for i in members {
                let column = column(i);
                let (fv, m) = (value(i), iris.graph(Layer::Mappings, &self.domain_of(&column.table)));
                cs.add(fv.clone(), rdf::TYPE.into_owned(), inv::FIELD_VALUE.into_owned(), &m);
                cs.add(fv.clone(), inv::FIELD.into_owned(), iris.column(&column), &m);
                cs.add(fv.clone(), inv::VALUE.into_owned(), text(&f.records[*i].key), &m);
                cs.add(fv, inv::DENOTES.into_owned(), c.clone(), &m);
            }
        }
        // What was there and is not any more. What people added to an entity that stays, stays.
        const MADE: [&str; 8] = ["type", "inScheme", "identifier", "notation", "scopeNote", "prefLabel", "entityClass", "label"];
        let made = |q: &Quad| MADE.contains(&q.predicate.as_str().rsplit(['#', '/']).next().unwrap_or_default());
        let subject = |q: &Quad| if let NamedOrBlankNode::NamedNode(n) = &q.subject { n.as_str().to_string() } else { String::new() };
        // One whose record is in a table that was only read in part may still be there.
        let unread = |field: &str| v.store.iri(field, inv::FIELD).is_some_and(|c| f.partial.contains(&c));
        let kept: HashSet<String> = if f.partial.is_empty() {
            HashSet::new()
        } else {
            v.store.subjects(skos::IN_SCHEME, scheme.as_str()).into_iter().filter(|e| !taken.contains(e) && v.store.pointing(inv::DENOTES, e).any(|q| unread(&subject(&q)))).collect()
        };
        let stays: HashSet<&str> = iri.values().map(String::as_str).chain([scheme.as_str(), class.as_str()]).chain(kept.iter().map(String::as_str)).collect();
        let wanted: HashSet<Quad> = cs.added.iter().cloned().collect();
        // An identifier that was said with another word is still true, and queries may use it.
        let same_number = |q: &Quad| q.predicate == org::IDENTIFIER && wanted.contains(&Quad::new(q.subject.clone(), dct::IDENTIFIER, q.object.clone(), q.graph_name.clone()));
        let listed: HashSet<String> = v.store.subjects(skos::IN_SCHEME, scheme.as_str()).into_iter().collect();
        let mut gone: HashSet<String> = HashSet::new();
        let mut there: HashSet<Quad> = HashSet::new();
        for q in v.store.quads_for_pattern(None, None, None, Some(g.as_ref().into())).flatten() {
            let s = subject(&q);
            // Without anything to compare, this search has no notes to put in the place of the old ones.
            if kept.contains(&s) || q.predicate == skos::SCOPE_NOTE && beside.is_empty() && stays.contains(s.as_str()) {
                continue;
            }
            let entity = listed.contains(&s) || taken.contains(&s);
            // Nothing points at one that is not there any more.
            let lost = matches!(&q.object, Term::NamedNode(o) if listed.contains(o.as_str()) && !stays.contains(o.as_str()));
            if lost && !wanted.contains(&q) || (entity || s == class.as_str()) && !wanted.contains(&q) && !same_number(&q) && (!stays.contains(s.as_str()) || made(&q)) {
                cs.removed.push(q.clone());
            }
            if entity {
                gone.insert(s);
            }
            if wanted.contains(&q) {
                there.insert(q);
            }
        }
        // A type that is called differently has another class. Its properties go with it.
        for old in v.store.iris(scheme.as_str(), inv::ENTITY_CLASS).into_iter().filter(|c| *c != class.as_str()) {
            for q in v.store.pointing(rdfs::DOMAIN, &old).chain(v.store.pointing(rdfs::RANGE, &old)).collect::<Vec<_>>() {
                cs.added.push(Quad::new(q.subject.clone(), q.predicate.clone(), class.clone(), q.graph_name.clone()));
                cs.removed.push(q);
            }
        }
        // Nothing has its main name twice, and no name that the tables gave it and do not any more.
        for (x, name) in &names {
            for q in other_names(&iri[x]).into_iter().filter(|q| !wanted.contains(q)) {
                let Term::Literal(l) = &q.object else { continue };
                if l.value() == name || q.graph_name == g.clone().into() && outdated.contains(&(iri[x].clone(), l.value().to_string())) {
                    cs.removed.push(q);
                }
            }
        }
        // Records that denote one of them and are not with it any more.
        let read: HashSet<String> = f.tables.iter().map(|t| iris.column(&ColumnRef::new(t.table.clone(), &t.key)).into_string()).collect();
        for c in &gone {
            for q in v.store.pointing(inv::DENOTES, c) {
                // An identifier in another column than the key is up to the property that it says.
                let said = || v.store.iri(&subject(&q), inv::FIELD).is_some_and(|f| !mapping::properties(v.store, &f).is_empty() && !read.contains(&f));
                if !wanted.contains(&q) && v.store.iri(&subject(&q), inv::MATCHED_IN).is_none() && !said() && !unread(&subject(&q)) {
                    cs.removed.extend(v.store.about(&subject(&q)).into_iter().filter(|q| !wanted.contains(q)));
                }
            }
        }
        // The lists that became part of this one. A column that was read with one of them is read
        // with this one; keys are said one by one above.
        let keys: HashSet<String> = f.tables.iter().map(|t| iris.column(&ColumnRef::new(t.table.clone(), &t.key)).into_string()).collect();
        for old in &former {
            for q in v.store.pointing(inv::USES_CODE_LIST, old).collect::<Vec<_>>() {
                let c = subject(&q);
                if !keys.contains(&c) {
                    cs.added.push(Quad::new(q.subject.clone(), q.predicate.clone(), scheme.clone(), q.graph_name.clone()));
                }
                for x in v.store.subjects(inv::FIELD, &c) {
                    cs.removed.extend(
                        v.store.about(&x).into_iter().filter(|q| q.predicate == inv::MATCHED_IN || q.predicate == inv::DENOTES && !wanted.contains(q) && v.store.iri(&x, inv::MATCHED_IN).is_some()),
                    );
                }
                cs.removed.push(q);
            }
            let twice: HashMap<String, String> = twins(v.store, old, &taken).into_iter().collect();
            for e in v.store.subjects(skos::IN_SCHEME, old) {
                if let Some(one) = twice.get(&e) {
                    // What is said about it is said about the one that stays, and its address says where to.
                    let known: HashSet<Term> = [skos::PREF_LABEL, skos::ALT_LABEL, skos::HIDDEN_LABEL].into_iter().flat_map(|p| v.store.objects(one, p)).collect();
                    for q in v.store.about(&e) {
                        let p = q.predicate.as_ref();
                        let moved = if known.contains(&q.object) {
                            None
                        } else if p == skos::PREF_LABEL {
                            Some(skos::ALT_LABEL.into_owned())
                        } else if p == skos::EXACT_MATCH || p == owl::SAME_AS {
                            // Somebody else has two of them, so they are not quite the same there.
                            Some(skos::CLOSE_MATCH.into_owned())
                        } else {
                            (![skos::IN_SCHEME, skos::DEFINITION].contains(&p)).then(|| q.predicate.clone())
                        };
                        cs.added.extend(moved.map(|p| Quad::new(node(one), p, q.object.clone(), q.graph_name.clone())));
                        cs.removed.push(q);
                    }
                    for q in v.store.quads_for_pattern(None, None, Some(node(&e).as_ref().into()), None).flatten() {
                        cs.added.push(Quad::new(q.subject.clone(), q.predicate.clone(), node(one), q.graph_name.clone()));
                        cs.removed.push(q);
                    }
                    cs.add(node(&e), dct::IS_REPLACED_BY.into_owned(), node(one), &g);
                } else if taken.contains(&e) {
                    cs.removed.extend(v.store.about(&e).into_iter().filter(|q| q.predicate == skos::IN_SCHEME && q.object == node(old).into()));
                } else {
                    // No record has it any more, but somebody may have written about it.
                    cs.removed.extend(v.store.about(&e).into_iter().filter(|q| q.predicate == skos::IN_SCHEME && q.object == node(old).into()));
                    cs.add(node(&e), skos::IN_SCHEME.into_owned(), scheme.clone(), &g);
                }
            }
            cs.removed.extend(v.store.about(old));
            cs.add(node(old), dct::IS_REPLACED_BY.into_owned(), scheme.clone(), &g);
        }
        // What another graph says already is not said twice, and nothing has two main names.
        let removed: HashSet<&Quad> = cs.removed.iter().collect();
        let elsewhere = |q: &Quad| {
            v.store
                .quads_for_pattern(Some(q.subject.as_ref()), Some(q.predicate.as_ref()), None, None)
                .flatten()
                .any(|x| x.graph_name != q.graph_name && !removed.contains(&x) && (x.object == q.object || q.predicate == skos::PREF_LABEL))
        };
        cs.added.retain(|q| !there.contains(q) && !v.store.contains(q).unwrap_or(false) && !(q.graph_name == g.clone().into() && !former.is_empty() && elsewhere(q)));
        (cs.normalized(), groups.len(), v.head)
    }

    /// How many entities of a type are published, and with how many records.
    pub fn published_entities(&self, slug: &str) -> (usize, usize) {
        let v = self.ks.read();
        let all: HashSet<String> = v.store.subjects(skos::IN_SCHEME, self.ks.iris.code_list(slug).as_str()).into_iter().collect();
        (all.len(), all.iter().map(|c| v.store.pointing(inv::DENOTES, c).count()).sum())
    }
}

/// Which entry of an imported list each record is, by the code that both have. That a property is
/// the code of the list is seen where the names say already which entry a record is.
fn by_the_code(store: &Store, list: &str, records: &[Record], by_name: &HashMap<String, Option<String>>) -> HashMap<usize, String> {
    /// Fewer than this agree by accident.
    const LEAST: usize = 5;
    let mut codes: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut of: HashMap<String, HashSet<String>> = HashMap::new();
    for e in store.subjects(skos::IN_SCHEME, list) {
        for c in store.objects(&e, skos::NOTATION).filter_map(invariant_core::graph::text_of).map(|c| normalize(&c)) {
            codes.entry(c.clone()).or_default().insert(e.clone());
            of.entry(e.clone()).or_default().insert(c);
        }
    }
    let named = |r: &Record| by_name.get(&normalize(&r.name)).cloned().flatten();
    let agree = |at: usize| {
        let both = records.iter().filter(|r| !r.traits[at].is_empty()).filter_map(|r| Some((normalize(&r.traits[at]), of.get(&named(r)?)?)));
        both.fold((0, 0), |(same, all), (v, c)| (same + usize::from(c.contains(&v)), all + 1))
    };
    let best = (0..records.first().map_or(0, |r| r.traits.len()))
        .map(|at| (agree(at), at))
        .filter(|((same, all), _)| *same >= LEAST && same * 10 >= all * 9)
        .max_by_key(|((same, _), at)| (*same, std::cmp::Reverse(*at)));
    let Some((_, at)) = best else { return HashMap::new() };
    records
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let have = codes.get(&normalize(&r.traits[at]))?;
            // Several have the code: the one of that name.
            let e = if have.len() == 1 { have.first().cloned() } else { named(r).filter(|e| have.contains(e)) };
            Some((i, e?))
        })
        .collect()
}

/// Entries of a list that no record is, but that have the code and a name of one that some record
/// is: the list has the same thing twice. Each with that one.
fn twins(store: &Store, list: &str, taken: &HashSet<String>) -> Vec<(String, String)> {
    let texts = |e: &str, p| store.objects(e, p).filter_map(invariant_core::graph::text_of).map(|v| normalize(&v)).collect::<BTreeSet<_>>();
    let names = |e: &str| [skos::PREF_LABEL, skos::ALT_LABEL].into_iter().flat_map(|p| texts(e, p)).collect::<BTreeSet<_>>();
    let mut by: HashMap<String, Vec<String>> = HashMap::new();
    for e in store.subjects(skos::IN_SCHEME, list) {
        texts(&e, skos::NOTATION).into_iter().for_each(|c| by.entry(c).or_default().push(e.clone()));
    }
    let mut out = BTreeMap::new();
    for same in by.into_values().filter(|s| s.len() > 1) {
        let (used, open): (Vec<&String>, Vec<&String>) = same.iter().partition(|e| taken.contains(*e));
        let [one] = used[..] else { continue };
        let known = names(one);
        open.into_iter().filter(|e| texts(e, skos::PREF_LABEL).iter().any(|n| known.contains(n))).for_each(|e| {
            out.insert(e.clone(), one.clone());
        });
    }
    out.into_iter().collect()
}

impl Found {
    fn key(&self, i: usize) -> Key {
        (self.tables[self.records[i].table].iri.clone(), self.records[i].key.clone())
    }
    fn sizes(&self) -> HashMap<usize, usize> {
        let mut n = HashMap::new();
        self.of.iter().for_each(|g| *n.entry(*g).or_default() += 1);
        n
    }
    fn groups(&self) -> BTreeMap<usize, Vec<usize>> {
        let mut out: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        self.of.iter().enumerate().for_each(|(i, g)| out.entry(*g).or_default().push(i));
        out
    }
    fn best_name(&self, members: &[usize]) -> String {
        identity::best_name(members.iter().map(|i| self.records[*i].name.as_str()).filter(|n| !n.is_empty()))
    }
}
