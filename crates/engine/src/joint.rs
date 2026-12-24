//! Keys of several columns: in many systems the number of a document starts again in each company
//! and year, so only the three together say which document is meant.
//!
//! Trying all combinations of columns would never end. So:
//!
//! 1. For a table without a key of one column, two kinds are tried: its first two to five
//!    columns, if another table of the source has columns of the same names, as most keys are
//!    like that; and, wherever they stand and whatever they are called, the columns whose values
//!    another table has too, which is known from what was read already. Where none of the first
//!    kind is different in each row, longer ones are tried as far as the names go.
//! 2. One query for each such table says which is the shortest that is different in each row.
//! 3. One query for each table with the same columns says whether its values are among them.
//!
//! As in [`crate::relate`] no value leaves the source, and what was read is remembered.

use crate::app::App;
use crate::relate::{Found, Pairs, Read, Reader, Report};
use anyhow::Result;
use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_query::marks::{KEEP, KEEP_SOME, Look, Marks, Pick};
use invariant_semantic::model::TableMeta;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SAMPLE: i64 = crate::relate::SAMPLE;
/// The longest key that is tried at first. Longer ones are rare, and tried where no shorter one is
/// different in each row.
const COLUMNS: usize = 5;
/// Values looked for in a key that was only read in part.
const ASKED: usize = 200;
const REMEMBERED: Duration = Duration::from_secs(24 * 3600);

type Key = (TableRef, Vec<String>);

/// What was read of columns taken together. It is only kept in memory.
#[derive(Default)]
pub(crate) struct Known {
    marks: HashMap<Key, (Instant, Marks)>,
    /// How many of the values of one key are in another, and how many were looked for.
    asked: HashMap<(Key, Key), (Instant, usize, usize)>,
}

impl Known {
    pub(crate) fn forget(&mut self, source: &str) {
        self.marks.retain(|k, _| k.0.source != source);
        self.asked.retain(|(k, _), _| k.0.source != source);
    }
    fn get(&self, k: &Key) -> Option<Marks> {
        self.marks.get(k).filter(|(at, _)| at.elapsed() < REMEMBERED).map(|(_, m)| m.clone())
    }
}

fn pick(columns: &[String], keep: usize) -> Pick {
    Pick { column: columns[0].clone(), with: columns[1..].to_vec(), keep, kind: false }
}

/// A table whose key may have several columns, one candidate for it, and the tables that have
/// columns for all of it.
struct Open {
    table: TableRef,
    key: Vec<String>,
    /// It is made of columns that only have the same values, not the same names.
    by_values: bool,
    others: Vec<Key>,
}

/// Tables that have no key of one column, each with the columns that may be a part of it.
fn without_key<'a>(read: &'a [Read], metas: &'a HashMap<TableRef, TableMeta>) -> Vec<(&'a TableMeta, Vec<&'a Read>, bool)> {
    let mut by_table: BTreeMap<String, Vec<&Read>> = BTreeMap::new();
    for r in read {
        by_table.entry(r.column.table.sql_name()).or_default().push(r);
    }
    by_table
        .into_values()
        .filter_map(|columns| {
            let meta = metas.get(&columns[0].column.table)?;
            let mut useful: Vec<&Read> = columns.into_iter().filter(|r| !r.marks.constant() && !r.marks.kept.is_empty()).collect();
            useful.sort_by_key(|r| meta.columns.iter().position(|c| c.name == r.column.column));
            let declared = meta.primary_key.len() > 1;
            if declared {
                useful.retain(|r| meta.primary_key.contains(&r.column.column));
            } else if useful.iter().any(|r| r.is_key()) {
                return None;
            }
            Some((meta, useful, declared))
        })
        .collect()
}

