//! The same real thing in several systems: which records are one, and which only look like it.
//!
//! One system writes `PX-200 / 0815`, another `0815 Pump PX 200`; one `MUELLER PUMPEN GMBH`,
//! another `Müller-Pumpen`. This module does not know what a machine or a business partner is. A
//! [`Strategy`] says which properties are compared and what each of them says; which words of a
//! name are common, and which values are rare, it learns from the records themselves. No model is
//! asked, so the same data always gives the same answer, and each answer has a reason a person
//! can check.
//!
//! Four things keep it from joining what is different:
//!
//! * A property that identifies ([`How::Identifier`]) or separates ([`How::Scope`]) and differs
//!   says that these are two things, however alike the names are.
//! * A name that is only similar needs something else in common that few others have.
//! * A table that lists things lists each of them once, unless somebody says otherwise.
//! * Records are put together from the surest pair down, and a group never takes in a record that
//!   contradicts one it has. `A = B` and `B = C` do not make `A = C` if those two cannot be one.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

/// From here on two records are one thing without asking.
pub const SURE: f64 = 0.85;
/// From here on it is worth asking.
pub const MAYBE: f64 = 0.6;
/// More records than this under one word say nothing.
const BLOCK: usize = 200;
/// The same for a property that supports a name.
const FEW: usize = 40;

/// What a property says about two records.
#[derive(schemars::JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// A number that only one of them has: the same is the same thing, another one is another.
    Identifier,
    /// Another value is another thing, such as another manufacturer. The same says little.
    Scope,
    /// The same value supports the same name, the more the fewer have it. Another one makes it
    /// doubtful.
    Fact,
}

/// What does not matter when two identifiers are compared. Nothing is ignored unless somebody
/// says so: `00123` and `123` are two things in one system and one in another.
#[derive(schemars::JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ignore {
    /// `00123` is `123`, also where a spreadsheet made `123.0` of it.
    LeadingZeros,
    /// `ab-1` is `AB-1`.
    Case,
    /// `DE 123.456` is `DE123456`.
    Separators,
}

impl Ignore {
    pub const ALL: [Ignore; 3] = [Ignore::LeadingZeros, Ignore::Case, Ignore::Separators];
    /// How it is written in the graph.
    pub fn word(self) -> &'static str {
        match self {
            Ignore::LeadingZeros => "leading zeros",
            Ignore::Case => "case",
            Ignore::Separators => "separators",
        }
    }
}

/// An identifier as it is compared. The value itself is never changed.
pub fn compared(value: &str, ignore: &[Ignore]) -> String {
    let mut v = value.trim().to_string();
    if ignore.contains(&Ignore::Separators) {
        v.retain(char::is_alphanumeric);
    }
    if ignore.contains(&Ignore::LeadingZeros) {
        let whole = v.strip_suffix(".0").unwrap_or(&v);
        if !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()) {
            let short = whole.trim_start_matches('0');
            v = if short.is_empty() { "0".into() } else { short.into() };
        }
    }
    if ignore.contains(&Ignore::Case) { v.to_uppercase() } else { v }
}

#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trait {
    /// What people call it: `VAT number`.
    pub name: String,
    pub how: How,
    /// What somebody said about comparing it. Without that case and separators do not matter, and
    /// `n/a` or `0000` is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore: Option<Vec<Ignore>>,
}

/// How the things of a type are told apart.
#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Strategy {
    /// The things are people. Two can have the same name, so a name never decides alone.
    #[serde(default)]
    pub people: bool,
    /// One table can list the same thing more than once. Otherwise two rows are two things.
    #[serde(default)]
    pub repeats: bool,
    /// The properties that are compared, by a short name that stays the same.
    #[serde(default)]
    pub traits: BTreeMap<String, Trait>,
    /// From here on two records are put together without asking.
    #[serde(default = "sure")]
    pub sure: f64,
    /// What does not matter when the keys of tables that share them are compared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<Ignore>,
    /// Words of names that say nothing here, such as `Ltd` or `Station`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub without: Vec<String>,
}

fn sure() -> f64 {
    SURE
}

impl Default for Strategy {
    fn default() -> Self {
        Strategy { people: false, repeats: false, traits: BTreeMap::new(), sure: SURE, ignore: vec![], without: vec![] }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    /// Which table, and its key there.
    pub table: usize,
    pub key: String,
    /// Tables with the same number here use the same keys for the same things.
    pub keys: usize,
    /// Somebody said that the same key is the same thing, whatever it is called.
    pub said: bool,
    pub name: String,
    /// The values of the strategy's traits, in their order.
    pub traits: Vec<String>,
    /// What other columns of its row say in words, with what these are called. Another system can
    /// have that in the name: `Berg PX 200` here, and `PX 200` beside the maker `Berg` there.
    pub beside: Vec<(Arc<str>, String)>,
}

/// Two records, how likely they are one thing, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    pub a: usize,
    pub b: usize,
    pub score: f64,
    pub why: Arc<str>,
}

#[derive(Debug, Default)]
pub struct Groups {
    /// For each record the number of its group.
    pub of: Vec<usize>,
    /// Between two groups: what a person has to decide, the likeliest first.
    pub open: Vec<Pair>,
    /// The pairs that made the groups, one less for each group than it has records.
    pub joined: Vec<Pair>,
}

/// Small letters without accents. `ü`, `ue` and `u` are the same afterwards.
fn folded(s: &str) -> String {
    let s: String = s
        .to_lowercase()
        .replace('ß', "ss")
        .replace('ø', "o")
        .replace('æ', "ae")
        .replace('ł', "l")
        .replace('þ', "th")
        .replace(['ð', 'đ'], "d")
        .replace('ı', "i")
        .nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect();
    s.replace("ue", "u").replace("oe", "o").replace("ae", "a")
}

/// The words of a name, whatever its case, accents and punctuation: `TAP - Air Portugal` and
/// `TAP Air Portugal` have the same.
pub fn tokens(s: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut single = false;
    // `G10+` is another model than `G10`, while the sign in `Berg + Son` says nothing.
    let s: Vec<char> = folded(s).chars().collect();
    let plus = |i: usize| s[i] == '+' && s[..i].iter().rfind(|c| **c != '+').is_some_and(|c| c.is_alphanumeric()) && s[i + 1..].iter().find(|c| **c != '+').is_none_or(|c| !c.is_alphanumeric());
    let s: String = s.iter().enumerate().map(|(i, c)| if c.is_alphanumeric() || plus(i) { *c } else { ' ' }).collect();
    for w in s.split_whitespace() {
        // `S. p. A.` and `S.p.A.` are one word.
        let one = w.chars().count() == 1 && w.chars().all(char::is_alphabetic);
        match out.last_mut().filter(|_| one && single) {
            Some(last) => last.push_str(w),
            None => out.push(w.into()),
        }
        single = one;
    }
    out
}

fn compact(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_uppercase).collect()
}

/// What stands for a value that nobody knows. A dictionary can still have an entry that is written
/// so, as `NA` is Namibia.
pub const NOTHING: [&str; 19] = ["", "na", "n/a", "n.a.", "#n/a", "null", "\\n", "none", "nan", "nil", "-", "--", "?", "unknown", "not available", "not applicable", "tbd", "tba", "unbekannt"];

/// Whether a value only says that there is none.
pub fn says_nothing(value: &str) -> bool {
    NOTHING.contains(&value.trim().to_lowercase().as_str())
}

