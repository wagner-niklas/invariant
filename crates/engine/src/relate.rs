//! How tables belong together, found in the data: `orders.customer_id` holds the keys of
//! `customers`, also when nothing declares it and when the two are in different databases.
//!
//! No value is moved to find out: the sources send marks ([`invariant_query::marks`]). And little is read,
//! because reading costs the source's time, or money:
//!
//! 1. One query for each table, for its first [`SAMPLE`] rows. Most tables are smaller.
//! 2. A key of a larger table only matters if something points at it. Only then all its values
//!    are read, once, together with the question which values of the other columns are there.
//! 3. What was read is remembered for a day, so the next search reads what is new.
//! 4. A search ends when somebody stops it, or when the time is over that an administrator set for
//!    a source that is paid by use ([`invariant_query::meter::SEARCH`]). What is left is counted, and the next
//!    search goes on there.
//!
//! Every table takes part, however large or wide it is. One that takes longer than
//! [`invariant_query::limits::look`] is named as not read.
//!
//! Values are not enough. Most keys count 1, 2, 3, and any small number is found among them. How
//! much a match says is therefore measured (`Marks::density`), and where it says little the
//! names have to agree ([`named`]). Between two databases such keys are only proposed if they
//! start far up, like the customer numbers of an SAP system: all others count from 1 whatever
//! they count.
//!
//! Names are read as written and as the glossary explains them ([`invariant_semantic::glossary`]):
//! `KUNNR` is the customer number that `sap_kd_nr` is too.
//!
//! The key of a table can have several columns, as nearly all keys of an SAP system have. Those
//! are looked for after the others, see [`crate::joint`].
//!
//! What is found waits for a person, who sees the evidence.

use crate::app::App;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, Layer, TableRef, dct};
use invariant_query::columns::{is_text, same};
use invariant_query::kinds;
use invariant_query::limits;
use invariant_query::marks::{KEEP, KEEP_SOME, Look, Marks, Pick, Seen, find_numbers};
use invariant_query::meter::{self, Busy, paid};
use invariant_query::sources::DynSource;
use invariant_semantic::glossary::Meaning;
use invariant_semantic::joins;
use invariant_semantic::mapping;
use invariant_semantic::model::{ColumnMeta, Sensitivity, TableMeta, classify_sensitivity};
use invariant_semantic::oxigraph::model::Quad;
use invariant_semantic::review::{Evidence, Proposal, ProposalKind, Status};
use invariant_semantic::semantics::{column_ref_from_iri, singular};
use invariant_semantic::store::Changeset;
use invariant_semantic::things::{code_type, table_words, words};
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Rows read of a table at first.
pub const SAMPLE: i64 = 20_000;
/// The smallest marks of a column with thousands of values are below this one: a sixteenth of all.
const SMALL: u64 = 1 << 60;
/// Tables read at the same time from one source.
const AT_ONCE: usize = 6;
/// Columns of a table that are read with one query. A wider one takes several.
const WIDE: usize = 150;
/// How long is remembered what was read.
const REMEMBERED: Duration = Duration::from_secs(24 * 3600);
/// Marks looked for in one key, for all columns that may point at it.
const ASKED: usize = 5000;
/// Fewer compared values than this say nothing about a longer list; the source is asked again.
const ENOUGH: usize = 30;
const PROPOSE: f64 = 0.6;
/// From here on a suggestion can be added together with others.
const LIKELY: f64 = 0.85;
const KEYS: [&str; 9] = ["id", "key", "code", "number", "no", "nr", "num", "sk", "pk"];
/// Columns that text of any length is in: never a key.
const PROSE: [&str; 12] = ["description", "comment", "comments", "note", "notes", "text", "url", "path", "body", "message", "remark", "picture"];

/// A name in words, without one-letter prefixes (`o_orderkey`) and split before its key word.
fn stem(column: &str) -> (Vec<String>, bool) {
    stem_of_words(words(column))
}

fn stem_of_words(mut w: Vec<String>) -> (Vec<String>, bool) {
    if let Some(l) = w.last_mut().filter(|l| KEYS.contains(&singular(l).as_str())) {
        *l = singular(l);
    }
    if w.len() > 1 && w[0].chars().count() == 1 {
        w.remove(0);
    }
    if let Some(last) = w.last().cloned()
        && !KEYS.contains(&last.as_str())
    {
        // `customerid`: long enough to be two words.
        if let Some(rest) = ["id", "key", "code", "number", "nr"].iter().find_map(|k| last.strip_suffix(k)).filter(|r| r.chars().count() >= 3) {
            *w.last_mut().unwrap() = rest.trim_end_matches('_').to_string();
            w.push("id".into());
        }
    }
    let key = w.len() > 1 && w.last().is_some_and(|l| KEYS.contains(&l.as_str()));
    if key {
        w.pop();
        // `customer_id_number`
        while w.len() > 1 && w.last().is_some_and(|l| KEYS.contains(&l.as_str())) {
            w.pop();
        }
    }
    if let Some(l) = w.last_mut() {
        *l = singular(l);
    }
    (w, key)
}

/// `cust` for `customer`, `dept` for `department`.
fn short_for(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if short.chars().count() < 3 || short.chars().next() != long.chars().next() || short == long {
        return false;
    }
    let mut rest = long.chars();
    long.starts_with(short) || short.chars().count() * 3 <= long.chars().count() * 2 && short.chars().all(|c| rest.any(|x| x == c))
}

/// What the names of a column and its table say.
#[derive(Clone, Debug)]
struct Names {
    stem: Vec<String>,
    /// It ends in `id`, `key` or the like, and something stands before.
    key: bool,
    /// It is `id`, `key` or the like and nothing else.
    bare: bool,
    /// Its last word is one of those.
    last: bool,
    /// `up_votes` counts votes and points at none.
    many: bool,
    table: Vec<String>,
}

fn is_bare(w: &[String]) -> bool {
    KEYS.contains(&w.concat().as_str())
}

impl Names {
    /// The same of what they mean. Nothing is known about what is not explained.
    fn meant(column: &str, table: &str) -> Names {
        let ((stem, key), all) = (stem(column), words(column));
        // `Customers by company code` is about customers too, but not all of them.
        let (table, _) = stem_of_words(words(table.split(" by ").next().unwrap_or_default()));
        Names { bare: is_bare(&stem), last: all.last().is_some_and(|l| KEYS.contains(&l.as_str())), many: false, stem, key, table }
    }
    /// The column is the thing the table lists: the cost center in the table of cost centers.
    fn itself(&self) -> bool {
        !self.stem.is_empty() && self.stem == self.table
    }
    fn of(c: &ColumnRef) -> Names {
        let ((stem, key), all) = (stem(&c.column), words(&c.column));
        let mut table = table_words(&c.table.table);
        if let Some(l) = table.last_mut() {
            *l = singular(l);
        }
        Names { bare: is_bare(&stem), last: all.last().is_some_and(|l| KEYS.contains(&l.as_str())), many: !key && all.last().is_some_and(|l| singular(l) != *l), stem, key, table }
    }

    /// How well it says that the column points at the key of a table, from 0 to 1.
    fn points_to(&self, to: &Names, itself: bool) -> f64 {
        let (table, key) = self.fits(to, itself);
        // The key has the same name, but the table is about something else: weaker than the table
        // the name is taken from, which may be there too.
        f64::max(table, key * if table > 0.0 { 1.0 } else { 0.9 })
    }

    /// How well it fits the name of the table, and the name of its key.
    fn fits(&self, to: &Names, itself: bool) -> (f64, f64) {
        let s = &self.stem;
        if self.many || self.bare {
            return (0.0, 0.0);
        }
        if itself {
            // A row above or before this one.
            const ABOVE: [&str; 13] = ["parent", "manager", "reports", "report", "supervisor", "superior", "boss", "lead", "previous", "predecessor", "original", "replaces", "root"];
            return (if s.iter().any(|w| ABOVE.contains(&w.as_str())) { 0.9 } else { 0.0 }, 0.0);
        }
        let ends = |a: &[String], b: &[String]| !b.is_empty() && a.len() > b.len() && a[a.len() - b.len()..] == *b;
        let fits = |w: &Vec<String>| {
            // Words that are split in one name and not in the other: `line_item`, `lineitem`.
            if s.concat() == w.concat() {
                1.0
            } else if ends(s, w) {
                0.95
            } else if ends(w, s) {
                0.8
            }
            // `customer_ref`, but not `rental_duration`
            else if s.len() > w.len() && s.starts_with(w) && s[w.len()..].iter().all(|x| REFERS.contains(&x.as_str())) {
                0.9
            } else if s.last().zip(w.last()).is_some_and(|(a, b)| short_for(a, b)) {
                0.7
            } else {
                0.0
            }
        };
        (if is_bare(&to.table) { 0.0 } else { fits(&to.table) }, if to.bare { 0.0 } else { fits(&to.stem) })
    }
}

const REFERS: [&str; 6] = ["ref", "reference", "fk", "link", "no", "nr"];
/// From here on the names say it.
const NAMED: f64 = 0.7;

/// How well the name of a column says that it points at the key of a table, from 0 to 1.
pub fn named(from: &ColumnRef, to: &ColumnRef) -> f64 {
    Names::of(from).points_to(&Names::of(to), from.table == to.table)
}

