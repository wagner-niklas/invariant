//! Finds out what a business is about from the data it already has, without knowing the business.
//!
//! | step | what it finds | where |
//! |---|---|---|
//! | structure | tables, columns, keys | [`crate::app`], when a source is connected |
//! | values | what columns hold, which point at others | [`crate::relate`], [`crate::recover`] |
//! | types | which kinds of things the tables list | [`types`] |
//! | entities | which records are the same thing | [`resolution`] |
//! | properties | what is known about the things, and which columns say it | [`properties`] |
//! | relationships | how the things belong together | [`relationships`] |
//! | extraction | what each column gives, and what people chose | [`extraction`] |
//! | alignment | what they and their properties are called in other vocabularies | [`alignment`] |
//! | enrichment | what others know about them | [`enrichment`] |
//!
//! Each step can run alone, says why it found something, and leaves the decision to people where
//! the data does not decide. What people chose is kept here; what is published is in the graph.
//! Nothing of the data is written to disk but the keys that somebody decided about.

pub mod alignment;
pub mod around;
pub mod directory;
pub mod enrichment;
pub mod entity;
pub mod explain;
pub mod extraction;
pub mod findings;
pub mod perspective;
pub mod properties;
pub mod questions;
pub mod relationships;
pub mod resolution;
pub mod types;

use self::types::inside;
use crate::app::App;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::identity::Strategy;
use invariant_core::vocab::{ColumnRef, TableRef, dct, inv, skos};
use invariant_semantic::mapping;
use invariant_semantic::model::TableMeta;
use invariant_semantic::review::Proposal;
use invariant_semantic::rules::slugify;
use invariant_semantic::semantics::{column_ref_from_iri, singular, table_ref_from_iri};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const STATE: &str = "entities.json";
/// The names of the things are in another table, one row for each thing and language.
#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NamesIn {
    pub table: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// Which column says what.
#[derive(schemars::JsonSchema, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Roles {
    pub key: String,
    /// A column of the table, or of the one in `names_in`. Empty where nothing says what they are
    /// called; then they are called like their key.
    #[serde(default)]
    pub name: String,
    /// Each value of the key is one thing, in however many rows it is and in every table whose
    /// key says so too. The table has rows about them and need not list them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub identifies: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names_in: Option<NamesIn>,
    /// The columns of the properties that are compared, by the names in [`Strategy::traits`].
    #[serde(default)]
    pub traits: BTreeMap<String, String>,
}

/// A table that lists things, by its IRI.
#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Listed {
    pub table: String,
    pub on: bool,
    pub roles: Roles,
    /// Why it was found. Empty where a person chose it.
    #[serde(default)]
    pub because: String,
}

impl Listed {
    /// Whether another one takes the same place: a table lists one kind of things, but each of its
    /// columns can identify another kind.
    fn same_place(&self, other: &Listed) -> bool {
        self.table == other.table && (!self.roles.identifies && !other.roles.identifies || self.roles.key == other.roles.key)
    }
}

/// One record: the IRI of its table and its key.
pub type Key = (String, String);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub a: Key,
    pub b: Key,
    pub same: bool,
    #[serde(default)]
    pub by: String,
}

fn as_match(d: &Decision) -> invariant_ledger::Match {
    invariant_ledger::Match { a: d.a.clone(), b: d.b.clone(), same: d.same, by: d.by.clone() }
}

/// What a person said about a type. What is left out follows from the data.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Chosen {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<Strategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tables: Option<Vec<Listed>>,
    /// These are no things worth knowing.
    #[serde(default)]
    pub off: bool,
}

/// What people chose. Nothing of the data is in here but the keys they decided about.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Choices {
    #[serde(default)]
    types: BTreeMap<String, Chosen>,
    /// Which records are one thing. The ledger keeps it.
    #[serde(skip)]
    decided: Vec<Decision>,
    /// What a column says about the things of its table, by its IRI.
    #[serde(default)]
    relations: BTreeMap<String, relationships::Wording>,
    /// Columns that do not say a property, though they look like it.
    #[serde(default)]
    declined: BTreeSet<String>,
    /// The types somebody named or published. They stay the same when more tables are connected.
    #[serde(default)]
    known: BTreeMap<String, Known>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Known {
    title: String,
    tables: Vec<Listed>,
    #[serde(default)]
    strategy: Option<Strategy>,
}