/// Whether a text column has a value in it that only says that there is none: a number below zero
/// such as `-1` names nothing either. Where numbers are codes, it can mean something.
pub fn names_nothing(value: &str) -> bool {
    says_nothing(value) || value.trim().strip_prefix('-').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn letters_only(code: &str) -> bool {
    !code.chars().any(|c| c.is_ascii_digit())
}

/// A word that things of several names have in one table is no number of theirs, whatever it says.
fn leave_out_words(all: &mut [Read], traits: &[&Trait]) {
    for (i, _) in traits.iter().enumerate().filter(|(_, t)| t.how == How::Identifier && t.ignore.is_none()) {
        let mut names: HashMap<(usize, &str), HashSet<&[String]>> = HashMap::new();
        for r in all.iter().filter(|r| !r.codes[i].is_empty() && letters_only(&r.codes[i])) {
            names.entry((r.table, &r.codes[i])).or_default().insert(&r.name);
        }
        let words: HashSet<String> = names.into_iter().filter(|(_, n)| n.len() > 2).map(|((_, code), _)| code.to_string()).collect();
        all.iter_mut().filter(|r| words.contains(&r.codes[i])).for_each(|r| r.codes[i].clear());
    }
}

/// What of a record is compared.
struct Read {
    table: usize,
    /// Its key, where other tables have the same keys.
    key: Option<(usize, String)>,
    said: bool,
    name: Vec<String>,
    /// The words of the name that have a digit.
    numbers: BTreeSet<String>,
    /// Each property as one text.
    codes: Vec<String>,
    /// Those that only support a name, as words.
    words: Vec<Vec<String>>,
    /// The words of the columns beside the name, with what these are called.
    beside: Vec<(Arc<str>, Vec<String>)>,
}

/// Two values are the same, or one is short for the other: Frankfurt for Frankfurt am Main.
fn same_words(a: &[String], b: &[String]) -> bool {
    let digits = |w: &[String]| w.iter().any(|w| w.chars().any(|c| c.is_ascii_digit()));
    if digits(a) || digits(b) {
        return a == b;
    }
    let (a, b) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    b.starts_with(a) || a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y || x.len() > 4 && distance(x, y) == 1)
}

impl Read {
    fn of(r: &Record, strategy: &Strategy, without: &HashSet<String>) -> Read {
        let value = |i: usize| r.traits.get(i).map(String::as_str).unwrap_or_default();
        let all = tokens(&r.name);
        let mut name: Vec<String> = all.iter().filter(|w| !without.contains(*w)).cloned().collect();
        if name.is_empty() {
            name = all;
        }
        let codes = strategy
            .traits
            .values()
            .enumerate()
            .map(|(i, t)| match (&t.how, &t.ignore) {
                (How::Identifier, Some(ignore)) => compared(value(i), ignore),
                (How::Identifier, None) => {
                    let code = compact(value(i));
                    // `n/a` and `0000` are no numbers, `KJFK` is one.
                    let different = code.chars().collect::<BTreeSet<_>>().len();
                    let least = if letters_only(&code) { 3 } else { 4 };
                    if code.len() >= least && different > 1 && !says_nothing(value(i)) { code } else { String::new() }
                }
                _ => compact(value(i)),
            })
            .collect();
        let words = strategy.traits.values().enumerate().map(|(i, t)| if t.how == How::Fact { tokens(value(i)) } else { vec![] }).collect();
        let numbers = name.iter().filter(|w| w.chars().any(|c| c.is_ascii_digit())).cloned().collect();
        Read {
            table: r.table,
            said: r.said,
            key: (r.keys > 0).then(|| (r.keys, compared(&r.key, &strategy.ignore))),
            name,
            numbers,
            codes,
            words,
            beside: r.beside.iter().map(|(c, v)| (c.clone(), tokens(v))).collect(),
        }
    }
}

/// How the values of a property in two tables go together.
#[derive(Clone, Copy, PartialEq)]
enum Between {
    Same,
    /// No value of one is in the other: `DE` here and `Germany` there. That they differ says nothing.
    Apart,
}

/// What the records of a property have in common.
struct Values {
    /// In how many records each value is, of how many.
    of: HashMap<String, usize>,
    all: usize,
    /// Pairs of tables that write it in two ways.
    apart: HashSet<(usize, usize)>,
}

impl Values {
    fn of(all: &[Read], i: usize, how: How) -> Values {
        let mut of: HashMap<String, usize> = HashMap::new();
        let mut by: BTreeMap<usize, HashSet<&str>> = BTreeMap::new();
        for r in all.iter().filter(|r| !r.codes[i].is_empty()) {
            *of.entry(r.codes[i].clone()).or_default() += 1;
            by.entry(r.table).or_default().insert(&r.codes[i]);
        }
        let tables: Vec<(usize, HashSet<&str>)> = by.into_iter().collect();
        // A few different numbers are different things; a hundred without a common one are numbers
        // of two systems.
        let least = match how {
            How::Identifier => 10,
            How::Fact => 3,
            How::Scope => 1,
        };
        let mut apart = HashSet::new();
        for (n, (a, x)) in tables.iter().enumerate() {
            for (b, y) in &tables[n + 1..] {
                if x.len().min(y.len()) >= least && x.is_disjoint(y) {
                    apart.insert((*a, *b));
                }
            }
        }
        Values { all: of.values().sum(), of, apart }
    }
    fn between(&self, a: usize, b: usize) -> Between {
        if self.apart.contains(&(a.min(b), a.max(b))) { Between::Apart } else { Between::Same }
    }
}

struct Judge<'a> {
    strategy: &'a Strategy,
    traits: Vec<&'a Trait>,
    values: Vec<Values>,
    weights: Weights,
    /// The names hardly ever repeat within a table, so the same name says something.
    telling: bool,
}

/// What one says in its name and the other in columns beside it.
struct Beside {
    /// What these columns are called.
    columns: Vec<String>,
    /// The share of the names that have it by chance.
    chance: f64,
    /// Nothing is left but words that many names have.
    whole: bool,
}

const NOTHING_ELSE: &str = "and nothing else to compare";

/// Fewer than this share of all records have the same by chance.
const RARE: f64 = 0.02;
/// The same where the names have nothing in common.
const RENAMED: f64 = 0.001;

