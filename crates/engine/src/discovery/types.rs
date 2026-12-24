//! Which kinds of things the connected tables are about.
//!
//! No list of kinds is built in. A table lists things if it has a key, and a name that is about as
//! different as the key. Which tables list the same kind is seen from what they are called, from
//! the relationships between their keys, and from names and identifiers they have in common. What
//! is compared to tell the things apart are the columns that these tables share, by their names or
//! by their values. Nothing is read for
//! this: it follows from the structure and from what the search for relationships learned
//! ([`crate::recover::Fact`]). Every finding says why, and people can correct all of it.

use super::{Listed, NamesIn, Roles};
use crate::app::App;
use crate::classes::plain;
use crate::names::{Documentation, Row};
use crate::recover::{Fact, Facts, named_thing, noun, plural};
use invariant_core::graph::Lookup;
use invariant_core::identity::{How, Strategy, Trait};
use invariant_core::vocab::{ColumnRef, inv};
use invariant_semantic::glossary::{capital, lists_people, names_somebody};
use invariant_semantic::mapping;
use invariant_semantic::model::{ColumnMeta, Sensitivity, SourceMeta, TableMeta, classify_sensitivity};
use invariant_semantic::rules::slugify;
use invariant_semantic::semantics::{singular, table_ref_from_iri};
use invariant_semantic::things::{code_type, table_words, words};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A type as the tables look, before a person says anything.
#[derive(Clone, Debug)]
pub(crate) struct Guess {
    pub slug: String,
    pub title: String,
    pub strategy: Strategy,
    pub tables: Vec<Listed>,
}

/// What the tables look like. Going through a hundred thousand names takes a second.
#[derive(Default)]
pub(crate) struct Guesses {
    pub types: Vec<Guess>,
}

const NAME: [&str; 11] = ["name", "nm", "nam", "bezeichnung", "bez", "title", "titel", "label", "firmenname", "caption", "designation"];
const TEXT: [&str; 7] = ["text", "txt", "description", "desc", "beschreibung", "ltext", "ktext"];
const NUMBER: [&str; 12] = ["id", "number", "no", "nr", "nummer", "code", "key", "num", "sk", "uid", "guid", "uuid"];
/// Says nothing about which name it is.
const EXTRA: [&str; 13] = ["long", "short", "full", "display", "official", "legal", "trading", "local", "english", "german", "lang", "kurz", "std"];

fn has(w: &[String], any: &[&str]) -> bool {
    w.iter().any(|w| any.contains(&w.as_str()))
}

/// The words of a column or table: as written, and as they are explained.
fn said(raw: &str, meaning: &str) -> Vec<String> {
    // `LAND1` and `ORT01` are a country and a city too.
    words(raw)
        .into_iter()
        .chain(words(meaning))
        .flat_map(|w| {
            let bare = w.trim_end_matches(|c: char| c.is_ascii_digit());
            let numbered = (bare.len() > 2 && bare.len() < w.len()).then(|| singular(bare));
            std::iter::once(singular(&w)).chain(numbered)
        })
        .collect()
}

/// A table that lists things.
struct Candidate {
    listed: Listed,
    people: bool,
    source: String,
    noun: Option<String>,
    key: String,
    name: String,
}

/// A table with what is known of its columns.
struct Table<'a> {
    meta: &'a TableMeta,
    iri: String,
    title: String,
    said: Vec<String>,
    columns: Vec<Column<'a>>,
}

struct Column<'a> {
    meta: &'a ColumnMeta,
    iri: String,
    title: String,
    said: Vec<String>,
    fact: Option<&'a Fact>,
}

impl Column<'_> {
    fn kind(&self) -> Option<&str> {
        self.fact.and_then(|f| f.kind.as_deref())
    }
    fn is_text(&self) -> bool {
        let t = self.meta.data_type.to_ascii_lowercase();
        ["char", "text", "string", "utf8"].iter().any(|k| t.contains(k))
    }
    /// It says something in letters, and nothing that is known to be something else.
    fn may_name(&self) -> bool {
        self.is_text() && self.kind().is_none_or(|k| k == "kind:words") && self.fact.is_some_and(|f| !f.code && f.list.is_none())
    }
    fn values(&self) -> u64 {
        self.fact.map_or(0, |f| f.values)
    }
    /// Unknown counts as yes: a source that is paid by use is not read without being asked.
    fn may_be_key(&self) -> bool {
        self.fact.is_none_or(|f| f.key || f.values == 0)
    }
}

/// What a name says besides that it is one: nothing for `product_name` of the products.
fn more_than_a_name(c: &Column, table: &Table) -> bool {
    let w = if c.title.trim().is_empty() { words(&c.meta.name) } else { words(&c.title) };
    let about: HashSet<String> = table.said.iter().cloned().collect();
    w.iter()
        .map(|w| singular(w.trim_end_matches(|c: char| c.is_ascii_digit())))
        .any(|w| !w.is_empty() && !NAME.contains(&w.as_str()) && !TEXT.contains(&w.as_str()) && !EXTRA.contains(&w.as_str()) && !about.contains(&w))
}

