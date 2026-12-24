//! Results that are kept. Sources forget how their data was, often after days, so a number that has
//! to stand later is saved with all that led to it: the query, the knowledge revision, what the
//! sources were asked, and the rows. A saved result never changes; somebody can approve it.

use crate::app::App;
use crate::names::Sees;
use anyhow::{Context, Result, anyhow, bail};
use invariant_ledger::Decision;
use invariant_query::hybrid::{HybridEngine, Params, QueryResult};
use invariant_query::receipt::Receipt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::sync::Arc;

/// More rows are a table and belong into a database.
const MOST: usize = 50_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Asked {
    pub source: String,
    pub statement: String,
    pub rows: usize,
    /// The version or snapshot of the data that was read, where the source names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_version: Option<String>,
}

/// How a metric was calculated at that moment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Definition {
    pub name: String,
    pub sql: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedResult {
    pub id: String,
    pub title: String,
    pub note: String,
    pub sql: String,
    pub params: Value,
    pub revision: u64,
    pub metrics: Vec<Definition>,
    pub asked: Vec<Asked>,
    pub columns: Vec<String>,
    pub types: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub row_count: usize,
    pub saved_by: String,
    pub saved_at: String,
    /// 0: everybody who may query; 2: administrators.
    pub level: u8,
    /// Over all of the above.
    pub digest: String,
    /// The record of the run that gave these rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<Receipt>,
    #[serde(default)]
    pub approved_by: Option<String>,
    #[serde(default)]
    pub approved_at: Option<String>,
}

/// A saved result beside what the same query gives now.
#[derive(Debug, Serialize)]
pub struct Compared {
    pub same: bool,
    pub revision: u64,
    /// Metrics that are calculated in another way by now.
    pub redefined: Vec<String>,
    /// Rows that are only in one of the two.
    pub gone: usize,
    pub new: usize,
    pub now: QueryResult,
}

fn level(s: Sees) -> u8 {
    match s {
        Sees::Open => 0,
        Sees::All => 2,
    }
}

fn least_for(level: u8) -> Sees {
    if level == 0 { Sees::Open } else { Sees::All }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Numbers of the same value are written in one way, so that `1` and `1.0` do not differ.
fn row(r: &[Value]) -> String {
    r.iter().map(|v| v.as_f64().map_or_else(|| v.to_string(), |n| format!("{n:?}"))).collect::<Vec<_>>().join("\u{1f}")
}

/// How often each row is in one list and not in the other.
fn only_in(a: &[Vec<Value>], b: &[Vec<Value>]) -> usize {
    let mut left = std::collections::HashMap::<String, i64>::new();
    b.iter().for_each(|r| *left.entry(row(r)).or_default() += 1);
    a.iter()
        .filter(|r| {
            let n = left.entry(row(r)).or_default();
            *n -= 1;
            *n < 0
        })
        .count()
}

impl SavedResult {
    fn sum(&self) -> Result<String> {
        let plain = SavedResult { digest: String::new(), approved_by: None, approved_at: None, ..self.clone() };
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(&plain)?)))
    }
}

/// A saved result beside what its own definitions and data give now.
#[derive(Debug, Serialize)]
pub struct Reproduced {
    pub same: bool,
    pub revision: u64,
    /// Sources that could not be read as they were: they were read as they are.
    pub not_held: Vec<String>,
    pub gone: usize,
    pub new: usize,
    pub now: QueryResult,
}

/// The table of an uploaded file that a statement read, and its version.
fn uploaded_version(a: &Asked) -> Option<(String, u64)> {
    let v = a.data_version.as_deref()?.strip_prefix("delta:")?.parse().ok()?;
    // "scan orders columns=…", or "scan orders VERSION AS OF 2 columns=…".
    let name = a.statement.strip_prefix("scan ")?.split(' ').next()?;
    Some((name.rsplit('.').next().unwrap_or(name).trim_matches('"').to_string(), v))
}

/// What the approval of a saved result is recorded under.
fn approval_of(id: &str) -> String {
    format!("result:{id}")
}

/// Each saved result is a document below this.
const RESULTS: &str = "results/";

impl App {
    fn record_result_approval(&self, r: &SavedResult) -> Result<()> {
        let (subject, id) = (self.ks.iris.node(&format!("result/{}", r.id)).into_string(), approval_of(&r.id));
        let decision = Decision {
            proposal: &id,
            approved: true,
            by: r.approved_by.as_deref().unwrap_or_default(),
            title: &r.title,
            subject: &subject,
            object: "",
            proposed_by: &r.saved_by,
            note: None,
            digest: r.digest.clone(),
            added: &[],
            removed: &[],
            at: r.approved_at.as_deref(),
        };
        self.ks.ledger.decide(&self.ks.iris, &[decision])?;
        Ok(())
    }

