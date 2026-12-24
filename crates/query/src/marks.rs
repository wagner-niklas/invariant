//! Marks: what is known of a column's values without knowing the values.
//!
//! A mark is the start of an MD5. The same value has the same mark everywhere, so two columns
//! can be compared by their smallest marks alone: how many values they have, whether each is in
//! one row only, and which share of one is in the other. Each source makes the marks itself.
//!
//! A table is read with one query for all its columns, and only its first rows ([`Look::rows`]).
//!
//! Zeros at the start do not count: SAP writes `0000100234` where everybody else writes 100234.
//! The sign of a number of rows says that they were there, so that a join can leave them out.

use crate::kinds;
use crate::sql_gen::{Dialect, SqlBuilder};
use anyhow::{Result, anyhow, bail};
use md5::{Digest, Md5};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Marks kept of a column that may be a key. A share is known to about one percent.
pub const KEEP: usize = 2048;
/// And of any other, to about two percent.
pub const KEEP_SOME: usize = 512;

/// A column to read, and how many of its smallest marks to keep.
#[derive(Clone, Debug)]
pub struct Pick {
    pub column: String,
    /// More columns that are read as one value together with it, for keys of several columns.
    pub with: Vec<String>,
    pub keep: usize,
    /// Not the marks of its values, but of what they look like; see [`crate::kinds`].
    pub kind: bool,
}

impl Pick {
    pub fn one(column: impl Into<String>, keep: usize) -> Pick {
        Pick { column: column.into(), with: vec![], keep, kind: false }
    }
    pub fn kind(column: impl Into<String>) -> Pick {
        Pick { column: column.into(), with: vec![], keep: 64, kind: true }
    }
    fn columns(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.column).chain(&self.with)
    }
}

/// How to read a table.
#[derive(Clone, Debug, Default)]
pub struct Look {
    /// Only so many rows.
    pub rows: Option<i64>,
    /// Only marks below this one. Of a large table the smallest are far below, and the source
    /// need not sort the others.
    pub below: Option<u64>,
    /// Marks to return in any case, if they are there.
    pub these: BTreeSet<u64>,
}

/// What a source answers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    /// Rows that were read.
    pub rows: i64,
    /// For each column its marks in order, with the number of rows: below zero if a value of
    /// this mark is written with zeros at its start.
    pub marks: Vec<Vec<(u64, i64)>>,
}

/// The mark of one value, as [`marks_sql`] has the databases make it.
pub fn mark(value: &str) -> u64 {
    made(&plain(value).0)
}

fn made(plain: &str) -> u64 {
    let hash = Md5::digest(plain);
    u64::from_be_bytes(hash[..8].try_into().expect("an MD5 has 16 bytes"))
}

/// A value as it is compared, and whether zeros at its start were left out.
fn plain(value: &str) -> (String, bool) {
    let value = value.trim_matches(' ').to_lowercase();
    match value.strip_prefix('0') {
        None | Some("") => (value, false),
        Some(rest) => match rest.trim_start_matches('0') {
            "" => ("0".into(), true),
            rest => (rest.into(), true),
        },
    }
}

