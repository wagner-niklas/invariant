//! Answers that are kept for a short while, so that a dashboard that asks the same again and again
//! does not keep a warehouse awake.
//!
//! An answer is used again only for the same query with the same parameters, for somebody who may
//! read the same columns, while nothing was published and no source was connected anew. How long
//! depends on the sources it was read from, and the shortest time counts. A new version of an
//! uploaded file connects its source anew, so it is seen at once. An answer says when it was read.
//!
//! Only questions of people, agents and tools are answered from here, see
//! [`HybridEngine::reusing`](crate::hybrid::HybridEngine::reusing). Whatever looks for something
//! new, compares or saves reads the sources.

use crate::hybrid::{GraphCall, Params, Readable};
use crate::sources::{SourceCall, SourceConfig};
use anyhow::{Result, bail};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::common::tree_node::{TreeNode, TreeNodeRecursion};
use datafusion::logical_expr::{Expr, LogicalPlan, Volatility};
use invariant_semantic::model::SourceKind;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// The seconds an answer from a source may be used again. 0: never.
pub const SETTING: &str = "cache_seconds";
/// One answer takes at most this part of all that is kept.
const PART: usize = 4;

/// How long an answer from a source may be used again.
pub fn time(cfg: &SourceConfig) -> Result<Duration> {
    let seconds = match cfg.settings.get(SETTING).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(s) => match s.parse() {
            Ok(n) if n <= 86_400 => n,
            _ => bail!("the time an answer is kept must be a whole number of seconds from 0 to 86400, not {s}"),
        },
        None => match cfg.kind {
            // Paid for as long as the warehouse is awake.
            SourceKind::Databricks | SourceKind::Snowflake => 300,
            SourceKind::Postgres | SourceKind::MySql | SourceKind::SqlServer => 30,
            // Every change comes through this server.
            SourceKind::Csv => 3600,
            // Files on this machine: reading them again costs next to nothing.
            _ => 0,
        },
    };
    Ok(Duration::from_secs(seconds))
}

/// How long the same query gives the same answer over the same rows: not at all with `random()`,
/// and with `now()` or `current_date` for a few minutes at most.
pub fn steady(plan: &LogicalPlan) -> Option<Duration> {
    let mut most = Some(Duration::MAX);
    let seen = plan.apply_with_subqueries(|node| {
        for e in node.expressions() {
            e.apply(|e| {
                if e.is_volatile_node() {
                    most = None;
                } else if let Expr::ScalarFunction(f) = e
                    && f.func.signature().volatility == Volatility::Stable
                {
                    most = most.map(|m| m.min(Duration::from_secs(300)));
                }
                Ok(TreeNodeRecursion::Continue)
            })?;
        }
        Ok(TreeNodeRecursion::Continue)
    });
    seen.ok().and(most)
}

/// What makes two questions the same.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Question {
    pub sql: String,
    pub params: String,
    /// The most rows; none for all of them.
    pub rows: Option<usize>,
    pub revision: u64,
    /// Counts how often a source was connected or went.
    pub sources: u64,
    /// Where the list of columns is that somebody may read; the answer keeps it from moving.
    readable: usize,
    /// For whom, where that changes the answer.
    actor: String,
}

impl Question {
    pub fn new(sql: &str, params: &Params, rows: Option<usize>, revision: u64, sources: u64, readable: Option<&Arc<Readable>>) -> Question {
        Question {
            sql: sql.into(),
            params: serde_json::to_string(params).unwrap_or_default(),
            rows,
            revision,
            sources,
            readable: readable.map_or(0, |r| Arc::as_ptr(r) as usize),
            actor: String::new(),
        }
    }

    pub fn of(self, actor: String) -> Question {
        Question { actor, ..self }
    }
}

/// An answer as it was read.
pub struct Answer {
    pub batches: Vec<RecordBatch>,
    pub source_calls: Vec<SourceCall>,
    pub graph_calls: Vec<GraphCall>,
    pub exact: String,
    pub read_at: chrono::DateTime<chrono::Utc>,
    /// The receipt of the run that read this.
    pub receipt: Option<String>,
}