/// One column that holds the keys of another table.
#[derive(Clone, Debug, Serialize)]
pub struct Found {
    pub from: ColumnRef,
    pub to: ColumnRef,
    pub confidence: f64,
    /// Values that were compared, and how many of them are keys of the other table.
    pub compared: usize,
    pub there: usize,
    /// Values of the column, and keys of the other table, about.
    pub values: u64,
    pub keys: u64,
    /// More columns that belong to the key, each with the one it is in the other table.
    pub with: Vec<(String, String)>,
    /// Only one of the two is written with zeros at the start.
    pub zeros: bool,
    /// The names say it too.
    pub named: f64,
    /// The keys only count 1, 2, 3, so the values say little.
    pub counts: bool,
    /// Not known where only some rows were read.
    pub one_to_one: Option<bool>,
    /// Another table that fits about as well.
    pub also: Option<ColumnRef>,
}

/// A column that was read.
#[derive(Clone, Debug)]
pub struct Read {
    pub column: ColumnRef,
    pub marks: Marks,
    /// Declared as the key of its table.
    pub key: bool,
    /// Its table has another column declared as its key.
    pub other_key: bool,
    pub first: bool,
    /// Holds whole numbers.
    whole: bool,
    /// Its values are text that is written to one form, as codes are: see [`kinds::uniform`].
    code: bool,
    names: Names,
    /// What the glossary makes of them.
    meant: Option<Names>,
    /// The rows of its table, if the source says so.
    rows: Option<i64>,
    /// All its values were asked for, or there are too many.
    read_out: bool,
    /// How many values of other columns were looked for in it, and how many are there.
    asked: HashMap<ColumnRef, (usize, usize)>,
}

impl Read {
    pub fn new(column: ColumnRef, marks: Marks, whole: bool, key: bool, other_key: bool, first: bool) -> Read {
        Read { names: Names::of(&column), meant: None, column, marks, key, other_key, first, whole, code: false, rows: None, read_out: false, asked: HashMap::new() }
    }
    /// The names as the glossary explains them.
    pub fn explained(&mut self, column: &Meaning, table: &Meaning) {
        let or = |m: &Meaning, name: &str| if m.name.is_empty() { name.to_string() } else { m.name.clone() };
        self.meant = (!column.name.is_empty() || !table.name.is_empty()).then(|| Names::meant(&or(column, &self.column.column), &or(table, &self.column.table.table)));
    }
    fn all_names(&self) -> impl Iterator<Item = &Names> {
        std::iter::once(&self.names).chain(&self.meant)
    }
    /// Its values are numbers or codes, and no names.
    pub(crate) fn is_code(&self) -> bool {
        self.code || self.marks.counted()
    }
    fn looks_like_key(&self) -> bool {
        self.code || self.said_to_be_key()
    }
    /// The source or its name says that it is one, and not only the form of its values.
    fn said_to_be_key(&self) -> bool {
        self.key || self.names.key || self.names.last || self.first && !self.other_key || self.meant.as_ref().is_some_and(|m| m.key || m.itself())
    }
    /// It is different in each row that was read, and looks like a key.
    fn may_be_key(&self) -> bool {
        self.marks.single() && self.looks_like_key()
    }
    /// Other tables may point at it: it is different in each row, and looks like a key.
    pub(crate) fn is_key(&self) -> bool {
        self.marks.unique() && self.looks_like_key()
    }
    fn named(&self, to: &Read) -> f64 {
        let itself = self.column.table == to.column.table;
        // Two columns with the same name usually point at the same list, and neither is it.
        let points = |a: &Names, b: &Names| if to.said_to_be_key() { a.points_to(b, itself) } else { a.fits(b, itself).0 };
        let meant = self.meant.as_ref().zip(to.meant.as_ref()).map_or(0.0, |(a, b)| points(a, b));
        points(&self.names, &to.names).max(meant)
    }
    /// How much their names have in common, from 0 to 1, for two columns with the same values.
    pub(crate) fn alike(&self, other: &Read) -> f64 {
        let same = self
            .all_names()
            .flat_map(|a| other.all_names().map(move |b| (a, b)))
            .any(|(a, b)| !a.stem.is_empty() && (a.stem == b.stem || a.stem.last().zip(b.stem.last()).is_some_and(|(x, y)| x == y || short_for(x, y))));
        f64::from(u8::from(same))
    }
    /// Its values can be found in the other column, and nobody has to be surprised.
    fn counts(&self) -> bool {
        self.marks.density() > 0.3
    }
}

/// Finds the keys whose names fit a column without looking at all of them: there can be
/// thousands of tables.
struct ByName<'a> {
    read: &'a [Read],
    /// Keys by the last and by the first word of their table and of their own name.
    last: HashMap<&'a str, Vec<usize>>,
    first: HashMap<&'a str, Vec<usize>>,
    /// The same as one word.
    whole: HashMap<String, Vec<usize>>,
    table: HashMap<&'a TableRef, Vec<usize>>,
    /// The last words by their first letter, for short forms.
    letters: HashMap<char, Vec<&'a str>>,
}

impl<'a> ByName<'a> {
    fn new(read: &'a [Read], keys: &[usize]) -> Self {
        let mut all = ByName { read, last: HashMap::new(), first: HashMap::new(), whole: HashMap::new(), table: HashMap::new(), letters: HashMap::new() };
        for &j in keys {
            let to = &read[j];
            all.table.entry(&to.column.table).or_default().push(j);
            for w in to.all_names().flat_map(|n| [&n.table, &n.stem]) {
                let (Some(first), Some(last)) = (w.first(), w.last()) else { continue };
                all.last.entry(last).or_default().push(j);
                all.first.entry(first).or_default().push(j);
                all.whole.entry(w.concat()).or_default().push(j);
            }
        }
        for w in all.last.keys() {
            all.letters.entry(w.chars().next().unwrap_or_default()).or_default().push(w);
        }
        all
    }

    /// The keys a column's name points at, with how well it fits.
    fn of(&self, from: &Read) -> Vec<(usize, f64)> {
        let mut fit: BTreeSet<usize> = BTreeSet::new();
        for n in from.all_names() {
            let s = &n.stem;
            let (Some(first), Some(last)) = (s.first(), s.last()) else { continue };
            if n.bare || n.many {
                continue;
            }
            let short = self.letters.get(&last.chars().next().unwrap_or_default()).into_iter().flatten().filter(|w| short_for(last, w)).filter_map(|w| self.last.get(w));
            let begins = REFERS.contains(&last.as_str()).then(|| self.first.get(first.as_str())).flatten();
            let some = [self.last.get(last.as_str()), begins, self.whole.get(&s.concat()), self.table.get(&from.column.table)];
            fit.extend(short.chain(some.into_iter().flatten()).flatten());
        }
        fit.into_iter().filter(|j| self.read[*j].column != from.column).map(|j| (j, from.named(&self.read[j]))).filter(|(_, n)| *n >= NAMED).collect()
    }
}

/// Does `work` for each number below `n`, on all processors.
fn all_at_once<T: Send>(n: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let parts = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let work = &work;
    std::thread::scope(|s| {
        let done: Vec<_> = (0..parts).map(|p| s.spawn(move || (p..n).step_by(parts).map(|i| (i, work(i))).collect::<Vec<_>>())).collect();
        let mut out: Vec<(usize, T)> = done.into_iter().flat_map(|d| d.join().expect("only compares")).collect();
        out.sort_unstable_by_key(|(i, _)| *i);
        out.into_iter().map(|(_, t)| t).collect()
    })
}

/// The share of a column that must be found in the other one.
fn needed(from: &ColumnRef, to: &ColumnRef) -> f64 {
    // Two systems rarely know exactly the same things.
    if from.table.source == to.table.source { 0.9 } else { 0.3 }
}

/// `density` is that of `to`.
fn weigh(from: &Read, to: &Read, density: f64, there: usize, compared: usize) -> Option<Found> {
    let share = there as f64 / compared.max(1) as f64;
    let same_source = from.column.table.source == to.column.table.source;
    if compared == 0 || share < needed(&from.column, &to.column) {
        return None;
    }
    let n = from.named(to);
    // How surprising is it to find these values there? Not at all if the keys count from 1.
    let counts = density > 0.3;
    if counts && !same_source && !to.marks.starts_high() {
        return None;
    }
    // What is found beyond that. Real data has a few keys that lead nowhere, so not all has to be there.
    let chance = from.marks.by_chance(&to.marks);
    let beyond = if chance < 1.0 { ((share - chance) / (1.0 - chance)).max(0.0) / share } else { 0.0 };
    let found = beyond * (1.0 - (-(there as f64) / 4.0).exp()) * (0.5 + 0.5 * share);
    let with_name = |by_values: f64| 1.0 - (1.0 - 0.9 * by_values) * (1.0 - 0.75 * n * share);
    let covers = (from.marks.distinct() as f64 / to.marks.distinct().max(1) as f64).min(1.0);
    let confidence = if counts {
        if n < NAMED {
            return None;
        }
        // Both are the keys of their tables and only have the same name: the one is a part of
        // the other, like the sales people of all people, or both just count.
        let part = || {
            let [a, b] = [from, to].map(|r| table_words(&r.column.table.table).iter().map(|w| singular(w)).collect::<Vec<_>>());
            a.len() > b.len() && (a.starts_with(&b) || a.ends_with(&b))
        };
        if from.first && from.may_be_key() && from.names.fits(&to.names, from.column.table == to.column.table).0 == 0.0 && !part() && same_source {
            return None;
        }
        // Small numbers that are missing among keys that count speak against it.
        let counted = (1.0 - (1.0 - 0.3) * (1.0 - 0.8 * n)) * share.powi(4) + 0.05 * covers;
        // Unless the keys have gaps, and it has the same ones.
        if chance < 0.8 { counted.max(with_name(found)) } else { counted }
    } else {
        with_name((1.0 - density) * found)
    };
    (confidence >= PROPOSE).then(|| Found {
        from: from.column.clone(),
        to: to.column.clone(),
        with: vec![],
        zeros: from.marks.zeros != to.marks.zeros,
        // Numbers of two systems can be the same by chance: a person looks at each.
        confidence: confidence.min(if counts && !same_source { LIKELY - 0.01 } else { 0.98 }),
        compared,
        there,
        values: from.marks.distinct(),
        keys: to.marks.distinct(),
        named: n,
        counts,
        one_to_one: if from.marks.part && from.marks.single() { None } else { Some(from.marks.single()) },
        also: None,
    })
}

