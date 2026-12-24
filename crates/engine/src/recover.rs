//! Recovers what tables and columns mean where nobody wrote it down, for any system.
//!
//! No list of the tables of some product is needed. What is used is in the data already:
//!
//! 1. **What it points at.** A column that holds the keys of the cost centers is a cost center,
//!    whatever it is called. And if `customer_number` of the web shop points at `T010.F001`, that
//!    is the number of a customer, and `T010` lists customers.
//! 2. **What its values look like** ([`invariant_query::kinds`]): dates, units, web addresses. And which
//!    published dictionary they are from.
//! 3. **Where the same values are.** Most values of `F003` are also in `customers.city`.
//! 4. **What the system says about itself.** Many have a table with the names of their tables
//!    and columns, and a text for each. It is found by its values, and read.
//! 5. **What is described elsewhere:** the same name in another table, and the short forms that
//!    can be learned from it. `CUST_SEG`, described as "Customer segment", explains `CUST`.
//!
//! What is known spreads from table to table along these ways. So one name that a person writes
//! names everything connected to it, at once and without reading the data again.
//!
//! The result is a suggestion with its reason. It counts as sure only if the reasons are strong
//! and do not contradict each other. No model is asked, and no value is kept.

use crate::app::App;
use crate::ask::table_sql;
use crate::names::{Row, Sees, State};
use crate::relate::Read;
use anyhow::Result;
use invariant_core::identity::NOTHING;
use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_query::kinds;
use invariant_query::marks::Marks;
use invariant_query::marks::mark;
use invariant_semantic::glossary::{Entry, Glossary, Meaning, capital, cryptic};
use invariant_semantic::joins;
use invariant_semantic::mapping;
use invariant_semantic::model::TableMeta;
use invariant_semantic::semantics::{SchemeProfile, named_like, singular, term_odds};
use invariant_semantic::things::{table_words, words};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

const STATE: &str = "recovered.json";
/// From here on a suggestion can be accepted together with others.
const SURE: f64 = 0.8;
/// Below this it is not worth a look.
const WEAK: f64 = 0.45;
/// How far a name travels from table to table.
const ROUNDS: usize = 5;

/// What a search learned of a table or column. There is no value of the data in it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    /// See [`kinds::KINDS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default)]
    pub share: f64,
    /// It is different in each row, as a key is.
    #[serde(default)]
    pub key: bool,
    /// Hardly a value is in two rows, whether it looks like a key or not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub once: bool,
    /// Its values are plain numbers or written to one form, as codes are. Names are not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub code: bool,
    /// How many different values it has, about.
    #[serde(default)]
    pub values: u64,
    /// Columns that have most of its values too, with the share.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub twins: Vec<(String, f64)>,
    /// The same for columns that name one kind of thing by their names, such as `sensor_id` and
    /// `sensor`. No table has to list the things.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<(String, f64)>,
    /// The published dictionary that has nearly all of its values, with the share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<(String, f64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<Told>,
}

/// What a table of the system itself says about another table or column.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Told {
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// The table that says so.
    pub by: String,
}

/// By source, then by the IRI of the table or column.
pub type Facts = HashMap<String, BTreeMap<String, Fact>>;

#[derive(Default)]
pub struct Recovered {
    facts: RwLock<Option<Arc<Facts>>>,
}

/// What a column of a search looks like.
#[derive(Clone, Debug)]
pub(crate) struct Look {
    pub column: ColumnRef,
    pub kind: &'static kinds::Kind,
    pub share: f64,
}

/// A name that may fit.
#[derive(Clone, Debug)]
struct Idea {
    name: String,
    strength: f64,
    because: String,
    /// A person wrote it, and the join it came along is confirmed. What the data only suggests
    /// does not make it doubtful.
    said: bool,
}

/// A name to compare: `Customer no.` and `customer number` are the same.
fn same_name(name: &str) -> BTreeSet<String> {
    words(name)
        .iter()
        .map(|w| match singular(w).as_str() {
            "no" | "nr" | "num" | "id" | "code" | "key" => "number".to_string(),
            "reference" | "ref" => "number".to_string(),
            w => w.to_string(),
        })
        .filter(|w| !["the", "of", "a"].contains(&w.as_str()))
        .collect()
}

/// `F001`, `COL_7`, `A`: a place and no name, so the same one in another table is another thing.
fn placed(name: &str) -> bool {
    let w = words(name);
    let letters: String = name.chars().filter(|c| c.is_alphabetic()).collect::<String>().to_lowercase();
    letters.chars().count() <= 2
        || name.chars().any(|c| c.is_ascii_digit())
            && (["col", "column", "field", "fld", "feld", "attr", "attribute", "spalte", "val", "value", "usrfld", "userfield", "custom", "text"].contains(&letters.as_str())
                || w.len() == 1 && letters.chars().count() <= 3)
}

/// Words that need the name of the table to say something.
const BARE: [&str; 13] = ["id", "key", "code", "number", "no", "nr", "name", "text", "title", "description", "label", "value", "type"];

pub(crate) fn plural(noun: &str) -> String {
    match noun {
        n if n.split(' ').next_back().is_some_and(|w| ["data", "information", "staff", "equipment", "personnel", "people", "inventory", "software"].contains(&w)) => n.to_string(),
        n if n.ends_with('y') && !["ay", "ey", "oy", "uy"].iter().any(|e| n.ends_with(e)) => format!("{}ies", &n[..n.len() - 1]),
        n if ["s", "x", "ch", "sh"].iter().any(|e| n.ends_with(e)) => format!("{n}es"),
        n => format!("{n}s"),
    }
}

/// The thing a table lists: `customer` for "Customers by region".
pub(crate) fn noun(table: &str) -> Option<String> {
    let head = [" by ", " per ", " of ", ":", ",", "("].iter().fold(table, |t, s| t.split(s).next().unwrap_or(t));
    let mut w = words(head);
    if w.is_empty() || w.len() > 3 || w.iter().any(|w| cryptic(w)) {
        return None;
    }
    let last = w.pop()?;
    w.push(singular(&last));
    Some(w.join(" "))
}

/// `customer` for "Customer number".
pub(crate) fn thing(key: &str) -> Option<String> {
    let mut w = words(key);
    let keyed = w.last().is_some_and(|l| ["id", "key", "code", "number", "no", "nr"].contains(&l.as_str()));
    if keyed {
        w.pop();
    }
    (!w.is_empty() && w.len() <= 3 && !w.iter().any(|w| cryptic(w))).then(|| w.join(" "))
}

