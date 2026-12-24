//! What an archive of everything has from the app: its reviews, sources and uploaded files.

use crate::app::App;
use anyhow::{Result, anyhow};
use invariant_query::sources::SourceConfig;
use invariant_semantic::archive::{STATE, STATES, Writer};
use invariant_semantic::model::SourceKind;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Seek;
use std::path::Path;
use std::sync::Arc;

const LEFT_OUT: [&str; 3] = ["Credentials of sources", "Accounts, passwords and access tokens", "Settings and keys of AI models"];

/// An address without a name and password in it.
fn without_login(value: &str) -> String {
    let Some((scheme, rest)) = value.split_once("://") else { return value.into() };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    match rest[..end].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => value.into(),
    }
}

fn folder(to: &mut Writer<File>, dir: &Path, name: &str) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(()) };
    for e in entries {
        let e = e?;
        let file = e.file_name().to_string_lossy().into_owned();
        // Half of an upload, or of a change that is being written.
        if file.starts_with('.') || file.ends_with(".tmp") {
            continue;
        }
        let name = format!("{name}/{file}");
        if e.file_type()?.is_dir() { folder(to, &e.path(), &name)? } else { to.file(&name, &e.path())? }
    }
    Ok(())
}

impl App {
    /// Everything this server knows, as a file that is gone when it is closed, and its revision.
    pub async fn archive(self: &Arc<Self>) -> Result<(File, u64)> {
        let uploads = invariant_query::uploads::unchanged().await;
        let app = self.clone();
        tokio::task::spawn_blocking(move || {
            let _uploads = uploads;
            app.write_archive()
        })
        .await?
    }

    fn write_archive(&self) -> Result<(File, u64)> {
        let dir = self.data_dir().ok_or_else(|| anyhow!("an archive needs a data directory; this server keeps everything in memory"))?;
        let mut to = Writer::new(tempfile::tempfile_in(dir)?);
        let (statements, revisions) = {
            // Nothing is published meanwhile, so that knowledge, reviews and sources fit together.
            let view = self.ks.read();
            // The sources follow without their logins.
            for name in STATE.into_iter().filter(|n| *n != "sources.json") {
                if let Some(bytes) = self.ks.state.get(name)? {
                    to.bytes(name, &bytes)?;
                }
            }
            for prefix in STATES {
                for name in self.ks.state.names(prefix)? {
                    if let Some(bytes) = self.ks.state.get(&name)? {
                        to.bytes(&name, &bytes)?;
                    }
                }
            }
            (to.dataset(&self.ks, view.store)?, self.ks.revisions())
        };
        let configs: Vec<SourceConfig> = self
            .source_configs()
            .into_iter()
            .map(|mut c| {
                c.settings.values_mut().for_each(|v| *v = without_login(v));
                c
            })
            .collect();
        to.bytes("sources.json", &serde_json::to_vec_pretty(&configs)?)?;
        to.log(&self.ks, &revisions, statements)?;
        to.ledger(&self.ks)?;
        folder(&mut to, &dir.join("uploads"), "uploads")?;
        let storage = self.storage();
        if storage.is_remote() {
            // As if they were on this machine: whoever restores this need not have the bucket.
            let wait = tokio::runtime::Handle::current();
            for c in configs.iter().filter(|c| c.kind == SourceKind::Csv) {
                for name in wait.block_on(storage.below(&c.id))? {
                    let copy = tempfile::NamedTempFile::new_in(dir)?;
                    wait.block_on(storage.fetch(&name, copy.path()))?;
                    to.file(&format!("uploads/{name}"), copy.path())?;
                }
            }
        }
        let credentials: BTreeMap<String, Vec<String>> = self.source_status().into_iter().filter(|s| !s.secrets_set.is_empty()).map(|s| (s.config.id, s.secrets_set)).collect();
        let head = revisions.last().map_or(0, |m| m.number);
        let mut file = to.finish(&self.ks, head, statements, credentials, &LEFT_OUT)?;
        file.rewind()?;
        Ok((file, head))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn addresses_lose_their_login() {
        for (from, to) in
            [("https://ana:p@ss@x.org/a@b", "https://x.org/a@b"), ("https://x.org/a@b", "https://x.org/a@b"), ("db.local", "db.local"), ("postgres://u:p@h:5432?x=1", "postgres://h:5432?x=1")]
        {
            assert_eq!(super::without_login(from), to);
        }
    }
}