/// A key to read once more: all its values, or a few that others may have in common with it.
struct Ask {
    key: usize,
    /// Columns that may point at it, with how many of their marks to look for.
    from: Vec<(usize, usize)>,
}

/// Which keys have to be read once more. `settled` columns are known to point somewhere;
/// `thorough` sources are asked for all codes, others only where a name points at one.
fn to_ask(read: &[Read], settled: &HashSet<ColumnRef>, thorough: &HashSet<String>) -> Vec<Ask> {
    let keys: Vec<usize> = (0..read.len()).filter(|i| read[*i].may_be_key() && (!read[*i].marks.complete() || read[*i].marks.part)).collect();
    let by_name = ByName::new(read, &keys);
    let open: Vec<usize> = (0..read.len()).filter(|i| !read[*i].marks.kept.is_empty() && !settled.contains(&read[*i].column)).collect();
    let mut pointing: HashMap<usize, Vec<(usize, f64)>> = HashMap::new();
    for (i, to) in open.iter().zip(all_at_once(open.len(), |n| by_name.of(&read[open[n]]))) {
        to.into_iter().for_each(|(j, n)| pointing.entry(j).or_default().push((*i, n)));
    }
    let mut out = vec![];
    for j in keys {
        let to = &read[j];
        // A sample does not say whether a value is missing. All values say it, if enough of
        // them can be compared.
        let unread = to.marks.part && !to.read_out;
        if to.marks.part && to.read_out {
            continue;
        }
        let counts = to.counts();
        let mut from = pointing.remove(&j).unwrap_or_default();
        from.retain(|(i, _)| {
            let f = &read[*i];
            let looked = f.marks.comparable(&to.marks);
            (!counts || f.column.table.source == to.column.table.source || to.marks.starts_high()) && !to.asked.contains_key(&f.column) && (unread || looked < ENOUGH && looked < f.marks.kept.len())
        });
        if from.is_empty() && !(unread && !counts && thorough.contains(&to.column.table.source)) {
            continue;
        }
        from.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let each = (ASKED / from.len().max(1)).clamp(ENOUGH, 200);
        // One query takes so many values. More columns that may point here are asked in the next one.
        for some in from.chunks((ASKED / each).max(1)) {
            out.push(Ask { key: j, from: some.iter().map(|(i, _)| (*i, read[*i].marks.kept.len().min(each))).collect() });
        }
    }
    // Where most points at first: there may not be time for all.
    out.sort_by_key(|a| std::cmp::Reverse(a.from.len()));
    out
}

/// What points where.
pub fn relate(read: &[Read]) -> Vec<Found> {
    let keys: Vec<usize> = (0..read.len()).filter(|i| read[*i].is_key()).collect();
    let density: HashMap<usize, f64> = keys.iter().copied().zip(all_at_once(keys.len(), |n| read[keys[n]].marks.density())).collect();
    let by_name = ByName::new(read, &keys);
    // Keys that count are only found by name. The others are found by any value in them.
    let mut holds: HashMap<u64, Vec<usize>> = HashMap::new();
    for &j in keys.iter().filter(|j| !read[**j].counts()) {
        read[j].marks.kept.iter().for_each(|m| holds.entry(*m).or_default().push(j));
    }
    let out: Vec<Option<Found>> = all_at_once(read.len(), |i| {
        let from = &read[i];
        // For each key that may fit: how many of the marks are among its own.
        let mut there: BTreeMap<usize, usize> = BTreeMap::new();
        for m in &from.marks.kept {
            holds.get(m).into_iter().flatten().for_each(|j| *there.entry(*j).or_default() += 1);
        }
        for (j, _) in by_name.of(from) {
            there.entry(j).or_insert_with(|| from.marks.kept.iter().filter(|m| read[j].marks.kept.binary_search(m).is_ok()).count());
        }
        let mut fits: Vec<Found> = there
            .into_iter()
            .filter(|(j, _)| *j != i)
            .filter_map(|(j, there)| {
                let to = &read[j];
                // The key of a table points at another table only as part of the same thing.
                if from.column.table == to.column.table && (from.key || from.named(to) == 0.0) {
                    return None;
                }
                let compared = from.marks.comparable(&to.marks);
                let (there, compared) = to.asked.get(&from.column).copied().filter(|a| a.1 > compared).unwrap_or((there, compared));
                weigh(from, to, density[&j], there, compared)
            })
            .collect();
        // Its own database first: the other one is reached from there.
        let here = |f: &Found| f.to.table.source == from.column.table.source;
        // Of two that fit alike, the one that knows more is the list of all.
        let sure = |f: &Found| (f.confidence * 50.0).round() as i64;
        fits.sort_by(|a, b| {
            here(b)
                .cmp(&here(a))
                .then(sure(b).cmp(&sure(a)))
                .then(b.named.total_cmp(&a.named))
                .then(b.keys.cmp(&a.keys))
                .then(b.confidence.total_cmp(&a.confidence))
                .then(a.to.display().cmp(&b.to.display()))
        });
        let mut fits = fits.into_iter();
        let mut best = fits.next()?;
        best.also = fits.find(|f| here(f) == here(&best) && f.to.table != best.to.table && best.confidence - f.confidence < 0.03).map(|f| f.to);
        Some(best)
    });
    let out: Vec<Found> = out.into_iter().flatten().collect();
    // Two keys of the same things point at each other: one direction is enough.
    let mut keep: Vec<Found> = vec![];
    let known: HashMap<(String, String), f64> = out.iter().map(|f| ((f.from.display(), f.to.display()), f.confidence)).collect();
    for f in out {
        let back = known.get(&(f.to.display(), f.from.display()));
        if back.is_none_or(|b| f.confidence > *b || f.confidence == *b && (f.keys, f.from.display()) > (f.values, f.to.display())) {
            keep.push(f);
        }
    }
    keep.sort_by(|a, b| b.confidence.total_cmp(&a.confidence).then(a.from.display().cmp(&b.from.display())));
    keep
}

/// `address_id`, a number: it is the number of a row, unlike a tax number or a secret.
fn row_number(c: &ColumnMeta) -> bool {
    let w = words(&c.name);
    let marked = classify_sensitivity(&ColumnMeta { name: "x".into(), ..c.clone() }) != Sensitivity::Internal;
    !marked
        && whole(c)
        && w.len() > 1
        && w.last().is_some_and(|l| ["id", "key", "sk", "fk"].contains(&l.as_str()))
        && w[..w.len() - 1].iter().all(|x| !["tax", "national", "social", "ssn", "passport", "insurance", "password", "secret", "token", "api", "salary", "birth"].contains(&x.as_str()))
}

fn worth_reading(c: &ColumnMeta) -> bool {
    let t = c.data_type.to_ascii_lowercase();
    let fraction = t.split_once('(').and_then(|(_, p)| p.split_once(',')).is_some_and(|(_, s)| s.trim_end_matches(')').trim() != "0");
    code_type(c) && !c.is_measure() && !fraction && (row_number(c) || classify_sensitivity(c) != Sensitivity::Secret) && !words(&c.name).last().is_some_and(|w| PROSE.contains(&w.as_str()))
}

fn whole(c: &ColumnMeta) -> bool {
    let t = c.data_type.to_ascii_lowercase();
    ["int", "serial", "long", "number", "numeric", "decimal"].iter().any(|k| t.contains(k))
}

/// Which columns belong together to a key, by the names in both tables.
pub(crate) type Pairs = Vec<(String, String)>;

/// How far the search is, and what the last one found.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Progress {
    pub running: bool,
    pub done: usize,
    pub of: usize,
    pub last: Option<Report>,
    pub error: Option<String>,
    /// Something was connected meanwhile, or a person asked: search once more. A source that is
    /// paid by use takes part (`false`) only if a person asked.
    #[serde(skip)]
    again: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub at: String,
    pub millis: u64,
    pub tables: usize,
    pub columns: usize,
    pub sources: usize,
    /// Found in the data, whether known before or not.
    pub found: usize,
    /// New proposals.
    pub proposed: usize,
    /// Tables that were read before and not again.
    pub reused: usize,
    /// Tables of which only the first [`SAMPLE`] rows were read. Of their keys all values were.
    pub sampled: usize,
    /// Queries that were not asked because somebody stopped the search, or the time for a paid
    /// source was over. The next search goes on there.
    pub left: usize,
    pub stopped: bool,
    /// Tables that could not be read, with the reason of the first.
    pub skipped: usize,
    pub why: Option<String>,
}

