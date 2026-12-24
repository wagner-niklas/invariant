//! How long the sources that are paid by use worked today, and the end of it if somebody set one.
//!
//! Databricks and Snowflake cost money for as long as their warehouse works. Whatever asks them
//! (a person, an agent, a search) passes [`Allowance::begin`], which counts it: that is always
//! done. Statements that run at the same time count once, as the warehouse does. It is written
//! down, so a restart does not begin a new day.
//!
//! What it may cost is for its administrator to say, in the settings of the source: [`SETTING`]
//! for a day, [`STATEMENT`] for one statement and [`SEARCH`] for one search for relationships.
//! Without the first and the last nothing is refused. That no paid source is read before a person
//! asks for it does not depend on any of them.

use crate::sources::SourceConfig;
use anyhow::{Result, bail};
use invariant_semantic::model::SourceKind;
use invariant_state::State;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The minutes a source may work each day. Without it there is no limit.
pub const SETTING: &str = "daily_minutes";
/// The longest one statement may take. 0 leaves that to the source itself.
pub const STATEMENT: &str = "statement_minutes";
/// How long one search for relationships may keep the source at work. Without it, until it is done.
pub const SEARCH: &str = "search_minutes";
/// Settings that do not say where the source is, only what it may be asked.
pub const SETTINGS: [&str; 7] = [SETTING, STATEMENT, SEARCH, ROWS, crate::cache::SETTING, crate::uploads::Keep::DAYS, crate::uploads::Keep::VERSIONS];
/// The most rows that one statement of a question may bring here.
pub const ROWS: &str = "most_rows";

/// The most rows that come here from a source for a question, such as to join them with those of
/// another. Nothing: as many as there are. It holds for the questions of people, agents and
/// tools; a download of all rows and the search for relationships go by the memory alone.
pub fn rows(cfg: &SourceConfig) -> Result<Option<usize>> {
    match cfg.settings.get(ROWS).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(s) => match s.parse::<usize>() {
            Ok(n) if n < i64::MAX as usize => Ok((n > 0).then_some(n)),
            _ => bail!("the most rows a source may send must be a whole number, or 0 for no limit, not {s}"),
        },
        None => Ok(Some(10_000_000)),
    }
}
/// A statement that runs for longer without anybody having said so is a mistake more often than not.
const STATEMENT_MINUTES: u64 = 10;

/// Whether a source costs money for what it is asked.
pub fn paid(kind: &SourceKind) -> bool {
    matches!(kind, SourceKind::Databricks | SourceKind::Snowflake)
}

/// A setting in whole minutes, if there is one.
fn set(cfg: &SourceConfig, name: &str, what: &str) -> Result<Option<u64>> {
    match cfg.settings.get(name).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => match s.parse() {
            Ok(n) if n <= 24 * 60 => Ok(Some(n)),
            _ => bail!("{what} must be a whole number of minutes from 0 to 1440, not {s}"),
        },
    }
}

/// The minutes a source may work each day, if somebody set a limit.
pub fn minutes(cfg: &SourceConfig) -> Result<Option<u64>> {
    set(cfg, SETTING, "the daily limit")
}

/// The longest one statement may take, if not the source itself decides.
pub fn statement(cfg: &SourceConfig) -> Result<Option<Duration>> {
    Ok(Some(set(cfg, STATEMENT, "the longest time for one query")?.unwrap_or(STATEMENT_MINUTES)).filter(|m| *m > 0).map(|m| Duration::from_secs(m * 60)))
}

/// The time one search for relationships may take, if somebody set a limit.
pub fn search(cfg: &SourceConfig) -> Result<Option<Duration>> {
    Ok(set(cfg, SEARCH, "the limit of one search")?.map(|m| Duration::from_secs(m * 60)))
}

/// Whether all of these settings can be understood.
pub fn check(cfg: &SourceConfig) -> Result<()> {
    minutes(cfg)?;
    statement(cfg)?;
    crate::cache::time(cfg)?;
    rows(cfg)?;
    search(cfg).map(|_| ())
}

/// Time during which at least one statement ran.
#[derive(Default)]
pub struct Busy {
    ended: Duration,
    running: usize,
    since: Option<Instant>,
}

