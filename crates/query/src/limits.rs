//! What this server may use, in one place.
//!
//! Nothing here counts rows, columns or tables: how much of them fits depends on the machine, and
//! a number chosen beforehand is too small for one and too large for another. What has an end is
//! the memory, and the time somebody wants to wait. All of it is set for the whole server, through
//! variables of its environment; without them the server decides by the machine it runs on.
//!
//! | Variable | Without it |
//! | --- | --- |
//! | `INVARIANT_MEMORY_MB` | Half of the memory of the machine, or of its container |
//! | `INVARIANT_QUERY_SECONDS` | A query runs until it is done or nobody waits for it any more |
//! | `INVARIANT_LOOK_SECONDS` | Reading one table to find relationships ends after 30 seconds |
//! | `INVARIANT_CACHE_MB` | A sixteenth of the memory above, for answers that are asked again |
//! | `INVARIANT_UPLOAD_MB` | A file is as large as the disk allows |
//! | `INVARIANT_STORAGE_MB` | All uploaded files together take what the disk or bucket allows |
//!
//! What a source that is paid by use may be asked is set at the source, see [`crate::meter`].

use anyhow::{Result, anyhow, bail};
use datafusion::execution::memory_pool::{FairSpillPool, MemoryConsumer, MemoryReservation};
use datafusion::execution::runtime_env::{RuntimeEnv, RuntimeEnvBuilder};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const MB: usize = 1 << 20;

/// A whole number of the environment. One that cannot be read is said once and does not count.
fn set(name: &str) -> Option<usize> {
    let v = std::env::var(name).ok().filter(|v| !v.trim().is_empty())?;
    match v.trim().parse() {
        Ok(n) if n > 0 => Some(n),
        _ => {
            tracing::warn!("{name} is not a whole number above 0 and is not used: {v}");
            None
        }
    }
}

/// The memory of this machine, or what its container leaves of it.
fn of_machine() -> Option<usize> {
    // SAFETY: both only read a number.
    #[cfg(unix)]
    let all = unsafe {
        let (pages, size) = (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE));
        (pages > 0 && size > 0).then(|| pages as usize * size as usize)
    };
    #[cfg(not(unix))]
    let all: Option<usize> = None;
    let container = ["/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory/memory.limit_in_bytes"].iter().find_map(|p| std::fs::read_to_string(p).ok()?.trim().parse::<usize>().ok());
    all.into_iter().chain(container).min()
}

/// The memory all queries may use together.
pub fn memory() -> usize {
    static MEMORY: OnceLock<usize> = OnceLock::new();
    *MEMORY.get_or_init(|| set("INVARIANT_MEMORY_MB").map_or_else(|| of_machine().map_or(2048 * MB, |m| (m / 2).max(256 * MB)), |m| m.saturating_mul(MB)))
}

/// What the answers may take that are kept for a while. 0 switches that off.
pub fn cache() -> usize {
    static CACHE: OnceLock<usize> = OnceLock::new();
    *CACHE.get_or_init(|| if std::env::var("INVARIANT_CACHE_MB").is_ok_and(|v| v.trim() == "0") { 0 } else { set("INVARIANT_CACHE_MB").map_or(memory() / 16, |m| m.saturating_mul(MB)) })
}

/// The longest one query may take, if somebody set it.
pub fn query() -> Option<Duration> {
    static QUERY: OnceLock<Option<Duration>> = OnceLock::new();
    *QUERY.get_or_init(|| set("INVARIANT_QUERY_SECONDS").map(|s| Duration::from_secs(s as u64)))
}

/// The longest one table may take that is read to find out what belongs together. The sources stop
/// by then themselves, so nothing goes on that nobody waits for.
pub fn look() -> Duration {
    static LOOK: OnceLock<Duration> = OnceLock::new();
    *LOOK.get_or_init(|| Duration::from_secs(set("INVARIANT_LOOK_SECONDS").unwrap_or(30) as u64))
}

/// How many different values of one column are read at most, where all of them are needed: as many
/// as fit, with room for the others that work at the same time.
pub fn values() -> i64 {
    (memory() / 1024) as i64
}

/// Said of a table that was not read to its end.
pub const PART: &str = "The rest did not fit into the memory this server may use (INVARIANT_MEMORY_MB) and was not read";

/// The largest file that may be uploaded, if somebody set it.
pub fn upload() -> Option<usize> {
    static UPLOAD: OnceLock<Option<usize>> = OnceLock::new();
    *UPLOAD.get_or_init(|| set("INVARIANT_UPLOAD_MB").map(|m| m.saturating_mul(MB)))
}

/// What all uploaded files may take together, with their earlier versions, if somebody set it.
pub fn storage() -> Option<u64> {
    static STORAGE: OnceLock<Option<u64>> = OnceLock::new();
    *STORAGE.get_or_init(|| set("INVARIANT_STORAGE_MB").map(|m| m.saturating_mul(MB) as u64))
}

/// The largest file that is read as a whole, such as a document or an RDF file.
pub fn body() -> usize {
    upload().unwrap_or(memory() / 4)
}

/// Refuses a file that is larger than an administrator allows.
pub fn check_upload(bytes: usize) -> Result<()> {
    match upload() {
        Some(most) if bytes > most => bail!("files are limited to {} MB on this server (INVARIANT_UPLOAD_MB)", most / MB),
        _ => Ok(()),
    }
}

/// The memory of the queries of one engine. Sorting and grouping go on on the disk when it is
/// used up; an answer that has to be in memory as a whole ends with an error that says so.
#[derive(Clone)]
pub struct Memory {
    runtime: Arc<RuntimeEnv>,
    size: usize,
}

impl Memory {
    pub fn new(size: usize) -> Memory {
        let runtime = RuntimeEnvBuilder::new().with_memory_pool(Arc::new(FairSpillPool::new(size))).build_arc();
        Memory {
            runtime: runtime.unwrap_or_else(|e| {
                tracing::warn!("queries are not limited in memory: {e}");
                Default::default()
            }),
            size,
        }
    }
    pub fn runtime(&self) -> Arc<RuntimeEnv> {
        self.runtime.clone()
    }
    /// Counts what an answer holds, until it is dropped.
    pub fn hold(&self, what: &str) -> Held {
        Held { all: MemoryConsumer::new(what).register(&self.runtime.memory_pool), size: self.size }
    }
    /// The same error for whatever ran out of memory.
    pub fn over(&self) -> anyhow::Error {
        anyhow!(
            "this needs more memory than the {} MB that all queries of this server may use together. Add a condition, name fewer columns, or let the source count and sum with GROUP BY. An administrator can allow more with INVARIANT_MEMORY_MB",
            self.size / MB
        )
    }
}

pub struct Held {
    all: MemoryReservation,
    size: usize,
}

impl Held {
    /// Whether so many bytes more still fit.
    pub fn more(&mut self, bytes: usize) -> bool {
        self.all.try_grow(bytes).is_ok()
    }
    pub fn size(&self) -> usize {
        self.size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_counted_and_given_back() {
        assert!(memory() >= 256 * MB);
        let m = Memory::new(10 * MB);
        let mut a = m.hold("a");
        assert!(a.more(6 * MB) && !a.more(6 * MB));
        let mut b = m.hold("b");
        assert!(!b.more(6 * MB), "all queries share it");
        drop(a);
        assert!(b.more(6 * MB));
        assert!(m.over().to_string().contains("10 MB"));
    }
}