#[derive(Default)]
pub struct Relations {
    progress: Mutex<Progress>,
    /// What was read of each table. It is only kept in memory.
    known: Mutex<HashMap<TableRef, Known>>,
    /// The same for several columns read as one.
    pub(crate) joint: Mutex<crate::joint::Known>,
    /// How often each source was changed or connected anew.
    changes: Mutex<HashMap<String, u64>>,
    /// Whether somebody wants the search to end.
    stop: tokio::sync::watch::Sender<bool>,
}

/// What was read of a table.
struct Known {
    at: Instant,
    /// What the table looked like.
    shape: String,
    read: Vec<Read>,
    looks: Vec<crate::recover::Look>,
}

impl Known {
    fn holds(&self, shape: &str) -> bool {
        self.at.elapsed() < REMEMBERED && self.shape == shape
    }
}

impl Relations {
    pub fn progress(&self) -> Progress {
        self.progress.lock().clone()
    }
    /// All columns that were read and are remembered.
    pub(crate) fn each_read(&self, f: impl FnMut(&Read)) {
        self.known.lock().values().flat_map(|k| &k.read).for_each(f);
    }
    /// Ends the search that runs. What it has read until then counts.
    pub fn stop(&self) {
        let mut p = self.progress.lock();
        if p.running {
            p.again = None;
            self.stop.send_replace(true);
        }
    }
    /// The source is another one now, or gone.
    pub(crate) fn forget(&self, source: &str) {
        *self.changes.lock().entry(source.to_string()).or_default() += 1;
        self.known.lock().retain(|t, _| t.source != source);
        self.joint.lock().forget(source);
    }
}

/// What a search in the sources that are paid by use would read.
#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub tables: usize,
    pub rows: i64,
    /// How long it may take in the source that may take longest. Nothing: until it is done.
    pub minutes: Option<u64>,
}

/// Columns whose values may look like something: a date, an address, the name of a company.
fn worth_a_look(c: &ColumnMeta) -> bool {
    code_type(c) && !c.is_measure() && !["decimal", "numeric"].iter().any(|t| c.data_type.to_ascii_lowercase().contains(t)) && classify_sensitivity(c) != Sensitivity::Secret
}

/// The columns of a table that are read, those that are only looked at, and what has to stay the
/// same to remember them.
fn picked(t: &TableMeta) -> (Vec<usize>, Vec<usize>, String) {
    // A view repeats the columns of its tables, and reading it costs a query.
    let some = |worth: &dyn Fn(&ColumnMeta) -> bool| -> Vec<usize> { if t.is_computed() { vec![] } else { (0..t.columns.len()).filter(|i| worth(&t.columns[*i])).collect() } };
    let (columns, looks) = (some(&worth_reading), some(&worth_a_look));
    let shape = columns.iter().chain(&looks).map(|i| format!("{} {}\n", t.columns[*i].name, t.columns[*i].data_type)).collect::<String>() + &t.primary_key.join("\n");
    (columns, looks, shape)
}

/// One source during a search.
pub(crate) struct Reader {
    src: DynSource,
    pub(crate) paid: bool,
    turn: tokio::sync::Semaphore,
    /// A warehouse that rests takes minutes to start; that is waited for once.
    awake: tokio::sync::OnceCell<Option<String>>,
    busy: Mutex<Busy>,
    /// How long it may be kept at work, if somebody set that.
    most: Option<Duration>,
    stop: tokio::sync::watch::Receiver<bool>,
    /// Queries that worked, and that did not.
    fine: AtomicU64,
    failed: AtomicU64,
}

impl Reader {
    fn new(src: DynSource, paid: bool, most: Option<Duration>, stop: tokio::sync::watch::Receiver<bool>) -> Reader {
        Reader {
            src,
            paid,
            turn: tokio::sync::Semaphore::new(AT_ONCE),
            awake: Default::default(),
            busy: Default::default(),
            most: most.filter(|_| paid),
            stop,
            fine: Default::default(),
            failed: Default::default(),
        }
    }

    /// Reads a table, or nothing when the time is over or somebody stops the search. `share` of
    /// the time is for this step.
    pub(crate) async fn read(&self, table: &TableRef, columns: &[Pick], look: &Look, share: f64) -> Option<Result<Option<Seen>>> {
        let _turn = self.turn.acquire().await;
        let mut stop = self.stop.clone();
        let stopped = async {
            if stop.wait_for(|s| *s).await.is_err() {
                std::future::pending::<()>().await
            }
        };
        tokio::select! { biased; () = stopped => None, seen = self.read_all(table, columns, look, share) => seen }
    }

    async fn read_all(&self, table: &TableRef, columns: &[Pick], look: &Look, share: f64) -> Option<Result<Option<Seen>>> {
        let mut all: Option<Seen> = None;
        for some in columns.chunks(WIDE) {
            match self.read_some(table, some, look, share).await? {
                Ok(Some(seen)) => match &mut all {
                    Some(a) => {
                        a.rows = a.rows.max(seen.rows);
                        a.marks.extend(seen.marks)
                    }
                    None => all = Some(seen),
                },
                other => return Some(other),
            }
        }
        Some(Ok(all))
    }

    async fn read_some(&self, table: &TableRef, columns: &[Pick], look: &Look, share: f64) -> Option<Result<Option<Seen>>> {
        if self.paid {
            if let Some(why) = self.awake.get_or_init(async || self.src.ping().await.err().map(cap)).await {
                return Some(Err(anyhow!("{why}")));
            }
            if self.most.is_some_and(|m| self.busy.lock().total() >= m.mul_f64(share)) {
                return None;
            }
        }
        // A source that refuses everything is not asked for thousands of tables.
        if self.failed.load(Ordering::Relaxed) >= 10 && self.fine.load(Ordering::Relaxed) == 0 {
            return Some(Err(anyhow!("the source refused all tables that were tried")));
        }
        self.busy.lock().start();
        // The source stops first, and says so.
        let patience = limits::look();
        let seen = tokio::time::timeout(patience + Duration::from_secs(5), self.src.marks(table, columns, look)).await;
        self.busy.lock().stop();
        let seen = seen.unwrap_or_else(|_| Err(anyhow!("no answer within {} seconds", patience.as_secs()))).map_err(|e| e.context(format!("{} could not be read", table.sql_name())));
        if seen.is_ok() { &self.fine } else { &self.failed }.fetch_add(1, Ordering::Relaxed);
        Some(seen)
    }
}

/// A published relationship between two columns.
#[derive(Clone, Debug, Serialize)]
pub struct Relation {
    pub from: ColumnRef,
    pub to: ColumnRef,
    pub from_iri: String,
    pub to_iri: String,
    /// More columns that belong to the key, each with the one it is in the other table.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub with: Pairs,
    /// Where a key of several columns is described in the graph.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub join: Option<String>,
    /// The source itself declares it as a foreign key.
    pub declared: bool,
    /// SQL that reads both tables together.
    pub sql: String,
}

fn cap(e: anyhow::Error) -> String {
    format!("{e:#}").chars().take(300).collect()
}

impl App {
    /// Columns that point at a column of another table: foreign keys and what was approved.
    pub fn relations(&self) -> Vec<Relation> {
        let all = mapping::edges(self.ks.read().store);
        self.related(all, None)
    }

    /// The same for one table, in both directions. What it costs depends on this table only.
    pub fn relations_of(&self, table: &TableRef) -> Vec<Relation> {
        let mut found = vec![];
        {
            let v = self.ks.read();
            for c in v.store.subjects(dct::IS_PART_OF, self.ks.iris.table(table).as_str()) {
                found.extend(mapping::edges_of(v.store, &c));
            }
        }
        self.related(found, Some(table))
    }

    /// How many there are, counted without reading the tables.
    pub fn relations_count(&self) -> usize {
        self.relations().len()
    }

    fn related(&self, edges: Vec<mapping::Edge>, table: Option<&TableRef>) -> Vec<Relation> {
        let iris = &self.ks.iris;
        let mut found: BTreeMap<(String, String), bool> = BTreeMap::new();
        let mut padded: HashSet<(String, String)> = HashSet::new();
        for e in edges {
            if e.padded {
                padded.insert((e.from.clone(), e.to.clone()));
            }
            *found.entry((e.from, e.to)).or_insert(false) |= e.declared;
        }
        let found: Vec<_> = found.into_iter().filter_map(|((a, b), declared)| Some((column_ref_from_iri(iris, &a)?, column_ref_from_iri(iris, &b)?, a, b, declared))).collect();
        let joins = joins::list(self.ks.read().store, iris, table);
        let tables = self.tables_named(&found.iter().flat_map(|f| [&f.0.table, &f.1.table]).chain(joins.iter().flat_map(|j| [&j.from, &j.to])).cloned().collect());
        let joins = joins
            .into_iter()
            .filter_map(|mut j| {
                let sql = join_sql(tables.get(&j.from)?, tables.get(&j.to)?, &j.pairs, false)?;
                let (a, b) = j.pairs.remove(0);
                let (from, to) = (ColumnRef::new(j.from, &a), ColumnRef::new(j.to, &b));
                Some(Relation { from_iri: iris.column(&from).into_string(), to_iri: iris.column(&to).into_string(), from, to, with: j.pairs, join: Some(j.iri), declared: j.declared, sql })
            })
            .collect::<Vec<_>>();
        found
            .into_iter()
            .filter_map(|(from, to, from_iri, to_iri, declared)| {
                // An earlier model proposal may name a table only.
                let (a, b) = (tables.get(&from.table)?, tables.get(&to.table)?);
                let sql = join_sql(a, b, &[(from.column.clone(), to.column.clone())], padded.contains(&(from_iri.clone(), to_iri.clone())))?;
                Some(Relation { from, to, from_iri, to_iri, with: vec![], join: None, declared, sql })
            })
            .chain(joins)
            .collect()
    }