/// Candidates by name: the first columns of a table, if others call theirs the same. `after` is
/// how many columns were tried already; then twice as many are, and all that others have too. If
/// even those are not different in each row, no more need to be tried.
fn candidates(read: &[Read], open: &[(&TableMeta, Vec<&Read>, bool)], after: Option<usize>) -> Vec<Open> {
    // Which tables of a source have a column of this name, and how they write it.
    let mut named: HashMap<(&str, String), Vec<(&TableRef, &str)>> = HashMap::new();
    for r in read.iter().filter(|r| !r.marks.constant()) {
        named.entry((&r.column.table.source, r.column.column.to_lowercase())).or_default().push((&r.column.table, &r.column.column));
    }
    let mut out = vec![];
    for (meta, useful, declared) in open {
        let table = &meta.table;
        let first = |n: usize| useful[..n].iter().map(|r| r.column.column.clone()).collect::<Vec<_>>();
        // How far the names of any other table go along.
        let mut along: HashSet<&TableRef> =
            named.get(&(table.source.as_str(), useful.first().map(|r| r.column.column.to_lowercase()).unwrap_or_default())).into_iter().flatten().map(|n| n.0).filter(|t| *t != table).collect();
        let shared = useful
            .iter()
            .take_while(|r| {
                let have: HashSet<&TableRef> = named.get(&(table.source.as_str(), r.column.column.to_lowercase())).into_iter().flatten().map(|n| n.0).collect();
                along.retain(|t| have.contains(t));
                !along.is_empty()
            })
            .count();
        let lengths: Vec<usize> = match after {
            _ if *declared => {
                if after.is_none() {
                    vec![useful.len()]
                } else {
                    vec![]
                }
            }
            None => (2..=COLUMNS.min(shared)).collect(),
            Some(n) => (n + 1..=(2 * n).min(shared)).chain((shared > 2 * n).then_some(shared)).collect(),
        };
        for key in lengths.into_iter().map(first).filter(|k| k.len() > 1) {
            let mut with: HashMap<&TableRef, Vec<String>> = HashMap::new();
            for (i, c) in key.iter().enumerate() {
                for (t, own) in named.get(&(table.source.as_str(), c.to_lowercase())).into_iter().flatten() {
                    let had = with.entry(t).or_default();
                    if had.len() == i {
                        had.push(own.to_string());
                    }
                }
            }
            let mut others: Vec<Key> = with.into_iter().filter(|(t, c)| *t != table && c.len() == key.len()).map(|(t, c)| (t.clone(), c)).collect();
            others.sort_by_key(|(t, _)| t.sql_name());
            if !others.is_empty() {
                out.push(Open { table: table.clone(), key, by_values: false, others });
            }
        }
    }
    out
}