impl App {
    /// What the tables look like, made again only when they or the graph changed.
    pub(crate) fn guesses(&self) -> std::sync::Arc<Guesses> {
        // Nothing somebody chose changes how the tables look.
        let at = (self.discovery.changes(), self.ks.head(), self.review.relationships_changed(), 0);
        if let Some((_, g)) = self.discovery.guesses.lock().as_ref().filter(|g| g.0 == at) {
            return g.clone();
        }
        let (metas, documentation, facts) = (self.metas(), self.documentation(), self.facts());
        let g = std::sync::Arc::new(self.guess(&metas, &documentation, &facts));
        *self.discovery.guesses.lock() = Some((at, g.clone()));
        g
    }

    /// The tables with what is known of their columns.
    fn described<'a>(&self, metas: &'a [SourceMeta], documentation: &Documentation, facts: &'a Facts, wanted: impl Fn(&str) -> bool) -> Vec<Table<'a>> {
        let iris = &self.ks.iris;
        let rows: HashMap<&str, &Row> = documentation.rows.iter().map(|r| (r.iri.as_str(), r)).collect();
        let title = |iri: &str| {
            rows.get(iri)
                .map(|r| {
                    let said = [r.title.as_str(), r.comment.as_str(), r.suggestion.as_ref().map_or("", |m| m.name.as_str())];
                    said.into_iter().find(|t| !t.trim().is_empty()).unwrap_or_default().chars().take(80).collect::<String>()
                })
                .unwrap_or_default()
        };
        metas
            .iter()
            .flat_map(|m| &m.tables)
            .filter(|t| !t.is_metric_view() && wanted(iris.table(&t.table).as_str()))
            .map(|t| {
                let iri = iris.table(&t.table).into_string();
                let known = facts.get(&t.table.source);
                let named = title(&iri);
                Table {
                    said: said(&table_words(&t.table.table).join(" "), &named),
                    title: named,
                    meta: t,
                    columns: t
                        .columns
                        .iter()
                        .filter(|c| !c.is_measure())
                        .map(|c| {
                            let iri = iris.column(&t.column_ref(&c.name)).into_string();
                            let title = title(&iri);
                            Column { said: said(&c.name, &title), title, fact: known.and_then(|k| k.get(&iri)), iri, meta: c }
                        })
                        .collect(),
                    iri,
                }
            })
            .collect()
    }

    /// What can be compared once somebody added tables to a type: the columns that say the same as
    /// those that are compared already, and what they have in common besides.
    pub(super) fn more_to_compare(&self, strategy: &mut Strategy, tables: &mut [Listed], added: impl Fn(&Listed) -> bool) {
        // A table that only names them, such as one of measurements, says nothing about each.
        let facts = self.facts();
        let lists =
            |l: &Listed| l.on && (!l.roles.identifies || self.key_and_name(l).and_then(|(key, _)| Some(facts.get(&table_ref_from_iri(&self.ks.iris, &l.table)?.source)?.get(&key)?.key)) == Some(true));
        let at: Vec<usize> = (0..tables.len()).filter(|i| lists(&tables[*i])).collect();
        if at.len() < 2 || !at.iter().any(|i| added(&tables[*i])) {
            return;
        }
        let (metas, documentation) = (self.metas(), self.documentation());
        let known: HashSet<String> = at.iter().map(|i| tables[*i].table.clone()).collect();
        let described = self.described(&metas, &documentation, &facts, |iri| known.contains(iri));
        let by: HashMap<&str, &Table> = described.iter().map(|t| (t.iri.as_str(), t)).collect();
        let members: Vec<(String, String, String)> =
            at.iter().filter(|i| by.contains_key(tables[**i].table.as_str())).filter_map(|i| self.key_and_name(&tables[*i]).map(|(k, n)| (tables[*i].table.clone(), k, n))).collect();
        if members.len() < at.len() {
            return;
        }
        let (traits, columns) = compared(&members.iter().map(|(t, k, n)| (t.as_str(), k.as_str(), n.as_str())).collect::<Vec<_>>(), &by, &HashSet::new());
        for (id, new) in traits {
            let same = at.iter().zip(&columns).find_map(|(i, c)| tables[*i].roles.traits.iter().find(|(_, had)| c.get(&id) == Some(*had)).map(|(k, _)| k.clone()));
            let mut to = same.clone().unwrap_or_else(|| id.clone());
            let mut n = 2;
            while same.is_none() && strategy.traits.contains_key(&to) {
                to = format!("{id}-{n}");
                n += 1;
            }
            for (i, c) in at.iter().zip(&columns) {
                let l = &mut tables[*i];
                if let (Some(c), true) = (c.get(&id), same.is_none() || added(l)) {
                    l.roles.traits.entry(to.clone()).or_insert_with(|| c.clone());
                }
            }
            strategy.traits.entry(to).or_insert(new);
        }
    }