    fn relation_changeset(&self, from: &ColumnRef, to: &ColumnRef, with: &Pairs, zeros: bool) -> Changeset {
        let iris = &self.ks.iris;
        let mut cs = Changeset::default();
        if !with.is_empty() {
            let pairs = [vec![(from.column.clone(), to.column.clone())], with.clone()].concat();
            cs.added = joins::quads(iris, &from.table, &to.table, &pairs, &iris.graph(Layer::Mappings, &self.domain_of(&from.table)));
            return cs;
        }
        let g = iris.graph(Layer::Mappings, &self.domain_of(&from.table));
        cs.added = mapping::reference_quads(iris.column(from).as_str(), iris.column(to).as_str(), zeros, &g);
        cs
    }

    fn relation_key(from: &ColumnRef, to: &ColumnRef, with: &Pairs) -> String {
        format!("points:{}{}->{}{}", from.display(), more(with, |w| &w.0), to.display(), more(with, |w| &w.1))
    }

    fn relation_title(from: &ColumnRef, to: &ColumnRef, with: &Pairs) -> String {
        format!("{}.{}{} {} to {}.{}{}", from.table.table, from.column, more(with, |w| &w.0), if with.is_empty() { "points" } else { "point" }, to.table.table, to.column, more(with, |w| &w.1))
    }

    fn relation_proposal(&self, f: &Found) -> Proposal {
        let (from, to) = (format!("{}{}", f.from.column, more(&f.with, |w| &w.0)), format!("{}{}", f.to.column, more(&f.with, |w| &w.1)));
        let mut evidence = vec![
            Evidence {
                label: "Values".into(),
                detail: match (f.there, f.compared) {
                    (a, b) if a == b => format!("All {b} compared values of {from} are in {}.{to}", f.to.table.table),
                    (a, b) => format!("{a} of {b} compared values of {from} are in {}.{to} ({:.1} %)", f.to.table.table, a as f64 * 100.0 / b as f64),
                },
                weight: 0.0,
            },
            Evidence {
                label: "Key".into(),
                detail: format!("{to} {} different in each row of {} (about {} rows)", if f.with.is_empty() { "is" } else { "together are" }, f.to.table.table, f.keys),
                weight: 0.0,
            },
        ];
        if f.zeros {
            evidence.push(Evidence {
                label: "Zeros".into(),
                detail: "One of the two is written with zeros at the start, such as 0000100234 for 100234. They were left out to compare, and the join leaves them out too.".into(),
                weight: 0.0,
            });
        }
        if f.named > 0.0 && f.with.is_empty() {
            evidence.push(Evidence {
                label: "Names".into(),
                detail: format!("The name {} fits {}", f.from.column, if f.from.table == f.to.table { "another row of the same table".into() } else { format!("the table {}", f.to.table.table) }),
                weight: 0.0,
            });
        }
        if f.counts {
            evidence.push(Evidence { label: "Careful".into(), detail: "These keys count 1, 2, 3, so the values alone prove little. The names decide here.".into(), weight: 0.0 });
        }
        if let Some(one) = f.one_to_one {
            evidence.push(Evidence {
                label: "Kind".into(),
                detail: if one {
                    format!("Each {} belongs to at most one row on both sides", f.from.column)
                } else {
                    format!("Many rows of {} belong to one row of {}", f.from.table.table, f.to.table.table)
                },
                weight: 0.0,
            });
        }
        let mut p = Proposal::new(
            ProposalKind::Relationship,
            Self::relation_key(&f.from, &f.to, &f.with),
            &self.domain_of(&f.from.table),
            Self::relation_title(&f.from, &f.to, &f.with),
            f.from.display(),
            f.to.display(),
            f.confidence,
            evidence,
            &self.relation_changeset(&f.from, &f.to, &f.with, f.zeros),
        );
        if f.from.table.source != f.to.table.source {
            p.flags.push("two sources".into());
        }
        if f.from.table.source != f.to.table.source {
            p.evidence.push(Evidence { label: "Careful".into(), detail: "These are two systems. Check that both use the same codes for the same things.".into(), weight: 0.0 });
        }
        if let Some(also) = &f.also {
            p.flags.push("ambiguous".into());
            p.evidence.push(Evidence { label: "Also fits".into(), detail: also.display(), weight: 0.0 });
        }
        p.payload = serde_json::json!({"from": self.ks.iris.column(&f.from).as_str(), "to": self.ks.iris.column(&f.to).as_str(), "with": f.with, "one_to_one": f.one_to_one, "zeros": f.zeros});
        p
    }

    /// Reads a sample of all tables that are not remembered. `fresh` reads again what costs nothing.
    async fn read_tables(self: &Arc<Self>, readers: &HashMap<String, Arc<Reader>>, fresh: bool, report: &mut Report) -> HashMap<TableRef, Known> {
        let (mut out, mut work, mut of) = (HashMap::new(), tokio::task::JoinSet::new(), 0);
        for meta in self.metas() {
            let Some(reader) = readers.get(&meta.id) else { continue };
            report.sources += 1;
            let mut open = vec![];
            {
                let mut known = self.relations.known.lock();
                for t in meta.tables {
                    let (columns, looks, shape) = picked(&t);
                    report.tables += usize::from(!t.is_computed());
                    match known.remove(&t.table).filter(|k| (reader.paid || !fresh) && k.holds(&shape)) {
                        Some(k) => {
                            report.reused += 1;
                            out.insert(t.table, k);
                        }
                        None if columns.is_empty() && looks.is_empty() => {}
                        None => open.push((t, columns, looks, shape)),
                    }
                }
                // What is left was deselected.
                known.retain(|t, _| t.source != meta.id);
            }
            if reader.paid {
                // The time may not be enough for all: first the tables that names connect.
                let refers: HashSet<String> = open.iter().flat_map(|(t, c, ..)| c.iter().map(|i| stem(&t.columns[*i].name))).filter(|(_, key)| *key).filter_map(|(mut w, _)| w.pop()).collect();
                open.sort_by_cached_key(|(t, c, ..)| {
                    let name = table_words(&t.table.table).last().map(|w| singular(w)).unwrap_or_default();
                    let points = c.iter().filter(|i| stem(&t.columns[**i].name).1).count();
                    std::cmp::Reverse((refers.contains(&name), points))
                });
            }
            of += open.len();
            for (t, columns, looked, shape) in open {
                let reader = reader.clone();
                work.spawn(async move {
                    let one = t.primary_key.len() == 1;
                    let mut read: Vec<Read> = columns
                        .iter()
                        .map(|i| {
                            let c = &t.columns[*i];
                            let key = one && t.primary_key[0] == c.name;
                            Read::new(t.column_ref(&c.name), Marks::default(), whole(c), key, one && !key, *i == 0)
                        })
                        .collect();
                    // The first columns are the key where nothing says what is.
                    let mut picks: Vec<Pick> = read.iter().zip(&columns).map(|(r, i)| Pick::one(&r.column.column, if r.looks_like_key() || *i < 3 { KEEP } else { KEEP_SOME })).collect();
                    picks.extend(looked.iter().map(|i| Pick::kind(&t.columns[*i].name)));
                    let look = Look { rows: Some(SAMPLE), ..Default::default() };
                    // Some of the time is left for the keys of large tables.
                    let seen = match reader.read(&t.table, &picks, &look, 0.7).await? {
                        Ok(Some(seen)) => seen,
                        Ok(None) => return Some(Ok(None)),
                        Err(e) => return Some(Err(e)),
                    };
                    for ((r, p), m) in read.iter_mut().zip(&picks).zip(&seen.marks) {
                        r.marks = Marks::new(m, p.keep, &look, seen.rows >= SAMPLE, r.whole);
                        r.rows = t.row_estimate;
                    }
                    for (i, m) in looked.iter().zip(&seen.marks[read.len()..]) {
                        if let Some(r) = read.iter_mut().find(|r| r.column.column == t.columns[*i].name && !r.whole) {
                            r.code = kinds::uniform(m);
                        }
                    }
                    let looks = looked
                        .iter()
                        .zip(&seen.marks[read.len()..])
                        .filter_map(|(i, m)| kinds::counted(m).map(|(kind, share)| crate::recover::Look { column: t.column_ref(&t.columns[*i].name), kind, share }))
                        .collect();
                    // A column with one value for all rows says nothing: the next is the first.
                    let first = (0..columns.len()).take_while(|n| columns[*n] == *n).find(|n| !read[*n].marks.constant() || seen.rows == 1);
                    read.iter_mut().enumerate().for_each(|(n, r)| r.first = first == Some(n));
                    Some(Ok(Some((t.table, Known { at: Instant::now(), shape, read, looks }))))
                });
            }
        }
        self.relations.progress.lock().of = of;
        while let Some(done) = work.join_next().await {
            self.relations.progress.lock().done += 1;
            match done.unwrap_or_else(|e| Some(Err(anyhow!(e)))) {
                Some(Ok(Some((t, k)))) => {
                    out.insert(t, k);
                }
                Some(Ok(None)) => {}
                Some(Err(e)) => {
                    report.skipped += 1;
                    report.why.get_or_insert_with(|| cap(e));
                }
                None => report.left += 1,
            }
        }
        out
    }