    /// The versions of uploaded tables that an approved result was calculated from, as
    /// (source, table, version). They are not deleted, whatever the source is set to keep.
    pub(crate) fn pinned_versions(&self) -> Result<BTreeSet<(String, String, u64)>> {
        let mut pinned = BTreeSet::new();
        for name in self.ks.state.names(RESULTS)? {
            let Some(r) = self.ks.state.read::<Option<SavedResult>>(&name)? else { continue };
            if !self.ks.ledger.decision(&self.ks.iris, &approval_of(&r.id)).is_some_and(|d| d.approved) {
                continue;
            }
            for a in r.asked {
                if let Some((table, v)) = uploaded_version(&a) {
                    pinned.insert((a.source.clone(), table, v));
                }
            }
        }
        Ok(pinned)
    }

    fn result_name(&self, id: &str) -> Result<String> {
        let id = uuid::Uuid::parse_str(id).map_err(|_| anyhow!("there is no saved result {id}"))?;
        self.ks.data_dir().context("saving results needs a data directory")?;
        Ok(format!("{RESULTS}{id}.json"))
    }

    fn metrics_in(&self, sql: &str) -> Vec<Definition> {
        let sql = sql.to_lowercase();
        let mut all: Vec<Definition> = self.metrics().into_iter().filter_map(|p| p.metric).map(|m| Definition { name: m.name, sql: m.sql }).collect();
        all.retain(|m| {
            sql.match_indices("metric").any(|(i, _)| {
                sql[i + 6..].trim_start().strip_prefix('(').is_some_and(|r| {
                    r.trim_start().trim_start_matches(['"', '\'']).strip_prefix(&m.name.to_lowercase()).is_some_and(|r| r.trim_start_matches(['"', '\'']).trim_start().starts_with(')'))
                })
            })
        });
        all
    }

    async fn whole_answer(engine: &HybridEngine, sql: &str, params: &Params) -> Result<QueryResult> {
        let r = engine.sql(sql, params, MOST, false).await?;
        if r.truncated {
            bail!("this result has more than {MOST} rows. Save a sum or a part of it");
        }
        Ok(r)
    }

    /// Runs a query and keeps the answer.
    pub async fn save_result(self: &Arc<Self>, title: &str, note: &str, sql: &str, params: &Params, given: Value, who: &str, sees: Sees) -> Result<SavedResult> {
        let title = title.trim();
        if title.is_empty() || title.len() > 200 {
            bail!("a saved result needs a title of at most 200 characters");
        }
        // Others may see it if they could have asked the same: the least right that gives these columns.
        let mine = self.engine_for(sees).check(sql, params).await?;
        let mut least = sees;
        if sees != Sees::Open && self.engine_for(Sees::Open).check(sql, params).await.is_ok_and(|c| c == mine) {
            least = Sees::Open;
        }
        let r = Self::whole_answer(&self.engine_for(least).asked_by(who), sql, params).await?;
        let mut saved = SavedResult {
            id: uuid::Uuid::now_v7().to_string(),
            title: title.into(),
            note: note.trim().into(),
            sql: sql.into(),
            params: given,
            revision: r.revision,
            metrics: self.metrics_in(sql),
            asked: r.source_calls.into_iter().map(|c| Asked { source: c.source, statement: c.statement, rows: c.rows, data_version: c.data_version }).collect(),
            columns: r.columns,
            types: r.types,
            row_count: r.rows.len(),
            rows: r.rows,
            saved_by: who.into(),
            saved_at: now(),
            level: level(least),
            digest: String::new(),
            receipt: Some((*r.receipt).clone()),
            approved_by: None,
            approved_at: None,
        };
        if self.ks.head() != saved.revision {
            bail!("something was published while the query ran; save it again");
        }
        saved.digest = saved.sum()?;
        self.write_result(&saved)?;
        self.log("result", format!("{who} saved the result \"{title}\" at revision {}", saved.revision));
        Ok(saved)
    }

    fn write_result(&self, r: &SavedResult) -> Result<()> {
        self.ks.state.write(&self.result_name(&r.id)?, r)
    }

    pub fn result(&self, id: &str, sees: Sees) -> Result<SavedResult> {
        let gone = || anyhow!("there is no saved result {id}");
        let r: SavedResult = self.ks.state.read::<Option<SavedResult>>(&self.result_name(id)?)?.ok_or_else(gone)?;
        if r.level > level(sees) {
            return Err(gone());
        }
        if r.sum()? != r.digest {
            bail!("the saved result \"{}\" was changed outside of Invariant and does not count any more", r.title);
        }
        let mut r = r;
        // An approval counts only with its record.
        if r.approved_by.is_some() && !self.ks.ledger.decision(&self.ks.iris, &approval_of(&r.id)).is_some_and(|d| d.approved && d.digest == r.digest && Some(&d.by) == r.approved_by.as_ref()) {
            (r.approved_by, r.approved_at) = (None, None);
        }
        Ok(r)
    }