/// One query that reads a table once and makes the marks of these columns. Each row of the
/// answer has the number of the column, a mark and in how many rows it is; number 0 has the
/// rows that were read.
pub fn marks_sql(dialect: Dialect, path: &[&str], columns: &[Pick], look: &Look) -> String {
    let b = SqlBuilder::new(dialect);
    let from = path.iter().map(|p| b.ident(p)).collect::<Vec<_>>().join(".");
    let mut names: Vec<String> = vec![];
    for c in columns.iter().flat_map(Pick::columns).map(|c| b.ident(c)) {
        if !names.contains(&c) {
            names.push(c);
        }
    }
    let text = |c: &String| {
        let c = b.ident(c);
        let text = match dialect {
            Dialect::MySql => format!("CONVERT(part.{c} USING utf8mb4)"),
            Dialect::Databricks => format!("CAST(part.{c} AS STRING)"),
            Dialect::Postgres => format!("CAST(part.{c} AS text)"),
            Dialect::Snowflake | Dialect::Sqlite => format!("CAST(part.{c} AS VARCHAR)"),
            Dialect::SqlServer => format!("CAST(part.{c} AS nvarchar(max))"),
        };
        format!("LOWER(TRIM({text}))")
    };
    let plain = |c: &String| {
        let x = text(c);
        let short = match dialect {
            Dialect::MySql | Dialect::Databricks => format!("TRIM(LEADING '0' FROM {x})"),
            // LTRIM takes no characters before SQL Server 2022.
            Dialect::SqlServer => format!("SUBSTRING({x}, NULLIF(PATINDEX('%[^0]%', {x}), 0), 2147483647)"),
            _ => format!("LTRIM({x}, '0')"),
        };
        format!("CASE WHEN {x} LIKE '0_%' THEN COALESCE(NULLIF({short}, ''), '0') ELSE {x} END")
    };
    let mark = |c: &Pick| {
        let value = if c.kind {
            kinds::sql(dialect, &text(&c.column))
        } else if c.with.is_empty() {
            plain(&c.column)
        } else {
            // All of them have to be there.
            let empty = c.columns().map(|c| format!("COALESCE({}, '') = ''", text(c))).collect::<Vec<_>>().join(" OR ");
            format!("CASE WHEN {empty} THEN NULL ELSE CONCAT({}) END", c.columns().map(plain).collect::<Vec<_>>().join(", '|', "))
        };
        match dialect {
            // The MD5 of the UTF-8 bytes, as everywhere: a UTF-8 collation makes them.
            Dialect::SqlServer => format!("LOWER(CONVERT(varchar(16), SUBSTRING(HASHBYTES('MD5', CONVERT(varchar(max), ({value}) COLLATE Latin1_General_100_BIN2_UTF8)), 1, 8), 2))"),
            _ => format!("SUBSTR(MD5({value}), 1, 16)"),
        }
    };
    let marks: String = columns.iter().enumerate().map(|(i, c)| format!(" WHEN {} THEN {}", i + 1, mark(c))).collect();
    let zeros: String = columns
        .iter()
        .enumerate()
        .map(|(i, c)| format!(" WHEN {} THEN CASE WHEN {} THEN -1 ELSE 1 END", i + 1, c.columns().map(|c| format!("{} LIKE '0_%'", text(c))).collect::<Vec<_>>().join(" OR ")))
        .collect();
    let numbers: String = (1..=columns.len()).map(|i| format!(" UNION ALL SELECT {i}")).collect();
    let keep: String = columns.iter().enumerate().map(|(i, c)| format!(" WHEN {} THEN {}", i + 1, c.keep)).collect();
    let server = dialect == Dialect::SqlServer;
    let top = look.rows.filter(|_| server).map(|n| format!("TOP ({n}) ")).unwrap_or_default();
    let limit = look.rows.filter(|_| !server).map(|n| format!(" LIMIT {n}")).unwrap_or_default();
    let count = if server { "COUNT_BIG" } else { "COUNT" };
    // Marks are numbers written by this program, never text from elsewhere.
    let these = if look.these.is_empty() { String::new() } else { format!(" OR h IN ({})", look.these.iter().map(|m| format!("'{m:016x}'")).collect::<Vec<_>>().join(", ")) };
    let below = look.below.map(|m| format!(" AND (h < '{m:016x}'{these})")).unwrap_or_default();
    format!(
        "SELECT c, h, n FROM (SELECT c, h, {count}(*) * MIN(s) AS n, ROW_NUMBER() OVER (PARTITION BY c ORDER BY h) AS r FROM \
         (SELECT k.c AS c, CASE k.c WHEN 0 THEN ''{marks} END AS h, CASE k.c WHEN 0 THEN 1{zeros} END AS s FROM (SELECT {top}{} FROM {from}{limit}) part CROSS JOIN (SELECT 0 AS c{numbers}) k) made \
         WHERE h IS NOT NULL{below} GROUP BY c, h) counted WHERE r <= CASE c WHEN 0 THEN 1{keep} END{these}",
        names.join(", ")
    )
}