    /// Columns that are known to point at another one.
    fn settled(&self) -> HashSet<ColumnRef> {
        let v = self.ks.read();
        let from: HashSet<String> = mapping::edges(v.store).into_iter().map(|e| e.from).collect();
        from.iter().filter_map(|c| column_ref_from_iri(&self.ks.iris, c)).collect()
    }

    /// Reads the keys once more that a sample says too little about.
    async fn read_keys(self: &Arc<Self>, readers: &HashMap<String, Arc<Reader>>, read: Vec<Read>, report: &mut Report) -> Result<Vec<Read>> {
        let settled = self.settled();
        let thorough: HashSet<String> = readers.iter().filter(|(_, r)| !r.paid).map(|(id, _)| id.clone()).collect();
        let (mut read, asks) = tokio::task::spawn_blocking(move || {
            let mut read = read;
            read.iter_mut().for_each(|r| r.marks.may_be_key = r.may_be_key());
            find_numbers(&mut read.iter_mut().map(|r| &mut r.marks).collect::<Vec<_>>());
            let asks = to_ask(&read, &settled, &thorough);
            (read, asks)
        })
        .await?;
        self.relations.progress.lock().of += asks.len();
        let mut work = tokio::task::JoinSet::new();
        for ask in asks {
            let Some(reader) = readers.get(&read[ask.key].column.table.source).cloned() else { continue };
            let key = &read[ask.key];
            let column = key.column.clone();
            // All of it: only then it is known to be a key. What ends it is the time it takes.
            let look = Look { rows: None, below: key.marks.part.then_some(SMALL), these: ask.from.iter().flat_map(|(i, n)| read[*i].marks.kept[..*n].iter().copied()).collect() };
            work.spawn(async move {
                let seen = reader.read(&column.table, &[Pick::one(column.column, KEEP)], &look, 1.0).await;
                (ask, look, seen)
            });
        }
        let mut anew = vec![];
        while let Some(done) = work.join_next().await {
            self.relations.progress.lock().done += 1;
            let (ask, look, seen) = done?;
            let seen = match seen {
                Some(Ok(Some(seen))) => seen,
                Some(Ok(None)) => continue,
                Some(Err(e)) => {
                    // It would fail again.
                    read[ask.key].read_out = true;
                    report.skipped += 1;
                    report.why.get_or_insert_with(|| cap(e));
                    continue;
                }
                None => {
                    report.left += 1;
                    continue;
                }
            };
            let there: HashSet<u64> = seen.marks[0].iter().map(|m| m.0).collect();
            for (i, n) in ask.from {
                let (column, found) = (read[i].column.clone(), read[i].marks.kept[..n].iter().filter(|m| there.contains(m)).count());
                read[ask.key].asked.insert(column, (found, n));
            }
            let key = &mut read[ask.key];
            if key.marks.part {
                key.marks = Marks::new(&seen.marks[0], KEEP, &look, false, key.whole);
                key.read_out = true;
                anew.push(ask.key);
            }
        }
        Ok(tokio::task::spawn_blocking(move || {
            let anew: HashSet<usize> = anew.into_iter().collect();
            anew.iter().for_each(|i| read[*i].marks.may_be_key = true);
            find_numbers(&mut read.iter_mut().enumerate().filter(|(i, _)| anew.contains(i)).map(|(_, r)| &mut r.marks).collect::<Vec<_>>());
            read
        })
        .await?)
    }

    /// Adds what the glossary says about the names. That can change every day, and is not remembered.
    fn explain(&self, read: &mut [Read]) {
        let glossary = self.glossary();
        let wanted: HashSet<TableRef> = read.iter().map(|r| r.column.table.clone()).collect();
        let known: HashMap<TableRef, (Meaning, HashMap<String, Meaning>)> = self
            .tables_named(&wanted)
            .into_iter()
            .map(|(t, m)| {
                let columns = m.columns.iter().map(|c| c.name.clone()).zip(glossary.columns(&m)).collect();
                (t, (glossary.table(&m), columns))
            })
            .collect();
        // What a person wrote counts more. What was only found in the data is left out: it would
        // prove itself.
        let (own, iris) = (self.own_names(), &self.ks.iris);
        let titled = |iri: &str, m: &Meaning| own.get(iri).filter(|o| !o.title.is_empty()).map_or_else(|| m.clone(), |o| Meaning { name: o.title.clone(), ..Default::default() });
        for r in read {
            if let Some((table, columns)) = known.get(&r.column.table)
                && let Some(c) = columns.get(&r.column.column)
            {
                r.explained(&titled(iris.column(&r.column).as_str(), c), &titled(iris.table(&r.column.table).as_str(), table));
            }
        }
    }

    /// The connected sources. `free` leaves out those that are paid by use: only a person starts
    /// a search there.
    fn searched_sources(&self, free: bool) -> Vec<String> {
        self.source_configs().into_iter().filter(|c| !(free && paid(&c.kind))).map(|c| c.id).collect()
    }

    /// What a search would read now in the sources that are paid by use, if there are any.
    pub fn relation_plan(&self) -> Option<Plan> {
        let paid: Vec<_> = self.source_configs().into_iter().filter(|c| paid(&c.kind)).collect();
        let metas: Vec<_> = paid.iter().filter_map(|c| self.source_meta(&c.id)).collect();
        let minutes = paid.iter().map(|c| meter::search(c).ok().flatten().map(|m| m.as_secs() / 60)).collect::<Option<Vec<u64>>>().and_then(|m| m.into_iter().max());
        let known = self.relations.known.lock();
        let open = |t: &&TableMeta| {
            let (columns, looks, shape) = picked(t);
            !(columns.is_empty() && looks.is_empty()) && !known.get(&t.table).is_some_and(|k| k.holds(&shape))
        };
        (!metas.is_empty()).then(|| Plan { tables: metas.iter().flat_map(|m| &m.tables).filter(open).count(), rows: SAMPLE, minutes })
    }

    /// Looks for relationships in these sources, without proposing them. `fresh` reads again what
    /// is remembered of sources that cost nothing.
    pub async fn look_for_relations(self: &Arc<Self>, sources: &[String], fresh: bool) -> Result<(Vec<Found>, Report)> {
        let start = Instant::now();
        let before = self.relations.changes.lock().clone();
        let mut report = Report { at: chrono::Utc::now().to_rfc3339(), ..Default::default() };
        let readers: HashMap<String, Arc<Reader>> = self
            .source_configs()
            .into_iter()
            .filter(|c| sources.contains(&c.id))
            .filter_map(|c| Some((c.id.clone(), Arc::new(Reader::new(self.engine.source(&c.id)?, paid(&c.kind), meter::search(&c).ok().flatten(), self.relations.stop.subscribe())))))
            .collect();
        let known = self.read_tables(&readers, fresh, &mut report).await;
        report.sampled = known.values().filter(|k| k.read.iter().any(|r| r.marks.part)).count();
        // Answers about a column that was read again are those about its old values.
        let (mut read, mut about) = (vec![], HashMap::new());
        let again: HashSet<TableRef> = known.iter().filter(|(_, k)| k.at >= start).map(|(t, _)| t.clone()).collect();
        let mut looks = vec![];
        for (t, k) in known {
            read.extend(k.read);
            about.insert(t, (k.at, k.shape, k.looks));
        }
        read.iter_mut().for_each(|r| r.asked.retain(|c, _| !again.contains(&c.table)));
        report.columns = read.len();
        read.sort_by_cached_key(|r| r.column.display());
        self.explain(&mut read);
        let read = self.read_keys(&readers, read, &mut report).await?;
        let read = Arc::new(read);
        let all = read.clone();
        let mut found = tokio::task::spawn_blocking(move || relate(&all)).await?;
        found.extend(self.look_for_joint_keys(&readers, &read, &found, fresh, &mut report).await?);
        about.values().for_each(|a: &(Instant, String, Vec<crate::recover::Look>)| looks.extend(a.2.iter().cloned()));
        self.learn(&read, looks, &about.keys().cloned().collect(), &again).await?;
        let read = Arc::try_unwrap(read).unwrap_or_else(|r| (*r).clone());
        {
            // What changed during the search is not remembered.
            let now = self.relations.changes.lock().clone();
            let mut known = self.relations.known.lock();
            known.extend(about.into_iter().filter(|(t, _)| before.get(&t.source) == now.get(&t.source)).map(|(t, (at, shape, looks))| (t, Known { at, shape, read: vec![], looks })));
            for r in read {
                if let Some(k) = known.get_mut(&r.column.table).filter(|_| before.get(&r.column.table.source) == now.get(&r.column.table.source)) {
                    k.read.push(r);
                }
            }
        }
        report.found = found.len();
        report.stopped = *self.relations.stop.borrow();
        report.millis = start.elapsed().as_millis() as u64;
        Ok((found, report))
    }

