//! What every result comes with: which definitions and which data it was calculated from, who
//! asked, when, and what was sent to the sources.
//!
//! There is one record for this. The answer carries it (so it can be explained), an answer used
//! again names the record of the run that read the sources, a saved result keeps it, and the audit
//! log is a list of them. Calculating an old number again starts from it too.

use crate::sources::SourceCall;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};

/// A definition or mapping that took part, and its version in the ledger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    pub iri: String,
    /// The named graph of that version. Nothing if it was never versioned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// One statement that was sent to a source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    pub source: String,
    pub statement: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<String>,
    /// Left out where it is not measured: a file is scanned as part of the query here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<usize>,
    /// The version or snapshot of the data that was read, where the source names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_version: Option<String>,
    /// With whose rights it ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

impl From<&SourceCall> for Sent {
    fn from(c: &SourceCall) -> Sent {
        Sent {
            source: c.source.clone(),
            statement: c.statement.clone(),
            params: c.params.clone(),
            rows: (c.millis > 0.0).then_some(c.rows),
            data_version: c.data_version.clone(),
            account: c.account.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub id: String,
    /// Who asked. Nothing for what the server asks for itself, which is not in the audit log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    pub at: DateTime<Utc>,
    /// `sql` or `sparql`.
    pub language: String,
    /// As it was asked.
    pub query: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<(String, String)>,
    /// The revision of the definitions.
    pub revision: u64,
    /// The metrics, views and source mappings that took part.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub definitions: Vec<Used>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sent: Vec<Sent>,
    /// The record of the run that read the sources, for an answer that was used again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_from: Option<String>,
    pub rows: usize,
    /// Why there was no answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

tokio::task_local! {
    static ASKER: String;
}

/// Does something a user asked for: whatever is queried for it, by any part of the server, is
/// recorded as theirs.
pub async fn for_user<T>(user: String, work: impl Future<Output = T>) -> T {
    ASKER.scope(user, work).await
}

pub(crate) fn asker() -> Option<String> {
    ASKER.try_with(Clone::clone).ok()
}

/// How many receipts are kept at hand.
const RECENT: usize = 1000;

/// The receipts of everything that was asked. In a data directory they are one line each in
/// `audit.jsonl`, which is only ever added to.
#[derive(Default)]
pub struct Audit {
    file: Option<PathBuf>,
    recent: Mutex<VecDeque<Receipt>>,
}

impl Audit {
    pub fn new(file: Option<PathBuf>) -> Audit {
        Audit { file, recent: Mutex::default() }
    }

    pub fn record(&self, receipt: &Receipt) {
        let mut recent = self.recent.lock();
        if let Some(file) = &self.file
            && let Err(e) = append(file, receipt)
        {
            tracing::error!("the audit log cannot be written: {e:#}");
        }
        recent.push_back(receipt.clone());
        if recent.len() > RECENT {
            recent.pop_front();
        }
    }

    /// The newest first.
    pub fn recent(&self, most: usize) -> Vec<Receipt> {
        self.recent.lock().iter().rev().take(most).cloned().collect()
    }

    /// One receipt, however old it is.
    pub fn find(&self, id: &str) -> Option<Receipt> {
        if let Some(r) = self.recent.lock().iter().find(|r| r.id == id) {
            return Some(r.clone());
        }
        let text = std::fs::read_to_string(self.file.as_ref()?).ok()?;
        text.lines().rev().filter(|l| l.contains(id)).filter_map(|l| serde_json::from_str::<Receipt>(l).ok()).find(|r| r.id == id)
    }
}

fn append(file: &Path, receipt: &Receipt) -> anyhow::Result<()> {
    let mut line = serde_json::to_vec(receipt)?;
    line.push(b'\n');
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    // Questions can name people.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(file)?.write_all(&line)?;
    Ok(())
}