/// The thing a column names by its name, and whether that says it is a number of it: `sensor` for
/// `sensor_id` and for `sensor`.
pub(crate) fn named_thing(column: &str) -> Option<(String, bool)> {
    let what = thing(column)?;
    let numbered = words(column).len() > what.split(' ').count();
    let mut w: Vec<&str> = what.split(' ').collect();
    let last = singular(w.pop()?);
    w.push(&last);
    // `key_code` names nothing.
    (last.chars().count() >= 3 && !BARE.contains(&last.as_str())).then(|| (w.join(" "), numbered))
}

/// For columns that name the same thing by their names those with the same values, and the share.
/// At least one of them has to say that it is a number.
///
/// Under one name a few codes such as `WTG-104` are no coincidence. Numbers that count from one
/// are the same everywhere, so they only say something within one source and under the very same
/// name.
fn same_things(read: &[Read], plain: impl Fn(&ColumnRef) -> bool) -> Vec<(ColumnRef, Vec<(ColumnRef, f64)>)> {
    /// Codes that have to be there, and numbers that count.
    const CODES: usize = 5;
    const COUNTED: usize = 12;
    /// Those with the most values stand for all: there can be hundreds with one name.
    const HUBS: usize = 3;
    const KEPT: usize = 8;
    let mut by: BTreeMap<String, (bool, Vec<usize>)> = BTreeMap::new();
    for (i, r) in read.iter().enumerate().filter(|(_, r)| r.marks.kept.len() >= CODES && plain(&r.column)) {
        if let Some((what, numbered)) = named_thing(&r.column.column) {
            let e = by.entry(what).or_default();
            e.0 |= numbered;
            e.1.push(i);
        }
    }
    let mut out: BTreeMap<usize, Vec<(usize, f64)>> = BTreeMap::new();
    for (_, mut all) in by.into_values().filter(|g| g.0 && g.1.len() > 1) {
        all.sort_by_key(|i| (std::cmp::Reverse(read[*i].marks.distinct()), *i));
        let mut of_source: HashMap<&str, usize> = HashMap::new();
        let hubs: Vec<usize> = all
            .iter()
            .enumerate()
            .filter(|(n, i)| {
                let k = of_source.entry(&read[**i].column.table.source).or_default();
                *k += 1;
                *n < HUBS || *k < HUBS
            })
            .map(|x| *x.1)
            .collect();
        for h in hubs {
            let marks: HashSet<u64> = read[h].marks.kept.iter().copied().collect();
            for &i in all.iter().filter(|i| read[**i].column.table != read[h].column.table) {
                let (a, b) = (&read[i], &read[h]);
                let counted = a.marks.density() > 0.3 || b.marks.density() > 0.3;
                if counted && (a.column.table.source != b.column.table.source || words(&a.column.column) != words(&b.column.column)) {
                    continue;
                }
                let compared = a.marks.comparable(&b.marks);
                let share = a.marks.kept.iter().take(compared).filter(|m| marks.contains(m)).count() as f64 / compared.max(1) as f64;
                if compared < if counted { COUNTED } else { CODES } || share < 0.8 {
                    continue;
                }
                for (x, y) in [(i, h), (h, i)] {
                    let known = out.entry(x).or_default();
                    if known.len() < KEPT && !known.iter().any(|k| k.0 == y) {
                        known.push((y, share));
                    }
                }
            }
        }
    }
    out.into_iter().map(|(i, f)| (read[i].column.clone(), f.into_iter().map(|(j, s)| (read[j].column.clone(), (s * 1000.0).round() / 1000.0)).collect())).collect()
}

/// The first words of a comment, if they can be a name.
fn title_in(comment: &str) -> Option<String> {
    let first = comment.split(['.', ';', '(', '\n', ':']).next().unwrap_or_default().trim();
    (!first.is_empty() && first.chars().count() <= 60 && first.split_whitespace().count() <= 7).then(|| first.to_string())
}

/// The name of one column as another one takes it over: a `customer reference` holds the number of
/// a customer, and inside of the CRM nobody says "CRM customer number".
fn passed_on(name: &str, to: &str) -> String {
    let own = to.to_lowercase();
    let mut w: Vec<&str> = name.split_whitespace().collect();
    if w.len() > 1 && w.last().is_some_and(|l| ["ref", "reference", "link", "fk"].contains(&l.to_lowercase().as_str())) {
        w.pop();
        w.push("number");
    }
    if w.len() > 1 && words(&own).iter().any(|o| o.eq_ignore_ascii_case(w[0])) {
        w.remove(0);
    }
    capital(&w.join(" "))
}

/// What a row is called for sure enough to be passed on, and how sure that is.
fn known(row: &Row, table: Option<&str>) -> Option<(String, f64)> {
    if !row.title.trim().is_empty() {
        return Some((row.title.clone(), 1.0));
    }
    if let Some(t) = title_in(&row.comment) {
        return Some((t, 0.95));
    }
    let raw = row.column.as_ref().unwrap_or(&row.table.table);
    let sure = row.suggestion.as_ref().filter(|m| m.sure && !m.name.is_empty());
    let name = match (sure, row.state) {
        (Some(m), _) => m.name.clone(),
        (None, State::Clear) => if row.column.is_some() { words(raw) } else { table_words(raw) }.join(" "),
        _ => return None,
    };
    let w = words(&name);
    if w.iter().all(|w| BARE.contains(&w.as_str())) {
        // `id` of the customers is the number of a customer.
        let of = noun(table?)?;
        let what = if w.iter().any(|w| ["id", "key", "code", "number", "no", "nr"].contains(&w.as_str())) { "number".to_string() } else { w.join(" ") };
        return Some((capital(&format!("{of} {what}")), 0.85));
    }
    Some((capital(&name), if sure.is_some() { 0.9 } else { 0.88 }))
}

/// Short forms that descriptions explain: the words of `CUST_SEG` in "Customer segment".
fn learned<'a>(described: impl Iterator<Item = (&'a str, &'a str, String)>) -> Vec<Entry> {
    let mut found: BTreeMap<String, BTreeMap<String, (usize, String)>> = BTreeMap::new();
    for (name, text, place) in described {
        let (short, long) = (words(name), words(text));
        let mut from = 0;
        for s in &short {
            // In the same order, each word once.
            let Some(at) = long[from..].iter().position(|l| explains(s, l)).map(|p| p + from) else { continue };
            from = at + 1;
            if cryptic(s) && *s != long[at] {
                let e = found.entry(s.clone()).or_default().entry(long[at].clone()).or_insert((0, place.clone()));
                e.0 += 1;
            }
        }
    }
    found
        .into_iter()
        .filter_map(|(short, long)| {
            let all: usize = long.values().map(|l| l.0).sum();
            let (word, (n, place)) = long.into_iter().max_by_key(|(_, l)| l.0)?;
            // Twice, and hardly ever something else.
            (n >= 2 && n * 5 >= all * 4).then(|| Entry { short: short.to_uppercase(), name: word, description: place, source: None })
        })
        .collect()
}