    fn guess(&self, metas: &[SourceMeta], documentation: &Documentation, facts: &Facts) -> Guesses {
        let tables = self.described(metas, documentation, facts, |_| true);

        // Where columns point: what is published, and what waits for a decision.
        let mut points: HashMap<String, BTreeSet<String>> = HashMap::new();
        for e in mapping::edges(self.ks.read().store) {
            points.entry(e.from).or_default().insert(e.to);
        }
        for p in self.waiting_relations(None) {
            if let (Some(a), Some(b), true) = (p.payload["from"].as_str(), p.payload["to"].as_str(), p.payload["with"].as_array().is_none_or(|w| w.is_empty())) {
                points.entry(a.into()).or_default().insert(b.into());
            }
        }

        let mut found: Vec<Candidate> = tables.iter().filter_map(|t| candidate(t, &tables, &points).or_else(|| listed_by_name(t))).collect();
        // Two words that a vocabulary has for one class are one kind of things.
        let classes = self.classes();
        for c in &mut found {
            let table = tables.iter().find(|t| t.iri == c.listed.table);
            let class = c.noun.as_deref().and_then(|n| classes.called(n)).or_else(|| table.and_then(|t| classes.of_table(&t.meta.table, &t.title)));
            if let Some(class) = class {
                c.noun = Some(plain(&class.label));
            }
        }
        // The table with the names of others lists nothing itself.
        let texts: HashSet<String> = found.iter().filter_map(|c| c.listed.roles.names_in.as_ref().map(|n| n.table.clone())).collect();
        found.retain(|c| !texts.contains(&c.listed.table));
        let mut types = together(found, &tables, &points, facts);
        // What a person reads with a dictionary, or as a property of something else, is decided.
        // The columns of a type that is known stay, so that a new table next to them joins it.
        let own: HashSet<String> = self.choices().known.values().flat_map(|k| &k.tables).filter(|l| l.roles.identifies).filter_map(|l| self.key_and_name(l)).map(|k| k.0).collect();
        let decided: HashSet<String> = {
            let v = self.ks.read();
            tables
                .iter()
                .flat_map(|t| &t.columns)
                .filter(|c| !own.contains(&c.iri) && (!mapping::properties(v.store, &c.iri).is_empty() || v.store.iri(&c.iri, inv::USES_CODE_LIST).is_some()))
                .map(|c| c.iri.clone())
                .collect()
        };
        let more = identified(&tables, &points, &types, &decided);
        types.extend(more);
        Guesses { types }
    }

    pub(crate) fn table_by_iri(&self, iri: &str) -> Option<TableMeta> {
        let table = table_ref_from_iri(&self.ks.iris, iri)?;
        self.tables_named(&HashSet::from([table.clone()])).remove(&table)
    }

    /// Another way to say the same: tables whose keys are published as the same numbers.
    pub(crate) fn shared_keys(&self, keys: &[ColumnRef]) -> Vec<usize> {
        let v = self.ks.read();
        let iris: Vec<String> = keys.iter().map(|k| self.ks.iris.column(k).into_string()).collect();
        let mut of: Vec<usize> = (0..keys.len()).collect();
        for (i, k) in iris.iter().enumerate() {
            for to in mapping::targets(v.store, k) {
                if let Some(j) = iris.iter().position(|x| *x == to) {
                    let (a, b) = (of[i], of[j]);
                    of.iter_mut().for_each(|x| {
                        if *x == b {
                            *x = a
                        }
                    });
                }
            }
        }
        // Alone: its numbers are only its own.
        of.iter().map(|g| if of.iter().filter(|x| *x == g).count() > 1 { g + 1 } else { 0 }).collect()
    }
}