/// Reads what [`marks_sql`] returns.
pub fn read_marks(columns: usize, rows: impl IntoIterator<Item = (i64, String, i64)>) -> Result<Seen> {
    let mut seen = Seen { rows: 0, marks: vec![vec![]; columns] };
    for (c, h, n) in rows {
        match usize::try_from(c) {
            Ok(0) => seen.rows = n,
            Ok(c) if c <= columns => seen.marks[c - 1].push((u64::from_str_radix(&h, 16).map_err(|_| anyhow!("unexpected answer to a comparison of values"))?, n)),
            _ => bail!("unexpected answer to a comparison of values"),
        }
    }
    seen.marks.iter_mut().for_each(|m| m.sort_unstable());
    Ok(seen)
}

/// The same from the text that warehouses answer with.
pub fn read_marks_text(columns: usize, rows: Vec<Vec<Option<String>>>) -> Result<Seen> {
    read_marks(
        columns,
        rows.into_iter().filter_map(|r| {
            let [c, h, n] = <[Option<String>; 3]>::try_from(r).ok()?;
            Some((c?.parse().ok()?, h?, n?.parse().ok()?))
        }),
    )
}

/// Makes the marks of one column here, for files that are read by this program anyway.
pub struct Keep {
    /// The rows of each mark, and whether one of them has zeros at its start.
    kept: BTreeMap<u64, (i64, bool)>,
    keep: usize,
    below: Option<u64>,
    these: BTreeMap<u64, (i64, bool)>,
}

/// The same for some columns of a table, row by row.
pub struct Keeper {
    /// The columns to read, each once.
    pub columns: Vec<String>,
    of: Vec<(Vec<usize>, bool, Keep)>,
    rows: i64,
}

impl Keeper {
    pub fn new(picks: &[Pick], look: &Look) -> Keeper {
        let mut columns: Vec<String> = vec![];
        let of = picks
            .iter()
            .map(|p| {
                (
                    p.columns()
                        .map(|c| {
                            columns.iter().position(|x| x == c).unwrap_or_else(|| {
                                columns.push(c.clone());
                                columns.len() - 1
                            })
                        })
                        .collect(),
                    p.kind,
                    Keep::new(p.keep, look),
                )
            })
            .collect();
        Keeper { columns, of, rows: 0 }
    }
    /// `value` has that of a column of the row.
    pub fn row<S: AsRef<str>>(&mut self, value: impl Fn(usize) -> Option<S>) {
        self.rows += 1;
        for (of, kind, keep) in &mut self.of {
            if let [one] = of[..] {
                if let Some(v) = value(one) {
                    if *kind {
                        kinds::of(v.as_ref()).into_iter().for_each(|k| keep.add(k));
                    } else {
                        keep.add(v.as_ref());
                    }
                }
                continue;
            }
            let all: Option<Vec<(String, bool)>> = of.iter().map(|c| value(*c).map(|v| plain(v.as_ref())).filter(|v| !v.0.is_empty())).collect();
            if let Some(all) = all {
                keep.put(made(&all.iter().map(|v| v.0.as_str()).collect::<Vec<_>>().join("|")), all.iter().any(|v| v.1));
            }
        }
    }
    pub fn done(self) -> Seen {
        Seen { rows: self.rows, marks: self.of.into_iter().map(|(_, _, k)| k.done()).collect() }
    }
}