/// `cust` is short for `customer`: it begins alike, and its letters come in the same order.
fn explains(short: &str, long: &str) -> bool {
    let (s, l) = (short.chars().count(), long.chars().count());
    if short == long {
        return true;
    }
    let mut rest = long.chars();
    s >= 2 && l > s && l >= 4 && short.chars().next() == long.chars().next() && short.chars().all(|c| rest.any(|x| x == c))
}

/// At most how likely it is that `hit` of `of` values are in a list where each is by a chance of `odds`
/// (Chernoff's bound).
fn so_many_by_chance(hit: f64, of: f64, odds: f64) -> f64 {
    let share = (hit / of).min(1.0);
    if odds >= share {
        return 1.0;
    }
    let part = |a: f64, b: f64| if a > 0.0 { a * (a / b).ln() } else { 0.0 };
    (-of * (part(share, odds) + part(1.0 - share, 1.0 - odds))).exp()
}

/// The published dictionaries by the marks of their entries.
struct Lists {
    names: Vec<String>,
    titles: Vec<String>,
    /// The lists that have a value, each with the chance that it is there without meaning it.
    of: HashMap<u64, Vec<(usize, f64)>>,
    sizes: Vec<usize>,
}

impl Lists {
    fn of(schemes: &[Arc<SchemeProfile>]) -> Lists {
        let mut of: HashMap<u64, Vec<(usize, f64)>> = HashMap::new();
        for (n, s) in schemes.iter().enumerate() {
            for (term, odds) in term_odds(s) {
                of.entry(mark(term)).or_default().push((n, odds));
            }
        }
        Lists { names: schemes.iter().map(|s| s.scheme.clone()).collect(), titles: schemes.iter().map(|s| s.title.clone()).collect(), sizes: schemes.iter().map(|s| s.terms.len()).collect(), of }
    }

    /// The one that has nearly all values of a column, unless they may be in it by chance: two
    /// letters are in any list of codes. A column that is called like the list means it. Where only
    /// most values are in it, the others are written differently or missing, and it has to be far
    /// more than chance gives, whatever the column is called. Of several the one with the most of
    /// them, then the one with the fewest others.
    ///
    /// `N/A` is not missing in a list that has no such entry.
    fn fitting(&self, m: &Marks, column: &str) -> Option<(String, f64)> {
        const SHARE: f64 = 0.9;
        const MOST: f64 = 0.5;
        const CHANCE: f64 = 0.001;
        if m.kept.is_empty() || !m.complete() {
            return None;
        }
        let nothing: Vec<u64> = NOTHING.iter().map(|w| mark(w)).filter(|w| m.kept.binary_search(w).is_ok()).collect();
        let has = |list: usize, w: &u64| self.of.get(w).is_some_and(|l| l.iter().any(|(x, _)| *x == list));
        let asked = |list: usize| (m.kept.len() - nothing.iter().filter(|w| !has(list, w)).count()) as f64;
        // For each list how many are there, the chance that all of these are, and the sum of the chances.
        let mut hits: BTreeMap<usize, (usize, f64, f64)> = BTreeMap::new();
        for (list, odds) in m.kept.iter().filter_map(|x| self.of.get(x)).flatten() {
            let h = hits.entry(*list).or_insert((0, 1.0, 0.0));
            *h = (h.0 + 1, h.1 * odds, h.2 + odds);
        }
        let (list, (hit, ..)) = hits
            .into_iter()
            .filter(|(l, (hit, chance, odds))| {
                let (hit, of) = (*hit as f64, asked(*l));
                hit >= of * SHARE && (*chance <= CHANCE || named_like(column, &self.titles[*l])) || hit > of * MOST && so_many_by_chance(hit, of, odds / hit) <= CHANCE
            })
            .max_by_key(|(l, (hit, ..))| (*hit, std::cmp::Reverse(self.sizes[*l]), std::cmp::Reverse(*l)))?;
        Some((self.names[list].clone(), (hit as f64 / asked(list) * 1000.0).round() / 1000.0))
    }
}

impl App {
    /// What the searches learned, by source.
    pub(crate) fn facts(&self) -> Arc<Facts> {
        if let Some(f) = self.recovered.facts.read().as_ref() {
            return f.clone();
        }
        let mut f: Facts = self.ks.state.read(STATE).unwrap_or_default();
        // Kinds that former versions knew say nothing any more.
        for f in f.values_mut().flat_map(|k| k.values_mut()).filter(|f| f.kind.as_deref().is_some_and(|k| kinds::by_id(k).is_none())) {
            (f.kind, f.share) = (None, 0.0);
        }
        let f = Arc::new(f);
        self.recovered.facts.write().get_or_insert(f).clone()
    }

    /// Compares what the last search saw with the dictionaries that are there now, such as the
    /// entities that were published since. Nothing is read for it.
    pub(crate) fn learn_lists(&self) -> Result<()> {
        let lists = Lists::of(&self.schemes());
        let mut facts = (*self.facts()).clone();
        self.relations.each_read(|r| {
            let iri = self.ks.iris.column(&r.column).into_string();
            if let Some(f) = facts.get_mut(&r.column.table.source).and_then(|k| k.get_mut(&iri)).filter(|f| f.kind.as_deref().is_none_or(|k| k == "kind:words")) {
                f.list = lists.fitting(&r.marks, &r.column.column);
            }
        });
        if facts == *self.facts() { Ok(()) } else { self.keep_facts(facts) }
    }

    pub fn fact(&self, column: &ColumnRef) -> Option<Fact> {
        self.facts().get(&column.table.source)?.get(self.ks.iris.column(column).as_str()).cloned()
    }

    fn keep_facts(&self, facts: Facts) -> Result<()> {
        self.ks.state.write(STATE, &facts)?;
        *self.recovered.facts.write() = Some(Arc::new(facts));
        self.meanings_changed();
        Ok(())
    }