fn candidate(t: &Table, all: &[Table], points: &HashMap<String, BTreeSet<String>>) -> Option<Candidate> {
    let find = |f: &dyn Fn(&Column) -> bool| t.columns.iter().find(|c| f(c));
    let first = table_words(&t.meta.table.table).first().cloned().unwrap_or_default();
    if ["fact", "fct", "f"].contains(&first.as_str()) {
        return None;
    }
    let people = lists_people(&t.said);
    // The name of somebody who has to do with it is not its name.
    const OTHER: [&str; 11] = ["first", "last", "user", "contact", "vorname", "nachname", "file", "display", "person", "created", "responsible"];
    let named = |c: &Column| c.is_text() && has(&c.said, &NAME) && (people || !has(&c.said, &OTHER));
    let mut name = find(&|c| named(c) && !more_than_a_name(c, t))
        // Of several names the one that is the most different: `company_name` and not `city_name`.
        .or_else(|| t.columns.iter().filter(|c| named(c) && !people).rev().max_by_key(|c| c.values()))
        .or_else(|| find(&|c| c.is_text() && has(&c.said, &TEXT) && !more_than_a_name(c, t)));
    if people && name.is_none() {
        name = find(&|c| c.is_text() && has(&c.said, &["last", "surname", "nachname", "nachn"]));
    }
    let title = t.title.trim();
    let title =
        ["Dimension ", "Dim ", "Table ", "List of ", "Master data "].iter().find_map(|w| title.get(..w.len()).filter(|s| s.eq_ignore_ascii_case(w)).map(|_| &title[w.len()..])).unwrap_or(title);
    let own = noun(title).or_else(|| noun(&table_words(&t.meta.table.table).join(" ")));
    let about: HashSet<String> = own.iter().flat_map(|n| words(n)).chain(table_words(&t.meta.table.table).iter().map(|w| singular(w))).collect();
    let numbered = |c: &Column| code_type(c.meta) && has(&c.said, &NUMBER) && c.kind().is_none_or(|k| k == "kind:year");
    let pointed = |c: &Column| points.values().any(|to| to.contains(&c.iri));
    let declared = match &t.meta.primary_key[..] {
        [one] => t.columns.iter().find(|c| c.meta.name == *one),
        _ => None,
    };
    let of_table = |c: &Column| {
        let w = words(&c.meta.name);
        w.iter().all(|w| NUMBER.contains(&w.as_str()) || about.contains(&singular(w)))
    };
    let key = declared
        .or_else(|| find(&|c| numbered(c) && c.may_be_key() && of_table(c)))
        .or_else(|| find(&|c| numbered(c) && c.fact.is_some_and(|f| f.key) && pointed(c)))
        .or_else(|| find(&|c| numbered(c) && c.fact.is_some_and(|f| f.key)))
        .or_else(|| find(&|c| code_type(c.meta) && c.fact.is_some_and(|f| f.key) && c.kind().is_none() && Some(&c.iri) != name.map(|n| &n.iri)))
        .or_else(|| find(&|c| numbered(c) && c.fact.is_none() && !points.contains_key(&c.iri)))?;
    if name.is_none() {
        // `substances.substance`: called like what the table lists. Where nothing else says which of
        // the two is the number, its values have to be words, and nothing may point at it. Other
        // tables that have the values of one and not of the other say it too.
        let elsewhere = |c: &Column| c.fact.is_some_and(|f| !f.twins.is_empty());
        let sure = |c: &Column| numbered(key) || declared.is_some() || elsewhere(key) && !elsewhere(c);
        name = find(&|c| {
            c.is_text()
                && c.iri != key.iri
                && own.as_ref().is_some_and(|o| c.said.join(" ") == *o || words(&c.meta.name).iter().map(|w| singular(w)).collect::<Vec<_>>().join(" ") == *o)
                && (sure(c) || c.kind() == Some("kind:words"))
                && !pointed(c)
        });
    }
    if name.is_none() {
        name = find(&|c| c.kind() == Some("kind:words") && c.iri != key.iri && c.values() * 2 >= key.values());
    }
    if name.is_none() && pointed(key) {
        // Others point at its rows by a number, and one column is about as different as that: the
        // models of the machines. That column says which one is meant.
        name = t.columns.iter().filter(|c| c.may_name() && c.iri != key.iri && !points.contains_key(&c.iri) && c.values() * 2 >= key.values()).rev().max_by_key(|c| c.values());
    }
    // Is each row another thing?
    let mut names_in = None;
    let name = match name.filter(|n| n.iri != key.iri) {
        Some(n) => n,
        None => {
            // The names are in a table of texts beside it, one for each language. Another system that
            // has the names lists the things itself.
            let language =
                |x: &'_ Table| x.columns.iter().position(|c| c.kind() == Some("kind:language") || has(&c.said, &["language", "spra", "sprache", "locale"]) || c.meta.name.eq_ignore_ascii_case("lang"));
            let (texts, by) = all.iter().filter(|x| x.iri != t.iri && x.meta.table.source == t.meta.table.source && x.columns.len() <= 8).find_map(|x| {
                let by = x.columns.iter().find(|c| points.get(&c.iri).is_some_and(|p| p.contains(&key.iri)) && c.values() * 10 >= key.values() * 7)?;
                let text = x.columns.iter().filter(|c| c.is_text() && c.iri != by.iri).find(|c| has(&c.said, &NAME) || has(&c.said, &TEXT) || c.kind() == Some("kind:words"))?;
                // Each row says something about one of them and nothing about others.
                let others = x.columns.iter().filter(|c| c.iri != by.iri && points.contains_key(&c.iri)).count();
                // Several names of one, and not by language, are the names of other things: the plants in a region.
                let one_each = x.meta.primary_key == [by.meta.name.clone()] || by.fact.map_or(x.meta.primary_key.len() != 1, |f| f.key);
                (others == 0 && (one_each || language(x).is_some())).then_some(((x, text), by))
            })?;
            let language = language(texts.0).map(|i| &texts.0.columns[i]);
            names_in = Some(NamesIn { table: texts.0.iri.clone(), key: by.meta.name.clone(), language: language.map(|l| l.meta.name.clone()) });
            texts.1
        }
    };
    let list_of_names = names_in.is_some() || {
        let (n, k) = (name.values(), key.values());
        n == 0 || k == 0 || n * 2 >= k
    };
    if !list_of_names {
        return None;
    }
    // An order with a comment, or with the name of its customer, is something that happened. A name
    // that is different in nearly every row is the name of what the row is.
    let happens = t.columns.iter().any(|c| matches!(c.kind(), Some("kind:time" | "kind:date")) || ["date", "time"].iter().any(|k| c.meta.data_type.to_ascii_lowercase().starts_with(k)));
    let outside = t.columns.iter().filter(|c| c.iri != key.iri && points.get(&c.iri).is_some_and(|to| to.iter().any(|x| !x.starts_with(&format!("{}/", t.iri))))).count();
    let own_name = has(&name.said, &NAME) && (!more_than_a_name(name, t) || name.values() > 0 && name.values() * 10 >= key.values() * 9);
    if names_in.is_none() && happens && outside > 0 && !own_name {
        return None;
    }
    let table = t.meta.table.table.clone();
    let because = match &names_in {
        Some(n) => format!("Each {} has its name in {}", key.meta.name, n.table.rsplit('/').next().unwrap_or_default()),
        _ => format!("Each {} of {table} has its own {}", key.meta.name, name.meta.name),
    };
    let label = if t.title.trim().is_empty() { table_words(&t.meta.table.table).join(" ") } else { t.title.clone() };
    Some(Candidate {
        listed: Listed { table: t.iri.clone(), on: true, roles: Roles { key: key.meta.name.clone(), name: name.meta.name.clone(), identifies: false, names_in, traits: BTreeMap::new() }, because },
        people,
        source: t.meta.table.source.clone(),
        noun: own.or_else(|| Some(one_of(&label)).filter(|l| l.split_whitespace().count() <= 4)),
        key: key.iri.clone(),
        name: name.iri.clone(),
    })
}