    /// Looks for relationships in all sources and proposes the new ones. What a person rejected, what is
    /// published and what the source declares is not asked again.
    pub async fn find_relations(self: &Arc<Self>) -> Result<Report> {
        {
            let mut p = self.relations.progress.lock();
            if p.running {
                bail!("the search for relationships is running already");
            }
            *p = Progress { running: true, last: p.last.take(), ..Default::default() };
            self.relations.stop.send_replace(false);
        }
        self.search_relations(&self.searched_sources(false), true).await
    }

    /// The same without waiting for it, after something was connected (`free`: without sources
    /// that are paid by use) or because a person asked.
    pub fn start_relations(self: &Arc<Self>, free: bool) {
        {
            let mut p = self.relations.progress.lock();
            if p.running {
                p.again = Some(p.again.unwrap_or(true) && free);
                return;
            }
            *p = Progress { running: true, last: p.last.take(), ..Default::default() };
            self.relations.stop.send_replace(false);
        }
        let app = self.clone();
        tokio::spawn(async move {
            let mut free = free;
            loop {
                if let Err(e) = app.search_relations(&app.searched_sources(free), !free).await {
                    app.log("error", format!("The search for relationships failed: {e:#}"));
                }
                let mut p = app.relations.progress.lock();
                let Some(next) = p.again.take() else { return };
                free = next;
                *p = Progress { running: true, last: p.last.take(), ..Default::default() };
            }
        });
    }

    /// Approved relationships that end at a column.
    pub(crate) fn relations_to(&self, column: &str) -> Vec<Quad> {
        let v = self.ks.read();
        let mut out: Vec<Quad> = mapping::edges_of(v.store, column).iter().filter(|e| e.to == column).flat_map(|e| mapping::reference_statements(v.store, &e.from, column)).collect();
        // A key of several columns is none without one of them.
        let iris = &self.ks.iris;
        if let Some(c) = column_ref_from_iri(iris, column) {
            let of = |j: &joins::Join| (j.from == c.table && j.pairs.iter().any(|p| p.0 == c.column)) || (j.to == c.table && j.pairs.iter().any(|p| p.1 == c.column));
            out.extend(joins::list(v.store, iris, Some(&c.table)).iter().filter(|j| !j.declared && of(j)).flat_map(|j| joins::removed(v.store, j)));
        }
        out
    }

    async fn search_relations(self: &Arc<Self>, sources: &[String], fresh: bool) -> Result<Report> {
        // One that was not finished goes on where it ended.
        let fresh = fresh && self.relations.progress.lock().last.as_ref().is_none_or(|l| l.left == 0);
        let (found, mut report) = match self.look_for_relations(sources, fresh).await {
            Ok(done) => done,
            Err(e) => {
                let mut p = self.relations.progress.lock();
                (p.running, p.error) = (false, Some(cap(anyhow!("{e:#}"))));
                return Err(e);
            }
        };
        let known: HashSet<(ColumnRef, Vec<String>)> = self.relations().into_iter().map(|r| (r.from, r.with.into_iter().map(|w| w.0).collect())).collect();
        let answered: HashSet<String> = self.proposals_of(Some(ProposalKind::Relationship), Some(Status::Rejected)).into_iter().map(|p| p.key).collect();
        let new: Vec<Proposal> = found
            .iter()
            .filter(|f| !known.contains(&(f.from.clone(), f.with.iter().map(|w| w.0.clone()).collect())) && !answered.contains(&Self::relation_key(&f.from, &f.to, &f.with)))
            .map(|f| self.relation_proposal(f))
            .collect();
        // What the data no longer says is not left waiting, where all tables could be read.
        let looked = |c: &str| report.skipped + report.left == 0 && c.split_once('.').is_some_and(|(s, _)| sources.iter().any(|x| x == s));
        let keys: HashSet<&str> = new.iter().map(|p| p.key.as_str()).collect();
        let gone: Vec<String> = self
            .proposals_of(Some(ProposalKind::Relationship), Some(Status::Pending))
            .into_iter()
            .filter(|p| p.key.starts_with("points:") && p.proposed_by == "rules" && !keys.contains(p.key.as_str()) && looked(&p.subject) && looked(&p.object))
            .map(|p| p.id)
            .collect();
        let done = self.review.supersede(&gone, "no longer found").and_then(|()| self.review.submit(new));
        let mut p = self.relations.progress.lock();
        p.running = false;
        match done {
            Ok(ids) => {
                report.proposed = ids.len();
                p.last = Some(report.clone());
                drop(p);
                self.log("discovery", format!("Relationships: {} found in {} columns of {} tables, {} new", report.found, report.columns, report.tables, report.proposed));
                self.emit("review");
                Ok(report)
            }
            Err(e) => {
                p.error = Some(cap(anyhow!("{e:#}")));
                Err(e)
            }
        }
    }

    /// Suggestions of a search that hardly need a second look, for one table or for all.
    pub fn likely_relations(&self, table: Option<&TableRef>) -> Vec<Proposal> {
        self.waiting_relations(table).into_iter().filter(|p| p.proposed_by == "rules" && p.confidence >= LIKELY && !p.flags.iter().any(|f| f == "ambiguous")).collect()
    }

    /// Relationships that wait for a decision, the surest first.
    pub fn waiting_relations(&self, table: Option<&TableRef>) -> Vec<Proposal> {
        let ours = |c: &serde_json::Value| table.is_none_or(|t| c.as_str().and_then(|c| column_ref_from_iri(&self.ks.iris, c)).is_some_and(|c| c.table == *t));
        let mut all = self.proposals_of(Some(ProposalKind::Relationship), Some(Status::Pending));
        all.retain(|p| p.payload["removes"] != true && (ours(&p.payload["from"]) || ours(&p.payload["to"])));
        all.sort_by(|a, b| b.confidence.total_cmp(&a.confidence).then_with(|| a.title.cmp(&b.title)));
        all
    }

    /// Approves these proposals and publishes them as one revision.
    pub async fn accept_relations(self: &Arc<Self>, ids: &[String], who: &str) -> Result<u64> {
        let props: Vec<Proposal> = ids
            .iter()
            .map(|id| self.review.get(id).filter(|p| p.kind == ProposalKind::Relationship && p.status == Status::Pending).ok_or_else(|| anyhow!("a relationship was decided meanwhile; look again")))
            .collect::<Result<_>>()?;
        let message = match &props[..] {
            [] => bail!("no relationship is chosen"),
            [one] => one.title.clone(),
            all => format!("{} relationships", all.len()),
        };
        props.iter().try_for_each(|p| self.may_approve(p))?;
        if let Some(error) = self.decide_all(ids, true, who)?.1.first() {
            bail!("{error}");
        }
        Ok(self.publish_only(who, Some(message), Some(ids)).await?.number)
    }

    /// A relationship a person names.
    pub fn propose_relation(&self, from: &str, to: &str, with: &Pairs, by: &str) -> Result<Proposal> {
        let [a, b] = [from, to].map(|c| {
            column_ref_from_iri(&self.ks.iris, c).filter(|c| self.table_of(c).is_some_and(|t| t.column(&c.column).is_some())).ok_or_else(|| anyhow!("{c} is not a column of a connected table"))
        });
        let (a, b) = (a?, b?);
        if a == b {
            bail!("a column cannot point to itself");
        }
        if let Some((x, y)) = with.iter().find(|(x, y)| [(x, &a), (y, &b)].iter().any(|(c, of)| **c == of.column || self.table_of(of).is_none_or(|t| t.column(c).is_none()))) {
            bail!("{x} and {y} do not belong to a key of these tables");
        }
        if self.relations_of(&a.table).iter().any(|r| r.from == a && r.to == b && r.with == *with) {
            bail!("{} already points to {}", a.display(), b.display());
        }
        // The question may be waiting: this is the answer.
        let mut key = Self::relation_key(&a, &b, with);
        match self.review.find_key(&key) {
            Some(p) if p.status == Status::Pending => return Ok(p),
            // It was there once and was taken back.
            Some(p) if p.status == Status::Published => key = format!("{key}@{}", self.ks.head()),
            _ => {}
        }
        let mut p = Proposal::new(
            ProposalKind::Relationship,
            key,
            &self.domain_of(&a.table),
            Self::relation_title(&a, &b, with),
            a.display(),
            b.display(),
            1.0,
            vec![Evidence { label: "Chosen by".into(), detail: by.into(), weight: 1.0 }],
            &self.relation_changeset(&a, &b, with, false),
        );
        p.proposed_by = by.into();
        p.payload = serde_json::json!({"from": from, "to": to, "with": with});
        self.submit_one(p, "Relationship proposed")
    }