    /// What was made from the meanings is made again when somebody needs it.
    pub(crate) fn meanings_changed(&self) {
        *self.documentation.write() = None;
        *self.search_index.write() = None;
        self.discovery.tables_changed();
    }

    pub(crate) fn forget_facts(&self, source: &str) -> Result<()> {
        let mut facts = (*self.facts()).clone();
        if facts.remove(source).is_some() { self.keep_facts(facts) } else { Ok(()) }
    }

    /// Learns from what a search read. `read` and `looks` are of `tables`; `anew` are those that
    /// were not only remembered.
    pub(crate) async fn learn(self: &Arc<Self>, read: &Arc<Vec<Read>>, looks: Vec<Look>, tables: &HashSet<TableRef>, anew: &HashSet<TableRef>) -> Result<()> {
        let iris = &self.ks.iris;
        let before = self.facts();
        let mut facts = (*before).clone();
        // What is said about a table that was not read this time stays.
        let mut told: HashMap<(String, String), Told> = HashMap::new();
        for (source, known) in &mut facts {
            for (iri, f) in known.iter_mut() {
                if let Some(t) = f.told.take() {
                    told.insert((source.clone(), iri.clone()), t);
                }
            }
        }
        for t in tables {
            if let Some(known) = facts.get_mut(&t.source) {
                // The IRI of a column is that of its table with its name behind.
                let of = format!("{}/", iris.table(t).as_str());
                let columns: Vec<String> = known.range(of.clone()..).take_while(|(k, _)| k.starts_with(&of)).map(|(k, _)| k.clone()).collect();
                columns.iter().for_each(|c| {
                    known.remove(c);
                });
            }
        }
        let lists = Lists::of(&self.schemes());
        for r in read.iter() {
            let f = facts.entry(r.column.table.source.clone()).or_default().entry(iris.column(&r.column).into_string()).or_default();
            *f = Fact { key: r.is_key(), once: r.marks.nearly_single(), code: r.is_code(), values: r.marks.distinct(), ..Default::default() };
            if let Some((k, share)) = kinds::listed(&r.marks) {
                (f.kind, f.share) = (Some(k.id.into()), share);
            } else {
                f.list = lists.fitting(&r.marks, &r.column.column);
            }
        }
        for l in looks {
            let f = facts.entry(l.column.table.source.clone()).or_default().entry(iris.column(&l.column).into_string()).or_default();
            if kinds::enough(l.kind, l.share) {
                (f.kind, f.share) = (Some(l.kind.id.into()), l.share);
            }
        }
        let kinds_of: HashMap<String, bool> = facts.values().flatten().map(|(iri, f)| (iri.clone(), f.kind.as_deref().is_none_or(|k| k == "kind:words"))).collect();
        let (all, unclear) = (read.clone(), self.unclear_columns());
        // Values of a known kind are explained by it.
        let plain: HashSet<String> = facts.values().flatten().filter(|(_, f)| f.kind.is_none()).map(|(iri, _)| iri.clone()).collect();
        let compared: HashSet<String> = facts.values().flatten().filter(|(_, f)| f.kind.as_deref().is_none_or(|k| k == "kind:words")).map(|(iri, _)| iri.clone()).collect();
        let base = self.ks.iris.clone();
        let (twins, shared) = tokio::task::spawn_blocking(move || {
            let shared = same_things(&all, |c| plain.contains(base.column(c).as_str()));
            (
                twins(
                    &all,
                    |c| {
                        let iri = base.column(c).into_string();
                        (unclear.contains(&iri), kinds_of.get(&iri).copied().unwrap_or(true))
                    },
                    |c| compared.contains(base.column(c).as_str()),
                ),
                shared,
            )
        })
        .await?;
        for (c, of) in shared {
            if let Some(f) = facts.get_mut(&c.table.source).and_then(|k| k.get_mut(iris.column(&c).as_str())) {
                f.shared = of.into_iter().map(|(c, share)| (iris.column(&c).into_string(), share)).collect();
            }
        }
        for (c, of) in twins {
            if let Some(f) = facts.get_mut(&c.table.source).and_then(|k| k.get_mut(iris.column(&c).as_str())) {
                f.twins = of.into_iter().map(|(c, share)| (iris.column(&c).into_string(), share)).collect();
            }
        }
        for (source, found) in self.described_by_itself(read, anew).await {
            // A table that was read again says what counts now.
            let by: HashSet<&String> = found.values().map(|t| &t.by).collect();
            told.retain(|(s, _), t| *s != source || !by.contains(&t.by));
            told.extend(found.into_iter().map(|(iri, t)| ((source.clone(), iri), t)));
        }
        for ((source, iri), t) in told {
            facts.entry(source).or_default().entry(iri).or_default().told = Some(t);
        }
        let connected: HashSet<String> = self.source_configs().into_iter().map(|c| c.id).collect();
        facts.retain(|s, _| connected.contains(s));
        if facts == *before {
            return Ok(());
        }
        self.keep_facts(facts)?;
        Ok(())
    }

    /// Columns whose names do not say what they hold.
    fn unclear_columns(&self) -> HashSet<String> {
        let (glossary, own) = (self.glossary(), self.own_names());
        self.selected_as_told()
            .iter()
            .flat_map(|m| &m.tables)
            .flat_map(|t| {
                t.columns
                    .iter()
                    .zip(glossary.columns(t))
                    .filter(|(_, m)| !m.unknown.is_empty() || !m.name.is_empty() && !m.sure)
                    .map(|(c, _)| self.ks.iris.column(&t.column_ref(&c.name)).into_string())
                    .collect::<Vec<_>>()
            })
            .filter(|iri| own.get(iri).is_none_or(|o| o.title.is_empty()))
            .collect()
    }