    /// The same for somebody who asks. A column in it may have been protected since: whoever cannot
    /// ask the query any more, although it still works, does not get the rows either.
    pub async fn result_for(&self, id: &str, params: impl Fn(&Value) -> Result<Params>, sees: Sees) -> Result<SavedResult> {
        let r = self.result(id, sees)?;
        if sees != Sees::All {
            let params = params(&r.params)?;
            if let Ok(all) = self.engine_for(Sees::All).check(&r.sql, &params).await
                && self.engine_for(sees).check(&r.sql, &params).await.ok() != Some(all)
            {
                bail!("there is no saved result {id}");
            }
        }
        Ok(r)
    }

    /// The saved results without their rows, the newest first.
    pub fn results(&self, sees: Sees) -> Vec<SavedResult> {
        let names = self.ks.state.names(RESULTS).unwrap_or_default();
        let mut all: Vec<SavedResult> = names.iter().filter_map(|n| self.ks.state.read::<Option<SavedResult>>(n).ok().flatten()).collect();
        all.retain(|r| r.level <= level(sees));
        all.iter_mut().for_each(|r| r.rows.clear());
        all.sort_by(|a, b| b.id.cmp(&a.id));
        all
    }

    /// Somebody vouches for a result: whoever owns the metrics in it.
    pub fn approve_result(&self, id: &str, who: &str, sees: Sees) -> Result<SavedResult> {
        let mut r = self.result(id, sees)?;
        if let Some(by) = &r.approved_by {
            bail!("{by} approved this already");
        }
        self.may_vouch_for(&r.metrics.iter().map(|m| m.name.clone()).collect::<Vec<_>>())?;
        (r.approved_by, r.approved_at) = (Some(who.into()), Some(now()));
        self.record_result_approval(&r)?;
        self.write_result(&r)?;
        self.log("result", format!("{who} approved the result \"{}\"", r.title));
        Ok(r)
    }

    pub fn remove_result(&self, id: &str, who: &str) -> Result<()> {
        let r = self.result(id, Sees::All)?;
        self.ks.state.remove(&self.result_name(id)?)?;
        self.log("result", format!("{who} deleted the result \"{}\"", r.title));
        Ok(())
    }

    /// Calculates a saved result again from the definitions and the data it came from, as far as
    /// the sources keep them. Says what could not be held to that moment.
    pub async fn reproduce_result(&self, id: &str, params: impl Fn(&Value) -> Result<Params>, sees: Sees) -> Result<Reproduced> {
        let then = self.result_for(id, &params, sees).await?;
        let record = then.receipt.as_ref().ok_or_else(|| anyhow!("\"{}\" was saved before results had a record of what they were calculated from", then.title))?;
        let (mut versions, mut not_held) = (vec![], BTreeSet::new());
        for a in &then.asked {
            match uploaded_version(a) {
                Some((table, v)) => versions.push((a.source.clone(), table, v)),
                None => {
                    not_held.insert(a.source.clone());
                }
            }
        }
        let least = least_for(then.level);
        let engine = self.engine_for(least).as_it_was(record.revision, versions)?;
        let now = Self::whole_answer(&engine, &then.sql, &params(&then.params)?).await?;
        let (gone, new) = (only_in(&then.rows, &now.rows), only_in(&now.rows, &then.rows));
        Ok(Reproduced { same: gone == 0 && new == 0 && then.columns == now.columns, revision: record.revision, not_held: not_held.into_iter().collect(), gone, new, now })
    }

    /// Asks the same again and says what is different.
    pub async fn compare_result(&self, id: &str, params: impl Fn(&Value) -> Result<Params>, sees: Sees) -> Result<Compared> {
        let then = self.result_for(id, &params, sees).await?;
        let least = least_for(then.level);
        let now = Self::whole_answer(&self.engine_for(least), &then.sql, &params(&then.params)?).await?;
        let today = self.metrics_in(&then.sql);
        let redefined: Vec<String> = then.metrics.iter().filter(|m| !today.contains(m)).map(|m| m.name.clone()).collect();
        let (gone, new) = (only_in(&then.rows, &now.rows), only_in(&now.rows, &then.rows));
        Ok(Compared { same: gone == 0 && new == 0 && then.columns == now.columns, revision: now.revision, redefined, gone, new, now })
    }
}