impl Judge<'_> {
    fn how(&self, i: usize) -> How {
        self.traits[i].how
    }
    fn both(&self, i: usize, a: &Read, b: &Read) -> bool {
        !a.codes[i].is_empty() && !b.codes[i].is_empty()
    }
    /// An identifier that both have.
    fn identified(&self, a: &Read, b: &Read) -> Option<usize> {
        (0..self.traits.len()).find(|i| self.how(*i) == How::Identifier && self.both(*i, a, b) && a.codes[*i] == b.codes[*i])
    }
    /// Something that tells them apart differs, whatever they are called.
    fn differs(&self, a: &Read, b: &Read) -> bool {
        (0..self.traits.len()).any(|i| match self.how(i) {
            How::Fact => false,
            // Where two tables write it in two ways, nobody can compare it.
            _ => self.both(i, a, b) && a.codes[i] != b.codes[i] && self.values[i].between(a.table, b.table) == Between::Same,
        })
    }
    /// Two rows of one list, or two keys where the tables share them.
    fn two_rows(&self, a: &Read, b: &Read) -> bool {
        a.table == b.table || matches!((&a.key, &b.key), (Some(x), Some(y)) if x.0 == y.0 && x.1 != y.1)
    }
    /// They cannot be one thing.
    fn against(&self, a: &Read, b: &Read) -> bool {
        // Somebody said that the key tells them apart, so nothing else does.
        if let (true, true, Some(x), Some(y)) = (a.said, b.said, &a.key, &b.key)
            && x.0 == y.0
        {
            return x.1 != y.1;
        }
        self.differs(a, b) || !self.strategy.repeats && self.two_rows(a, b)
            // `6204` and `6205` are two bearings, unless a number of their own says otherwise.
            // `05.10` and `0510` are one, where the rest of the name is too.
            || !a.numbers.is_empty() && !b.numbers.is_empty() && a.numbers.is_disjoint(&b.numbers) && self.identified(a, b).is_none()
                && a.name.concat() != b.name.concat() && self.told_beside(a, b).is_none()
    }
    fn name(&self, a: &Read, b: &Read) -> f64 {
        if a.name.is_empty() || b.name.is_empty() { 0.0 } else { self.weights.name(&a.name, &b.name) }
    }
    /// One has the name of the other and, in front of it or behind, what the other says in columns
    /// beside its name.
    fn told_beside(&self, a: &Read, b: &Read) -> Option<Beside> {
        let one = |short: &Read, long: &Read| {
            if short.beside.is_empty() || !short.name.iter().any(|w| !self.weights.common.contains(w)) {
                return None;
            }
            // What is left of the long name is the short one, in one piece.
            // `3.0` are two words and `30` is one, so their number says nothing.
            let whole = short.name.concat();
            let rest = (0..long.name.len()).find_map(|from| {
                let mut there = String::new();
                let to = (from..long.name.len()).find(|i| {
                    there.push_str(&long.name[*i]);
                    there.len() >= whole.len()
                })?;
                (there == whole).then(|| long.name[..from].iter().chain(&long.name[to + 1..]).collect::<Vec<_>>())
            })?;
            let (said, left): (Vec<&String>, Vec<&String>) = rest.into_iter().partition(|w| short.beside.iter().any(|(_, v)| v.contains(w)));
            // Its maker is `Berg` here and `Berg Ltd` there. With another maker it is another thing.
            let weight = |words: &[&String]| words.iter().map(|w| self.weights.of.get(*w).copied().unwrap_or(1.0)).sum::<f64>();
            let whole = left.iter().all(|w| self.weights.common.contains(*w)) && weight(&said) > weight(&left);
            if said.iter().all(|w| self.weights.common.contains(*w)) && !whole {
                return None;
            }
            let columns: BTreeSet<&str> = short.beside.iter().filter(|(_, v)| said.iter().any(|w| v.contains(w))).map(|(c, _)| &**c).collect();
            let chance = said.iter().map(|w| self.weights.share(w)).fold(1.0, f64::min);
            Some(Beside { columns: columns.into_iter().map(lower).collect(), chance, whole })
        };
        one(a, b).or_else(|| one(b, a))
    }
    /// They were published as one, and nothing speaks against it now.
    fn still(&self, a: &Read, b: &Read) -> bool {
        !self.differs(a, b)
            && (a.key.is_some() && a.key == b.key
                || self.identified(a, b).is_some()
                || a.name.is_empty()
                || b.name.is_empty()
                || self.name(a, b) >= 0.6
                || self.told_beside(a, b).is_some_and(|b| b.whole))
    }
    /// What supports that two are one besides a name and an identifier, how likely that is by
    /// chance, and how much makes it doubtful.
    fn supports(&self, a: &Read, b: &Read) -> (Vec<String>, f64, usize) {
        let (mut same, mut chance, mut differ) = (vec![], 1.0, 0);
        for i in 0..self.traits.len() {
            if !self.both(i, a, b) || self.how(i) == How::Identifier {
                continue;
            }
            let v = &self.values[i];
            if a.codes[i] == b.codes[i] || self.how(i) == How::Fact && same_words(&a.words[i], &b.words[i]) {
                chance *= (v.of[&a.codes[i]].max(v.of[&b.codes[i]]) - 1) as f64 / (v.all - 1) as f64;
                same.push(lower(&self.traits[i].name));
            } else if v.between(a.table, b.table) == Between::Same || self.how(i) == How::Scope {
                differ += 1;
            }
        }
        (same, chance, differ)
    }
    fn judge(&self, a: &Read, b: &Read) -> Option<(f64, String)> {
        if a.key.is_some() && a.key == b.key && a.said && b.said {
            return Some((0.99, "Same identifier".into()));
        }
        if a.key.is_some() && a.key == b.key && a.table != b.table {
            // Two systems can count alike, so the names have to have something in common.
            return Some(if a.name.is_empty() || b.name.is_empty() || self.name(a, b) >= 0.4 {
                (0.99, "Same number in tables that share their numbers".into())
            } else {
                (0.7, "Same number, but different names".into())
            });
        }
        // One list has the number twice: either the thing or the number is there by mistake.
        if !self.strategy.repeats
            && a.table == b.table
            && !(a.said && b.said)
            && !self.differs(a, b)
            && let Some(i) = self.identified(a, b)
        {
            return Some((0.75, format!("Two rows of one table with the same {}", self.traits[i].name)));
        }
        if self.against(a, b) {
            return None;
        }
        // Comparing names takes the longest, so it waits until nothing else has ruled the pair out.
        let beside = self.told_beside(a, b);
        let name = if beside.as_ref().is_some_and(|b| b.whole) { 1.0 } else { self.name(a, b) };
        if let Some(i) = self.identified(a, b) {
            let what = &self.traits[i].name;
            if self.traits[i].ignore.is_some() || name >= 0.4 {
                return Some((0.99, format!("Same {what}")));
            }
            // It may have been renamed, or the number is there by mistake. Something else that few
            // have, such as a second number, says which.
            let (same, chance, differ) = self.supports(a, b);
            return Some(if differ < 2 && !same.is_empty() && chance <= RENAMED {
                (0.95, format!("Same {what} and {}, though the names differ", listed(&same)))
            } else {
                (0.75, format!("Same {what}, but different names"))
            });
        }
        // `Berg Pumps` and `Berg Group` can be one maker, and nobody but a person knows.
        if let Some(b) = beside.as_ref().filter(|b| !b.whole) {
            return Some((0.72, format!("The name of one is in the other, and only part of the {} is the same", listed(&b.columns))));
        }
        if name < 0.6 {
            return None;
        }
        let (mut same, mut chance, differ) = self.supports(a, b);
        if let Some(Beside { columns, chance: by_chance, .. }) = beside {
            // A column that is compared by itself supports the name once.
            let new: Vec<String> = columns.into_iter().filter(|c| !same.contains(c)).collect();
            if !new.is_empty() {
                chance *= by_chance;
            }
            same.extend(new);
        }
        // One value that differs can be wrong or old. Several, and nothing that agrees, are another thing
        // of the same name.
        if differ > 1 && same.is_empty() {
            return None;
        }
        let far = differ > 0;
        let rare = !same.is_empty() && chance <= RARE;
        let what = listed(&same);
        let telling = self.telling && !self.strategy.people;
        Some(match (name, same.is_empty()) {
            (n, false) if n > 0.995 => match (rare, far) {
                (true, false) => (0.97, format!("Same name and {what}")),
                (true, true) => (0.9, format!("Same name and {what}")),
                (false, false) if telling => (0.93, format!("Same name and {what}")),
                (false, false) => (0.68, format!("Same name and {what}, which many have")),
                (false, true) => (0.66, format!("Same name and {what}, but something else differs")),
            },
            (n, true) if n > 0.995 => {
                if far {
                    (0.65, "Same name, but something else differs".into())
                } else {
                    (if telling { 0.88 } else { 0.66 }, format!("Same name, {NOTHING_ELSE}"))
                }
            }
            (n, false) if n >= 0.85 => {
                if rare && !far {
                    (0.9, format!("Nearly the same name and the same {what}"))
                } else {
                    (0.75, format!("Nearly the same name and the same {what}"))
                }
            }
            (n, true) if n >= 0.85 => {
                if far {
                    return None;
                }
                (0.7, format!("Nearly the same name, {NOTHING_ELSE}"))
            }
            (_, false) if rare => (0.74, format!("Similar name and the same {what}")),
            (n, false) if n >= 0.7 && !far => (0.62, format!("Similar name and the same {what}")),
            _ => return None,
        })
    }
}