    /// Looks for tables that describe the others: one column with names of tables, usually one
    /// with names of their columns, and a text.
    async fn described_by_itself(&self, read: &[Read], anew: &HashSet<TableRef>) -> HashMap<String, HashMap<String, Told>> {
        // All that the sources have: the selected ones are few, and the description is of all.
        let metas: HashMap<String, Vec<TableMeta>> = self.available_metas().into_iter().map(|m| (m.id, m.tables)).collect();
        let mut out: HashMap<String, HashMap<String, Told>> = HashMap::new();
        let mut by_table: BTreeMap<String, Vec<&Read>> = BTreeMap::new();
        for r in read.iter().filter(|r| anew.contains(&r.column.table)) {
            by_table.entry(r.column.table.sql_name()).or_default().push(r);
        }
        let marks: HashMap<&String, (HashSet<u64>, HashSet<u64>)> = metas
            .iter()
            .filter(|(_, t)| t.len() >= 3)
            .map(|(s, tables)| (s, (tables.iter().map(|t| mark(&t.table.table)).collect(), tables.iter().flat_map(|t| &t.columns).map(|c| mark(&c.name)).collect())))
            .collect();
        for columns in by_table.into_values() {
            let table = &columns[0].column.table;
            let Some((tables, fields)) = marks.get(&table.source) else { continue };
            let hits = |r: &Read, of: &HashSet<u64>| {
                let n = r.marks.kept.iter().filter(|m| of.contains(m)).count();
                (n, n as f64 / r.marks.kept.len().max(1) as f64)
            };
            let best = |of: &HashSet<u64>, not: Option<&ColumnRef>, least: usize| {
                columns
                    .iter()
                    .filter(|r| Some(&r.column) != not)
                    .map(|r| (hits(r, of), &r.column))
                    .filter(|((n, share), _)| *n >= least && *share >= 0.2)
                    .max_by(|a, b| a.0.0.cmp(&b.0.0).then(a.0.1.total_cmp(&b.0.1)))
                    .map(|(_, c)| c.clone())
            };
            // Two tables are enough where their columns are named too.
            let Some(named) = best(tables, None, 2) else { continue };
            let field = best(fields, Some(&named), 3);
            if field.is_none() && best(tables, None, 3).is_none() {
                continue;
            }
            let Some(meta) = metas[&table.source].iter().find(|t| t.table == *table) else { continue };
            match self.read_description(meta, &named.column, field.as_ref().map(|f| f.column.as_str()), &metas[&table.source]).await {
                Ok(found) if !found.is_empty() => out.entry(table.source.clone()).or_default().extend(found),
                Ok(_) => {}
                Err(e) => self.log("discovery", format!("{} seems to describe other tables, but could not be read: {e:#}", table.sql_name())),
            }
        }
        out
    }

    async fn read_description(&self, by: &TableMeta, table: &str, field: Option<&str>, all: &[TableMeta]) -> Result<HashMap<String, Told>> {
        let quoted = |c: &str| format!("\"{}\"", c.replace('"', "\"\""));
        // What is read here becomes a name that everybody sees.
        let closed = self.closed_to(Sees::Open);
        let open = |c: &str| !closed.contains_key(self.ks.iris.column(&by.column_ref(c)).as_str());
        if !open(table) || !field.is_none_or(open) {
            return Ok(HashMap::new());
        }
        let others: Vec<&str> = by
            .columns
            .iter()
            .filter(|c| open(&c.name) && c.name != table && Some(c.name.as_str()) != field && ["char", "text", "string", "utf8"].iter().any(|k| c.data_type.to_lowercase().contains(k)))
            .map(|c| c.name.as_str())
            .take(8)
            .collect();
        if others.is_empty() {
            return Ok(HashMap::new());
        }
        let list: Vec<String> = [Some(table), field].into_iter().flatten().chain(others.iter().copied()).map(quoted).collect();
        let (rows, cut) = self.engine.text_rows(&format!("SELECT {} FROM {}", list.join(", "), table_sql(&by.table))).await?;
        if cut {
            self.log("discovery", format!("{}, which describes other tables: {}", by.table.sql_name(), invariant_query::limits::PART));
        }
        let first = 1 + usize::from(field.is_some());
        // What each row is about, if it exists.
        let known: HashMap<String, &TableMeta> = all.iter().map(|t| (t.table.table.to_lowercase(), t)).collect();
        let mut about: Vec<(String, Vec<String>)> = vec![];
        let mut missing = 0;
        for r in &rows {
            let Some(t) = known.get(&r[0].to_lowercase()) else { continue };
            let column = field.map(|_| r[1].clone()).unwrap_or_default();
            let iri = if column.is_empty() {
                self.ks.iris.table(&t.table).into_string()
            } else {
                match t.columns.iter().find(|c| c.name.eq_ignore_ascii_case(&column)) {
                    Some(c) => self.ks.iris.column(&t.column_ref(&c.name)).into_string(),
                    None => {
                        missing += 1;
                        continue;
                    }
                }
            };
            about.push((iri, r[first..].to_vec()));
        }
        if about.len() < 3 || missing > about.len() {
            return Ok(HashMap::new());
        }
        // In several languages there are several rows for each: one column says which.
        let different: HashSet<&String> = about.iter().map(|a| &a.0).collect();
        if about.len() > different.len() {
            let language = (0..others.len()).find_map(|i| {
                let values: HashSet<String> = about.iter().map(|a| a.1[i].to_lowercase()).collect();
                let each: HashSet<(&String, &String)> = about.iter().map(|a| (&a.0, &a.1[i])).collect();
                (values.len() > 1 && values.len() <= 60 && values.iter().all(|v| v.chars().count() <= 8) && each.len() == about.len()).then_some((i, values))
            });
            match language {
                Some((i, values)) => {
                    let one = ["en", "e", "eng", "english", "en-us", "en-gb", "en_us", "de", "d", "deu", "german"]
                        .iter()
                        .find(|l| values.contains(**l))
                        .map(|l| l.to_string())
                        .or_else(|| values.into_iter().min())
                        .unwrap_or_default();
                    // Another language is better than nothing.
                    let has: HashSet<String> = about.iter().filter(|a| a.1[i].to_lowercase() == one).map(|a| a.0.clone()).collect();
                    about.retain(|a| a.1[i].to_lowercase() == one || !has.contains(&a.0));
                }
                // A log of changes, or something else that names tables.
                None => return Ok(HashMap::new()),
            }
        }
        // The name is the shorter of the texts, the description the longer one.
        let mut texts: Vec<(usize, f64)> = (0..others.len())
            .filter_map(|i| {
                let values: Vec<&String> = about.iter().map(|a| &a.1[i]).filter(|v| !v.is_empty()).collect();
                let different = values.iter().collect::<HashSet<_>>().len();
                let long = values.iter().map(|v| v.chars().count()).sum::<usize>() as f64 / values.len().max(1) as f64;
                let read = values.iter().filter(|v| v.chars().any(|c| c.is_lowercase()) || v.contains(' ')).count();
                (values.len() * 2 >= about.len() && different * 5 >= values.len() * 2 && long >= 3.0 && read * 2 >= values.len()).then_some((i, long))
            })
            .collect();
        texts.sort_by(|a, b| a.1.total_cmp(&b.1));
        let Some(title) = texts.iter().rfind(|t| t.1 <= 45.0).or(texts.first()).filter(|t| t.1 <= 80.0).map(|t| t.0) else { return Ok(HashMap::new()) };
        let more = texts.last().filter(|t| t.0 != title).map(|t| t.0);
        let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
        Ok(about
            .into_iter()
            .filter(|a| !a.1[title].is_empty())
            .map(|(iri, t)| {
                let description = more.map(|m| cut(&t[m], 1000)).filter(|d| *d != t[title]).unwrap_or_default();
                (iri, Told { title: cut(&t[title], 120), description, by: by.table.table.clone() })
            })
            .collect())
    }