impl Keep {
    pub fn new(keep: usize, look: &Look) -> Keep {
        Keep { kept: BTreeMap::new(), keep, below: look.below, these: look.these.iter().map(|m| (*m, (0, false))).collect() }
    }
    pub fn add(&mut self, value: &str) {
        let (value, zeros) = plain(value);
        self.put(made(&value), zeros);
    }
    fn put(&mut self, m: u64, zeros: bool) {
        let more = |n: &mut (i64, bool)| *n = (n.0 + 1, n.1 | zeros);
        if let Some(n) = self.these.get_mut(&m) {
            more(n);
        }
        if self.below.is_some_and(|b| m >= b) {
            return;
        }
        if let Some(n) = self.kept.get_mut(&m) {
            more(n);
        } else if self.kept.len() < self.keep {
            self.kept.insert(m, (1, zeros));
        } else if self.kept.last_key_value().is_some_and(|(last, _)| m < *last) {
            // What drops out is larger than everything kept from now on, so no count is wrong.
            self.kept.pop_last();
            self.kept.insert(m, (1, zeros));
        }
    }
    pub fn done(mut self) -> Vec<(u64, i64)> {
        self.kept.extend(self.these.into_iter().filter(|(_, n)| n.0 > 0));
        self.kept.into_iter().map(|(m, (n, zeros))| (m, if zeros { -n } else { n })).collect()
    }
}

/// The smallest marks of a column.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    /// In order.
    pub kept: Vec<u64>,
    /// None of them is in two rows.
    single: bool,
    /// The share of them that is in one row only.
    once: f64,
    /// There is no other up to here.
    until: u64,
    /// Only some rows were read.
    pub part: bool,
    /// Which of the kept are plain numbers, in order; see [`find_numbers`].
    numbers: Vec<u32>,
    /// How many of the kept are codes of one, two and three letters.
    letters: [u32; 3],
    /// The source says that it holds whole numbers.
    whole: bool,
    /// Other columns may point at it.
    pub may_be_key: bool,
    /// Some are written with zeros at their start.
    pub zeros: bool,
}

/// Numbers up to here are recognised by their marks.
const FIRST: u32 = 100_000;
/// And up to here, if a column holds larger ones.
const LATER: u32 = 10_000_000;

/// The marks of all codes of up to three letters, with their length less one.
fn letter_codes() -> &'static HashMap<u64, usize> {
    static ALL: std::sync::OnceLock<HashMap<u64, usize>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = HashMap::new();
        let mut words = vec![String::new()];
        for n in 0..3 {
            words = words.iter().flat_map(|w| ('a'..='z').map(move |c| format!("{w}{c}"))).collect();
            all.extend(words.iter().map(|w| (made(w), n)));
        }
        all
    })
}

/// Finds out which marks are those of numbers and of short codes, by making the marks of all numbers.
pub fn find_numbers(columns: &mut [&mut Marks]) {
    let mut open: HashMap<u64, Option<u32>> = columns.iter().flat_map(|c| c.kept.iter().map(|m| (*m, None))).collect();
    let look = |open: &HashMap<u64, Option<u32>>, from: u32, to: u32| -> Vec<(u64, u32)> {
        (from..to)
            .filter_map(|n| {
                let m = mark(&n.to_string());
                open.contains_key(&m).then_some((m, n))
            })
            .collect()
    };
    let first = look(&open, 0, FIRST);
    open.extend(first.into_iter().map(|(m, n)| (m, Some(n))));
    // Making the marks of all large ones takes a second, so only for a column that may be a key.
    if columns.iter().any(|c| c.whole && c.may_be_key && c.kept.iter().any(|m| open[m].is_none())) {
        let parts = std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) as u32;
        let step = (LATER - FIRST).div_ceil(parts);
        let known = &open;
        let more: Vec<(u64, u32)> = std::thread::scope(|s| {
            let work: Vec<_> = (0..parts).map(|i| s.spawn(move || look(known, FIRST + i * step, (FIRST + (i + 1) * step).min(LATER)))).collect();
            work.into_iter().flat_map(|w| w.join().expect("only makes marks")).collect()
        });
        open.extend(more.into_iter().map(|(m, n)| (m, Some(n))));
    }
    let codes = letter_codes();
    for c in columns {
        c.letters = [0; 3];
        c.kept.iter().filter_map(|m| codes.get(m)).for_each(|n| c.letters[*n] += 1);
        c.numbers = c.kept.iter().filter_map(|m| open[m]).collect();
        c.numbers.sort_unstable();
    }
}