/// A table that has no number for its things and lists them by their names: a data sheet for each
/// product. Hardly a name is there twice.
fn listed_by_name(t: &Table) -> Option<Candidate> {
    let name = t.columns.iter().find(|c| has(&c.said, &NAME) && !more_than_a_name(c, t) && c.may_name())?;
    let fact = name.fact.filter(|f| f.key || f.once)?;
    if t.meta.primary_key.iter().any(|k| *k != name.meta.name) || lists_people(&t.said) {
        return None;
    }
    let table = &t.meta.table.table;
    let label = if t.title.trim().is_empty() { table_words(table).join(" ") } else { t.title.clone() };
    Some(Candidate {
        listed: Listed {
            table: t.iri.clone(),
            on: true,
            // One that is there twice is one thing in two rows.
            roles: Roles { key: name.meta.name.clone(), identifies: true, ..Default::default() },
            because: if fact.key { format!("Each row of {table} has its own {}", name.meta.name) } else { format!("Nearly each row of {table} has its own {}", name.meta.name) },
        },
        people: false,
        source: t.meta.table.source.clone(),
        noun: noun(&label).or_else(|| noun(&table_words(table).join(" "))),
        key: name.iri.clone(),
        name: name.iri.clone(),
    })
}

/// `G/L account` for "G/L accounts".
pub(crate) fn one_of(title: &str) -> String {
    match title.trim().rsplit_once(' ') {
        Some((start, last)) => format!("{start} {}", singular(last)),
        None => singular(title.trim()),
    }
}

/// A title inside a sentence: `customers`, and `LFA1` as it is.
pub(crate) fn inside(title: &str) -> String {
    title.split(' ').map(|w| if w.chars().filter(|c| c.is_alphabetic()).all(char::is_uppercase) { w.to_string() } else { w.to_lowercase() }).collect::<Vec<_>>().join(" ")
}

/// `an asset`, `a unit`.
pub(crate) fn an(one: &str) -> String {
    format!("{} {one}", if one.starts_with(['a', 'e', 'i', 'o']) { "an" } else { "a" })
}