/// Candidates by value, for tables that name the same things differently, wherever they stand:
/// each column of the one is compared with each of the other by what was read already. Of the
/// columns that have a partner, those with the most values come first, as they tell rows apart.
fn candidates_by_value(read: &[Read], open: &[(&TableMeta, Vec<&Read>, bool)]) -> Vec<Open> {
    /// Values of a column that are looked for, and the most columns one value may be in: a value
    /// that is everywhere, such as 1, tells nothing.
    const LOOKED: usize = 48;
    const EVERYWHERE: usize = 400;
    /// The most keys that are tried for one table. All of them are one query.
    const TRIED: usize = 20;
    /// The most tables that are tried for one key.
    const PARTNERS: usize = 8;
    let mut holds: HashMap<(&str, u64), Vec<(u32, u32)>> = HashMap::new();
    for (p, (_, columns, _)) in open.iter().enumerate() {
        for (c, r) in columns.iter().enumerate() {
            r.marks.kept.iter().for_each(|m| holds.entry((&r.column.table.source, *m)).or_default().push((p as u32, c as u32)));
        }
    }
    // For a table without key and another table: which columns may be the same, and how alike.
    let mut pairs: HashMap<(u32, &TableRef), Vec<(u32, &Read, f64)>> = HashMap::new();
    for r in read.iter().filter(|r| !r.marks.constant()) {
        let mut there: HashMap<(u32, u32), usize> = HashMap::new();
        for m in r.marks.kept.iter().take(LOOKED) {
            holds.get(&(r.column.table.source.as_str(), *m)).into_iter().filter(|h| h.len() <= EVERYWHERE).flatten().for_each(|at| *there.entry(*at).or_default() += 1);
        }
        for ((p, c), there) in there {
            let to = open[p as usize].1[c as usize];
            let compared = r.marks.comparable(&to.marks).min(LOOKED);
            // Of two large tables, not the same rows were read.
            let needed = if to.marks.part && to.marks.distinct() > 1000 { 0.3 } else { 0.9 };
            if to.column.table != r.column.table && there >= 2 && there as f64 >= needed * compared as f64 {
                let (a, b) = (r.marks.distinct().max(1) as f64, to.marks.distinct().max(1) as f64);
                let alike = a.min(b) / a.max(b) + if to.column.column.eq_ignore_ascii_case(&r.column.column) { 2.0 } else { r.alike(to) };
                pairs.entry((p, &r.column.table)).or_default().push((c, r, alike));
            }
        }
    }
    let mut partners: BTreeMap<u32, Vec<(f64, &TableRef, Vec<(u32, String)>)>> = BTreeMap::new();
    for ((p, table), mut found) in pairs {
        // Each column has one partner: the most alike first.
        found.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)).then_with(|| a.1.column.column.cmp(&b.1.column.column)));
        let mut fixed: Vec<(u32, String)> = vec![];
        for (c, r, _) in found {
            if fixed.iter().all(|(x, y)| *x != c && *y != r.column.column) {
                fixed.push((c, r.column.column.clone()));
            }
        }
        if fixed.len() < 2 {
            continue;
        }
        let distinct = |c: u32| open[p as usize].1[c as usize].marks.distinct();
        fixed.sort_by_key(|(c, _)| (std::cmp::Reverse(distinct(*c)), *c));
        partners.entry(p).or_default().push((fixed.iter().map(|(c, _)| (distinct(*c) as f64).ln()).sum(), table, fixed));
    }
    let mut out: Vec<Open> = vec![];
    for (p, mut tables) in partners {
        let (meta, columns, declared) = &open[p as usize];
        tables.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.sql_name().cmp(&b.1.sql_name())));
        for (_, table, fixed) in tables.into_iter().take(PARTNERS) {
            let most = COLUMNS.min(fixed.len());
            let mut tries: Vec<Vec<(u32, String)>> = (2..=most).map(|n| fixed[..n].to_vec()).collect();
            // One of them may be there for another reason, like the truck of a tour and of a stop.
            if most > 2 {
                tries.extend((0..most).map(|left_out| fixed[..most].iter().enumerate().filter(|(i, _)| *i != left_out).map(|(_, f)| f.clone()).collect()));
            }
            for mut some in tries {
                if *declared && some.len() != columns.len() {
                    continue;
                }
                // In the order of the table, so that the same key is asked for once.
                some.sort_by_key(|(c, _)| *c);
                let key: Vec<String> = some.iter().map(|(c, _)| columns[*c as usize].column.column.clone()).collect();
                let other: Key = (table.clone(), some.into_iter().map(|(_, own)| own).collect());
                let tried = out.iter().rev().take_while(|o| o.table == meta.table).count();
                match out.iter_mut().rev().take(tried).find(|o| o.key == key) {
                    Some(o) => {
                        if !o.others.contains(&other) {
                            o.others.push(other)
                        }
                    }
                    None if tried >= TRIED => {}
                    None => out.push(Open { table: meta.table.clone(), key, by_values: true, others: vec![other] }),
                }
            }
        }
    }
    out
}

impl App {
    /// Reads columns together, a table at a time, and remembers it.
    async fn read_joint(self: &Arc<Self>, readers: &HashMap<String, Arc<Reader>>, wanted: Vec<(TableRef, Vec<(Vec<String>, usize)>)>, fresh: bool, report: &mut Report) {
        let mut work = tokio::task::JoinSet::new();
        for (table, mut keys) in wanted {
            let Some(reader) = readers.get(&table.source).cloned() else { continue };
            {
                let known = self.relations.joint.lock();
                keys.retain(|(k, _)| fresh && !reader.paid || known.get(&(table.clone(), k.clone())).is_none());
            }
            if keys.is_empty() {
                continue;
            }
            work.spawn(async move {
                let look = Look { rows: Some(SAMPLE), ..Default::default() };
                let picks: Vec<Pick> = keys.iter().map(|(k, keep)| pick(k, *keep)).collect();
                let seen = reader.read(&table, &picks, &look, 0.9).await;
                (table, keys, look, seen)
            });
        }
        while let Some(done) = work.join_next().await {
            let Ok((table, keys, look, seen)) = done else { continue };
            match seen {
                Some(Ok(Some(seen))) => {
                    let mut known = self.relations.joint.lock();
                    for ((k, keep), m) in keys.into_iter().zip(&seen.marks) {
                        known.marks.insert((table.clone(), k), (Instant::now(), Marks::new(m, keep, &look, seen.rows >= SAMPLE, false)));
                    }
                }
                Some(Ok(None)) => {}
                Some(Err(e)) => {
                    report.skipped += 1;
                    report.why.get_or_insert_with(|| format!("{e:#}").chars().take(300).collect());
                }
                None => report.left += 1,
            }
        }
    }