/// `city, country and code`
fn listed(what: &[String]) -> String {
    match what {
        [] => String::new(),
        [one] => one.clone(),
        [start @ .., last] => format!("{} and {last}", start.join(", ")),
    }
}

fn lower(s: &str) -> String {
    if s.chars().nth(1).is_some_and(char::is_uppercase) { s.into() } else { s.to_lowercase() }
}

/// Letters to change, two neighbours that changed places counting as one. Above 2 it does not matter.
fn distance(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 2 {
        return 3;
    }
    let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, r) in rows.iter_mut().enumerate() {
        r[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate().take(b.len() + 1) {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let same = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (rows[i - 1][j] + 1).min(rows[i][j - 1] + 1).min(rows[i - 1][j - 1] + same);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = d;
        }
    }
    rows[a.len()][b.len()]
}

/// Two words that only differ in the order of two letters.
const SWAPPED: f64 = 0.97;

/// How alike two words are.
fn alike(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    // Another number is another model, never a typing error.
    if [a, b].iter().any(|w| w.chars().any(|c| c.is_ascii_digit())) {
        return 0.0;
    }
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let n = short.chars().count();
    if n >= 5 && distance(a, b) <= if n >= 10 { 2 } else { 1 } {
        // Letters that changed places are a typing error. Another letter can be another name.
        let sorted = |w: &str| {
            let mut l: Vec<char> = w.chars().collect();
            l.sort_unstable();
            l
        };
        if sorted(a) == sorted(b) { SWAPPED } else { 0.9 }
    } else if n >= 4 && long.starts_with(short) {
        0.8
    } else {
        0.0
    }
}

/// How much each word of the names says.
struct Weights {
    of: HashMap<String, f64>,
    /// Words that many different names have, such as `Ltd`, `Station` or `acid`.
    common: HashSet<String>,
    /// In which share of the names each word is.
    shares: HashMap<String, f64>,
}

impl Weights {
    fn of(all: &[Read]) -> Weights {
        let mut n: HashMap<&str, HashSet<String>> = HashMap::new();
        let names: HashSet<String> = all.iter().map(|r| r.name.join(" ")).collect();
        for r in all {
            for w in &r.name {
                n.entry(w).or_default().insert(r.name.join(" "));
            }
        }
        let total = names.len() as f64;
        let many = (total * 0.03).max(5.0);
        // A word that is also the value of another property, such as the town in `Berg Ltd., Leeds`,
        // is compared there already.
        let mut beside: HashMap<&str, usize> = HashMap::new();
        all.iter().flat_map(|r| r.words.iter().flatten().collect::<HashSet<_>>()).for_each(|w| *beside.entry(w).or_default() += 1);
        let common: HashSet<String> =
            n.iter().filter(|(w, i)| (i.len() as f64 >= many || beside.get(*w).is_some_and(|n| *n as f64 >= many)) && !w.chars().any(|c| c.is_ascii_digit())).map(|(w, _)| w.to_string()).collect();
        let weight = |w: &str, n: usize| (1.0 + total / n as f64).ln() * if common.contains(w) { 0.5 } else { 1.0 };
        let shares = n.iter().map(|(w, i)| (w.to_string(), i.len() as f64 / total)).collect();
        Weights { shares, of: n.into_iter().map(|(w, in_names)| (w.to_string(), weight(w, in_names.len()))).collect(), common }
    }
    fn share(&self, w: &str) -> f64 {
        self.shares.get(w).copied().unwrap_or(0.0)
    }
    /// 1 for the same name, by words: a rare one counts more than `Chemie`.
    fn name(&self, a: &[String], b: &[String]) -> f64 {
        if a == b || a.concat() == b.concat() {
            return 1.0;
        }
        // In another order, such as `Berg, Anna`.
        if a.len() == b.len() && {
            let (mut x, mut y) = (a.to_vec(), b.to_vec());
            x.sort();
            y.sort();
            x == y
        } {
            return 1.0;
        }
        // One has only common words more than the other: `Müller Pumpen` and `Müller Pumpen GmbH`.
        let more = |a: &[String], b: &[String]| a.iter().all(|w| b.contains(w)) && b.iter().all(|w| a.contains(w) || self.common.contains(w)) && a.iter().any(|w| !self.common.contains(w));
        if more(a, b) || more(b, a) {
            return 0.94;
        }
        let w = |t: &String| self.of.get(t).copied().unwrap_or(1.0);
        let mut left: Vec<&String> = b.iter().collect();
        let (mut both, mut unsure, mut alone) = (0.0, false, 0);
        for t in a {
            let best = left.iter().enumerate().map(|(i, u)| (i, alike(t, u))).filter(|x| x.1 > 0.0).max_by(|x, y| x.1.total_cmp(&y.1));
            if let Some((i, s)) = best {
                let u = left.swap_remove(i);
                // A misspelled word is rare because it is misspelled.
                both += s * w(t).min(w(u));
                unsure |= s < SWAPPED && !(self.common.contains(t) && self.common.contains(u));
            } else {
                alone += 1;
            }
        }
        let all = |t: &[String], o: &[String]| t.iter().map(|x| o.iter().filter(|y| alike(x, y) > 0.0).map(w).fold(w(x), f64::min)).sum::<f64>();
        let score = 2.0 * both / (all(a, b) + all(b, a)).max(f64::EPSILON);
        // `Brenner` and `Brennler` can be two, and so can `Berg Pumps` and `Berg Coatings`: each has
        // a word that the other has not. Then nothing but a person decides.
        if unsure || alone > 0 && !left.is_empty() { score.min(0.84) } else { score }
    }
}