struct Kept {
    answer: Arc<Answer>,
    /// Another list could be put into the same place otherwise.
    _readable: Option<Arc<Readable>>,
    until: Instant,
    used: Instant,
    bytes: usize,
}

#[derive(Default)]
struct All {
    kept: HashMap<Question, Kept>,
    bytes: usize,
}

pub struct Cache {
    all: Mutex<All>,
    asking: Mutex<HashMap<Question, Weak<tokio::sync::Mutex<()>>>>,
    most: usize,
}

pub fn size(batches: &[RecordBatch]) -> usize {
    batches.iter().map(RecordBatch::get_array_memory_size).sum()
}

impl Cache {
    pub fn new(most: usize) -> Cache {
        Cache { all: Default::default(), asking: Default::default(), most }
    }

    /// The largest answer that is kept.
    pub fn largest(&self) -> usize {
        self.most / PART
    }

    pub fn get(&self, q: &Question) -> Option<Arc<Answer>> {
        let mut all = self.all.lock();
        let now = Instant::now();
        let k = all.kept.get_mut(q).filter(|k| k.until > now)?;
        k.used = now;
        Some(k.answer.clone())
    }

    /// Whoever asks what somebody else is asking right now waits for that answer.
    pub async fn turn(&self, q: &Question) -> tokio::sync::OwnedMutexGuard<()> {
        let one = {
            let mut asking = self.asking.lock();
            asking.retain(|_, w| w.strong_count() > 0);
            match asking.get(q).and_then(Weak::upgrade) {
                Some(m) => m,
                None => {
                    let m = Arc::new(tokio::sync::Mutex::new(()));
                    asking.insert(q.clone(), Arc::downgrade(&m));
                    m
                }
            }
        };
        one.lock_owned().await
    }

    pub fn put(&self, q: Question, readable: Option<Arc<Readable>>, answer: Answer, time: Duration) {
        let bytes = size(&answer.batches);
        if time.is_zero() || self.most == 0 || bytes > self.largest() {
            return;
        }
        let now = Instant::now();
        let mut all = self.all.lock();
        if let Some(old) = all.kept.remove(&q) {
            all.bytes -= old.bytes;
        }
        let over: Vec<Question> = all.kept.iter().filter(|(_, k)| k.until <= now).map(|(q, _)| q.clone()).collect();
        for q in over {
            let gone = all.kept.remove(&q).map_or(0, |k| k.bytes);
            all.bytes -= gone;
        }
        while all.bytes + bytes > self.most {
            let Some(q) = all.kept.iter().min_by_key(|(_, k)| k.used).map(|(q, _)| q.clone()) else { break };
            let gone = all.kept.remove(&q).map_or(0, |k| k.bytes);
            all.bytes -= gone;
        }
        all.bytes += bytes;
        all.kept.insert(q, Kept { answer: Arc::new(answer), _readable: readable, until: now + time, used: now, bytes });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::array::Int64Array;

    #[test]
    fn it_never_holds_more_than_it_may_and_forgets_in_time() {
        let answer = |n: i64| Answer {
            batches: vec![RecordBatch::try_from_iter([("n", Arc::new(Int64Array::from_iter_values(0..n)) as _)]).unwrap()],
            source_calls: vec![],
            graph_calls: vec![],
            exact: String::new(),
            read_at: chrono::Utc::now(),
            receipt: None,
        };
        let q = |s: &str| Question::new(s, &Params::new(), None, 1, 1, None);
        let c = Cache::new(4 * size(&answer(1000).batches));
        let long = Duration::from_secs(60);
        for i in 0..4 {
            c.put(q(&i.to_string()), None, answer(1000), long);
        }
        assert!(c.get(&q("0")).is_some());
        c.put(q("4"), None, answer(1000), long);
        assert!(c.get(&q("0")).is_some() && c.get(&q("1")).is_none(), "the one that nobody asked for the longest goes");
        assert!(c.all.lock().bytes <= c.most);
        c.put(q("large"), None, answer(5000), long);
        c.put(q("short"), None, answer(1), Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        assert!(c.get(&q("large")).is_none() && c.get(&q("short")).is_none());
        let other = Question { revision: 2, ..q("0") };
        assert!(c.get(&other).is_none());
    }
}