impl Busy {
    pub fn total(&self) -> Duration {
        self.ended + self.since.map_or(Duration::ZERO, |s| s.elapsed())
    }
    /// Counts time that passed elsewhere, as a test of a daily limit does.
    pub fn add(&mut self, time: Duration) {
        self.ended += time;
    }
    pub fn start(&mut self) {
        self.running += 1;
        self.since.get_or_insert_with(Instant::now);
    }
    pub fn stop(&mut self) {
        self.running = self.running.saturating_sub(1);
        if self.running == 0
            && let Some(s) = self.since.take()
        {
            self.ended += s.elapsed();
        }
    }
}

#[derive(Default)]
struct Day {
    date: String,
    busy: Busy,
    queries: u64,
}

/// What a source did today.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Used {
    pub date: String,
    pub millis: u64,
    pub queries: u64,
}

/// What a source did today next to what it may do, for people. Without a `limit` it is only counted.
#[derive(Clone, Debug, Serialize)]
pub struct Today {
    pub minutes: f64,
    pub queries: u64,
    pub limit: Option<u64>,
}

const USAGE: &str = "source-usage.json";

#[derive(Default)]
pub struct Meter {
    days: Mutex<BTreeMap<String, Day>>,
    state: Option<Arc<State>>,
}

fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

impl Meter {
    /// Goes on with what was written down of today.
    pub fn open(state: Option<Arc<State>>) -> Meter {
        let kept: BTreeMap<String, Used> = state.as_ref().and_then(|s| s.read(USAGE).ok()).unwrap_or_default();
        let days = kept.into_iter().map(|(id, u)| (id, Day { date: u.date, busy: Busy { ended: Duration::from_millis(u.millis), ..Default::default() }, queries: u.queries })).collect();
        Meter { days: Mutex::new(days), state }
    }

    pub fn used(&self, source: &str) -> Used {
        self.days.lock().get(source).filter(|d| d.date == today()).map(used).unwrap_or_else(|| Used { date: today(), ..Default::default() })
    }

    pub fn today(&self, cfg: &SourceConfig) -> Today {
        let u = self.used(&cfg.id);
        Today { minutes: u.millis as f64 / 60_000.0, queries: u.queries, limit: minutes(cfg).unwrap_or(Some(0)) }
    }

    /// The day of a source. A new one begins at midnight, also for what still runs.
    fn day<'a>(days: &'a mut BTreeMap<String, Day>, source: &str) -> &'a mut Day {
        let day = days.entry(source.to_string()).or_default();
        if day.date != today() {
            let running = day.busy.running;
            *day = Day { date: today(), busy: Busy { running, since: (running > 0).then(Instant::now), ended: Duration::ZERO }, queries: 0 };
        }
        day
    }

    fn save(&self, days: &BTreeMap<String, Day>) {
        let Some(state) = &self.state else { return };
        let all: BTreeMap<&String, Used> = days.iter().map(|(id, d)| (id, used(d))).collect();
        if let Err(e) = state.write(USAGE, &all) {
            tracing::warn!("the work of paid sources could not be written down: {e}");
        }
    }
}

fn used(d: &Day) -> Used {
    Used { date: d.date.clone(), millis: d.busy.total().as_millis() as u64, queries: d.queries }
}

/// What one source may do.
#[derive(Clone)]
pub struct Allowance {
    meter: Arc<Meter>,
    source: String,
    /// For the day, and for one statement.
    limit: Option<Duration>,
    statement: Option<Duration>,
}

impl Allowance {
    pub fn new(meter: Arc<Meter>, cfg: &SourceConfig) -> Result<Allowance> {
        Ok(Allowance { meter, source: cfg.id.clone(), limit: minutes(cfg)?.map(|m| Duration::from_secs(m * 60)), statement: statement(cfg)? })
    }

    /// Every statement starts here, and ends when the answer is dropped.
    pub fn begin(&self) -> Result<Work> {
        let mut days = self.meter.days.lock();
        let day = Meter::day(&mut days, &self.source);
        if self.limit.is_some_and(|l| day.busy.total() >= l) {
            bail!("{}", self.over());
        }
        day.busy.start();
        day.queries += 1;
        // A crash must not forget it either.
        self.meter.save(&days);
        Ok(Work { of: self.clone(), start: Instant::now() })
    }

    fn over(&self) -> String {
        format!(
            "{} has reached its daily limit of {} minutes of query time and is not asked any more today. It starts again at midnight UTC; an administrator can change the limit in the settings of the source",
            self.source,
            self.limit.unwrap_or_default().as_secs() / 60
        )
    }
}

/// A statement that runs.
pub struct Work {
    of: Allowance,
    start: Instant,
}