/// Gives each known type the tables it had, whatever the tables of now look like. What is new
/// next to them comes with it.
fn settled(guesses: &[types::Guess], known: &BTreeMap<String, Known>, connected: &HashSet<String>) -> Vec<types::Guess> {
    let home: HashMap<&str, &str> = known.iter().flat_map(|(slug, k)| k.tables.iter().filter(|l| !l.roles.identifies).map(move |l| (l.table.as_str(), slug.as_str()))).collect();
    // A column that identifies things is known by itself: its table can name others too.
    let column: HashMap<(&str, &str), &str> =
        known.iter().flat_map(|(slug, k)| k.tables.iter().filter(|l| l.roles.identifies).map(move |l| ((l.table.as_str(), l.roles.key.as_str()), slug.as_str()))).collect();
    let (mut out, mut free): (BTreeMap<String, types::Guess>, Vec<types::Guess>) = Default::default();
    for g in guesses {
        let mut parts: BTreeMap<&str, Vec<Listed>> = BTreeMap::new();
        let mut rest = vec![];
        for l in &g.tables {
            // The table that has the names may be the one that was known.
            let texts = l.roles.names_in.as_ref().map(|n| n.table.as_str());
            let at = if l.roles.identifies { column.get(&(l.table.as_str(), l.roles.key.as_str())) } else { home.get(l.table.as_str()).or_else(|| texts.and_then(|t| home.get(t))) };
            match at {
                Some(s) => parts.entry(s).or_default().push(l.clone()),
                None => rest.push(l.clone()),
            }
        }
        let most = parts.iter().max_by_key(|(slug, l)| (l.len(), std::cmp::Reverse(**slug))).map(|p| *p.0);
        match most {
            Some(slug) => parts.get_mut(slug).unwrap().append(&mut rest),
            None => {
                free.push(g.clone());
                continue;
            }
        }
        for (slug, tables) in parts {
            let title = known[slug].title.clone();
            out.entry(slug.into()).or_insert_with(|| types::Guess { slug: slug.into(), title, strategy: g.strategy.clone(), tables: vec![] }).tables.extend(tables);
        }
    }
    for (slug, k) in known {
        let missing = |g: Option<&types::Guess>| k.tables.iter().filter(|l| connected.contains(&l.table) && g.is_none_or(|g| !g.tables.iter().any(|x| x.same_place(l)))).cloned().collect::<Vec<_>>();
        let left = missing(out.get(slug));
        if left.is_empty() {
            continue;
        }
        // What was published stays a type, also when its table looks like something else now.
        let strategy = k.strategy.clone().unwrap_or_default();
        out.entry(slug.clone()).or_insert_with(|| types::Guess { slug: slug.clone(), title: k.title.clone(), strategy, tables: vec![] }).tables.extend(left);
    }
    let mut all: Vec<types::Guess> = out.into_values().collect();
    for mut g in free {
        let (first, mut n) = (g.slug.clone(), 2);
        while known.contains_key(&g.slug) || all.iter().any(|x| x.slug == g.slug) {
            g.slug = format!("{first}-{n}");
            n += 1;
        }
        all.push(g);
    }
    all.sort_by(|a, b| b.tables.len().cmp(&a.tables.len()).then(a.title.cmp(&b.title)));
    all
}