/// Pairs of records that are worth comparing: those that share a word, a place or a number.
fn worth_comparing(all: &[Read], how: &[How]) -> HashSet<(u32, u32)> {
    let mut blocks: HashMap<String, Vec<u32>> = HashMap::new();
    let beside = all.iter().any(|r| !r.beside.is_empty());
    for (i, r) in all.iter().enumerate() {
        let mut keys: HashSet<String> = HashSet::new();
        keys.insert(format!("whole:{}", r.name.concat()));
        for w in &r.name {
            keys.insert(format!("word:{w}"));
            // Two letters that changed places, a wrong vowel, or an end that differs.
            let mut letters: Vec<char> = w.chars().collect();
            letters.sort_unstable();
            keys.insert(format!("letters:{}", letters.into_iter().collect::<String>()));
            let mut bones: Vec<char> = w.chars().filter(|c| !"aeiouy".contains(*c)).collect();
            bones.dedup();
            if bones.len() > 2 {
                keys.insert(format!("bones:{}", bones.into_iter().collect::<String>()));
            }
            if w.chars().count() > 5 {
                keys.insert(format!("start:{}", w.chars().take(5).collect::<String>()));
            }
        }
        // A name inside another one, with something in front of it or behind.
        if beside {
            if !r.beside.is_empty() {
                keys.insert(format!("part:{}", r.name.concat()));
            }
            for i in 1..r.name.len() {
                keys.insert(format!("part:{}", r.name[i..].concat()));
                keys.insert(format!("part:{}", r.name[..i].concat()));
            }
        }
        // For names made of common words only.
        for w in r.name.windows(2) {
            keys.insert(format!("two:{} {}", w[0], w[1]));
        }
        if let Some((table, key)) = &r.key {
            keys.insert(format!("same:{table} {key}"));
        }
        for (i, h) in how.iter().enumerate().filter(|(i, _)| !r.codes[*i].is_empty()) {
            match h {
                How::Identifier => keys.insert(format!("same:{i}:{}", r.codes[i])),
                How::Fact => keys.insert(format!("fact:{i} {}", r.codes[i])),
                How::Scope => false,
            };
        }
        for k in keys {
            blocks.entry(k).or_default().push(i as u32);
        }
    }
    let mut out = HashSet::new();
    for (k, b) in blocks {
        // The same name or number says it all, however often it is there: each with the first.
        if b.len() > BLOCK {
            if k.starts_with("whole:") || k.starts_with("same:") {
                out.extend(b.windows(2).map(|w| (w[0], w[1])));
            }
            continue;
        }
        // What many have in common is no reason to look at them.
        if k.starts_with("fact:") && b.len() > FEW {
            continue;
        }
        for (n, a) in b.iter().enumerate() {
            out.extend(b[n + 1..].iter().map(|c| (*a, *c)));
        }
    }
    out
}

/// What was decided by people: these two are one thing, or are not.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decided {
    pub same: Vec<(usize, usize)>,
    pub different: Vec<(usize, usize)>,
    /// These are published as one thing. They stay one unless the data says otherwise now.
    pub before: Vec<(usize, usize)>,
}

/// Who puts two groups together.
#[derive(PartialEq)]
enum By {
    Person,
    /// They are published as one.
    Before,
    Rules,
}

pub fn group(records: &[Record], strategy: &Strategy, decided: &Decided) -> Groups {
    let traits: Vec<&Trait> = strategy.traits.values().collect();
    let how: Vec<How> = traits.iter().map(|t| t.how).collect();
    let without: HashSet<String> = strategy.without.iter().flat_map(|w| tokens(w)).collect();
    let mut all: Vec<Read> = records.iter().map(|r| Read::of(r, strategy, &without)).collect();
    leave_out_words(&mut all, &traits);
    let all = all;
    let telling = {
        let names: HashSet<(usize, String)> = all.iter().map(|r| (r.table, r.name.concat())).collect();
        names.len() * 20 >= all.len() * 19
    };
    let judge = Judge { strategy, values: (0..traits.len()).map(|i| Values::of(&all, i, how[i])).collect(), traits, weights: Weights::of(&all), telling };
    let mut reasons: HashSet<Arc<str>> = HashSet::new();
    let mut pairs: Vec<Pair> = worth_comparing(&all, &how)
        .into_iter()
        .filter_map(|(a, b)| {
            let (a, b) = (a as usize, b as usize);
            let (score, why) = judge.judge(&all[a], &all[b]).filter(|(s, _)| *s >= MAYBE)?;
            let why = reasons.get(why.as_str()).cloned().unwrap_or_else(|| {
                let w: Arc<str> = why.into();
                reasons.insert(w.clone());
                w
            });
            Some(Pair { a, b, score, why })
        })
        .collect();
    pairs.sort_by(|x, y| y.score.total_cmp(&x.score).then((x.a, x.b).cmp(&(y.a, y.b))));

    let mut of: Vec<usize> = (0..records.len()).collect();
    let mut members: HashMap<usize, Vec<usize>> = (0..records.len()).map(|i| (i, vec![i])).collect();
    let mut not: HashMap<usize, HashSet<usize>> = HashMap::new();
    for (a, b) in &decided.different {
        not.entry(*a).or_default().insert(*b);
        not.entry(*b).or_default().insert(*a);
    }
    let apart = |x: &[usize], y: &[usize]| x.iter().any(|i| not.get(i).is_some_and(|n| y.iter().any(|j| n.contains(j))));
    // What cannot be one is not asked either. Things have one record in each table, so these groups are small.
    let cannot = |x: &[usize], y: &[usize]| {
        !strategy.repeats && x.iter().any(|i| y.iter().any(|j| (all[*i].key.is_none() || all[*i].key != all[*j].key || all[*i].table == all[*j].table) && judge.against(&all[*i], &all[*j])))
    };
    let join = |of: &mut Vec<usize>, members: &mut HashMap<usize, Vec<usize>>, joined: &mut Vec<Pair>, p: Pair, by: By| -> bool {
        let (x, y) = (of[p.a], of[p.b]);
        if x == y {
            return true;
        }
        let (one, two) = (&members[&x], &members[&y]);
        // Each group has at most one value of what separates, so the first that is known is enough.
        let known = |g: &[usize], t: usize| g.iter().map(|i| &all[*i].codes[t]).find(|v| !v.is_empty());
        let differs = || {
            (0..how.len()).filter(|t| how[*t] != How::Fact).any(|t| matches!((known(one, t), known(two, t)), (Some(p), Some(q)) if p != q))
                && one.iter().any(|i| two.iter().any(|j| judge.differs(&all[*i], &all[*j])))
        };
        if by != By::Person && (differs() || apart(one, two)) || by == By::Rules && cannot(one, two) {
            return false;
        }
        let (keep, gone) = if one.len() >= two.len() { (x, y) } else { (y, x) };
        let moved = members.remove(&gone).unwrap_or_default();
        for m in &moved {
            of[*m] = keep;
        }
        members.get_mut(&keep).expect("the group is there").extend(moved);
        joined.push(p);
        true
    };
    let mut joined = vec![];
    for (a, b) in &decided.same {
        join(&mut of, &mut members, &mut joined, Pair { a: *a, b: *b, score: 1.0, why: "A person said so".into() }, By::Person);
    }
    // What was published and reviewed is one before anything is found again.
    for (a, b) in decided.before.iter().filter(|(a, b)| judge.still(&all[*a], &all[*b])) {
        let (score, why) = judge.judge(&all[*a], &all[*b]).unwrap_or_else(|| (1.0, "Published as one".into()));
        join(&mut of, &mut members, &mut joined, Pair { a: *a, b: *b, score, why: why.into() }, By::Before);
    }
    // Two records may have nothing to compare where others of their groups do. Those say more: one
    // without a town does not make two of one name in different towns the same.
    let more = |p: &Pair, one: &[usize], two: &[usize]| -> Option<Pair> {
        if !p.why.ends_with(NOTHING_ELSE) || one.len() + two.len() == 2 {
            return None;
        }
        one.iter()
            .flat_map(|a| two.iter().map(move |b| (*a.min(b), *a.max(b))))
            .take(100)
            .filter_map(|(a, b)| judge.judge(&all[a], &all[b]).map(|(score, why)| Pair { a, b, score, why: why.into() }))
            .filter(|m| m.score >= MAYBE && !m.why.ends_with(NOTHING_ELSE))
            .max_by(|x, y| x.score.total_cmp(&y.score))
    };
    let mut open = vec![];
    for p in pairs {
        if p.score >= strategy.sure
            && of[p.a] != of[p.b]
            && let Some(m) = more(&p, &members[&of[p.a]], &members[&of[p.b]])
            && m.score < strategy.sure
        {
            open.push(m);
            continue;
        }
        if p.score < strategy.sure || !join(&mut of, &mut members, &mut joined, p.clone(), By::Rules) {
            open.push(p);
        }
    }
    let mut asked: HashSet<(usize, usize)> = HashSet::new();
    let of_group = {
        let mut m: HashMap<usize, Vec<usize>> = HashMap::new();
        of.iter().enumerate().for_each(|(i, g)| m.entry(*g).or_default().push(i));
        m
    };
    open.retain(|p| {
        let (x, y) = (of[p.a], of[p.b]);
        x != y && asked.insert((x.min(y), x.max(y))) && !apart(&of_group[&x], &of_group[&y]) && (p.score >= strategy.sure || !cannot(&of_group[&x], &of_group[&y]))
    });
    for p in &mut open {
        if let Some(m) = more(p, &of_group[&of[p.a]], &of_group[&of[p.b]]) {
            *p = m;
        }
    }
    open.sort_by(|x, y| y.score.total_cmp(&x.score).then((x.a, x.b).cmp(&(y.a, y.b))));
    Groups { of, open, joined }
}