    /// Gives the rows that nobody explained a suggestion, where something says what they are.
    pub(crate) fn recover(&self, rows: &mut [Row], glossary: &Glossary, metas: &[TableMeta]) {
        let facts = self.facts();
        let fact = |r: &Row| facts.get(&r.table.source).and_then(|f| f.get(&r.iri));
        for r in rows.iter_mut() {
            if let Some(t) = fact(r).and_then(|f| f.told.as_ref()).filter(|_| r.title.is_empty() && r.comment.is_empty()) {
                // The system says it itself. That is better than any reading of the name.
                r.suggestion = Some(Meaning { name: capital(&t.title), description: t.description.clone(), sure: true, because: format!("The table {} says so", t.by), unknown: vec![] });
                r.state = State::Suggested;
            }
        }
        if rows.iter().all(|r| r.state != State::Unclear) {
            return;
        }
        // Short forms that the described names of a source explain.
        let mut described: BTreeMap<&str, Vec<(&str, &str, String)>> = BTreeMap::new();
        for r in rows.iter() {
            let name = r.column.as_ref().unwrap_or(&r.table.table);
            let text = if !r.title.is_empty() {
                &r.title
            } else if !r.comment.is_empty() {
                &r.comment
            } else {
                match fact(r).and_then(|f| f.told.as_ref()) {
                    Some(t) => &t.title,
                    None => continue,
                }
            };
            described.entry(&r.table.source).or_default().push((name, text, r.name()));
        }
        let short: HashMap<String, Vec<Entry>> = described.into_iter().map(|(s, d)| (s.to_string(), learned(d.into_iter()))).filter(|(_, e)| !e.is_empty()).collect();
        if !short.is_empty() {
            let tables: HashMap<&TableRef, &TableMeta> = metas.iter().map(|t| (&t.table, t)).collect();
            let mut read: HashMap<TableRef, (Meaning, HashMap<String, Meaning>)> = HashMap::new();
            for r in rows.iter_mut().filter(|r| r.state == State::Unclear) {
                let (Some(entries), Some(t)) = (short.get(&r.table.source), tables.get(&*r.table)) else { continue };
                let (table, columns) = read.entry(t.table.clone()).or_insert_with(|| {
                    let g = glossary.with(entries.iter().cloned());
                    (g.table(t), t.columns.iter().map(|c| c.name.clone()).zip(g.columns(t)).collect())
                });
                let m = match &r.column {
                    Some(c) => columns.get(c),
                    None => Some(&*table),
                };
                if let Some(m) = m.filter(|m| m.sure && !m.name.is_empty()) {
                    let from: Vec<&str> = entries.iter().filter(|e| words(r.column.as_ref().unwrap_or(&r.table.table)).contains(&e.short.to_lowercase())).map(|e| e.description.as_str()).collect();
                    r.suggestion = Some(Meaning { because: format!("{}, as in {}", m.because, from.join(" and ")), ..m.clone() });
                    r.state = State::Suggested;
                }
            }
        }
        for (i, m) in self.spread(rows, &facts) {
            rows[i].state = if m.sure { State::Suggested } else { State::Unclear };
            rows[i].suggestion = Some(m);
        }
    }

    /// Lets the names travel along the joins and the common values.
    fn spread(&self, rows: &[Row], facts: &Facts) -> Vec<(usize, Meaning)> {
        let at: HashMap<&str, usize> = rows.iter().enumerate().map(|(i, r)| (r.iri.as_str(), i)).collect();
        let fact = |i: usize| facts.get(&rows[i].table.source).and_then(|f| f.get(&rows[i].iri));
        // The table of each row, and its columns.
        let (mut table_of, mut columns_of) = (vec![0; rows.len()], HashMap::<usize, Vec<usize>>::new());
        let mut table = 0;
        for (i, r) in rows.iter().enumerate() {
            if r.column.is_none() {
                table = i;
            } else {
                columns_of.entry(table).or_default().push(i);
            }
            table_of[i] = table;
        }
        // (from, to, how sure, several columns together)
        let mut joins: Vec<(usize, usize, f64)> = vec![];
        let mut join = |a: &str, b: &str, sure: f64| {
            if let (Some(a), Some(b)) = (at.get(a), at.get(b)) {
                joins.push((*a, *b, sure))
            }
        };
        {
            let v = self.ks.read();
            for e in mapping::edges(v.store) {
                join(&e.from, &e.to, 1.0);
            }
            let iris = &self.ks.iris;
            for j in joins::list(v.store, iris, None) {
                for (a, b) in &j.pairs {
                    join(iris.column(&ColumnRef::new(j.from.clone(), a)).as_str(), iris.column(&ColumnRef::new(j.to.clone(), b)).as_str(), 0.97);
                }
            }
        }
        let published = joins.len();
        for p in self.waiting_relations(None) {
            let (Some(a), Some(b)) = (p.payload["from"].as_str(), p.payload["to"].as_str()) else { continue };
            if let (Some(a), Some(b)) = (at.get(a), at.get(b)) {
                joins.push((*a, *b, p.confidence));
                // The other columns of a key of several.
                let name = |i: usize, c: &str| columns_of.get(&table_of[i]).into_iter().flatten().copied().find(|x| rows[*x].column.as_deref() == Some(c));
                for w in p.payload["with"].as_array().into_iter().flatten() {
                    if let (Some(x), Some(y)) = (w[0].as_str().and_then(|c| name(*a, c)), w[1].as_str().and_then(|c| name(*b, c))) {
                        joins.push((x, y, p.confidence));
                    }
                }
            }
        }
        let (mut to, mut from): (HashMap<usize, Vec<(usize, f64, bool)>>, HashMap<usize, Vec<(usize, f64, bool)>>) = Default::default();
        for (n, (a, b, sure)) in joins.iter().enumerate() {
            to.entry(*a).or_default().push((*b, *sure, n < published));
            from.entry(*b).or_default().push((*a, *sure, n < published));
        }
        // The same name in another table of the source, if it is a name.
        let mut called: HashMap<(&str, String), Vec<usize>> = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            if let Some(c) = r.column.as_ref().filter(|c| !placed(c)) {
                called.entry((r.table.source.as_str(), c.to_lowercase())).or_default().push(i);
            }
        }