impl Choices {
    /// Puts back what was chosen before; nothing where nothing was chosen.
    pub(crate) fn restore(&mut self, types: BTreeMap<String, Option<Chosen>>, relations: BTreeMap<String, Option<relationships::Wording>>) {
        for (slug, before) in types {
            match before {
                Some(c) => self.types.insert(slug, c),
                None => self.types.remove(&slug),
            };
        }
        for (column, before) in relations {
            match before {
                Some(w) => self.relations.insert(column, w),
                None => self.relations.remove(&column),
            };
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Progress {
    pub running: bool,
    /// The type it is at, how many are done, and of how many.
    pub at: String,
    pub done: usize,
    pub of: usize,
    pub step: String,
    /// What could not be done, by type.
    pub errors: BTreeMap<String, String>,
}

impl Progress {
    fn end(&mut self) {
        (self.running, self.done) = (false, self.of);
        self.step.clear();
        self.at.clear();
    }
}

/// The tables, the graph, what waits, or what somebody chose, whichever changed.
type Version = (u64, u64, u64, u64);

#[derive(Default)]
pub struct Discovery {
    choices: Mutex<Option<Choices>>,
    /// One choice is written after the other, so that none is lost.
    choosing: Mutex<()>,
    /// Counts the choices. What was worked out while somebody chose is worked out again.
    chosen: AtomicU64,
    /// What the last comparison of each type found. Only in memory.
    pub(crate) found: Mutex<BTreeMap<String, Arc<resolution::Found>>>,
    /// Who gave the entities of a graph their names.
    given: Mutex<HashMap<String, resolution::Given>>,
    pub(crate) progress: Mutex<Progress>,
    /// Searches that follow from what was just published, and whose turn it is.
    pub(crate) following: AtomicUsize,
    pub(crate) turn: tokio::sync::Mutex<()>,
    /// Tables that looked like they connect two things, and list what happens between them.
    pub(crate) events: Mutex<HashSet<String>>,
    /// Counts the changes of the connected tables.
    tables: AtomicU64,
    pub(crate) guesses: Mutex<Option<(Version, Arc<types::Guesses>)>>,
    pub(crate) findings: Mutex<Option<findings::Kept>>,
    types: Mutex<Option<(Version, Arc<Vec<EntityType>>)>>,
    pub(crate) extracts: Mutex<Option<extraction::Kept>>,
    pub(crate) directory: Mutex<Option<directory::Kept>>,
    /// For one revision.
    pub(crate) neighbours: Mutex<Option<(u64, Arc<entity::Neighbours>)>>,
    pub(crate) usual: Mutex<Option<around::Usually>>,
}

impl Discovery {
    pub(crate) fn tables_changed(&self) {
        self.tables.fetch_add(1, Ordering::SeqCst);
    }
    pub(crate) fn changes(&self) -> u64 {
        self.tables.load(Ordering::SeqCst)
    }
}

/// A kind of things the business has.
#[derive(Clone, Debug, Serialize)]
pub struct EntityType {
    pub slug: String,
    pub title: String,
    pub strategy: Strategy,
    /// Those that are on count; the others were left out by a person.
    pub tables: Vec<Listed>,
    /// A person chose the tables.
    pub chosen: bool,
    pub off: bool,
    /// The published list, or where it will be.
    pub list: String,
    pub entries: usize,
    /// Why the names cannot be used.
    pub refused: Option<String>,
    /// Some of the tables are in a source that is paid by use.
    pub paid: bool,
    /// No table lists them: their names are the values of these columns.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub named_by: Vec<String>,
}

impl EntityType {
    pub fn on(&self) -> impl Iterator<Item = &Listed> {
        self.tables.iter().filter(|t| t.on)
    }

    /// No table lists its things: columns name them, or did when they were published.
    pub fn only_named(&self) -> bool {
        !self.named_by.is_empty() || self.tables.is_empty() && !self.chosen
    }
}

/// A dictionary whose entries are things, though no table lists them: columns name them.
#[derive(Clone, Debug, Serialize)]
pub struct NamedList {
    pub list: String,
    pub title: String,
    pub entries: usize,
    /// The columns that use it.
    pub columns: Vec<String>,
    /// It was made here, from columns or by hand, and not taken from a vocabulary that others publish.
    pub own: bool,
    /// Its entries are things. Otherwise they are codes with a meaning.
    pub things: bool,
}

impl App {
    pub(crate) fn choices(&self) -> Choices {
        self.discovery
            .choices
            .lock()
            .get_or_insert_with(|| {
                let mut c: Choices = self.ks.state.read(STATE).unwrap_or_default();
                c.decided = self.ks.ledger.matches(&self.ks.iris).into_iter().map(|m| Decision { a: m.a, b: m.b, same: m.same, by: m.by }).collect();
                c
            })
            .clone()
    }

    pub(crate) fn choose(&self, change: impl FnOnce(&mut Choices)) -> Result<()> {
        let _one = self.discovery.choosing.lock();
        let mut c = self.choices();
        let before = c.decided.clone();
        change(&mut c);
        let new: Vec<_> = c.decided.iter().filter(|d| !before.contains(d)).map(as_match).collect();
        if !new.is_empty() {
            self.ks.ledger.decide_matches(&self.ks.iris, &new)?;
        }
        self.ks.state.write(STATE, &c)?;
        *self.discovery.choices.lock() = Some(c);
        self.discovery.chosen.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Which of these columns only administrators may read.
    pub(crate) fn protected(&self, columns: &HashSet<String>) -> HashSet<String> {
        self.documentation().rows.iter().filter(|r| columns.contains(&r.iri) && r.sensitivity.protected()).map(|r| r.iri.clone()).collect()
    }

    /// The columns with the key and the name of a listed table.
    pub(crate) fn key_and_name(&self, l: &Listed) -> Option<(String, String)> {
        let t = table_ref_from_iri(&self.ks.iris, &l.table)?;
        let names = match &l.roles.names_in {
            Some(n) => table_ref_from_iri(&self.ks.iris, &n.table)?,
            None => t.clone(),
        };
        let iri = |t: TableRef, c: &str| self.ks.iris.column(&ColumnRef::new(t, c)).into_string();
        let key = iri(t, &l.roles.key);
        Some((key.clone(), if l.roles.name.is_empty() { key } else { iri(names, &l.roles.name) }))
    }

    /// Every type of entity: as the tables look, and as people chose. Kept until the tables, the
    /// graph or a choice changes.
    pub fn entity_types(&self) -> Vec<EntityType> {
        let at = self.version();
        if let Some((_, t)) = self.discovery.types.lock().as_ref().filter(|t| t.0 == at) {
            return t.as_ref().clone();
        }
        let t = Arc::new(self.look_for_types());
        *self.discovery.types.lock() = Some((at, t.clone()));
        t.as_ref().clone()
    }

    fn look_for_types(&self) -> Vec<EntityType> {
        let (choices, found) = (self.choices(), self.guesses());
        let wanted: HashSet<TableRef> = choices
            .types
            .values()
            .filter_map(|c| c.tables.as_ref())
            .flatten()
            .chain(choices.known.values().flat_map(|k| &k.tables))
            .filter_map(|l| table_ref_from_iri(&self.ks.iris, &l.table))
            .collect();
        let connected: HashSet<String> = self.tables_named(&wanted).keys().map(|t| self.ks.iris.table(t).into_string()).collect();
        let guesses = settled(&found.types, &choices.known, &connected);
        // A table lists one kind of things. Where a person put it counts.
        let placed: Vec<(&Listed, &str)> = choices.types.iter().filter(|(_, c)| !c.off).flat_map(|(slug, c)| c.tables.iter().flatten().filter(|l| l.on).map(move |l| (l, slug.as_str()))).collect();
        let configs = self.source_configs();
        let paid: HashSet<&str> = configs.iter().filter(|c| invariant_query::meter::paid(&c.kind)).map(|c| c.id.as_str()).collect();
        let mut out = vec![];
        let extra = choices.types.iter().filter(|(slug, _)| !guesses.iter().any(|g| g.slug == **slug)).map(|(slug, _)| (slug.clone(), None));
        for (slug, guess) in guesses.iter().map(|g| (g.slug.clone(), Some(g))).chain(extra) {
            let chosen = choices.types.get(&slug).cloned().unwrap_or_default();
            // Left out, until a table names them that nobody knew then.
            let seen = |l: &Listed| choices.known.get(&slug).is_none_or(|k| k.tables.iter().any(|x| x.same_place(l))) || chosen.tables.iter().flatten().any(|x| x.same_place(l));
            let back = chosen.off && guess.iter().flat_map(|g| &g.tables).any(|l| !seen(l));
            let mut tables: Vec<Listed> = chosen.tables.iter().flatten().filter(|l| connected.contains(&l.table)).cloned().collect();
            for l in guess.iter().flat_map(|g| &g.tables) {
                match tables.iter_mut().find(|x| x.same_place(l)) {
                    Some(x) => {
                        if x.because.is_empty() && x.roles == l.roles {
                            x.because = l.because.clone()
                        }
                    }
                    None => {
                        if placed.iter().find(|(x, _)| x.same_place(l)).is_none_or(|p| p.1 == slug) {
                            tables.push(Listed {
                                on: chosen.tables.is_none() || back,
                                because: if back && !seen(l) { format!("{}. You left them out before this table was here", l.because) } else { l.because.clone() },
                                ..l.clone()
                            })
                        }
                    }
                }
            }
            if tables.is_empty() {
                continue;
            }
            tables.sort_by(|a, b| b.on.cmp(&a.on).then(a.table.cmp(&b.table)).then(a.roles.key.cmp(&b.roles.key)));
            let strategy = chosen.strategy.clone().or_else(|| guess.map(|g| g.strategy.clone())).unwrap_or_default();
            let title = chosen.title.clone().or_else(|| guess.map(|g| g.title.clone())).unwrap_or_else(|| slug.clone());
            out.push(EntityType {
                title,
                strategy,
                chosen: chosen.tables.is_some(),
                off: chosen.off && !back,
                list: self.ks.iris.code_list(&slug).into_string(),
                entries: 0,
                refused: None,
                paid: tables.iter().filter(|t| t.on).any(|t| table_ref_from_iri(&self.ks.iris, &t.table).is_some_and(|t| paid.contains(t.source.as_str()))),
                named_by: vec![],
                tables,
                slug,
            });
        }
        self.with_properties(&mut out);
        let columns: HashSet<String> = out.iter().flat_map(|t| t.on()).filter_map(|l| self.key_and_name(l)).flat_map(|(a, b)| [a, b]).collect();
        let hidden = self.protected(&columns);
        let v = self.ks.read();
        for t in &mut out {
            let on: Vec<(String, String)> = t.tables.iter().filter(|l| l.on).filter_map(|l| self.key_and_name(l)).collect();
            if !on.is_empty() && on.iter().all(|(k, n)| hidden.contains(k) || hidden.contains(n)) {
                t.refused = Some("The key or the name is marked as secret.".into());
            }
            t.entries = v.store.pointing(skos::IN_SCHEME, &t.list).count();
            // A single table whose key is read with a dictionary has its entities already.
            if t.entries == 0
                && let [(key, _)] = &on[..]
                && let Some(list) = v.store.iri(key, inv::USES_CODE_LIST)
            {
                t.entries = v.store.pointing(skos::IN_SCHEME, &list).count();
                t.list = list;
            }
        }
        out
    }

    pub fn entity_type(&self, slug: &str) -> Result<EntityType> {
        self.all_types().into_iter().find(|t| t.slug == slug).ok_or_else(|| anyhow!("there is no type of entity \"{slug}\""))
    }

    /// The types that tables list or columns identify, and those whose things only have a name in
    /// some columns. For who uses the app all of them are types.
    pub fn all_types(&self) -> Vec<EntityType> {
        let mut out = self.entity_types();
        let configs = self.source_configs();
        let paid = |c: &String| column_ref_from_iri(&self.ks.iris, c).is_some_and(|c| configs.iter().any(|x| x.id == c.table.source && invariant_query::meter::paid(&x.kind)));
        for l in self.named_lists(&out) {
            let last = invariant_core::vocab::dec(l.list.trim_end_matches(['/', '#']).rsplit(['/', '#']).next().unwrap_or_default());
            let first = if self.ks.iris.code_list(&last).as_str() == l.list { last } else { slugify(&l.title) };
            let (mut slug, mut n) = (first.clone(), 2);
            while out.iter().any(|t| t.slug == slug) {
                slug = format!("{first}-{n}");
                n += 1;
            }
            out.push(EntityType {
                slug,
                strategy: Strategy::default(),
                tables: vec![],
                chosen: false,
                off: false,
                entries: l.entries,
                refused: None,
                paid: l.columns.iter().any(paid),
                named_by: l.columns,
                title: l.title,
                list: l.list,
            });
        }
        out
    }

    /// A new type from the columns that identify its things. No table has to list them, and they
    /// need no name.
    pub fn new_type(&self, title: &str, columns: &[String], label: Option<&str>) -> Result<String> {
        let of = |iri: &str| {
            column_ref_from_iri(&self.ks.iris, iri)
                .filter(|c| self.table_of(c).is_some_and(|t| t.column(&c.column).is_some_and(|c| !c.is_measure())))
                .ok_or_else(|| anyhow!("{iri} is not a column of a selected table"))
        };
        if columns.is_empty() {
            bail!("choose a column that identifies them")
        }
        let types = self.entity_types();
        let mut tables: Vec<Listed> = vec![];
        for iri in columns.iter().collect::<BTreeSet<_>>() {
            let c = of(iri)?;
            // A column that is published as the key of other things keeps them.
            if let Some(t) = types.iter().filter(|t| t.entries > 0 && !t.off).find(|t| t.on().filter_map(|l| self.key_and_name(l)).any(|k| k.0 == *iri)) {
                bail!("{} identifies {} already", c.display(), t.title);
            }
            tables.push(Listed { table: self.ks.iris.table(&c.table).into_string(), on: true, because: String::new(), roles: Roles { key: c.column, identifies: true, ..Default::default() } });
        }
        if let Some(iri) = label.map(str::trim).filter(|l| !l.is_empty()) {
            let c = of(iri)?;
            let table = self.ks.iris.table(&c.table).into_string();
            let here: Vec<String> = tables.iter().filter(|l| l.table == table).map(|l| l.roles.key.clone()).collect();
            let key = match &here[..] {
                [] => bail!("{} is in none of the tables that identify them", c.display()),
                [one] => one.clone(),
                all => properties::belongs_to(&c.column, all).ok_or_else(|| {
                    anyhow!(
                        "{} has {}, and nothing says which of them {} names. Create the type without a label and add it as a property, where you can say so",
                        c.table.sql_name(),
                        all.join(" and "),
                        c.column
                    )
                })?,
            };
            tables.iter_mut().filter(|l| l.table == table && l.roles.key == key && key != c.column).for_each(|l| l.roles.name = c.column.clone());
        }
        let all: HashSet<String> = tables.iter().filter_map(|l| self.key_and_name(l)).flat_map(|(k, n)| [k, n]).collect();
        if let Some(c) = self.protected(&all).into_iter().min() {
            bail!(
                "{} is marked as secret, and the things would be called like its values. Change that under Tables & columns first",
                column_ref_from_iri(&self.ks.iris, &c).map_or(c, |c| c.display())
            );
        }
        self.choose_entity_type(
            None,
            Chosen { title: Some(title.trim().to_string()), strategy: Some(Strategy { people: self.of_people(all.iter()), ..Default::default() }), tables: Some(tables), off: false },
        )
    }

    /// Whether these columns name people, or point at some. It holds for a table whatever type
    /// somebody puts it in.
    pub(crate) fn of_people<'a>(&self, columns: impl Iterator<Item = &'a String>) -> bool {
        let found = self.guesses();
        let people: HashSet<String> = found.types.iter().filter(|g| g.strategy.people).flat_map(|g| g.tables.iter().filter_map(|l| self.key_and_name(l)).flat_map(|(k, n)| [k, n])).collect();
        let v = self.ks.read();
        columns.flat_map(|c| mapping::targets(v.store, c).into_iter().chain([c.clone()])).any(|c| people.contains(&c))
    }

    /// Dictionaries whose entries are things though no table lists them. Those that were made here
    /// stay in sight when no column is read with them any more.
    pub fn named_lists(&self, types: &[EntityType]) -> Vec<NamedList> {
        self.value_lists(types).into_iter().filter(|l| l.things).collect()
    }

    /// Every dictionary with values that no type has, whether its entries are things or codes.
    pub(crate) fn value_lists(&self, types: &[EntityType]) -> Vec<NamedList> {
        let taken: HashSet<&str> = types.iter().map(|t| t.list.as_str()).collect();
        self.entity_sets()
            .into_iter()
            .filter(|s| !taken.contains(s.iri.as_str()) && s.values > 0)
            .filter_map(|s| {
                let v = self.ks.read();
                let things = v.store.iri(&s.iri, inv::ENTITY_CLASS).is_some();
                let own = s.iri.starts_with(self.ks.iris.base.as_str()) && v.store.objects(&s.iri, dct::SOURCE).next().is_none();
                (own || !s.columns.is_empty()).then(|| NamedList { title: s.title, list: s.iri, entries: s.values, columns: s.columns.into_iter().map(|c| c.0).collect(), own, things })
            })
            .collect()
    }

    /// What one entry of a dictionary is: a `City`. Nothing where nobody said that they are things.
    pub(crate) fn one_in(&self, list: &str) -> Option<String> {
        let v = self.ks.read();
        v.store.iri(list, inv::ENTITY_CLASS).map(|c| invariant_semantic::rules::label_of(v.store, &c)).filter(|l| !l.is_empty())
    }

    pub(crate) fn titled(&self, list: &str) -> String {
        invariant_semantic::rules::label_of(self.ks.read().store, list)
    }

    /// The dictionary of things that is called like a type, if no type has it.
    pub(crate) fn list_called(&self, title: &str) -> Option<String> {
        let called = |t: &str| singular(&t.trim().to_lowercase());
        let types = self.entity_types();
        if let Some(l) = self.named_lists(&types).into_iter().find(|l| called(&l.title) == called(title)) {
            return Some(l.list);
        }
        // One that somebody imported, such as the countries of an ontology.
        let ours = |s: &str| s.starts_with(self.ks.iris.base.as_str()) || types.iter().any(|t| t.list == s);
        self.schemes().iter().find(|s| called(&s.title) == called(title) && !ours(&s.scheme)).map(|s| s.scheme.clone())
    }

    fn as_known(t: &EntityType) -> Known {
        let mut tables: Vec<Listed> = t.on().cloned().collect();
        tables.iter_mut().for_each(|l| l.roles.traits.retain(|k, _| !k.starts_with(properties::TRAIT)));
        let mut strategy = t.strategy.clone();
        strategy.traits.retain(|k, _| !k.starts_with(properties::TRAIT));
        strategy.ignore.clear();
        Known { title: t.title.clone(), tables, strategy: Some(strategy) }
    }

    /// Notes the types that are published, before the tables they were found in change.
    pub(crate) fn remember_types(&self) -> Result<()> {
        let known = self.choices().known;
        let now: Vec<(String, Known)> =
            self.entity_types().into_iter().filter(|t| t.entries > 0 && !t.off).map(|t| (t.slug.clone(), Self::as_known(&t))).filter(|(s, k)| known.get(s) != Some(k)).collect();
        if now.is_empty() {
            return Ok(());
        }
        self.choose(|c| c.known.extend(now))
    }

    /// Changes what a person said about a type, or makes a new one from the tables they name.
    pub fn choose_entity_type(&self, slug: Option<&str>, mut to: Chosen) -> Result<String> {
        Self::without_properties(&mut to);
        for l in to.tables.iter_mut().flatten() {
            let t = self.listed_table(&l.table)?;
            let of = |t: &TableMeta, c: &String| if t.column(c).is_none() { bail!("{} has no column {c}", t.table.sql_name()) } else { Ok(()) };
            of(&t, &l.roles.key)?;
            l.roles.traits.values().try_for_each(|c| of(&t, c))?;
            match &l.roles.names_in {
                Some(n) => {
                    let t = self.listed_table(&n.table)?;
                    [Some(&n.key), Some(&l.roles.name), n.language.as_ref()].into_iter().flatten().try_for_each(|c| of(&t, c))?;
                }
                None => {
                    if !l.roles.name.is_empty() {
                        of(&t, &l.roles.name)?
                    }
                }
            }
            // The key is a name too, unless there is a better one.
            if l.roles.names_in.is_none() && l.roles.key == l.roles.name {
                l.roles.name.clear()
            }
            if l.roles.name.is_empty() && !l.roles.identifies {
                bail!("say what the things in {} are called, or that its column {} identifies them", t.table.sql_name(), l.roles.key);
            }
        }
        let title = to.title.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(String::from);
        let slug = match slug {
            Some(s) => {
                if !self.choices().types.contains_key(s) && self.entity_type(s)?.only_named() {
                    bail!("no table lists them. Choose the columns that name them under Values, or add an identifier to their properties")
                }
                s.to_string()
            }
            None => {
                let named = title.as_deref().unwrap_or_default();
                if !named.chars().any(char::is_alphanumeric) || named.chars().count() > 80 {
                    bail!("give the things a short name, such as \"Machine\"")
                }
                // An address is made of plain letters. A name in others gets one of its own.
                let plain = named.chars().filter(|c| c.is_alphanumeric()).all(|c| c.is_ascii() || c < '\u{250}');
                let s = if plain { slugify(&invariant_semantic::resolve::normalize(named)) } else { format!("type-{}", invariant_core::vocab::short_hash(named)) };
                if to.tables.as_ref().is_none_or(Vec::is_empty) {
                    bail!("choose a column that identifies them")
                }
                // One that was only suggested is what the person says now.
                let all = self.all_types();
                let called = |t: &str| singular(&t.trim().to_lowercase());
                let same = |t: &&EntityType| called(&t.title) == called(named);
                if let Some(t) = all.iter().filter(same).find(|t| t.chosen || t.entries > 0) {
                    bail!("there is a type called \"{}\" already. Add the columns to its identifier", t.title)
                }
                // Two names can have one address, such as Müller and Möller.
                let known = self.choices();
                let listed: HashSet<&str> = all.iter().filter(|t| t.only_named()).map(|t| t.list.as_str()).collect();
                // The address of a dictionary that columns are read with stays its own.
                let taken =
                    |s: &str| listed.contains(self.ks.iris.code_list(s).as_str()) || all.iter().any(|t| t.slug == s && !same(&t)) || known.types.contains_key(s) && !all.iter().any(|t| t.slug == s);
                let (mut slug, mut n) = (s.clone(), 2);
                while taken(&slug) {
                    slug = format!("{s}-{n}");
                    n += 1;
                }
                slug
            }
        };
        self.discovery.found.lock().remove(&slug);
        // A table that joins the others brings what can be compared with them.
        if let Some(tables) = &mut to.tables {
            let had = self.entity_type(&slug).ok();
            let now = to.strategy.clone().or_else(|| self.choices().types.get(&slug)?.strategy.clone()).or_else(|| had.as_ref().map(|t| t.strategy.clone())).unwrap_or_default();
            let mut more = now.clone();
            self.more_to_compare(&mut more, tables, |l| l.roles.traits.is_empty() && !had.iter().flat_map(|t| t.on()).any(|x| x.same_place(l)));
            if more != now {
                to.strategy = Some(more)
            }
            Self::without_properties(&mut to);
        }
        let known = self.entity_type(&slug).ok().map(|t| Self::as_known(&t));
        self.choose(|c| {
            // What somebody leaves out is known as it is now: only what comes later speaks for it.
            if let Some(k) = known {
                if to.off {
                    c.known.insert(slug.clone(), k);
                } else {
                    c.known.entry(slug.clone()).or_insert(k);
                }
            }
            // A table lists the things of one type only, and a column identifies those of one.
            let taken: Vec<Listed> = to.tables.iter().flatten().filter(|l| l.on).cloned().collect();
            for (other, chosen) in &mut c.types {
                if *other != slug {
                    chosen.tables.iter_mut().flatten().filter(|l| taken.iter().any(|x| x.same_place(l))).for_each(|l| l.on = false);
                }
            }
            // What was said before stays until somebody says something else.
            let had = c.types.remove(&slug).unwrap_or_default();
            c.types.insert(slug.clone(), Chosen { title: title.or(had.title), strategy: to.strategy.or(had.strategy), tables: to.tables.or(had.tables), off: to.off });
        })?;
        Ok(slug)
    }

    pub fn listed_table(&self, iri: &str) -> Result<TableMeta> {
        self.table_by_iri(iri).ok_or_else(|| anyhow!("{iri} is not a connected table, or it is not selected"))
    }

    /// Reads and compares these types in the background, one after the other. With `who` each is
    /// put into Review right away; what only a person can decide stays open.
    pub fn start_entities(self: &Arc<Self>, slugs: Vec<String>, who: Option<String>) -> Result<()> {
        let types = self.entity_types();
        for s in &slugs {
            let t = types.iter().find(|t| t.slug == *s).ok_or_else(|| anyhow!("there is no type of entity \"{s}\""))?;
            if let Some(why) = &t.refused {
                bail!("{}: {why}", t.title);
            }
            if t.on().next().is_none() {
                bail!("choose at least one table that lists {}", inside(&t.title));
            }
        }
        if slugs.is_empty() {
            bail!("choose at least one type");
        }
        {
            let mut p = self.discovery.progress.lock();
            if p.running {
                bail!("entities are compared already; wait until that is done");
            }
            *p = Progress { running: true, of: slugs.len(), at: slugs[0].clone(), step: "Starting".into(), ..Default::default() };
        }
        let app = self.clone();
        tokio::spawn(async move {
            for (n, slug) in slugs.iter().enumerate() {
                {
                    let mut p = app.discovery.progress.lock();
                    (p.at, p.done) = (slug.clone(), n);
                }
                if let Err(e) = app.build_type(slug, who.as_deref(), true).await {
                    app.log("error", format!("{slug}: {e:#}"));
                    app.discovery.progress.lock().errors.insert(slug.clone(), format!("{e:#}"));
                }
                app.emit("entities");
            }
            app.discovery.progress.lock().end();
            app.emit("entities");
        });
        Ok(())
    }

    /// Reads and compares one type, and puts what is sure into Review. There is no proposal
    /// where nothing changed.
    pub(crate) async fn build_type(self: &Arc<Self>, slug: &str, who: Option<&str>, asked: bool) -> Result<Option<Proposal>> {
        self.find_entities(slug).await?;
        let Some(who) = who else { return Ok(None) };
        match self.propose_found(slug, who, asked) {
            Ok(p) => Ok(Some(p)),
            Err(e) if resolution::nothing_new(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn entity_progress(&self) -> Progress {
        let mut p = self.discovery.progress.lock().clone();
        if !p.running && self.discovery.following.load(Ordering::SeqCst) > 0 {
            p = Progress { running: true, at: "relationships".into(), of: 1, step: "Connecting entities".into(), ..Default::default() };
        }
        p
    }
}