/// The name most systems would recognise: the one written most often, with its letters as they
/// should be.
pub fn best_name<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let mut n: BTreeMap<&str, usize> = BTreeMap::new();
    let mut words: BTreeMap<String, usize> = BTreeMap::new();
    for name in names.into_iter().map(str::trim).filter(|s| !s.is_empty()) {
        *n.entry(name).or_default() += 1;
        *words.entry(tokens(name).concat()).or_default() += 1;
    }
    let rank = |s: &str| {
        let shouted = s.chars().any(char::is_alphabetic) && s.to_uppercase() == s;
        (words[&tokens(s).concat()], !shouted, s.chars().filter(|c| !c.is_ascii()).count(), n[s], s.chars().filter(|c| c.is_uppercase()).count())
    };
    n.keys().max_by(|a, b| rank(a).cmp(&rank(b)).then(b.cmp(a))).copied().unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strategy(traits: &[(&str, How)]) -> Strategy {
        Strategy { traits: traits.iter().map(|(n, how)| (n.to_string(), Trait { name: n.to_string(), how: *how, ignore: None })).collect(), ..Default::default() }
    }
    /// `values` in the order of the names of the properties.
    fn thing(table: usize, key: &str, name: &str, values: &[&str]) -> Record {
        Record { table, key: key.into(), name: name.into(), traits: values.iter().map(|t| t.to_string()).collect(), ..Default::default() }
    }
    /// Others in both tables, so that the data shows what is common and what is rare.
    fn around(town: impl Fn(usize) -> String, kind: &str) -> Vec<Record> {
        [
            "Alder", "Birke", "Cedar", "Dorn", "Eiche", "Fichte", "Ginster", "Hasel", "Iris", "Jasmin", "Kiefer", "Linde", "Mohn", "Nelke", "Olive", "Pappel", "Quitte", "Rosen", "Salbei", "Tanne",
            "Ulme", "Veilchen", "Weide", "Zeder",
        ]
        .iter()
        .enumerate()
        .flat_map(|(n, w)| (0..2).map(move |t| (n, t, w)))
        .map(|(n, t, w)| thing(t, &format!("x{n}"), &format!("{w} {} {kind}", ["Pumpen", "Ventile", "Anlagen"][n % 3]), &["", &town(n)]))
        .collect()
    }
    fn together(all: &[Record], s: &Strategy) -> Groups {
        group(all, s, &Decided::default())
    }

    #[test]
    fn one_thing_however_it_is_written() {
        // `GmbH` is no word this module knows: the data shows that many names have it.
        let mut all = around(|n| format!("Town {}", ["A", "B", "C", "D"][n % 4]), "GmbH");
        let n = all.len();
        all.extend([
            thing(0, "1", "Müller Pumpen GmbH", &["DE123456789", "Köln"]),
            thing(1, "1", "MUELLER PUMPEN GMBH", &["", "KOELN"]),
            thing(2, "1", "Müller-Pumpen", &["", "Köln"]),
            thing(3, "1", "Mlüler Pumpen GmbH", &["DE 123.456.789", ""]),
            // Not that one.
            thing(4, "1", "Müller Pumpen S.A.S.", &["FR99999999999", "Lyon"]),
            thing(4, "2", "Müller Ventile GmbH", &["", "Köln"]),
        ]);
        let s = strategy(&[("a number", How::Identifier), ("town", How::Fact)]);
        let g = together(&all, &s);
        assert!([1, 3].iter().all(|i| g.of[n + i] == g.of[n]), "{:?} {:?}", &g.of[n..], g.open);
        // A common word that is missing can matter, so it is asked, until somebody says that it does not.
        assert!(g.of[n + 2] != g.of[n] && g.open.iter().any(|p| p.b == n + 2 && p.why.starts_with("Nearly the same name and the same town")), "{:?}", g.open);
        let g = together(&all, &Strategy { without: vec!["GmbH".into()], ..s });
        assert!(g.of[n..n + 4].iter().all(|x| *x == g.of[n]), "{:?} {:?}", &g.of[n..], g.open);
        assert!(g.of[n + 4] != g.of[n] && g.of[n + 5] != g.of[n]);
        assert_eq!(g.of[..n].iter().collect::<HashSet<_>>().len(), 24, "the others are one in both tables too");
    }

    /// One record of the first group has no town, so it could be the one in Trier by its name. The
    /// others know better, and the question shows the one that does.
    #[test]
    fn a_record_that_knows_little_joins_nothing() {
        let mut all = around(|n| format!("Town {}", ["A", "B", "C", "D"][n % 4]), "GmbH");
        let n = all.len();
        all.extend([thing(2, "1", "Holler Chemie", &["7001", ""]), thing(0, "1", "Holler Chemie", &["7001", "Bonn"]), thing(1, "1", "Holler Chemie", &["", "Trier"])]);
        let g = together(&all, &strategy(&[("number", How::Identifier), ("town", How::Fact)]));
        assert!(g.of[n] == g.of[n + 1] && g.of[n] != g.of[n + 2], "{:?}", &g.of[n..]);
        let p = g.open.iter().find(|p| p.b == n + 2).unwrap();
        assert!(p.a == n + 1 && p.why.contains("something else differs"), "{p:?}");
    }

    #[test]
    fn letters_can_be_a_number_too() {
        let s = strategy(&[("code", How::Identifier)]);
        let all = [
            thing(0, "1", "Reykjavík Domestic Airport", &["BIRK"]),
            thing(1, "1", "Reykjavik Airport", &["birk"]),
            thing(0, "2", "Faro Airport", &["CZFA"]),
            thing(1, "2", "Faro Airport", &["LPFR"]),
            // Neither a word for nothing nor one that many have says that two are one.
            thing(0, "3", "Berg Field", &["Unknown"]),
            thing(1, "3", "Tal Field", &["UNKNOWN"]),
            thing(0, "4", "Nord Field", &["CLOSED"]),
            thing(0, "5", "Sued Field", &["CLOSED"]),
            thing(0, "6", "West Field", &["CLOSED"]),
            thing(1, "4", "Ost Field", &["CLOSED"]),
        ];
        let g = together(&all, &s);
        assert_eq!(g.of[0], g.of[1]);
        assert_eq!(g.of.iter().collect::<HashSet<_>>().len(), all.len() - 1, "{g:?}");
        assert!(g.open.iter().all(|p| p.why.contains("name") && !p.why.starts_with("Same code")), "{:?}", g.open);
    }

    /// Thule is called Pituffik now. Both numbers and the country agree, so nobody has to be asked.
    #[test]
    fn what_was_renamed_is_known_by_the_rest() {
        let s = strategy(&[("code", How::Identifier), ("short code", How::Fact)]);
        let mut all: Vec<Record> = (0..2).flat_map(|t| (0..1200).map(move |n| thing(t, &format!("x{n}"), &format!("Place {n}"), &[&format!("X{n:04}"), &format!("Q{n}")]))).collect();
        let n = all.len();
        all.extend([
            thing(0, "1", "Pituffik Base", &["BGTL", "THU"]),
            thing(1, "1", "Thule", &["BGTL", "THU"]),
            thing(0, "2", "Khojaly", &["UBBS", "KJL"]),
            thing(1, "2", "Stepanakert", &["UBBS", "LNK"]),
        ]);
        let g = together(&all, &s);
        assert_eq!(g.of[n], g.of[n + 1]);
        assert!(g.of[n + 2] != g.of[n + 3] && g.open.iter().any(|p| (p.a, p.b) == (n + 2, n + 3) && p.why.ends_with("but different names")), "{:?}", g.open);
    }

    #[test]
    fn a_group_does_not_take_in_what_contradicts_it() {
        // The one in the middle fits both, and they are two.
        let s = strategy(&[("number", How::Identifier)]);
        let all = [thing(0, "1", "Holler Chemie", &["DE111222333"]), thing(1, "1", "Holler Chemie", &[""]), thing(2, "1", "Holler Chemie", &["DE444555666"])];
        let g = together(&all, &s);
        assert_ne!(g.of[0], g.of[2]);
        assert_eq!(g.open.len(), 1, "it is asked");
        // People have the last word, in both directions.
        let g = group(&all, &s, &Decided { same: vec![(0, 2)], different: vec![(0, 1)], ..Default::default() });
        assert!(g.of[0] == g.of[2] && g.of[0] != g.of[1] && g.open.is_empty(), "{g:?}");
    }

    #[test]
    fn the_same_name_is_not_always_the_same_thing() {
        let s = strategy(&[("district", How::Fact)]);
        // Another district: a person says it.
        let two = [thing(0, "1", "Neustadt", &["Harz"]), thing(1, "1", "Neustadt", &["Holstein"])];
        let g = together(&two, &s);
        assert!(g.of[0] != g.of[1] && g.open.len() == 1 && g.open[0].why.contains("differs"), "{g:?}");
        // A list that has the name twice means two things, and which one the other list means is asked.
        let three = [thing(0, "1", "Neustadt", &[""]), thing(0, "2", "Neustadt", &[""]), thing(1, "1", "Neustadt", &[""])];
        let g = together(&three, &s);
        assert!(g.of.iter().collect::<HashSet<_>>().len() == 3 && g.open.len() == 2, "{g:?}");
        // Unless somebody said that this list repeats things.
        let mut many: Vec<Record> = [
            "Altdorf", "Bergen", "Celle", "Demmin", "Essen", "Fulda", "Gotha", "Halle", "Ilmenau", "Jena", "Kassel", "Lehrte", "Mainz", "Norden", "Oppeln", "Passau", "Rostock", "Soest", "Trier",
            "Ulm", "Verden",
        ]
        .iter()
        .enumerate()
        .map(|(i, n)| thing(0, &i.to_string(), n, &[&format!("District {i}")]))
        .collect();
        many.push(thing(0, "again", "ALTDORF", &["District 0"]));
        assert_ne!(together(&many, &s).of[0], together(&many, &s).of[21]);
        let g = together(&many, &Strategy { repeats: true, ..s });
        assert_eq!(g.of[0], g.of[21], "{:?}", g.open);
    }

    #[test]
    fn a_rare_value_says_more_than_a_common_one() {
        let s = strategy(&[("class", How::Fact)]);
        let names: Vec<String> = (0..120)
            .map(|i| {
                format!(
                    "{}{}",
                    ["alba", "beri", "cori", "duna", "elmo", "fero", "gani", "hylo", "indu", "juno"][i % 10],
                    ["thane", "phenol", "zoline", "mycin", "quinone", "serine", "xylate", "vudine", "karose", "wolfram", "bromide", "glycol"][i / 10]
                )
            })
            .collect();
        let list = |class: &dyn Fn(usize) -> String| -> Vec<Record> {
            (0..2)
                .flat_map(|t| names.iter().enumerate().map(move |(i, n)| (t, i, n)))
                .map(|(t, i, n)| thing(t, &i.to_string(), &if t == 1 && i == 0 { n.replace("th", "ht") } else { n.clone() }, &[&class(i)]))
                .collect()
        };
        // The letters changed places. One in a hundred has this class, or one in two.
        let g = together(&list(&|i| format!("class {i}")), &s);
        assert_eq!(g.of[0], g.of[120]);
        let g = together(&list(&|i| format!("class {}", i % 2)), &s);
        assert!(g.of[0] != g.of[120] && g.open.iter().any(|p| (p.a, p.b) == (0, 120)), "{:?}", g.open);
        assert_eq!(g.of[1], g.of[121], "the same name needs less");
    }

    #[test]
    fn two_ways_to_write_a_value_are_no_difference() {
        let s = strategy(&[("where", How::Fact)]);
        let all = [("Asphalt mixer", "DE", "Germany"), ("Belt dryer", "FR", "France"), ("Coil winder", "IT", "Italy"), ("Drum screen", "DE", "Germany")]
            .iter()
            .enumerate()
            .flat_map(|(i, (n, a, b))| [thing(0, &i.to_string(), n, &[a]), thing(1, &i.to_string(), n, &[b])])
            .collect::<Vec<_>>();
        let g = together(&all, &s);
        assert!((0..4).all(|i| g.of[2 * i] == g.of[2 * i + 1]) && g.open.is_empty(), "{g:?}");
    }

    #[test]
    fn the_best_name_is_the_careful_one() {
        assert_eq!(best_name(["MUELLER PUMPEN GMBH", "Mlüler Pumpen GmbH", "Müller Pumpen", "Müller Pumpen GmbH", "Mueller Pumpen GmbH", "Fa. Müller Pumpen GmbH"]), "Müller Pumpen GmbH");
    }

    #[test]
    fn numbers_in_a_name_are_other_things() {
        let s = strategy(&[("maker", How::Scope), ("serial number", How::Identifier)]);
        let all = [
            thing(0, "1", "Centrifugal pump PX 200", &["Falkner", "SN-0815-A"]),
            thing(1, "M7", "PX 200 pump, centrifugal", &["Falkner", "sn 0815 a"]),
            // The next one of the same series, the same model of somebody else, and another size.
            thing(1, "M8", "Centrifugal pump PX 200", &["Falkner", "SN-0816-A"]),
            thing(1, "M9", "Centrifugal pump PX 200", &["Bohrer", ""]),
            thing(1, "M10", "Centrifugal pump PX 250", &["Falkner", ""]),
        ];
        let g = together(&all, &s);
        assert_eq!(g.of[0], g.of[1]);
        assert!([2, 3, 4].iter().all(|i| g.of[*i] != g.of[0]), "{g:?}");

        // One system never has two records of one product, also not through a third. Which of the
        // two it is, a person says.
        let all = [thing(0, "1", "Hex bolt", &[]), thing(0, "2", "Hexbolt", &[]), thing(1, "X", "Hex bolt", &[])];
        let g = together(&all, &Strategy::default());
        assert!(g.of[0] != g.of[1] && g.of[2] != g.of[0] && g.of[2] != g.of[1] && g.open.len() == 2, "{g:?}");
        let g = group(&all, &Strategy::default(), &Decided { same: vec![(0, 2)], ..Default::default() });
        assert!(g.of[0] == g.of[2] && g.of[0] != g.of[1] && g.open.is_empty(), "{g:?}");
    }

    #[test]
    fn one_has_in_its_name_what_the_other_has_beside_it() {
        let sold = |key: &str, maker: &str, model: &str| Record { beside: vec![("Maker".into(), maker.into())], ..thing(0, key, model, &[]) };
        let made = |name: &str| thing(1, name, name, &[]);
        let mut all = vec![
            sold("1", "Berg Technologies Ltd.", "PX-200 [240V]"),
            sold("2", "Berg Technologies Ltd.", "Q.FLOW ML-G10+ 400"),
            sold("3", "Falk Solar", "TS-260PA05.10"),
            sold("4", "Falk Solar", "RX90 Pure"),
            sold("5", "Falk Solar", "ZZ700"),
            sold("6", "Falk Solar", "KX-3.0-U [240V]"),
            made("Berg Technologies Ltd: PX-200 {240V}"),
            made("Berg Technologies Ltd: PX-200 {208V}"),
            made("Berg Technologies QFLOW ML-G10 400"),
            made("Berg Technologies QFLOW ML-G10+ 400"),
            made("Falk Solar TS-260PA0510"),
            made("Falk Group RX90 Pure"),
            made("Brenner Solar ZZ700"),
            made("Falk Solar KX-30-U {240V}"),
        ];
        for i in 0..60 {
            all.push(made(&format!("Maker{i} Solar Ltd M{i}00")));
        }
        let g = together(&all, &strategy(&[]));
        let with = |i: usize| (0..all.len()).filter(|j| *j != i && g.of[*j] == g.of[i]).collect::<Vec<_>>();
        assert_eq!((with(0), with(1), with(2)), (vec![6], vec![9], vec![10]));
        assert_eq!(with(5), vec![13]);
        // Another maker is never one without asking, and one that is partly the same is asked.
        assert_eq!((with(3), with(4)), (vec![], vec![]));
        assert!(g.open.iter().any(|p| (p.a, p.b) == (3, 11) && p.why.ends_with("only part of the maker is the same")), "{:?}", g.open);
    }

    #[test]
    fn a_name_of_people_never_decides_alone() {
        let s = Strategy { people: true, ..strategy(&[("birthday", How::Fact), ("town", How::Fact)]) };
        let mut all: Vec<Record> =
            (0..60).map(|i| thing(3, &format!("o{i}"), &format!("{} Somebody", ["Uwe", "Ida", "Kim", "Lea", "Max"][i % 5]), &[&format!("19{:02}-05-{:02}", 40 + i, 1 + i % 28), "Köln"])).collect();
        let n = all.len();
        all.extend([thing(0, "1", "Anna Berg", &["1980-02-01", "Köln"]), thing(1, "7", "Anna Berg", &["", "Koeln"]), thing(2, "9", "Berg, Anna", &["1980-02-01", ""])]);
        let g = together(&all, &s);
        assert!(g.of[n] != g.of[n + 1] && g.of[n] == g.of[n + 2] && g.open.iter().any(|p| p.a >= n), "{:?} {:?}", &g.of[n..], g.open);
    }

    #[test]
    fn tables_that_share_their_numbers_need_no_name() {
        let mut all = [thing(0, "0042", "Pump", &[]), thing(1, "42", "", &[]), thing(1, "43", "Pump", &[])];
        all.iter_mut().for_each(|r| r.keys = 1);
        // Whether the zeros in front matter is said, not assumed.
        let g = together(&all, &Strategy::default());
        assert!(g.of[0] != g.of[1] && g.of[0] != g.of[2], "{g:?}");
        let g = together(&all, &Strategy { ignore: vec![Ignore::LeadingZeros], ..Default::default() });
        assert!(g.of[0] == g.of[1] && g.of[0] != g.of[2], "{g:?}");
    }

    #[test]
    fn what_was_published_as_one_stays_one_until_the_data_says_otherwise() {
        let s = strategy(&[("number", How::Identifier)]);
        // Rules of today would ask about these two.
        let mut all = vec![thing(0, "1", "Falkner Pumpen", &[""]), thing(0, "2", "Falkner Pumpen Süd", &[""])];
        let before = Decided { before: vec![(0, 1)], ..Default::default() };
        assert_ne!(together(&all, &s).of[0], together(&all, &s).of[1]);
        assert_eq!(group(&all, &s, &before).of, [0, 0]);
        let g = group(&all, &s, &Decided { different: vec![(0, 1)], ..before.clone() });
        assert_ne!(g.of[0], g.of[1], "a person has the last word");
        all[1].name = "Brenner Chemie".into();
        assert_ne!(group(&all, &s, &before).of[0], group(&all, &s, &before).of[1], "it is something else now");
        (all[0].traits[0], all[1].traits[0], all[1].name) = ("AB-1111".into(), "AB-2222".into(), "Falkner Pumpen".into());
        assert_ne!(group(&all, &s, &before).of[0], group(&all, &s, &before).of[1], "another number is another thing");
    }

    #[test]
    fn what_an_identifier_names_needs_no_name() {
        let one = |table, key: &str, name: &str| Record { table, key: key.into(), keys: 1, said: true, name: name.into(), ..Default::default() };
        let all = [one(0, "S-001", ""), one(0, "S-002", ""), one(1, "S-001", "Boiler"), one(1, "S-003", "Boiler"), one(0, "s-001", "")];
        let g = together(&all, &Strategy::default());
        assert!(g.of[0] == g.of[2] && g.open.is_empty() && [g.of[0], g.of[1], g.of[3], g.of[4]].iter().collect::<HashSet<_>>().len() == 4, "{g:?}");
        let g = together(&all, &Strategy { ignore: vec![Ignore::Case], ..Default::default() });
        assert!(g.of[0] == g.of[2] && g.of[0] == g.of[4] && g.of[0] != g.of[1], "{g:?}");
    }

    #[test]
    fn identifiers_are_compared_as_somebody_said() {
        use Ignore::*;
        let same = |a: &str, b: &str, ignore: &[Ignore]| compared(a, ignore) == compared(b, ignore);
        assert!(!same("00123", "123", &[]) && !same("ab-1", "AB-1", &[]) && same(" 12 ", "12", &[]));
        assert!(same("05315000", "5315000.0", &[LeadingZeros]) && !same("0A1", "A1", &[LeadingZeros]) && !same("1.50", "150", &[LeadingZeros]) && compared("000", &[LeadingZeros]) == "0");
        assert!(same("ab-1", "AB-1", &[Case]) && !same("ab-1", "AB1", &[Case]) && same("DE 123.456", "de123456", &[Case, Separators]));
        // A number that somebody defined is taken as it is: three letters name a station.
        let one = Strategy { traits: [("code".to_string(), Trait { name: "Code".into(), how: How::Identifier, ignore: Some(vec![]) })].into(), ..Default::default() };
        let all = [thing(0, "0", "Frankfurt Hbf", &["FFM"]), thing(1, "1", "Frankfurt main station", &["FFM"]), thing(1, "2", "Frankfurt", &["ffm"])];
        let g = together(&all, &one);
        assert!(g.of[0] == g.of[1] && g.of[0] != g.of[2], "{g:?}");
    }
}