        let mut names: Vec<Option<(String, f64)>> = vec![None; rows.len()];
        for (i, r) in rows.iter().enumerate() {
            names[i] = if r.column.is_none() {
                known(r, None)
            } else {
                let t = names[table_of[i]].as_ref().map(|n| n.0.clone());
                known(r, t.as_deref())
            };
        }
        let open: Vec<usize> = (0..rows.len()).filter(|i| rows[*i].state == State::Unclear).collect();
        let short = |i: usize| format!("{}.{}", rows[i].table.table, rows[i].column.as_deref().unwrap_or_default());
        let elsewhere = |a: usize, b: usize| if rows[a].table.source == rows[b].table.source { String::new() } else { format!(" ({})", rows[b].table.source) };
        let mut done: HashMap<usize, (Idea, bool)> = HashMap::new();
        for _ in 0..ROUNDS {
            let mut next: Vec<(usize, Idea, bool)> = vec![];
            for &i in &open {
                let r = &rows[i];
                let mut ideas: Vec<Idea> = vec![];
                let source = &r.table.source;
                let mut idea = |name: String, strength: f64, because: String| {
                    if strength >= WEAK {
                        ideas.push(Idea { name, strength, because, said: false })
                    }
                };
                let Some(own) = &r.column else {
                    // A table is what its key is a number of.
                    let columns = columns_of.get(&i).map_or(&[][..], |c| c);
                    for &c in columns.iter().filter(|c| fact(**c).is_some_and(|f| f.key) && !to.contains_key(c)) {
                        if let Some((name, s)) = &names[c]
                            && let Some(what) = thing(name)
                        {
                            idea(capital(&plural(&what)), s * 0.95, format!("Its key is the {}", name.to_lowercase()));
                        }
                    }
                    next.extend(settle(ideas).map(|(idea, sure)| (i, idea, sure)));
                    continue;
                };
                let mut said = vec![];
                for (k, sure, published) in to.get(&i).into_iter().flatten() {
                    if *published && !rows[*k].title.trim().is_empty() {
                        said.push(passed_on(&rows[*k].title, source));
                    }
                    if let Some((name, s)) = &names[*k] {
                        let place = format!("{}{}", short(*k), elsewhere(i, *k));
                        idea(passed_on(name, source), s * if *published { 0.97 } else { 0.92 * sure }, if *published { format!("It points at {place}") } else { format!("Its values are in {place}") });
                    }
                }
                // Those that point at it, by what they are called.
                let mut votes: BTreeMap<BTreeSet<String>, Vec<(usize, f64)>> = BTreeMap::new();
                let pointing = from.get(&i).map_or(&[][..], |f| f);
                for (x, sure, published) in pointing {
                    if let Some((name, s)) = &names[*x] {
                        votes.entry(same_name(name)).or_default().push((*x, s * if *published { 0.95 } else { 0.9 * sure }));
                    }
                }
                let all: usize = votes.values().map(Vec::len).sum();
                if let Some(v) = votes.into_values().max_by(|a, b| a.len().cmp(&b.len()).then(a[0].1.total_cmp(&b[0].1))) {
                    let (x, s) = v.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)).expect("there is one");
                    // A company that is a parent in one place and a subsidiary in another is neither.
                    let agreed = if v.len() * 3 >= all * 2 { 1.0 } else { 0.75 };
                    let more = if v.len() > 1 { format!(" and {} more point", v.len() - 1) } else { " points".into() };
                    idea(passed_on(&names[x].as_ref().expect("it voted").0, source), s * agreed, format!("{}{}{more} at it", short(x), elsewhere(i, x)));
                }
                if let Some(f) = fact(i) {
                    // Where a join says it, the common values are no other reason.
                    let joined = |x: usize| [to.get(&i), from.get(&i)].into_iter().flatten().flatten().any(|(y, ..)| *y == x);
                    for (iri, share) in f.twins.iter().filter(|t| t.1 >= 0.25) {
                        if let Some(&x) = at.get(iri.as_str())
                            && !joined(x)
                            && let Some((name, s)) = &names[x]
                        {
                            idea(passed_on(name, source), s * share * 0.97, format!("{:.0} % of its values are also in {}{}", share * 100.0, short(x), elsewhere(i, x)));
                        }
                    }
                    if let Some(k) = f.kind.as_deref().and_then(kinds::by_id) {
                        idea(k.name.into(), k.says * (0.7 + 0.3 * f.share), format!("{:.0} % of its values look like it", f.share * 100.0));
                    }
                    if let Some((list, share)) = &f.list
                        && let Some(one) = self.one_in(list)
                    {
                        idea(one, 0.88 * share, format!("{:.0} % of its values are in the dictionary {}", share * 100.0, self.titled(list)));
                    }
                    // The first one that says what each row is.
                    if f.key
                        && pointing.is_empty()
                        && !to.contains_key(&i)
                        && let Some(of) = names[table_of[i]].as_ref().and_then(|t| noun(&t.0))
                    {
                        idea(capital(&format!("{of} number")), 0.7, "It is different in each row of the table".into());
                    }
                }
                if !placed(own) {
                    for &x in called.get(&(r.table.source.as_str(), own.to_lowercase())).into_iter().flatten().filter(|x| table_of[**x] != table_of[i]).take(20) {
                        if let Some((name, s)) = &names[x]
                            && (!rows[x].title.is_empty() || !rows[x].comment.is_empty() || fact(x).is_some_and(|f| f.told.is_some()))
                        {
                            idea(name.clone(), s * 0.92, format!("{} has the same name", short(x)));
                        }
                    }
                }
                ideas.iter_mut().for_each(|i| i.said = said.contains(&i.name));
                next.extend(settle(ideas).map(|(idea, sure)| (i, idea, sure)));
            }
            let mut changed = false;
            for (i, idea, sure) in next {
                let old = names[i].as_ref();
                if old.is_none_or(|o| o.0 != idea.name && idea.strength > o.1 + 0.02) {
                    names[i] = Some((idea.name.clone(), idea.strength));
                    changed = true;
                }
                if names[i].as_ref().is_some_and(|n| n.0 == idea.name) {
                    done.insert(i, (idea, sure));
                }
            }
            if !changed {
                break;
            }
        }
        // Two columns of a table that would be called the same: a person has to say which is which.
        let mut twice: HashMap<(usize, BTreeSet<String>), usize> = HashMap::new();
        for i in 0..rows.len() {
            if rows[i].column.is_some()
                && let Some((name, _)) = &names[i]
            {
                *twice.entry((table_of[i], same_name(name))).or_default() += 1;
            }
        }
        done.into_iter()
            .filter_map(|(i, (idea, sure))| {
                let had = rows[i].suggestion.as_ref();
                // A part that is explained says more than a date, and `VCH_LIN` more than its line number.
                if had.is_some_and(|m| !m.name.is_empty() && (idea.strength < 0.75 || rows[i].column.is_none() && m.unknown.is_empty())) {
                    return None;
                }
                let twin = rows[i].column.is_some() && twice.get(&(table_of[i], same_name(&idea.name))).is_some_and(|n| *n > 1);
                let because = if twin { format!("{}. Another column of this table holds the same", idea.because) } else { idea.because };
                Some((i, Meaning { name: idea.name, description: String::new(), sure: sure && !twin, because, unknown: had.map(|m| m.unknown.clone()).unwrap_or_default() }))
            })
            .collect()
    }
}