    /// Looks for keys of several columns, after those of one were found.
    pub(crate) async fn look_for_joint_keys(self: &Arc<Self>, readers: &HashMap<String, Arc<Reader>>, read: &[Read], found: &[Found], fresh: bool, report: &mut Report) -> Result<Vec<Found>> {
        let metas = self.tables_named(&read.iter().map(|r| r.column.table.clone()).collect());
        let mut without = without_key(read, &metas);
        let mut open: Vec<Open> = vec![];
        let mut after = None;
        loop {
            let mut tried = candidates(read, &without, after);
            if after.is_none() {
                tried.extend(candidates_by_value(read, &without));
            }
            let mut all: BTreeMap<String, (TableRef, Vec<(Vec<String>, usize)>)> = BTreeMap::new();
            for o in &tried {
                let keys = &mut all.entry(o.table.sql_name()).or_insert((o.table.clone(), vec![])).1;
                if !keys.iter().any(|(k, _)| *k == o.key) {
                    keys.push((o.key.clone(), KEEP));
                }
            }
            self.read_joint(readers, all.into_values().collect(), fresh, report).await;
            let now = after.map_or(COLUMNS, |n: usize| 2 * n);
            {
                let known = self.relations.joint.lock();
                // For each table: whether a key of the usual length was found, and a longer one.
                let mut keys: HashMap<&TableRef, (bool, bool)> = HashMap::new();
                for o in tried.iter().filter(|o| !o.by_values) {
                    let single = known.get(&(o.table.clone(), o.key.clone())).is_some_and(|m| m.single());
                    let k = keys.entry(&o.table).or_default();
                    if o.key.len() <= now { k.0 |= single } else { k.1 |= single }
                }
                // Longer ones where only the longest is different in each row, and at first where
                // none is.
                without.retain(|(meta, ..)| keys.get(&meta.table).is_some_and(|(short, long)| !short && (after.is_none() || *long)));
            }
            open.extend(tried);
            if without.is_empty() {
                break;
            }
            after = Some(now);
        }
        // Those that are different in each row. Of two of them, the shorter one says it all.
        {
            let known = self.relations.joint.lock();
            open.retain(|o| known.get(&(o.table.clone(), o.key.clone())).is_some_and(|m| m.single()));
        }
        open.sort_by_key(|o| (o.by_values, o.key.len()));
        let mut unique: HashMap<TableRef, Vec<(bool, Vec<String>)>> = HashMap::new();
        open.retain(|o| {
            let had = unique.entry(o.table.clone()).or_default();
            let new = !had.iter().any(|(by_values, k)| *by_values == o.by_values && (k.iter().all(|c| o.key.contains(c)) || !o.by_values));
            if new {
                had.push((o.by_values, o.key.clone()));
            }
            // The same key again, for other tables.
            new || had.iter().any(|(_, k)| *k == o.key)
        });
        // A key of one column between the same tables says it all.
        let single: HashSet<(&TableRef, &TableRef)> = found.iter().map(|f| (&f.from.table, &f.to.table)).collect();
        let mut from: BTreeMap<String, (TableRef, Vec<(Vec<String>, usize)>)> = BTreeMap::new();
        for o in &mut open {
            o.others.retain(|(t, _)| !single.contains(&(t, &o.table)));
            for (t, columns) in &o.others {
                let e = from.entry(t.sql_name()).or_insert((t.clone(), vec![]));
                if !e.1.iter().any(|(k, _)| k == columns) {
                    e.1.push((columns.clone(), KEEP_SOME));
                }
            }
        }
        self.read_joint(readers, from.into_values().collect(), fresh, report).await;

        let mut out: Vec<Found> = vec![];
        let mut work = tokio::task::JoinSet::new();
        for o in open {
            let (to, tables): (Key, _) = ((o.table, o.key), o.others);
            let (marks, others): (Marks, Vec<(Key, Marks)>) = {
                let known = self.relations.joint.lock();
                let Some(m) = known.get(&to) else { continue };
                (
                    m,
                    tables
                        .into_iter()
                        .filter_map(|k| {
                            let m = known.get(&k)?;
                            Some((k, m))
                        })
                        .collect(),
                )
            };
            let compare = |m: &Marks| {
                let n = m.comparable(&marks);
                (m.kept[..n].iter().filter(|x| marks.kept.binary_search(x).is_ok()).count(), n)
            };
            let mut ask = vec![];
            for (from, m) in others {
                let (there, n) = compare(&m);
                let before = self
                    .relations
                    .joint
                    .lock()
                    .asked
                    .get(&(from.clone(), to.clone()))
                    .filter(|a| a.0.elapsed() < REMEMBERED && (!fresh || readers.get(&to.0.source).is_some_and(|r| r.paid)))
                    .map(|a| (a.1, a.2));
                if marks.part && before.is_none() || !marks.part && n < 30 && n < m.kept.len() && before.is_none() {
                    ask.push((from, m));
                } else {
                    let (there, n) = before.unwrap_or((there, n));
                    out.extend(joined(&from, &to, there, n, &m, &marks));
                }
            }
            if ask.is_empty() {
                continue;
            }
            let Some(reader) = readers.get(&to.0.source).cloned() else { continue };
            work.spawn(async move {
                let these = ask.iter().flat_map(|(_, m)| m.kept.iter().take(ASKED).copied()).collect();
                let look = Look { rows: None, below: marks.part.then_some(1 << 60), these };
                let seen = reader.read(&to.0, &[pick(&to.1, KEEP)], &look, 1.0).await;
                (to, marks, ask, look, seen)
            });
        }
        while let Some(done) = work.join_next().await {
            let (to, mut marks, ask, look, seen) = done?;
            let seen = match seen {
                Some(Ok(Some(seen))) => seen,
                Some(Ok(None)) => continue,
                Some(Err(e)) => {
                    report.skipped += 1;
                    report.why.get_or_insert_with(|| format!("{e:#}").chars().take(300).collect());
                    continue;
                }
                None => {
                    report.left += 1;
                    continue;
                }
            };
            let there: HashSet<u64> = seen.marks[0].iter().map(|m| m.0).collect();
            if marks.part {
                marks = Marks::new(&seen.marks[0], KEEP, &look, false, false);
                self.relations.joint.lock().marks.insert(to.clone(), (Instant::now(), marks.clone()));
            }
            for (from, m) in ask {
                let looked = m.kept.len().min(ASKED);
                let n = m.kept[..looked].iter().filter(|x| there.contains(x)).count();
                self.relations.joint.lock().asked.insert((from.clone(), to.clone()), (Instant::now(), n, looked));
                out.extend(joined(&from, &to, n, looked, &m, &marks));
            }
        }
        // Of two tables with the same key, the one that knows more; and one direction is enough.
        out.sort_by(|a, b| b.keys.cmp(&a.keys).then_with(|| (a.to.display(), a.from.display()).cmp(&(b.to.display(), b.from.display()))));
        let mut taken: HashSet<(TableRef, Vec<String>)> = HashSet::new();
        let mut between: HashSet<(TableRef, TableRef)> = HashSet::new();
        out.retain(|f| {
            let mut columns: Vec<String> = std::iter::once(&f.from.column).chain(f.with.iter().map(|w| &w.0)).cloned().collect();
            columns.sort();
            !between.contains(&(f.to.table.clone(), f.from.table.clone())) && taken.insert((f.from.table.clone(), columns)) && between.insert((f.from.table.clone(), f.to.table.clone()))
        });
        Ok(out)
    }
}

fn joined(from: &Key, to: &Key, there: usize, compared: usize, a: &Marks, b: &Marks) -> Option<Found> {
    let share = there as f64 / compared.max(1) as f64;
    // A few values that are the same say nothing.
    if !b.unique() || there < 5 || share < 0.9 {
        return None;
    }
    let mut pairs: Pairs = from.1.iter().cloned().zip(to.1.iter().cloned()).collect();
    let first = pairs.remove(0);
    Some(Found {
        from: ColumnRef::new(from.0.clone(), &first.0),
        to: ColumnRef::new(to.0.clone(), &first.1),
        with: pairs,
        zeros: a.zeros != b.zeros,
        confidence: (0.55 + 0.42 * share.powi(2) * (1.0 - (-(there as f64) / 8.0).exp())).min(0.97),
        compared,
        there,
        values: a.distinct(),
        keys: b.distinct(),
        named: 1.0,
        counts: false,
        one_to_one: if a.part && a.single() { None } else { Some(a.single()) },
        also: None,
    })
}