impl Marks {
    /// Makes them of what a source answered to `look`: the smallest, in order, and those that
    /// were asked for.
    pub fn new(seen: &[(u64, i64)], keep: usize, look: &Look, part: bool, whole: bool) -> Marks {
        let nothing = mark("");
        let smallest: Vec<_> = seen.iter().take(keep).filter(|(m, _)| look.below.is_none_or(|b| *m < b)).collect();
        let until = match smallest.last() {
            Some((last, _)) if smallest.len() == keep => *last,
            _ => look.below.map_or(u64::MAX, |b| b - 1),
        };
        let kept: Vec<_> = smallest.into_iter().filter(|(m, _)| *m != nothing).collect();
        Marks {
            zeros: seen.iter().any(|(_, n)| *n < 0),
            single: kept.iter().all(|(_, n)| n.abs() == 1),
            once: kept.iter().filter(|(_, n)| n.abs() == 1).count() as f64 / kept.len().max(1) as f64,
            kept: kept.into_iter().map(|(m, _)| *m).collect(),
            until,
            part,
            whole,
            numbers: vec![],
            letters: [0; 3],
            may_be_key: false,
        }
    }

    /// These are all values that were read.
    pub fn complete(&self) -> bool {
        self.until == u64::MAX
    }

    pub fn distinct(&self) -> u64 {
        (self.kept.len() as f64 / (self.until as f64 / u64::MAX as f64)).round() as u64
    }

    /// It has one value only, such as the client of an SAP system.
    pub fn constant(&self) -> bool {
        self.complete() && self.kept.len() <= 1
    }

    /// The numbers start so far up that another list of numbers is hardly there by chance.
    pub fn starts_high(&self) -> bool {
        let n = self.numbers.len();
        n >= 5 && u64::from(self.numbers[n.div_ceil(20)]) > self.distinct().max(5_000)
    }

    /// Each value is in one row only, as far as looked.
    pub fn single(&self) -> bool {
        self.single && !self.kept.is_empty()
    }

    /// Each value is in one row only.
    pub fn unique(&self) -> bool {
        !self.part && self.single()
    }

    /// Hardly a value is in two rows. A list that names its things has one twice by mistake.
    pub fn nearly_single(&self) -> bool {
        const ONCE: f64 = 0.95;
        !self.kept.is_empty() && self.once >= ONCE
    }

    /// Its values are plain numbers, also where they are written as text.
    pub fn counted(&self) -> bool {
        !self.kept.is_empty() && self.numbers.len() * 10 >= self.kept.len() * 9
    }

    /// How many of the numbers between the smallest and the largest are in here: close to 1 for
    /// keys that count, wherever they start, and close to 0 for anything else.
    pub fn density(&self) -> f64 {
        let n = self.numbers.len();
        if n == 0 {
            // Larger numbers than were looked for. They may count too.
            return if self.whole { 1.0 } else { 0.0 };
        }
        // A few that lie apart, like 9999 for "unknown", change nothing.
        let apart = if n < 5 { 0 } else { n.div_ceil(20) };
        let (low, high) = (self.numbers[apart], self.numbers[n - 1 - apart]);
        let share = n as f64 / self.kept.len() as f64;
        let there = self.distinct() as f64 * share * (n - 2 * apart) as f64 / n as f64;
        (there / f64::from(high - low + 1)).min(1.0) * if self.whole { 1.0 } else { share }
    }