    /// Takes an approved relationship back. A foreign key of the source stays. `join` is a key of
    /// several columns.
    pub fn propose_unrelate(&self, from: &str, to: &str, join: Option<&str>, by: &str) -> Result<Proposal> {
        let removed: Vec<Quad> = if let Some(join) = join {
            let v = self.ks.read();
            let j = joins::get(v.store, &self.ks.iris, join).ok_or_else(|| anyhow!("no such relationship"))?;
            joins::removed(v.store, &j)
        } else {
            let v = self.ks.read();
            mapping::reference_statements(v.store, from, to)
        };
        if removed.is_empty() {
            bail!("this relationship was not added in Invariant");
        }
        let [a, b] = [from, to].map(|c| column_ref_from_iri(&self.ks.iris, c).map_or_else(|| c.to_string(), |c| format!("{}.{}", c.table.table, c.column)));
        let domain = column_ref_from_iri(&self.ks.iris, from).map_or_else(|| "shared".into(), |c| self.domain_of(&c.table));
        let mut p = Proposal::new(
            ProposalKind::Relationship,
            format!("unrelate:{}->{to}@{}", join.unwrap_or(from), self.ks.head()),
            &domain,
            format!("{a} no longer points to {b}"),
            a,
            b,
            1.0,
            vec![Evidence { label: "Removed by".into(), detail: by.into(), weight: 1.0 }],
            &Changeset { added: vec![], removed },
        );
        p.proposed_by = by.into();
        p.payload = serde_json::json!({"from": from, "to": to, "removes": true});
        self.submit_one(p, "Removal of a relationship proposed")
    }
}

/// The other columns of a key, as they are written after the first.
fn more(with: &Pairs, side: impl Fn(&(String, String)) -> &String) -> String {
    with.iter().map(|w| format!(" + {}", side(w))).collect()
}

/// The condition that joins `a`, the table that points, with `b`.
pub(crate) fn on_sql(a: &TableMeta, b: &TableMeta, pairs: &[(String, String)], padded: bool) -> Option<String> {
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let mut on = vec![];
    for (from, to) in pairs {
        let (x, y) = (is_text(&a.column(from)?.data_type), is_text(&b.column(to)?.data_type));
        let (left, right) = same((&format!("a.{}", q(from)), x), (&format!("b.{}", q(to)), y), !padded && a.table.source == b.table.source);
        on.push(format!("{right} = {left}"));
    }
    Some(on.join(" AND "))
}

/// Both tables together: all columns of the first, and those of the second under names that are free.
fn join_sql(a: &TableMeta, b: &TableMeta, pairs: &[(String, String)], padded: bool) -> Option<String> {
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let name = |t: &TableMeta| [&t.table.source, &t.table.schema, &t.table.table].map(|p| q(p)).join(".");
    let on = on_sql(a, b, pairs, padded)?;
    let to = |c: &str| pairs.iter().any(|p| p.1 == c);
    let mut taken: HashSet<String> = a.columns.iter().map(|c| c.name.to_lowercase()).collect();
    let more: Vec<String> = b
        .columns
        .iter()
        .filter(|c| !to(&c.name) && !c.is_measure())
        .map(|c| {
            let mut n = c.name.clone();
            if !taken.insert(n.to_lowercase()) {
                n = format!("{}_{n}", b.table.table);
                while !taken.insert(n.to_lowercase()) {
                    n.push('_');
                }
                return format!("b.{} AS {}", q(&c.name), q(&n));
            }
            format!("b.{}", q(&c.name))
        })
        .collect();
    let more = if more.is_empty() { String::new() } else { format!(",\n  {}", more.join(", ")) };
    Some(format!("SELECT a.*{more}\nFROM {} a\nLEFT JOIN {} b ON {on}\nLIMIT 100", name(a), name(b)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use invariant_query::marks::Keep;

    /// When the time of a search is over, a paid source is not asked; a free one is.
    #[tokio::test]
    async fn a_search_ends() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.db");
        rusqlite::Connection::open(&path).unwrap().execute_batch("CREATE TABLE t (id INTEGER); INSERT INTO t VALUES (1)").unwrap();
        let cfg: invariant_query::sources::SourceConfig = serde_json::from_value(serde_json::json!({"id": "a", "kind": "sqlite", "title": "", "domain": "", "settings": {"path": path}})).unwrap();
        let src = invariant_query::sources::build(cfg, Default::default(), &Default::default()).unwrap();
        let (stop, waits) = tokio::sync::watch::channel(false);
        for (paid, most, minutes, asked) in [(true, Some(10), 6, true), (true, Some(10), 8, false), (true, Some(10), 11, false), (true, None, 1000, true), (false, Some(10), 11, true)] {
            let reader = Reader::new(src.clone(), paid, most.map(|m| Duration::from_secs(m * 60)), waits.clone());
            reader.busy.lock().add(Duration::from_secs(minutes * 60));
            let seen = reader.read(&col("a", "t", "id").table, &[Pick::one("id", KEEP)], &Look::default(), 0.7).await;
            assert_eq!(seen.map(|s| s.unwrap().unwrap().rows), asked.then_some(1), "{paid} {minutes}");
        }
        // Somebody stops it: nothing more is asked anywhere.
        let reader = Reader::new(src, false, None, waits);
        stop.send_replace(true);
        assert!(reader.read(&col("a", "t", "id").table, &[Pick::one("id", KEEP)], &Look::default(), 1.0).await.is_none());
    }

    fn col(source: &str, table: &str, column: &str) -> ColumnRef {
        ColumnRef::new(TableRef::new(source, "db", "main", table), column)
    }
    fn read(column: ColumnRef, key: bool, values: impl Iterator<Item = String>) -> Read {
        let mut k = Keep::new(KEEP, &Look::default());
        let kept: Vec<String> = values.collect();
        kept.iter().for_each(|v| k.add(v));
        let whole = kept.iter().all(|v| v.parse::<i64>().is_ok());
        let mut r = Read::new(column, Marks::new(&k.done(), KEEP, &Look::default(), false, whole), whole, key, false, key);
        r.marks.may_be_key = r.may_be_key();
        find_numbers(&mut [&mut r.marks]);
        r
    }
    fn count(to: usize) -> impl Iterator<Item = String> {
        (1..=to).map(|n| n.to_string())
    }

    #[test]
    fn names_say_where_a_column_points() {
        let n = |from: (&str, &str), to: (&str, &str)| named(&col("s", from.0, from.1), &col("s", to.0, to.1));
        for (from, to) in [
            (("orders", "customer_id"), ("customers", "id")),
            (("Order", "CustomerId"), ("Customer", "CustomerId")),
            (("orders", "ship_to_customer_id"), ("dim_customer", "customer_key")),
            (("lineitem", "l_orderkey"), ("orders", "o_orderkey")),
            (("sales", "customerid"), ("customers", "customerid")),
            (("orders", "cust_id"), ("customers", "id")),
            (("employees", "dept_no"), ("departments", "dept_no")),
            (("products", "category"), ("categories", "id")),
            (("employees", "reports_to"), ("employees", "employee_id")),
            (("film", "original_language_id"), ("language", "language_id")),
        ] {
            assert!(n(from, to) >= 0.7, "{from:?} {to:?} {}", n(from, to));
        }
        for (from, to) in [
            (("orders", "id"), ("customers", "id")),
            (("orders", "quantity"), ("customers", "id")),
            (("orders", "customer_id"), ("products", "id")),
            (("film", "rental_duration"), ("rental", "rental_id")),
            (("users", "up_votes"), ("votes", "id")),
        ] {
            assert!(n(from, to) < 0.7, "{from:?} {to:?} {}", n(from, to));
        }
        // The table a column is named after comes before one that only repeats its key.
        assert!(
            n(("orders", "customer_id"), ("customers", "customer_id")) > n(("orders", "customer_id"), ("customer_details", "customer_id"))
                || n(("orders", "customer_id"), ("customer_details", "customer_id")) == 1.0
        );
    }

    #[test]
    fn small_numbers_prove_nothing() {
        let tables = vec![
            read(col("shop", "customers", "id"), true, count(500)),
            read(col("shop", "products", "id"), true, count(80)),
            read(col("shop", "orders", "id"), true, count(3000)),
            read(col("shop", "orders", "customer_id"), false, (0..3000).map(|n| (n % 450 + 1).to_string())),
            read(col("shop", "orders", "quantity"), false, (0..3000).map(|n| (n % 12 + 1).to_string())),
            read(col("crm", "customers", "id"), true, count(400)),
        ];
        let found = relate(&tables);
        assert_eq!(found.iter().map(|f| (f.from.column.as_str(), f.to.table.table.as_str(), f.to.table.source.as_str())).collect::<Vec<_>>(), [("customer_id", "customers", "shop")]);
        assert!(found[0].counts && found[0].one_to_one == Some(false));
    }

    #[test]
    fn real_codes_connect_two_systems_whatever_they_are_called() {
        let code = |n: usize| format!("K{:06}", n * 7919 % 999_983);
        let tables = vec![
            read(col("erp", "kna1", "kunnr"), true, (0..5000).map(code)),
            // Knows some that the other does not, and writes them in small letters.
            read(col("crm", "accounts", "erp_ref"), false, (4000..6000).map(|n| code(n).to_lowercase())),
            read(col("crm", "accounts", "name"), false, (0..2000).map(|n| format!("Company {n}"))),
        ];
        let found = relate(&tables);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].from.column.as_str(), found[0].to.column.as_str()), ("erp_ref", "kunnr"));
        assert!((0.4..0.6).contains(&(found[0].there as f64 / found[0].compared as f64)));
    }
}