/// Things that no table lists, though several name them by the same codes: the sensors of the
/// measurements and of the visits. Columns that point at a key are left out: that table lists them.
fn identified(tables: &[Table], points: &HashMap<String, BTreeSet<String>>, listed: &[Guess], decided: &HashSet<String>) -> Vec<Guess> {
    let pointed: HashSet<&String> = points.values().flatten().collect();
    let keys: HashSet<(&str, &str)> = listed.iter().flat_map(|g| &g.tables).map(|l| (l.table.as_str(), l.roles.key.as_str())).collect();
    let mut by: BTreeMap<String, Vec<(&Table, &Column)>> = BTreeMap::new();
    for t in tables {
        for c in t.columns.iter().filter(|c| {
            code_type(c.meta) && c.kind().is_none() && !decided.contains(&c.iri) && !points.contains_key(&c.iri) && !pointed.contains(&c.iri) && !keys.contains(&(t.iri.as_str(), c.meta.name.as_str()))
        }) {
            if let Some((what, _)) = named_thing(&c.meta.name) {
                by.entry(what).or_default().push((t, c));
            }
        }
    }
    let mut taken: HashSet<String> = listed.iter().flat_map(|g| [g.slug.clone(), slugify(&g.title)]).collect();
    by.into_iter()
        .filter_map(|(what, columns)| {
            // The ones that share most values, starting from the column that has the most of them.
            let first = columns.iter().filter(|c| c.1.fact.is_some_and(|f| !f.shared.is_empty())).max_by_key(|c| (c.1.values(), std::cmp::Reverse(&c.1.iri)))?;
            let share = |a: &Column, b: &Column| a.fact.into_iter().flat_map(|f| &f.shared).find(|x| x.0 == b.iri).map_or(0.0, |x| x.1);
            let with: Vec<(&Table, &Column, f64)> =
                columns.iter().filter(|c| c.0.iri != first.0.iri).map(|c| (c.0, c.1, share(first.1, c.1).max(share(c.1, first.1)))).filter(|c| c.2 >= 0.8).collect();
            if with.is_empty() {
                return None;
            }
            let title = capital(&plural(&what));
            let slug = slugify(&title);
            if slug.is_empty() || !taken.insert(slug.clone()) {
                return None;
            }
            let role = |t: &Table, c: &Column, because: String| {
                // `sensor_name` next to `sensor_id`.
                let name = t.columns.iter().find(|n| {
                    n.iri != c.iri && n.is_text() && {
                        let w = words(&n.meta.name);
                        w.split_last().is_some_and(|(l, start)| NAME.contains(&l.as_str()) && start.join(" ") == what)
                    }
                });
                Listed {
                    table: t.iri.clone(),
                    on: true,
                    because,
                    roles: Roles { key: c.meta.name.clone(), name: name.map(|n| n.meta.name.clone()).unwrap_or_default(), identifies: true, ..Default::default() },
                }
            };
            let place = |t: &Table, c: &Column| format!("{}.{}", t.meta.table.table, c.meta.name);
            let best = with.iter().max_by(|a, b| a.2.total_cmp(&b.2))?;
            let mut out = vec![role(first.0, first.1, format!("{:.0} % of the values are the same as in {}, and no table lists them", best.2 * 100.0, place(best.0, best.1)))];
            for (t, c, share) in &with {
                if !out.iter().any(|l| l.table == t.iri) {
                    out.push(role(t, c, format!("{:.0} % of the values are the same as in {}", share * 100.0, place(first.0, first.1))));
                }
            }
            Some(Guess { slug, title, strategy: Strategy { people: lists_people(&words(&what)), ..Default::default() }, tables: out })
        })
        .collect()
}