    /// The part of its values that would be found in `other` if both had nothing to do with each
    /// other. Of 17,576 codes of three letters the airports of the world use every second one, and
    /// a small number is in any list that counts.
    pub fn by_chance(&self, other: &Marks) -> f64 {
        if self.kept.is_empty() || other.kept.is_empty() {
            return 0.0;
        }
        let scale = u64::MAX as f64 / other.until as f64;
        let mut found = 0.0;
        for (n, letters) in self.letters.iter().enumerate() {
            let there = f64::from(other.letters[n]) * scale / 26f64.powi(n as i32 + 1);
            found += f64::from(*letters) * there.min(1.0);
        }
        let n = self.numbers.len();
        if n > 0 {
            // Only where its own numbers are. A few that lie apart change nothing.
            let apart = if n < 5 { 0 } else { n.div_ceil(20) };
            let (low, high) = (self.numbers[apart], self.numbers[n - 1 - apart]);
            let there = other.numbers.partition_point(|x| *x <= high) - other.numbers.partition_point(|x| *x < low);
            found += n as f64 * (there as f64 * scale / f64::from(high - low + 1)).min(1.0);
        }
        found / self.kept.len() as f64
    }

    /// How many of its marks can be looked for in another column's.
    pub fn comparable(&self, other: &Marks) -> usize {
        if other.kept.is_empty() { 0 } else { self.kept.partition_point(|m| *m <= other.until) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(values: impl Iterator<Item = String>, whole: bool) -> Marks {
        let mut k = Keep::new(KEEP, &Look::default());
        values.for_each(|v| k.add(&v));
        let mut m = Marks::new(&k.done(), KEEP, &Look::default(), false, whole);
        m.may_be_key = true;
        find_numbers(&mut [&mut m]);
        m
    }
    fn numbers(n: impl Iterator<Item = i64>) -> Marks {
        made(n.map(|n| n.to_string()), true)
    }

    #[test]
    fn marks_measure_a_column() {
        let m = numbers(1..=100_000);
        assert!((95_000..105_000).contains(&m.distinct()) && m.unique() && m.density() > 0.9, "{} {}", m.distinct(), m.density());
        assert!(made((0..5000).map(|n| format!("C-{}", n * 7919)), false).density() < 0.01);
        assert!(numbers((1..40).map(|n| n * 1000 + 17)).density() < 0.1);
        // Keys that count from somewhere else, and larger ones that do not count.
        assert!(numbers(2_000_000..2_005_000).density() > 0.8);
        assert!(numbers((0..5000).map(|n| n * 7919 % 999_999_937 * 31)).density() < 0.1);
        // Every second number up to 10,000 and few above: small ones are there by chance.
        let ids = numbers((1..=5000).map(|n| n * 2).chain((0..5000).map(|n| 300_000 + n * 31)));
        assert!(ids.density() < 0.3 && (0.45..0.55).contains(&numbers((0..900).map(|n| n * 7 + 3)).by_chance(&ids)));
        assert!(numbers((0..900).map(|n| 100_000 + n)).by_chance(&ids) < 0.01);
        let three = |step: usize| made((0..17_576).step_by(step).map(|n| [n / 676, n / 26 % 26, n % 26].iter().map(|c| (b'A' + *c as u8) as char).collect()), false);
        assert!((0.4..0.6).contains(&three(13).by_chance(&three(2))) && three(13).by_chance(&made((0..500).map(|n| format!("K{n}")), false)) == 0.0);
        let part = numbers(1..=50_000);
        let looked = part.comparable(&m);
        assert!(looked > 500 && part.kept[..looked].iter().all(|x| m.kept.binary_search(x).is_ok()));
        let twice = made(["DE", "de ", "FR", ""].into_iter().map(String::from), false);
        assert!(twice.distinct() == 2 && !twice.unique());
    }

    #[test]
    fn zeros_at_the_start_do_not_count() {
        assert!(mark("0000100234") == mark("100234") && mark("000") == mark("0") && mark("0") != mark("") && mark("10") != mark("1"));
        assert!(made(["007", "8"].into_iter().map(String::from), false).zeros && !made(["0", "8", "80"].into_iter().map(String::from), false).zeros);
        // As a warehouse makes them; `plain` is what the text is before it becomes a mark.
        assert_eq!(["00A1", "0", "00", " 0x ", "10"].map(|v| plain(v).0), ["a1", "0", "0", "x", "10"]);
    }

    #[test]
    fn what_was_asked_for_comes_besides_the_smallest() {
        let look = Look { these: [mark("7"), mark("8"), mark("no")].into(), ..Default::default() };
        let mut k = Keep::new(3, &look);
        (0..100).for_each(|n| k.add(&n.to_string()));
        k.add("8");
        let seen = k.done();
        assert_eq!([mark("7"), mark("8"), mark("no")].map(|m| seen.iter().find(|s| s.0 == m).map(|s| s.1)), [Some(1), Some(2), None]);
        let smallest = Marks::new(&seen, 3, &look, false, true);
        // The same from a source that leaves out the large ones.
        let below = Look { below: Some(1 << 60), ..look };
        let mut k = Keep::new(2048, &below);
        (0..30_000).for_each(|n| k.add(&n.to_string()));
        let m = Marks::new(&k.done(), 2048, &below, false, true);
        assert!(!m.complete() && m.kept.len() < 2048 && m.kept.iter().all(|m| *m < 1 << 60) && (28_000..32_000).contains(&m.distinct()), "{}", m.distinct());
        assert!(smallest.kept.len() == 3 && !smallest.complete() && smallest.kept.iter().all(|m| (0..100).filter(|n| mark(&n.to_string()) < *m).count() < 3));
    }

    #[test]
    fn a_table_is_read_once_and_in_part() {
        let columns = [Pick::one("id", 2048), Pick::one("c\"d", 512)];
        let sql = marks_sql(Dialect::Postgres, &["s", "t"], &columns, &Look { rows: Some(50), these: [255].into(), below: Some(1 << 60) });
        assert_eq!(sql.matches("\"s\".\"t\"").count(), 1);
        assert!(
            sql.contains("(SELECT \"id\", \"c\"\"d\" FROM \"s\".\"t\" LIMIT 50) part")
                && sql.contains(" AND (h < '1000000000000000' OR h IN ('00000000000000ff'))")
                && sql.ends_with("WHEN 1 THEN 2048 WHEN 2 THEN 512 END OR h IN ('00000000000000ff')"),
            "{sql}"
        );
        for d in [Dialect::Postgres, Dialect::MySql, Dialect::Databricks, Dialect::Snowflake] {
            crate::sources::assert_read_only_sql(&marks_sql(d, &["s", "t"], &[columns[0].clone(), Pick::kind("c")], &Look::default())).unwrap();
        }
        // Several columns as one value, each read once.
        let both = [Pick { column: "a".into(), with: vec!["b".into()], keep: 5, kind: false }, Pick::one("b", 5)];
        let sql = marks_sql(Dialect::MySql, &["s", "t"], &both, &Look::default());
        assert!(sql.contains("(SELECT `a`, `b` FROM") && sql.contains(", '|', "), "{sql}");
        let mut k = Keeper::new(&both, &Look::default());
        for r in [["001", "x"], ["1", "X "], ["1", ""], ["2", "x"]] {
            k.row(|c| Some(r[c]));
        }
        let seen = k.done();
        assert_eq!((seen.rows, seen.marks[0].iter().map(|m| m.1).collect::<BTreeSet<_>>(), seen.marks[1].len()), (4, [-2, 1].into(), 2));
        let seen = read_marks(2, [(2, "0a".into(), 3), (0, "".into(), 9), (2, "09".into(), 1)]).unwrap();
        assert_eq!(seen, Seen { rows: 9, marks: vec![vec![], vec![(9, 1), (10, 3)]] });
        assert!(read_marks(2, [(3, "0a".into(), 3)]).is_err() && read_marks(2, [(1, "x".into(), 3)]).is_err());
    }
}