impl Work {
    /// How long it may still take, if there is a limit.
    pub fn left(&self) -> Option<Duration> {
        let day = self.of.limit.map(|l| l.saturating_sub(Meter::day(&mut self.of.meter.days.lock(), &self.of.source).busy.total()));
        let own = self.of.statement.map(|l| l.saturating_sub(self.start.elapsed()));
        day.into_iter().chain(own).min()
    }
    /// Ends it when its time is over; whoever waits then has the source stop.
    pub fn check(&self) -> Result<()> {
        if self.left().is_none_or(|l| !l.is_zero()) {
            return Ok(());
        }
        if let Some(most) = self.of.statement.filter(|l| self.start.elapsed() >= *l) {
            bail!(
                "no answer from {} within {} minutes, so the query was stopped there. Add a condition, or have an administrator allow longer queries in the settings of the source",
                self.of.source,
                most.as_secs() / 60
            );
        }
        bail!("{}", self.of.over())
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let mut days = self.of.meter.days.lock();
        Meter::day(&mut days, &self.of.source).busy.stop();
        self.of.meter.save(&days);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(minutes: &str) -> SourceConfig {
        serde_json::from_value(serde_json::json!({"id": "dbx", "kind": "databricks", "title": "", "domain": "", "settings": {SETTING: minutes}})).unwrap()
    }

    #[test]
    fn a_day_ends_and_a_restart_does_not_begin_a_new_one() {
        let tmp = tempfile::tempdir().unwrap();
        let state = Some(Arc::new(State::open(tmp.path()).unwrap()));
        let meter = Arc::new(Meter::open(state.clone()));
        let one = Allowance::new(meter.clone(), &source("1")).unwrap();
        // At the same time counts once.
        let (a, b) = (one.begin().unwrap(), one.begin().unwrap());
        std::thread::sleep(Duration::from_millis(60));
        drop((a, b));
        let u = meter.used("dbx");
        assert!(u.queries == 2 && (50..115).contains(&u.millis), "{u:?}");
        let running = one.begin().unwrap();
        assert!(running.left().unwrap() < Duration::from_secs(60));
        meter.days.lock().get_mut("dbx").unwrap().busy.ended = Duration::from_secs(60);
        assert!(one.begin().is_err() && running.check().unwrap_err().to_string().contains("daily limit"));
        drop(running);
        let again = Arc::new(Meter::open(state));
        assert!(again.used("dbx").queries == 3 && Allowance::new(again.clone(), &source("1")).unwrap().begin().is_err());
        assert!(Allowance::new(again.clone(), &source("2")).unwrap().begin().is_ok());
        again.days.lock().get_mut("dbx").unwrap().date = "2020-01-01".into();
        assert!(Allowance::new(again.clone(), &source("1")).unwrap().begin().is_ok());
        assert!(Allowance::new(again.clone(), &source("0")).unwrap().begin().is_err());
        assert!(Allowance::new(again, &source("many")).is_err());
    }

    #[test]
    fn without_a_limit_everything_is_only_counted() {
        let of = |name: &str, value: &str| {
            let mut s = source("");
            s.settings.insert(name.into(), value.into());
            s
        };
        let meter = Arc::new(Meter::open(None));
        let free = Allowance::new(meter.clone(), &source("")).unwrap();
        drop(free.begin().unwrap());
        meter.days.lock().get_mut("dbx").unwrap().busy.ended = Duration::from_secs(23 * 3600);
        let running = free.begin().unwrap();
        assert!(running.check().is_ok() && meter.used("dbx").queries == 2);
        let today = meter.today(&source(""));
        assert!(today.limit.is_none() && today.minutes >= 23.0 * 60.0);
        // One statement ends after ten minutes, unless somebody says something else.
        assert!(running.left().unwrap() > Duration::from_secs(590));
        assert_eq!(statement(&of(STATEMENT, "90")).unwrap(), Some(Duration::from_secs(5400)));
        assert_eq!(statement(&of(STATEMENT, "0")).unwrap(), None);
        assert!(Allowance::new(meter, &of(STATEMENT, "0")).unwrap().begin().unwrap().left().is_none());
        assert_eq!((search(&source("")).unwrap(), search(&of(SEARCH, "5")).unwrap()), (None, Some(Duration::from_secs(300))));
        assert!(check(&source("60")).is_ok() && check(&of(SEARCH, "a while")).is_err());
    }
}
