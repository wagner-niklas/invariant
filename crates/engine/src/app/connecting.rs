//! Connecting sources and keeping what is known about their tables.

use super::*;

impl App {
    pub(super) fn save_sources(&self) -> Result<()> {
        self.discovery.tables_changed();
        self.ks.state.write("sources.json", &*self.configs.read())?;
        let secrets = self.secrets.read();
        self.secret_file.save(&*secrets, secrets.values().all(|s| s.values.is_empty()))?;
        drop(secrets);
        self.ks.state.write("source-metadata.json", &*self.metas.read())?;
        Ok(())
    }

    pub fn source_configs(&self) -> Vec<SourceConfig> {
        self.configs.read().clone()
    }

    pub fn sync_history(&self) -> Vec<SyncRecord> {
        self.sync_history.read().iter().rev().cloned().collect()
    }

    /// Chooses the tables of a source, and which of their columns to leave out. `None` keeps the
    /// columns as they are.
    pub async fn set_table_selection(&self, id: &str, tables: Vec<TableRef>, excluded: Option<Vec<ColumnRef>>) -> Result<SourceStatus> {
        if tables.iter().chain(excluded.iter().flatten().map(|c| &c.table)).any(|t| t.source != id) {
            bail!("all selected tables and columns must belong to the source");
        }
        let mut cfg = self.source_configs().into_iter().find(|c| c.id == id).ok_or_else(|| anyhow!("unknown source {id}"))?;
        if let Some(columns) = excluded {
            cfg.excluded_columns = columns;
        }
        cfg.excluded_columns.retain(|c| tables.contains(&c.table));
        cfg.selected_tables = Some(tables);
        if let Some(meta) = self.metas.read().get(id)
            && let Some(t) = meta.tables.iter().find(|t| cfg.selects_table(&t.table) && !t.columns.is_empty() && !t.columns.iter().any(|c| cfg.selects_column(&t.table, &c.name)))
        {
            bail!("choose at least one column of {}, or leave out the table", t.table.sql_name());
        }
        {
            let mut configs = self.configs.write();
            *configs.iter_mut().find(|c| c.id == id).ok_or_else(|| anyhow!("unknown source {id}"))? = cfg;
        }
        *self.documentation.write() = None;
        self.save_sources()?;
        self.log("source", format!("Selection updated for {id}"));
        self.connect_with(id, true).await
    }

