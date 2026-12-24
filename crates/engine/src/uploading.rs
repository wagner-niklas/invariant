//! What the app does with uploaded files: adding, replacing, listing and removing them.

use crate::app::App;
use anyhow::{Context, Result, anyhow, bail};
use chrono::DateTime;
use invariant_core::vocab::TableRef;
use invariant_core::when::When;
use invariant_query::delta;
use invariant_query::sources::SourceConfig;
use invariant_query::sources::SourceStatus;
use invariant_query::storage::Storage;
use invariant_query::uploads::{CHANGES, Changes, Keep, ORIGINALS, SCHEMA, StoredFile, Taken, UploadRequest, UploadResult, Used, manifest, now, save_manifest, table_name, take};
use invariant_semantic::model::SourceKind;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl App {
    /// Where the files of a source are kept.
    pub(crate) fn uploads_dir(&self, source: &str) -> Result<PathBuf> {
        // On disks that ignore case, two sources would share a folder.
        if source.is_empty() || !source.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
            bail!("the id of a source for uploaded files uses only lowercase letters, digits and underscores");
        }
        Ok(self.ks.state_path("uploads").ok_or_else(|| anyhow!("uploading files needs a data directory"))?.join(source))
    }

    fn csv_source(&self, id: &str) -> Result<SourceConfig> {
        let c = self.source_configs().into_iter().find(|c| c.id == id).ok_or_else(|| anyhow!("unknown source {id}"))?;
        if c.kind != SourceKind::Csv {
            bail!("{} is not a source for uploaded files", c.title);
        }
        Ok(c)
    }

    pub fn uploaded_files(&self, source: &str) -> Result<BTreeMap<String, StoredFile>> {
        self.csv_source(source)?;
        manifest(&self.uploads_dir(source)?)
    }

    /// An empty file for what is being uploaded. It is deleted when it is dropped.
    pub fn incoming(&self, source: &str) -> Result<tempfile::NamedTempFile> {
        self.csv_source(source)?;
        let root = self.uploads_dir(source)?;
        std::fs::create_dir_all(&root)?;
        // Left behind by a server that was stopped meanwhile.
        for f in std::fs::read_dir(&root)?.flatten().filter(|f| f.file_name().to_string_lossy().starts_with(".incoming-")) {
            if f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d.as_secs() > 86_400)) {
                let _ = std::fs::remove_file(f.path());
            }
        }
        Ok(tempfile::Builder::new().prefix(".incoming-").tempfile_in(root)?)
    }

    /// The file as it was uploaded, a piece at a time, and its name.
    pub async fn original_file(&self, source: &str, table: &str, version: Option<u64>) -> Result<(impl futures::Stream<Item = std::io::Result<Vec<u8>>> + Send + 'static + use<>, String)> {
        let file = self.uploaded_files(source)?.remove(table).ok_or_else(|| anyhow!("there is no uploaded table {table}"))?;
        let file = file.at(table, version.map(When::Version))?;
        let original = file.original.as_ref().context("this file was uploaded before originals were kept; upload it again to keep it")?;
        Ok((self.storage().read(&format!("{source}/{original}")).await?, file.name.clone()))
    }

    /// What the uploads of all sources take.
    pub fn uploads_used(&self) -> Result<Used> {
        let mut bytes = 0;
        for c in self.source_configs().iter().filter(|c| c.kind == SourceKind::Csv) {
            bytes += manifest(&self.uploads_dir(&c.id)?)?.values().map(StoredFile::size).sum::<u64>();
        }
        Ok(Used { bytes, limit: invariant_query::limits::storage() })
    }

    fn check_space(&self, more: u64, limit: Option<u64>) -> Result<()> {
        let Some(limit) = limit else { return Ok(()) };
        let used = self.uploads_used()?.bytes;
        if used + more > limit {
            let mb = |n: u64| n.div_ceil(1 << 20);
            bail!(
                "uploaded files may take {} MB on this server (INVARIANT_STORAGE_MB). They take {} MB, and this needs {} MB more. Delete a table, or keep earlier versions for a shorter time",
                mb(limit),
                mb(used),
                mb(more)
            );
        }
        Ok(())
    }

    pub async fn upload_csv(self: &Arc<Self>, source: &str, bytes: Vec<u8>, r: UploadRequest<'_>) -> Result<UploadResult> {
        let file = self.incoming(source)?;
        std::fs::write(file.path(), bytes)?;
        self.upload(source, file.path(), r).await
    }

    /// Adds a file as a table, or gives a table a new version.
    pub async fn upload(self: &Arc<Self>, source: &str, from: &Path, r: UploadRequest<'_>) -> Result<UploadResult> {
        self.upload_within(source, from, r, invariant_query::limits::storage()).await
    }

    /// The same with another limit for all files together.
    pub async fn upload_within(self: &Arc<Self>, source: &str, from: &Path, r: UploadRequest<'_>, limit: Option<u64>) -> Result<UploadResult> {
        let _g = CHANGES.lock().await;
        let mut config = self.csv_source(source)?;
        let name = r.name.rsplit(['/', '\\']).next().unwrap_or("").trim().to_string();
        if name.is_empty() || name.len() > 200 {
            bail!("the file needs a name of at most 200 characters");
        }
        let size = std::fs::metadata(from)?.len();
        invariant_query::limits::check_upload(size as usize)?;
        self.check_space(size, limit)?;
        let root = self.uploads_dir(source)?;
        let mut files = manifest(&root)?;
        let free = |t: String| if files.contains_key(&t) { Err(anyhow!("the table {t} exists already. Use Update on that table to give it a new version, or rename the file")) } else { Ok(t) };
        let table = match r.replace {
            Some(t) if files.contains_key(t) => Some(t.to_string()),
            Some(t) => bail!("there is no uploaded table {t}"),
            // The name of a sheet belongs to it, and is not known yet.
            None if r.sheet.is_none() => Some(free(table_name(&name))?),
            None => None,
        };
        let old = table.as_ref().and_then(|t| files.get(t)).cloned();
        let written = self.incoming(source)?;
        let (input, to) = (from.to_path_buf(), written.path().to_path_buf());
        let (sheet, before) = (r.sheet.map(str::to_string), old.as_ref().and_then(|o| o.sheet.clone()));
        let read = tokio::task::spawn_blocking(move || take(&input, &to, sheet.as_deref(), before.as_deref())).await??;
        let (parsed, form, sheet) = match read {
            Taken::Table { parsed, form, sheet } => (parsed, form, sheet),
            Taken::Which(sheets) => return Ok(UploadResult { applied: false, table: table.unwrap_or_default(), file: old, changes: None, status: None, sheets }),
        };
        let table = match table {
            Some(t) => t,
            None => free(table_name(&format!("{} {}.xlsx", name.rsplit_once('.').map_or(name.as_str(), |n| n.0), sheet.as_deref().unwrap_or_default())))?,
        };
        let changes = old.as_ref().map(|o| Changes::between(o, &parsed));
        if changes.as_ref().is_some_and(Changes::breaks) && !r.accept {
            return Ok(UploadResult { applied: false, table, file: old, changes, status: None, sheets: vec![] });
        }
        let stored = std::fs::metadata(written.path())?.len();
        self.check_space(size + stored, limit)?;
        let version = uuid::Uuid::now_v7();
        let mut new = StoredFile {
            file: format!("{table}/part-00000-{version}-c000.snappy.parquet"),
            original: Some(format!("{ORIGINALS}/{table}/{version}.{}", form.ending())),
            name: name.clone(),
            sheet,
            bytes: size,
            stored,
            rows: parsed.rows,
            uploaded_at: now(),
            uploaded_by: r.who.into(),
            columns: parsed.columns,
            delta: None,
            replaced_at: None,
            earlier: vec![],
        };
        if old.is_none() {
            // Left behind by a table of this name whose deletion was cut off.
            self.forget_table(source, &table).await?;
        }
        self.store(source, &table, &mut files, old.as_ref(), &mut new, written.path(), Some(from)).await?;
        let pinned = self.pinned_versions()?;
        let gone = files.get_mut(&table).map(|f| Keep::of(&config).map(|k| k.prune(f, |v| pinned.contains(&(source.to_string(), table.clone(), v))))).transpose()?.unwrap_or_default();
        save_manifest(&root, &files)?;
        self.log("source", format!("{} {} {name} as {source}.{SCHEMA}.{table}", r.who, if old.is_some() { "updated" } else { "uploaded" }));
        let tref = TableRef::new(source, source, SCHEMA, &table);
        let status = if old.is_none() {
            // Someone who uploads a file wants to use it.
            let mut selected = config.selected_tables.take().unwrap_or_else(|| files.keys().filter(|t| **t != table).map(|t| TableRef::new(source, source, SCHEMA, t)).collect());
            if !selected.contains(&tref) {
                selected.push(tref.clone());
            }
            self.set_table_selection(source, selected, None).await?
        } else {
            self.connect(source).await?
        };
        self.drop_files(source, gone).await;
        if old.is_some() {
            // The collected values of its columns come from the version before.
            let prefix = format!("{}/", self.ks.iris.table(&tref).as_str());
            let bound: Vec<String> = self.bound_columns().into_iter().filter(|c| c.starts_with(&prefix)).collect();
            if !bound.is_empty() && status.connected {
                self.extract(Some(&bound)).await?;
            }
        }
        Ok(UploadResult { applied: true, table, file: Some(new), changes, status: Some(status), sheets: vec![] })
    }

    /// Puts the files of a version into the storage, writes it into the log of its table and notes
    /// it. Either all of that happens or nothing. The caller holds [`CHANGES`].
    #[allow(clippy::too_many_arguments)]
    async fn store(&self, source: &str, table: &str, files: &mut BTreeMap<String, StoredFile>, old: Option<&StoredFile>, new: &mut StoredFile, parquet: &Path, original: Option<&Path>) -> Result<()> {
        let storage = self.storage();
        let at = |name: &str| format!("{source}/{name}");
        let in_table = |f: &str| f.rsplit('/').next().unwrap_or(f).to_string();
        let mut done: Vec<String> = vec![];
        let result = async {
            if let (Some(from), Some(to)) = (original, &new.original) {
                done.push(at(to));
                storage.put(&at(to), from).await?;
            }
            done.push(at(&new.file));
            storage.put(&at(&new.file), parquet).await?;
            let millis = DateTime::parse_from_rfc3339(&new.uploaded_at)?.timestamp_millis();
            let (object_store, url) = storage.table(&at(table))?;
            let mut log = match old.and_then(|o| o.delta.clone()) {
                Some(d) => d,
                None => {
                    let mut d = delta::Table::new();
                    d.begin(object_store.clone(), &url, table, &new.columns, millis).await?;
                    done.push(at(&format!("{table}/{}", delta::entry(0))));
                    d
                }
            };
            let note = serde_json::json!({"file": new.name, "sheet": new.sheet, "by": new.uploaded_by, "original": new.original});
            let (name, before) = (in_table(&new.file), old.map(|o| (in_table(&o.file), o)));
            log.next(
                object_store,
                &url,
                table,
                &new.columns,
                before.as_ref().map(|(name, o)| delta::File { name, bytes: o.stored, rows: o.rows }).as_ref(),
                &delta::File { name: &name, bytes: new.stored, rows: new.rows },
                &note,
                millis,
            )
            .await?;
            done.push(at(&format!("{table}/{}", delta::entry(log.version))));
            new.delta = Some(log);
            let mut now = new.clone();
            if let Some(o) = old {
                let mut o = o.clone();
                now.earlier = std::mem::take(&mut o.earlier);
                o.replaced_at = Some(new.uploaded_at.clone());
                now.earlier.insert(0, o);
            }
            files.insert(table.into(), now);
            save_manifest(&self.uploads_dir(source)?, files)
        }
        .await;
        if let Err(e) = result {
            // The entry of the log first: nothing may be named that is not there.
            for f in done.iter().rev() {
                if let Err(e) = storage.delete(f).await {
                    tracing::warn!("{e:#}");
                }
            }
            return Err(e);
        }
        Ok(())
    }

    /// Files that nothing names any more. One that stays costs space and does no harm.
    async fn drop_files(&self, source: &str, files: Vec<StoredFile>) {
        for f in files.iter().flat_map(StoredFile::files) {
            if let Err(e) = self.storage().delete(&format!("{source}/{f}")).await {
                tracing::warn!("{e:#}");
            }
        }
    }

    async fn forget_table(&self, source: &str, table: &str) -> Result<()> {
        for folder in [format!("{source}/{table}"), format!("{source}/{ORIGINALS}/{table}")] {
            self.storage().delete_below(&folder).await?;
        }
        Ok(())
    }

    pub async fn remove_upload(self: &Arc<Self>, source: &str, table: &str, who: &str) -> Result<SourceStatus> {
        let _g = CHANGES.lock().await;
        let config = self.csv_source(source)?;
        let root = self.uploads_dir(source)?;
        let mut files = manifest(&root)?;
        let gone = files.remove(table).ok_or_else(|| anyhow!("there is no uploaded table {table}"))?;
        save_manifest(&root, &files)?;
        self.drop_files(source, vec![gone]).await;
        let rest = self.forget_table(source, table).await;
        self.log("source", format!("{who} deleted {source}.{SCHEMA}.{table}"));
        let left = files.keys().map(|t| TableRef::new(source, source, SCHEMA, t)).filter(|t| config.selects_table(t)).collect();
        let status = self.set_table_selection(source, left, None).await?;
        rest.with_context(|| format!("{table} is no longer a table, but some of its files are still there"))?;
        Ok(status)
    }

    /// Deletes everything that was uploaded into a source.
    pub(crate) async fn forget_uploads(&self, source: &str) -> Result<()> {
        let _g = CHANGES.lock().await;
        let dir = self.uploads_dir(source)?;
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        if self.storage().is_remote() { self.storage().delete_below(source).await } else { Ok(()) }
    }

    /// Deletes the versions that are older than their source keeps them.
    pub async fn forget_versions(&self) -> Result<usize> {
        let _g = CHANGES.lock().await;
        let mut n = 0;
        let pinned = self.pinned_versions()?;
        for c in self.source_configs().into_iter().filter(|c| c.kind == SourceKind::Csv) {
            let (root, keep) = (self.uploads_dir(&c.id)?, Keep::of(&c)?);
            let mut files = manifest(&root)?;
            let gone: Vec<StoredFile> = files.iter_mut().flat_map(|(table, f)| keep.prune(f, |v| pinned.contains(&(c.id.clone(), table.clone(), v)))).collect();
            if !gone.is_empty() {
                n += gone.len();
                save_manifest(&root, &files)?;
                self.log("source", format!("{} earlier versions of {} were deleted: they are older than the source keeps them", gone.len(), c.title));
                self.drop_files(&c.id, gone).await;
            }
        }
        Ok(n)
    }

    /// Brings the files that lie on this machine into the object storage, if there is one now.
    pub(crate) async fn adopt_uploads(&self) -> Result<()> {
        if !self.storage().is_remote() {
            return Ok(());
        }
        let _g = CHANGES.lock().await;
        for c in self.source_configs().into_iter().filter(|c| c.kind == SourceKind::Csv) {
            self.move_uploads(&c.id, &self.uploads_dir(&c.id)?).await?;
        }
        Ok(())
    }

    /// Moves the files of a source from this machine into the object storage.
    async fn move_uploads(&self, source: &str, root: &Path) -> Result<()> {
        if !root.exists() {
            return Ok(());
        }
        let here = Storage::local(root)?;
        let all = here.below("").await?;
        let files: Vec<&String> = all.iter().filter(|f| f.contains('/')).collect();
        // The log comes last: nothing may be named that is not there.
        let (log, rest): (Vec<&String>, Vec<&String>) = files.iter().copied().partition(|f| f.contains("/_delta_log/"));
        for f in rest.into_iter().chain(log) {
            self.storage().put(&format!("{source}/{f}"), &root.join(f)).await?;
        }
        for f in &files {
            here.delete(f).await?;
        }
        if !files.is_empty() {
            self.log("source", format!("The files of {source} are kept in {} now", self.storage().place()))
        }
        Ok(())
    }
}
