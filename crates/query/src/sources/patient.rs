//! A database that restarts, or is out of reach for a moment, is waited for.
//!
//! Reading what columns hold takes many questions one after the other. Without this, each that
//! falls into a restart is missing from what was found. Only whole answers are asked for again:
//! a query of a person fails at once and says why.

use super::*;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) struct Patient<S> {
    source: S,
    /// It answered the last time. One that never did, or stayed away, is not waited for.
    answers: AtomicBool,
    longest: Duration,
    pause: Duration,
}

impl<S: SourceAdapter> Patient<S> {
    pub fn new(source: S) -> Self {
        Patient { source, answers: AtomicBool::new(false), longest: Duration::from_secs(60), pause: Duration::from_secs(1) }
    }

    async fn ask<T, F: Future<Output = Result<T>>>(&self, question: impl Fn() -> F) -> Result<T> {
        let mut answer = question().await;
        // A source that is there has a reason to refuse, which asking again does not change.
        if answer.is_err() && self.answers.load(Ordering::Relaxed) && self.source.ping().await.is_err() {
            if !self.is_back().await {
                self.answers.store(false, Ordering::Relaxed);
                return answer;
            }
            answer = question().await;
        }
        if answer.is_ok() {
            self.answers.store(true, Ordering::Relaxed);
        }
        answer
    }

    async fn is_back(&self) -> bool {
        tracing::info!("{} does not answer any more; waiting for it", self.config().id);
        let since = Instant::now();
        while since.elapsed() < self.longest {
            tokio::time::sleep(self.pause).await;
            // Another question may have given up on it meanwhile.
            if !self.answers.load(Ordering::Relaxed) {
                return false;
            }
            if self.source.ping().await.is_ok() {
                return true;
            }
        }
        false
    }
}

#[async_trait]
impl<S: SourceAdapter> SourceAdapter for Patient<S> {
    fn config(&self) -> &SourceConfig {
        self.source.config()
    }
    async fn discover(&self) -> Result<SourceMeta> {
        let meta = self.source.discover().await?;
        self.answers.store(true, Ordering::Relaxed);
        Ok(meta)
    }
    async fn resume(&self, known: SourceMeta) -> Result<SourceMeta> {
        let meta = self.source.resume(known).await?;
        self.answers.store(true, Ordering::Relaxed);
        Ok(meta)
    }
    async fn remember(&self, known: SourceMeta) {
        self.source.remember(known).await;
    }
    async fn distinct_values(&self, col: &ColumnRef, limit: i64) -> Result<ValueSample> {
        self.ask(|| self.source.distinct_values(col, limit)).await
    }
    async fn pairs(&self, key: &ColumnRef, name: &ColumnRef, limit: i64) -> Result<Option<Pairs>> {
        self.ask(|| self.source.pairs(key, name, limit)).await
    }
    async fn marks(&self, table: &TableRef, columns: &[Pick], look: &Look) -> Result<Option<Seen>> {
        self.ask(|| self.source.marks(table, columns, look)).await
    }
    async fn table_provider(&self, t: &TableRef, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        self.source.table_provider(t, log).await
    }
    async fn table_at(&self, t: &TableRef, when: When, log: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
        self.source.table_at(t, when, log).await
    }
    async fn permissions(&self) -> Result<PermissionReport> {
        self.source.permissions().await
    }
    async fn ping(&self) -> Result<String> {
        self.source.ping().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use std::sync::atomic::AtomicUsize;

    /// Out of reach for so many calls, counted down by each.
    struct Restarting {
        cfg: SourceConfig,
        away: AtomicUsize,
        asked: AtomicUsize,
    }

    impl Restarting {
        fn here(&self) -> Result<()> {
            match self.away.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)) {
                Ok(_) => bail!("connection refused"),
                Err(_) => Ok(()),
            }
        }
    }

    #[async_trait]
    impl SourceAdapter for Restarting {
        fn config(&self) -> &SourceConfig {
            &self.cfg
        }
        async fn discover(&self) -> Result<SourceMeta> {
            bail!("not asked here")
        }
        async fn distinct_values(&self, _: &ColumnRef, _: i64) -> Result<ValueSample> {
            bail!("no such column")
        }
        async fn pairs(&self, _: &ColumnRef, _: &ColumnRef, _: i64) -> Result<Option<Pairs>> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.here().map(|()| None)
        }
        async fn table_provider(&self, _: &TableRef, _: Arc<QueryLog>) -> Result<Arc<dyn TableProvider>> {
            bail!("not asked here")
        }
        async fn permissions(&self) -> Result<PermissionReport> {
            bail!("not asked here")
        }
        async fn ping(&self) -> Result<String> {
            self.here().map(|()| "here".into())
        }
    }

    #[tokio::test]
    async fn a_source_that_restarts_is_waited_for() {
        let cfg: SourceConfig = serde_json::from_value(serde_json::json!({"id": "s", "kind": "postgres", "title": "S", "domain": "s", "settings": {}})).unwrap();
        let s = Patient {
            source: Restarting { cfg, away: AtomicUsize::new(1), asked: AtomicUsize::new(0) },
            answers: AtomicBool::new(false),
            longest: Duration::from_millis(60),
            pause: Duration::from_millis(1),
        };
        let column = ColumnRef { table: TableRef::new("s", "d", "p", "t"), column: "c".into() };
        let asked = || s.source.asked.swap(0, Ordering::SeqCst);

        // It never answered: it may be set up wrong, which waiting does not change.
        assert!(s.pairs(&column, &column, 1).await.is_err());
        assert_eq!(asked(), 1);
        assert!(s.pairs(&column, &column, 1).await.is_ok());

        s.source.away.store(5, Ordering::SeqCst);
        assert!(s.pairs(&column, &column, 1).await.is_ok(), "it came back");
        assert_eq!(asked(), 3);

        // A refusal of a source that is there is passed on.
        assert_eq!(s.distinct_values(&column, 1).await.unwrap_err().to_string(), "no such column");

        // One that stays away is waited for once, not for each question.
        s.source.away.store(usize::MAX, Ordering::SeqCst);
        assert!(s.pairs(&column, &column, 1).await.is_err());
        let since = Instant::now();
        for _ in 0..50 {
            assert!(s.pairs(&column, &column, 1).await.is_err());
        }
        assert!(since.elapsed() < Duration::from_millis(60));
        s.source.away.store(0, Ordering::SeqCst);
        assert!(s.pairs(&column, &column, 1).await.is_ok());
    }
}