    pub fn connecting(&self, id: &str) -> Connecting<'_> {
        *self.connecting.write().entry(id.to_string()).or_default() += 1;
        self.emit("sources");
        Connecting { app: self, id: id.to_string() }
    }

    /// Waits until the source can be asked. Its tables are known from the last time while it is
    /// still being connected, so work that reads them can start too early.
    pub(crate) async fn ready(&self, id: &str) -> Result<()> {
        let title = || self.configs.read().iter().find(|c| c.id == id).map_or(id.to_string(), |c| c.title.clone());
        for _ in 0..600 {
            if self.engine.source(id).is_some() {
                return Ok(());
            }
            if !self.connecting.read().contains_key(id) {
                let st = self.connect_with(id, true).await?;
                return if st.connected { Ok(()) } else { bail!("{} is not connected: {}", title(), st.error.unwrap_or_default()) };
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        bail!("{} is still being connected; try again in a moment", title())
    }

    /// Waits for the sources that a query reads and that are not connected yet, as after a
    /// start. What it reads is told from the names in it.
    pub async fn ready_for(&self, query: &str) -> Result<()> {
        let text = query.to_lowercase();
        let away: Vec<String> = self.configs.read().iter().map(|c| c.id.clone()).filter(|id| self.engine.source(id).is_none()).collect();
        for id in away {
            let named = text.contains(&id.to_lowercase());
            // A view does not say what it reads.
            let reads = named || text.contains("views.") || self.metas.read().get(&id).is_some_and(|m| m.tables.iter().any(|t| text.contains(&t.table.table.to_lowercase())));
            // Another source may have a table of that name.
            if reads
                && let Err(e) = self.ready(&id).await
                && named
            {
                return Err(e);
            }
        }
        Ok(())
    }

    pub fn source_status(&self) -> Vec<SourceStatus> {
        let connecting: HashSet<String> = self.connecting.read().keys().cloned().collect();
        let secrets = self.secrets.read();
        self.configs
            .read()
            .iter()
            .map(|c| {
                let known = self.status.read().get(&c.id).cloned().unwrap_or_else(|| SourceStatus {
                    config: c.clone(),
                    secrets_set: secrets.get(&c.id).map(|s| s.values.keys().cloned().collect()).unwrap_or_default(),
                    connected: false,
                    connecting: false,
                    error: None,
                    tables: 0,
                    columns: 0,
                    discovered_at: None,
                    permissions: None,
                    graph_error: None,
                    today: None,
                });
                SourceStatus { connecting: connecting.contains(&c.id), today: paid(&c.kind).then(|| self.meter.today(c)), ..known }
            })
            .collect()
    }

    pub(super) fn selected_meta(&self, meta: SourceMeta) -> SourceMeta {
        let mut meta = match self.configs.read().iter().find(|c| c.id == meta.id) {
            Some(c) => c.select(meta),
            None => meta,
        };
        self.annotate(&mut meta, true);
        meta
    }

    pub fn source_meta(&self, id: &str) -> Option<SourceMeta> {
        let meta = self.metas.read().get(id).cloned()?;
        Some(self.selected_meta(meta))
    }

    pub fn available_metas(&self) -> Vec<SourceMeta> {
        let mut all: Vec<SourceMeta> = self.metas.read().values().cloned().collect();
        all.iter_mut().for_each(|m| self.annotate(m, false));
        all
    }

    pub fn metas(&self) -> Vec<SourceMeta> {
        let all: Vec<SourceMeta> = self.metas.read().values().cloned().collect();
        all.into_iter().map(|m| self.selected_meta(m)).collect()
    }

    /// The same as the sources describe it, without what people wrote.
    pub(crate) fn selected_as_told(&self) -> Vec<SourceMeta> {
        let all: Vec<SourceMeta> = self.metas.read().values().cloned().collect();
        let configs = self.configs.read();
        all.into_iter()
            .map(|m| match configs.iter().find(|c| c.id == m.id) {
                Some(c) => c.select(m),
                None => m,
            })
            .collect()
    }

    /// These tables as they are selected, without copying the others.
    pub(crate) fn tables_named(&self, wanted: &HashSet<TableRef>) -> HashMap<TableRef, TableMeta> {
        let some: Vec<SourceMeta> = self
            .metas
            .read()
            .values()
            .map(|m| SourceMeta {
                id: m.id.clone(),
                kind: m.kind.clone(),
                title: String::new(),
                description: None,
                lineage: vec![],
                tables: m.tables.iter().filter(|t| wanted.contains(&t.table)).cloned().collect(),
            })
            .collect();
        some.into_iter().flat_map(|m| self.selected_meta(m).tables).map(|t| (t.table.clone(), t)).collect()
    }

    pub async fn upsert_source(self: &Arc<Self>, cfg: SourceConfig, secrets: Option<SourceSecrets>) -> Result<SourceStatus> {
        if cfg.id.is_empty() || !cfg.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            bail!("source id must be letters, digits or underscores");
        }
        invariant_query::meter::check(&cfg)?;
        invariant_query::sources::check_run_as(&cfg)?;
        invariant_query::uploads::Keep::of(&cfg)?;
        // A password is only sent to the server it was entered for.
        let moved = self.configs.read().iter().any(|c| c.id == cfg.id && c.destination() != cfg.destination());
        let entered = secrets.as_ref().is_some_and(|s| s.values.values().any(|v| !v.is_empty()));
        if moved && !entered && self.secrets.read().get(&cfg.id).is_some_and(|s| !s.values.is_empty()) {
            bail!("The address or encryption of this source changed. Enter its password or token again: the stored one is only used for the address it was entered for.");
        }
        self.remember_types()?;
        {
            let mut cs = self.configs.write();
            // Another database under the same name.
            let at = |c: &SourceConfig| {
                let mut s = c.settings.clone();
                invariant_query::meter::SETTINGS.iter().for_each(|k| {
                    s.remove(*k);
                });
                (c.kind.clone(), s)
            };
            if secrets.is_some() || cs.iter().any(|c| c.id == cfg.id && at(c) != at(&cfg)) {
                self.relations.forget(&cfg.id);
            }
            cs.retain(|c| c.id != cfg.id);
            cs.push(cfg.clone());
        }
        if let Some(s) = secrets {
            let mut g = self.secrets.write();
            let e = g.entry(cfg.id.clone()).or_default();
            if moved {
                e.values.clear();
            }
            for (k, v) in s.values {
                if v.is_empty() {
                    e.values.remove(&k);
                } else {
                    e.values.insert(k, v);
                }
            }
        }
        self.save_sources()?;
        self.log("source", format!("Source {} saved", cfg.id));
        if cfg.kind == SourceKind::Csv {
            self.forget_versions().await?;
        }
        self.connect(&cfg.id).await
    }

    pub async fn remove_source(&self, id: &str) -> Result<()> {
        let uploads = self.source_configs().iter().any(|c| c.id == id && c.kind == SourceKind::Csv);
        self.configs.write().retain(|c| c.id != id);
        self.secrets.write().remove(id);
        self.metas.write().remove(id);
        *self.documentation.write() = None;
        self.status.write().remove(id);
        self.relations.forget(id);
        self.engine.unregister(id);
        self.save_sources()?;
        self.forget_facts(id)?;
        if uploads {
            self.forget_uploads(id).await?;
        }
        self.log("source", format!("Source {id} removed (its published metadata stays until you remove it in a revision)"));
        Ok(())
    }

    /// Connects a source and puts its selected tables into the graph. A graph that refuses them
    /// does not undo the connection: the status says why.
    pub async fn connect(&self, id: &str) -> Result<SourceStatus> {
        self.connect_with(id, false).await
    }

    pub(super) async fn connect_with(&self, id: &str, known: bool) -> Result<SourceStatus> {
        let st = self.connect_only(id, known).await?;
        self.connected(id, st).await
    }

    pub(super) async fn connected(&self, id: &str, mut st: SourceStatus) -> Result<SourceStatus> {
        if st.connected {
            let _g = self.pipeline.lock().await;
            if let Err(e) = self.publish_structure(id, false) {
                st.graph_error = Some(format!("{e:#}"));
                self.log("error", format!("The tables of {id} could not be added to the graph: {e:#}"));
                self.status.write().insert(id.to_string(), st.clone());
                self.emit("sources");
            }
            // Reads values, which a source that is paid by use only does when a person asks.
            if !paid(&st.config.kind) {
                self.suggest_lists(id).await?;
            }
        }
        Ok(st)
    }

    /// Publishes the difference between a source's selected tables and the graph, as one
    /// revision: tables, columns, types, keys and comments, never rows. A deselected column
    /// takes its collected values and mapping along. A mapped column that vanished or changed at
    /// the source is put up for review, and stays in the graph until then; returns how many.
    /// The caller holds `pipeline`.
    pub(crate) fn publish_structure(&self, id: &str, estimates: bool) -> Result<usize> {
        // With the decisions of people, but in the words of the source.
        let mut meta = self.metas.read().get(id).cloned().ok_or_else(|| anyhow!("no metadata for {id}"))?;
        if let Some(c) = self.configs.read().iter().find(|c| c.id == id) {
            meta = c.select(meta);
        }
        self.annotate(&mut meta, false);
        let config = self.source_configs().into_iter().find(|c| c.id == id).ok_or_else(|| anyhow!("unknown source {id}"))?;
        let iris = self.ks.iris.clone();
        let g = iris.graph(Layer::Sources, id);
        let mut desired = physical_quads(&iris, &meta);
        desired.extend(reference::graph_description(&iris, Layer::Sources, id, &format!("source:{id}"), &format!("Physical metadata: {}", meta.title)));
        // Keep fingerprints of value sets (written by extraction) out of the diff.
        let current: Vec<Quad> = self.ks.iter_graph(&g).into_iter().filter(|q| q.predicate.as_ref() != inv::FINGERPRINT).collect();
        let want: HashSet<String> = desired.added.iter().map(|q| q.to_string()).collect();
        let have: HashSet<String> = current.iter().map(|q| q.to_string()).collect();
        let mut cs =
            Changeset { added: desired.added.into_iter().filter(|q| !have.contains(&q.to_string())).collect(), removed: current.into_iter().filter(|q| !want.contains(&q.to_string())).collect() };
        let gone: HashSet<String> =
            cs.removed.iter().filter(|q| q.predicate.as_ref() == rdf::TYPE && matches!(&q.object, Term::NamedNode(n) if n.as_ref() == csvw::COLUMN)).filter_map(|q| subject_of(q.clone())).collect();
        let (deselected, vanished): (HashSet<String>, HashSet<String>) =
            gone.into_iter().partition(|c| semantics::column_ref_from_iri(&iris, c).is_some_and(|c| !config.selects_column(&c.table, &c.column)));
        let vanished: Vec<(String, Vec<Quad>)> = vanished
            .into_iter()
            .map(|c| {
                let quads = [self.column_mapping_quads(&c), self.relations_to(&c)].concat();
                (c, quads)
            })
            .filter(|(_, quads)| !quads.is_empty())
            .collect();
        for c in &deselected {
            cs.removed.extend(self.column_mapping_quads(c));
            cs.removed.extend(self.relations_to(c));
        }
        // What a vanished column still needs around it: its table, and that table's schema.
        let types: HashSet<String> = cs.removed.iter().filter(|q| q.predicate.as_ref() == rdf::TYPE).filter_map(|q| subject_of(q.clone())).collect();
        let mut keep: HashSet<String> = vanished.iter().map(|(c, _)| c.clone()).collect();
        loop {
            let more: Vec<String> = cs
                .removed
                .iter()
                .filter(|q| subject_of((*q).clone()).is_some_and(|s| keep.contains(&s)))
                .filter_map(|q| match &q.object {
                    Term::NamedNode(n) if types.contains(n.as_str()) && !keep.contains(n.as_str()) => Some(n.as_str().to_string()),
                    _ => None,
                })
                .collect();
            if more.is_empty() {
                break;
            }
            keep.extend(more);
        }
        cs.removed.retain(|q| !subject_of(q.clone()).is_some_and(|s| keep.contains(&s)) && !matches!(&q.object, Term::NamedNode(n) if keep.contains(n.as_str())));

        let changes = self.schema_change_proposals(&meta, &cs, &vanished);
        // Row counts move all the time; alone they are no reason for a revision on every start.
        let counts = |q: &Quad| [inv::ROW_ESTIMATE, inv::DISTINCT_ESTIMATE].contains(&q.predicate.as_ref());
        if !cs.is_empty() && (estimates || !cs.added.iter().chain(&cs.removed).all(counts)) {
            let rev = self.publish_semantic(
                cs.clone(),
                RevisionKind::Discovery,
                &format!("process:discovery:{id}"),
                &format!("Discovered {}: +{} −{} quads", id, cs.added.len(), cs.removed.len()),
                vec![],
                None,
            )?;
            self.resolver.rebuild(&self.ks);
            self.log("revision", format!("Revision {}: physical metadata of {id} (+{} −{})", rev.number, rev.added, rev.removed));
            self.emit("published");
        }
        // Questions that answered themselves: about a deselected column, or one that is back.
        let back: HashSet<String> = meta.tables.iter().flat_map(|t| t.columns.iter().map(|c| format!("schema:removed:{}", iris.column(&t.column_ref(&c.name)).as_str()))).collect();
        let settled: Vec<String> = self
            .review
            .list()
            .into_iter()
            .filter(|p| matches!(p.status, Status::Pending | Status::Approved))
            .filter(|p| {
                back.contains(&p.key)
                    || p.key.strip_prefix("schema:removed:").is_some_and(|c| deselected.contains(c))
                    || ["column", "field"].iter().any(|k| p.payload[*k].as_str().is_some_and(|c| deselected.contains(c)))
            })
            .map(|p| p.id)
            .collect();
        if !settled.is_empty() {
            self.review.supersede(&settled, "The selection or the source changed")?;
            self.emit("review");
        }
        Ok(self.review.submit(changes)?.len())
    }

    /// Connects, discovers and registers a source for federated SQL. Does not publish.
    /// `known`: go on with what is known of it, as far as asking again would cost money.
    pub(super) async fn connect_only(&self, id: &str, known: bool) -> Result<SourceStatus> {
        let cfg = self.configs.read().iter().find(|c| c.id == id).cloned().ok_or_else(|| anyhow!("unknown source {id}"))?;
        // Its data may have changed. A source that is paid by use is not read again for that.
        if !paid(&cfg.kind) {
            self.relations.forget(id);
        }
        let attempt = self.connecting(id);
        let secrets = self.secrets.read().get(id).cloned().unwrap_or_default();
        let secrets_set = secrets.values.keys().cloned().collect();
        let result: Result<(DynSource, SourceMeta, sources::PermissionReport)> = async {
            let mut at = cfg.clone();
            if at.kind == SourceKind::Csv {
                // Decided here and never taken from the settings: the data directory may move.
                at.settings.insert("path".into(), self.uploads_dir(id)?.to_string_lossy().into_owned());
            }
            let src = if at.kind == SourceKind::Csv { Arc::new(sources::lakehouse::LakehouseSource::uploaded(at, self.storage())?) } else { sources::build(at, secrets, &self.meter)? };
            let before = if known { self.metas.read().get(id).cloned() } else { None };
            let meta = match before {
                Some(m) => src.resume(m).await?,
                None => src.discover().await?,
            };
            let perms = src.permissions().await?;
            Ok((src, meta, perms))
        }
        .await;
        let st = match result {
            Ok((src, meta, perms)) => {
                let selected = self.selected_meta(meta.clone());
                self.engine.register(src, &selected.tables.iter().map(|t| t.table.clone()).collect::<Vec<_>>());
                let st = SourceStatus {
                    config: cfg,
                    secrets_set,
                    connected: true,
                    connecting: false,
                    error: None,
                    tables: meta.tables.len(),
                    columns: meta.tables.iter().map(|t| t.columns.len()).sum(),
                    discovered_at: Some(now()),
                    permissions: Some(perms),
                    graph_error: None,
                    today: None,
                };
                self.metas.write().insert(id.to_string(), meta);
                *self.documentation.write() = None;
                self.save_sources()?;
                st
            }
            Err(e) => {
                self.engine.unregister(id);
                SourceStatus {
                    config: cfg,
                    secrets_set,
                    connected: false,
                    connecting: false,
                    error: Some(format!("{e:#}")),
                    tables: 0,
                    columns: 0,
                    discovered_at: None,
                    permissions: None,
                    graph_error: None,
                    today: None,
                }
            }
        };
        self.status.write().insert(id.to_string(), st.clone());
        {
            let mut history = self.sync_history.write();
            history.push(SyncRecord { source: id.to_string(), at: now(), connected: st.connected, error: st.error.clone(), tables: st.tables });
            let excess = history.len().saturating_sub(500);
            if excess > 0 {
                history.drain(..excess);
            }
            self.ks.state.write("source-sync-history.json", &*history)?;
        }
        drop(attempt); // also tells the open pages
        Ok(st)
    }

    /// Takes a source that is paid by use up again as it was, without asking it: the server may
    /// start many times a day. Nothing if it was never read or did not answer the last time.
    pub(super) async fn remembered(&self, id: &str) -> Option<SourceStatus> {
        let cfg = self.configs.read().iter().find(|c| c.id == id).filter(|c| paid(&c.kind)).cloned()?;
        let meta = self.metas.read().get(id).cloned()?;
        let last = self.sync_history.read().iter().rev().find(|r| r.source == id).filter(|r| r.connected).cloned()?;
        let secrets = self.secrets.read().get(id).cloned().unwrap_or_default();
        let secrets_set = secrets.values.keys().cloned().collect();
        let src = sources::build(cfg.clone(), secrets, &self.meter).ok()?;
        src.remember(meta.clone()).await;
        let selected = self.selected_meta(meta.clone());
        self.engine.register(src, &selected.tables.iter().map(|t| t.table.clone()).collect::<Vec<_>>());
        let st = SourceStatus {
            config: cfg,
            secrets_set,
            connected: true,
            connecting: false,
            error: None,
            tables: meta.tables.len(),
            columns: meta.tables.iter().map(|t| t.columns.len()).sum(),
            discovered_at: Some(last.at),
            permissions: None,
            graph_error: None,
            today: None,
        };
        self.status.write().insert(id.to_string(), st.clone());
        Some(st)
    }

    pub fn storage(&self) -> invariant_query::storage::Storage {
        self.storage.read().clone()
    }

    /// Keeps uploaded files somewhere else from now on. `connect_all` moves what there is.
    pub fn store_uploads_in(&self, storage: invariant_query::storage::Storage) {
        *self.storage.write() = storage;
    }

    /// When the server starts.
    pub async fn connect_all(&self) {
        for done in [self.adopt_uploads().await, self.forget_versions().await.map(|_| ())] {
            if let Err(e) = done {
                self.log("error", format!("Uploaded files: {e:#}"));
            }
        }
        let ids: Vec<String> = self.configs.read().iter().map(|c| c.id.clone()).collect();
        // One after another, so those that wait for their turn are marked from the start.
        let waiting: Vec<_> = ids.iter().map(|id| self.connecting(id)).collect();
        for (id, _turn) in ids.iter().zip(waiting) {
            let done = match self.remembered(id).await {
                Some(st) => self.connected(id, st).await,
                None => self.connect_with(id, true).await,
            };
            match done {
                Ok(s) if s.connected => self.log("source", format!("Connected {id}: {} tables", s.tables)),
                Ok(s) => self.log("error", format!("Could not connect {id}: {}", s.error.unwrap_or_default())),
                Err(e) => self.log("error", format!("Could not connect {id}: {e:#}")),
            }
        }
    }

    pub fn domain_of(&self, t: &TableRef) -> String {
        if let Some(d) = self.assigned_domain(t) {
            return d;
        }
        self.configs.read().iter().find(|c| c.id == t.source).map(|c| c.domain_of(t)).unwrap_or_else(|| "default".into())
    }

    pub(super) fn data_fingerprints(&self) -> BTreeMap<String, String> {
        use sha2::{Digest, Sha256};
        let mut out = BTreeMap::new();
        for meta in self.available_metas() {
            for table in meta.tables {
                if let Ok(bytes) = serde_json::to_vec(&table) {
                    out.insert(self.ks.iris.table(&table.table).as_str().to_string(), hex::encode(Sha256::digest(bytes)));
                }
            }
        }
        out
    }
}