/// Puts tables together that list the same kind of things.
fn together(found: Vec<Candidate>, tables: &[Table], points: &HashMap<String, BTreeSet<String>>, facts: &Facts) -> Vec<Guess> {
    let mut of: Vec<usize> = (0..found.len()).collect();
    let mut why: HashMap<usize, String> = HashMap::new();
    let mut join = |i: usize, j: usize, text: Option<String>| {
        let (a, b) = (of[i], of[j]);
        if a != b && found[i].people == found[j].people {
            of.iter_mut().for_each(|x| {
                if *x == b {
                    *x = a
                }
            });
            if let Some(t) = text {
                why.entry(j).or_insert(t);
            }
        }
    };
    let table = |c: &Candidate| c.listed.table.rsplit('/').next().map(invariant_core::vocab::dec).unwrap_or_default();
    let at: HashMap<&str, &Table> = tables.iter().map(|t| (t.iri.as_str(), t)).collect();
    let (mut nouns, mut keys, mut names, mut numbers): (HashMap<(&str, bool), usize>, HashMap<&str, usize>, HashMap<&str, usize>, HashMap<&str, usize>) = Default::default();
    for (i, c) in found.iter().enumerate() {
        if let Some(n) = c.noun.as_deref() {
            match nouns.get(&(n, c.people)) {
                Some(&j) => join(j, i, None),
                None => {
                    nouns.insert((n, c.people), i);
                }
            }
        }
        keys.insert(&c.key, i);
        names.insert(&c.name, i);
        // Other numbers that nearly each of them has, such as the one a register gave it.
        let t = at[c.listed.table.as_str()];
        t.columns.iter().filter(|x| x.iri != c.key && x.iri != c.name && t.identifying(x, &c.key)).for_each(|x| {
            numbers.insert(&x.iri, i);
        });
    }
    for (i, c) in found.iter().enumerate() {
        for to in points.get(&c.key).into_iter().flatten() {
            if let Some(&j) = keys.get(to.as_str()).filter(|j| **j != i) {
                join(j, i, Some(format!("Its numbers are those of {}", table(&found[j]))));
            }
        }
        for (iri, share) in facts.get(&c.source).and_then(|f| f.get(&c.name)).map_or(&[][..], |f| &f.twins) {
            if let Some(&j) = names.get(iri.as_str()).filter(|j| **j != i && *share >= 0.5) {
                join(j, i, Some(format!("{:.0} % of its names are in {} too", share * 100.0, table(&found[j]))));
            }
        }
        for x in at[c.listed.table.as_str()].columns.iter().filter(|x| numbers.get(x.iri.as_str()) == Some(&i)) {
            for (iri, share) in x.fact.map_or(&[][..], |f| &f.twins) {
                if let Some(&j) = numbers.get(iri.as_str()).filter(|j| **j != i && *share >= 0.3) {
                    join(j, i, Some(format!("{:.0} % of the values of {} are in {} too", share * 100.0, x.meta.name, table(&found[j]))));
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    of.iter().enumerate().for_each(|(i, g)| groups.entry(*g).or_default().push(i));
    let used: HashSet<&str> = points.values().flatten().map(String::as_str).collect();
    let mut taken: HashSet<String> = HashSet::new();
    let mut out: Vec<Guess> = groups
        .into_values()
        .map(|members| {
            let mut votes: BTreeMap<&str, usize> = BTreeMap::new();
            members.iter().filter_map(|i| found[*i].noun.as_deref()).for_each(|n| *votes.entry(n).or_default() += 1);
            let noun = votes.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.len().cmp(&a.0.len())).then(b.0.cmp(a.0))).map(|v| v.0.to_string()).unwrap_or_else(|| table(&found[members[0]]));
            // A code stays as the table writes it: `LFA1`, and not `Lfa1`.
            let code = |i: &usize| found[*i].listed.table.rsplit('/').next().filter(|t| t.eq_ignore_ascii_case(&noun)).map(String::from);
            let title = if words(&noun).iter().any(|w| invariant_semantic::glossary::cryptic(w)) {
                members.iter().find_map(code).map_or_else(|| capital(&noun), |t| capital(&t))
            } else {
                capital(&plural(&noun))
            };
            let mut slug = slugify(&title);
            if slug.is_empty() || !taken.insert(slug.clone()) {
                slug = slugify(&format!("{title} {}", found[members[0]].source));
                let mut n = 2;
                while !taken.insert(slug.clone()) {
                    slug = format!("{}-{n}", slug.trim_end_matches(|c: char| c == '-' || c.is_ascii_digit()));
                    n += 1;
                }
            }
            let (traits, columns) = compared(&members.iter().map(|i| (found[*i].listed.table.as_str(), found[*i].key.as_str(), found[*i].name.as_str())).collect::<Vec<_>>(), &at, &used);
            let strategy = Strategy { people: found[members[0]].people, traits, ..Default::default() };
            let tables = members
                .iter()
                .zip(columns)
                .map(|(i, traits)| {
                    let mut l = found[*i].listed.clone();
                    l.roles.traits = traits;
                    if let Some(w) = why.get(i) {
                        l.because = format!("{}. {w}", l.because);
                    }
                    l
                })
                .collect();
            Guess { slug, title, strategy, tables }
        })
        .collect();
    out.sort_by(|a, b| b.tables.len().cmp(&a.tables.len()).then(a.title.cmp(&b.title)));
    out
}

/// The columns that tables of one type have in common: they tell the things apart, or support that
/// two are one. What goes together is seen from their names or from their values. A number that
/// only one of them has counts where other tables point to it (`used`): they know the thing by it.
/// A member is its table, with the columns that have its key and its name.
fn compared(members: &[(&str, &str, &str)], at: &HashMap<&str, &Table>, used: &HashSet<&str>) -> (BTreeMap<String, Trait>, Vec<BTreeMap<String, String>>) {
    /// Suggested to compare besides what identifies a thing: the best known ones, so that a person
    /// can look at them. Others can be added by hand.
    const MOST: usize = 6;
    /// Different values from which on a column says something about a thing.
    const VALUES: u64 = 5;
    let mut out: Vec<BTreeMap<String, String>> = vec![BTreeMap::new(); members.len()];
    if members.len() < 2 && used.is_empty() {
        return (BTreeMap::new(), out);
    }
    let mut all: Vec<(usize, &Column, bool)> = vec![];
    for (n, (table, key, name)) in members.iter().enumerate() {
        let t = at[table];
        all.extend(
            t.columns
                .iter()
                .filter(|c| c.iri != *key && c.iri != *name && t.says_something(c) && (c.values() >= VALUES || c.fact.is_none_or(|f| f.values == 0 || f.list.is_some())))
                .map(|c| (n, c, t.identifying(c, key))),
        );
    }
    // What a column is about, without the words that every column has.
    let about = |n: usize, c: &Column| -> BTreeSet<String> {
        let t = at[members[n].0];
        let own = if c.title.trim().is_empty() { words(&c.meta.name) } else { words(&c.title) };
        own.iter().map(|w| singular(w)).filter(|w| ![&NUMBER[..], &NAME[..], &EXTRA[..]].iter().any(|l| l.contains(&w.as_str())) && !t.said.contains(w)).collect()
    };
    let words_of: Vec<BTreeSet<String>> = all.iter().map(|(n, c, _)| about(*n, c)).collect();
    let mut of: Vec<usize> = (0..all.len()).collect();
    for i in 0..all.len() {
        for j in 0..i {
            let ((x, a, _), (y, b, _)) = (&all[i], &all[j]);
            let twins = |a: &Column, b: &Column| a.fact.is_some_and(|f| f.twins.iter().any(|(iri, _)| *iri == b.iri));
            let lists = |a: &Column, b: &Column| matches!((a.fact.and_then(|f| f.list.as_ref()), b.fact.and_then(|f| f.list.as_ref())), (Some(x), Some(y)) if x.0 == y.0);
            if x == y || !(!words_of[i].is_empty() && words_of[i] == words_of[j] || twins(a, b) || twins(b, a) || lists(a, b)) {
                continue;
            }
            let (p, q) = (of[i], of[j]);
            // One table says it once: a second column with the same is something else.
            let tables = |g: usize| all.iter().zip(&of).filter(|(_, x)| **x == g).map(|(c, _)| c.0).collect::<BTreeSet<_>>();
            if p != q && tables(p).is_disjoint(&tables(q)) {
                of.iter_mut().for_each(|x| {
                    if *x == p {
                        *x = q
                    }
                });
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    of.iter().enumerate().for_each(|(i, g)| groups.entry(*g).or_default().push(i));
    let identifies = |g: &[usize]| g.iter().all(|i| all[*i].2);
    let mut groups: Vec<Vec<usize>> = groups.into_values().filter(|g| g.len() > 1 || identifies(g) && used.contains(all[g[0]].1.iri.as_str())).collect();
    groups.sort_by_key(|g| (!identifies(g), std::cmp::Reverse(g.len()), std::cmp::Reverse(g.iter().map(|i| all[*i].1.values()).max()), g[0]));
    let mut traits: BTreeMap<String, Trait> = BTreeMap::new();
    for (_, g) in groups.into_iter().enumerate().filter(|(n, g)| *n < MOST || identifies(g)).collect::<Vec<_>>() {
        // Called like the column that says it in the plainest way.
        let name = g
            .iter()
            .map(|i| all[*i].1)
            .map(|c| if c.title.trim().is_empty() { words(&c.meta.name).join(" ") } else { c.title.trim().to_string() })
            .min_by_key(|n| (words(n).iter().any(|w| invariant_semantic::glossary::cryptic(w)), n.chars().count(), n.clone()))
            .unwrap_or_default();
        let (first, mut n) = (slugify(&name), 2);
        let mut id = first.clone();
        while traits.contains_key(&id) {
            id = format!("{first}-{n}");
            n += 1;
        }
        for i in &g {
            out[all[*i].0].insert(id.clone(), all[*i].1.meta.name.clone());
        }
        traits.insert(id, Trait { name: capital(&name), how: if identifies(&g) { How::Identifier } else { How::Fact }, ignore: None });
    }
    (traits, out)
}

impl Table<'_> {
    /// Something that can be compared: no quantity, no date, no yes or no, no secret and nobody's name.
    fn says_something(&self, c: &Column) -> bool {
        let t = c.meta.data_type.to_ascii_lowercase();
        let quantity = !c.is_text() && !has(&c.said, &NUMBER);
        code_type(c.meta)
            && !quantity
            && !["date", "time", "bool"].iter().any(|k| t.starts_with(k))
            && c.kind().is_none_or(|k| k == "kind:words")
            && !names_somebody(&c.meta.name)
            && classify_sensitivity(c.meta) != Sensitivity::Secret
    }
    /// A number that nearly each thing has, and hardly two of them.
    fn identifying(&self, c: &Column, key: &str) -> bool {
        let all = self.columns.iter().find(|k| k.iri == key).map_or(0, |k| k.values());
        let least = if has(&c.said, &NUMBER) { 5 } else { 9 };
        self.says_something(c) && c.kind().is_none() && all >= 10 && c.values() * 10 >= all * least
    }
}