/// The best of the ideas, and whether it is sure: strong enough, and nothing as strong says
/// something else.
fn settle(mut ideas: Vec<Idea>) -> Option<(Idea, bool)> {
    ideas.sort_by(|a, b| b.strength.total_cmp(&a.strength).then(a.name.cmp(&b.name)).then(a.because.cmp(&b.because)));
    let mut rest = ideas.into_iter();
    let mut best = rest.next()?;
    let own = same_name(&best.name);
    let mut also = 0;
    for i in rest {
        let other = same_name(&i.name);
        if other == own || other.is_subset(&own) || own.is_subset(&other) {
            // Two different reasons for the same.
            if i.because != best.because && also == 0 {
                also = 1;
                best.strength = (best.strength + 0.05).min(0.97);
                best.because = format!("{}; {}", best.because, lower(&i.because));
            }
        } else if i.strength > best.strength - 0.12 && (!best.said || i.said) {
            best.because = format!("{}. It may also be: {} ({})", best.because, i.name, lower(&i.because));
            best.strength = best.strength.min(SURE - 0.05);
            return Some((best, false));
        }
    }
    let sure = best.strength >= SURE;
    Some((best, sure))
}

fn lower(s: &str) -> String {
    let mut c = s.chars();
    match (c.next(), s.starts_with("It")) {
        (Some(f), true) => f.to_lowercase().collect::<String>() + c.as_str(),
        _ => s.to_string(),
    }
}

/// For each unclear column those that have most of its values too. `about` says of a column
/// whether it is unclear, and whether its values can tell it from others.
fn twins(read: &[Read], about: impl Fn(&ColumnRef) -> (bool, bool), compared: impl Fn(&ColumnRef) -> bool) -> Vec<(ColumnRef, Vec<(ColumnRef, f64)>)> {
    /// Values compared at most, and at least.
    const MOST: usize = 96;
    const LEAST: usize = 12;
    /// What tells things apart is hardly shared by chance, so few in common say that two lists are
    /// about the same things. For numbers it has to be many more than chance would give.
    const APART: usize = 384;
    const COMMON: usize = 8;
    let told: Vec<(bool, bool)> = read.iter().map(|r| about(&r.column)).collect();
    // Row numbers and other small numbers are found everywhere.
    let telling = |i: usize| told[i].1 && read[i].marks.kept.len() >= LEAST && read[i].marks.density() <= 0.3;
    // What tells things apart, such as their names and numbers, is different in most rows of a
    // table. Two lists of the same things need not have all of them in common.
    let mut most: HashMap<&TableRef, u64> = HashMap::new();
    read.iter().for_each(|r| {
        let m = most.entry(&r.column.table).or_default();
        *m = (*m).max(r.marks.distinct());
    });
    let apart: Vec<bool> = read.iter().map(|r| r.marks.distinct() * 4 >= most[&r.column.table] && compared(&r.column)).collect();
    let unclear: Vec<usize> = (0..read.len()).filter(|i| (told[*i].0 || apart[*i]) && telling(*i)).collect();
    let mut wanted: HashMap<u64, Vec<u32>> = HashMap::new();
    for (n, i) in unclear.iter().enumerate() {
        read[*i].marks.kept.iter().take(if apart[*i] { APART } else { MOST }).for_each(|m| wanted.entry(*m).or_default().push(n as u32));
    }
    let mut found: Vec<Vec<(usize, f64)>> = vec![vec![]; unclear.len()];
    for j in (0..read.len()).filter(|j| telling(*j)) {
        let mut there: HashMap<u32, usize> = HashMap::new();
        for m in &read[j].marks.kept {
            wanted.get(m).into_iter().flatten().for_each(|n| *there.entry(*n).or_default() += 1);
        }
        for (n, there) in there {
            let i = unclear[n as usize];
            let compared = read[i].marks.comparable(&read[j].marks).min(if apart[i] { APART } else { MOST });
            let share = there as f64 / compared.max(1) as f64;
            let both = apart[i] && apart[j] && read[i].column.table != read[j].column.table;
            // Short codes are found in any long list of short codes: the airline ABC is not the airport ABC.
            let chance = read[i].marks.by_chance(&read[j].marks);
            let beyond = if chance < 1.0 { (share - chance) / (1.0 - chance) } else { 0.0 };
            if i != j && compared >= LEAST && (beyond >= 0.6 || both && there >= COMMON && share >= (read[j].marks.density().max(chance) * 4.0).max(0.05)) {
                found[n as usize].push((j, share.min(1.0)));
            }
        }
    }
    unclear
        .into_iter()
        .zip(found)
        .filter(|(_, f)| !f.is_empty())
        .map(|(i, mut f)| {
            // First those that are not unclear themselves.
            f.sort_by(|a, b| told[a.0].0.cmp(&told[b.0].0).then(b.1.total_cmp(&a.1)).then(a.0.cmp(&b.0)));
            f.truncate(4);
            (read[i].column.clone(), f.into_iter().map(|(j, s)| (read[j].column.clone(), (s * 1000.0).round() / 1000.0)).collect())
        })
        .collect()
}
