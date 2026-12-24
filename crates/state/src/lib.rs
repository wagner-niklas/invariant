//! What the app keeps beside the graph, in one SQLite database: connected sources, the review
//! queue, settings and whatever was found out. Each is a named document.
//!
//! - **A change is all or nothing.** A crash leaves what was there before or what was written.
//! - **The layout has a version**, in `PRAGMA user_version`. An older database is upgraded step by
//!   step, after a copy of it was made. A newer one is refused and left as it is.
//!
//! The revision log, the graph, the ledger, uploaded files and the audit log are not here. Users
//! are in `invariant-auth`, which can also keep them in PostgreSQL.

use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::Path;

pub const DATABASE: &str = "state.db";

/// What each version added. A step that was released is not changed any more: add one.
const STEPS: [&str; 1] = ["CREATE TABLE documents (name TEXT PRIMARY KEY, body BLOB NOT NULL, changed TEXT NOT NULL) STRICT"];

/// The version of the layout that this build writes.
pub const VERSION: u32 = STEPS.len() as u32;

pub struct State {
    db: Mutex<Connection>,
}

impl State {
    /// The state of a data folder, upgraded if an earlier version wrote it.
    pub fn open(dir: &Path) -> Result<State> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(DATABASE);
        // It holds credentials: for its owner only, from the first byte. SQLite gives its
        // journal the same rights.
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&path).with_context(|| format!("opening {}", path.display()))?;
        let db = Connection::open(&path)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        // A change that was reported as stored survives a power cut.
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        // What was replaced, a password before it was encrypted, is not left in the file.
        db.pragma_update(None, "secure_delete", "ON")?;
        State::upgraded(db, Some(&path))
    }

    /// For a server that keeps everything in memory.
    pub fn in_memory() -> Result<State> {
        State::upgraded(Connection::open_in_memory()?, None)
    }

    fn upgraded(mut db: Connection, path: Option<&Path>) -> Result<State> {
        let found: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if found > VERSION {
            bail!("the data was written by a newer version of Invariant (layout {found}, this one knows {VERSION}). Start that version again");
        }
        if found < VERSION {
            if let Some(path) = path.filter(|_| found > 0) {
                let copy = path.with_extension(format!("db.before-{VERSION}"));
                if !copy.exists() {
                    db.execute("VACUUM INTO ?1", params![copy.to_string_lossy()])?;
                    tracing::info!("Kept a copy of the data before the upgrade as {}", copy.display());
                }
            }
            let change = db.transaction()?;
            for step in &STEPS[found as usize..] {
                change.execute_batch(step)?;
            }
            change.pragma_update(None, "user_version", VERSION)?;
            change.commit()?;
        }
        Ok(State { db: Mutex::new(db) })
    }

    pub fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.db.lock().query_row("SELECT body FROM documents WHERE name = ?1", [name], |r| r.get(0)).optional()?)
    }

    pub fn put(&self, name: &str, body: &[u8]) -> Result<()> {
        self.db.lock().execute(PUT, params![name, body]).with_context(|| format!("storing {name}"))?;
        Ok(())
    }

    /// Whether there was one.
    pub fn remove(&self, name: &str) -> Result<bool> {
        Ok(self.db.lock().execute("DELETE FROM documents WHERE name = ?1", [name]).with_context(|| format!("removing {name}"))? > 0)
    }

    /// The names that begin like this, in order.
    pub fn names(&self, prefix: &str) -> Result<Vec<String>> {
        let db = self.db.lock();
        let mut statement = db.prepare_cached("SELECT name FROM documents WHERE substr(name, 1, length(?1)) = ?1 ORDER BY name")?;
        let names = statement.query_map([prefix], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(names)
    }

    /// Removes what was replaced from the journal too. For a password that was stored readably
    /// and is encrypted now.
    pub fn forget_replaced(&self) -> Result<()> {
        self.db.lock().query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    /// A document read as JSON, or the empty value when there is none.
    pub fn read<T: Default + DeserializeOwned>(&self, name: &str) -> Result<T> {
        match self.get(name)? {
            Some(body) => serde_json::from_slice(&body).with_context(|| format!("reading {name}")),
            None => Ok(T::default()),
        }
    }

    pub fn write<T: Serialize + ?Sized>(&self, name: &str, value: &T) -> Result<()> {
        self.put(name, &serde_json::to_vec(value)?)
    }
}

const PUT: &str =
    "INSERT INTO documents (name, body, changed) VALUES (?1, ?2, strftime('%Y-%m-%dT%H:%M:%SZ', 'now')) ON CONFLICT (name) DO UPDATE SET body = excluded.body, changed = excluded.changed";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(dir.path()).unwrap();
        assert_eq!(state.read::<Vec<u32>>("a.json").unwrap(), Vec::<u32>::new());
        state.write("a.json", &[1, 2]).unwrap();
        state.write("results/b.json", &3).unwrap();
        state.write("results/a.json", &4).unwrap();
        drop(state);
        let state = State::open(dir.path()).unwrap();
        assert_eq!(state.read::<Vec<u32>>("a.json").unwrap(), [1, 2]);
        assert_eq!(state.names("results/").unwrap(), ["results/a.json", "results/b.json"]);
        assert!(state.remove("results/a.json").unwrap() && !state.remove("results/a.json").unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_reads_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(dir.path()).unwrap();
        state.write("secrets.json", "x").unwrap();
        for file in std::fs::read_dir(dir.path()).unwrap() {
            let file = file.unwrap();
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0, "{:?}", file.file_name());
        }
    }

    #[test]
    fn data_of_a_newer_version_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        drop(State::open(dir.path()).unwrap());
        Connection::open(dir.path().join(DATABASE)).unwrap().pragma_update(None, "user_version", VERSION + 1).unwrap();
        let refused = State::open(dir.path()).err().unwrap().to_string();
        assert!(refused.contains("newer version"), "{refused}");
    }
}
