//! The application service: one place that owns the published graph, the resolver, the
//! review queue and the sources, and runs the pipeline.
//!
//! Pipeline (each step is incremental and idempotent):
//! 1. discover structure  -> physical graph diff, published as an observation revision
//! 2. discover concepts   -> concept-match and code-list-binding proposals (with evidence)
//! 3. extract selectively -> bounded distinct values of approved fields only
//! 4. explain values      -> read from the column's dictionary; what it does not explain goes to review
//! 5. maintain            -> schema/value change detection, affected fields only

use crate::names::Sees;
use crate::things::columns_of;
use anyhow::{Context, Result, anyhow, bail};
use invariant_core::graph::{Lookup, subject_of};
use invariant_core::vocab::{self, ColumnRef, Layer, TableRef, csvw, inv, rdf};
use invariant_query::hybrid::HybridEngine;
use invariant_query::meter::paid;
use invariant_query::secret_file::{SecretFile, SecretKey};
use invariant_query::sources::SourceStatus;
use invariant_query::sources::{self, DynSource, SourceConfig, SourceSecrets};
use invariant_semantic::model::*;
use invariant_semantic::oxigraph::model::*;
use invariant_semantic::physical::physical_quads;
use invariant_semantic::reference;
use invariant_semantic::resolve::{Resolution, Resolver};
use invariant_semantic::review::{Evidence, Proposal, ProposalKind, ReviewQueue, Status};
use invariant_semantic::semantics::{self, SchemeProfile};
use invariant_semantic::shacl;
use invariant_semantic::store::{Changeset, KnowledgeStore, RevisionKind, RevisionMeta};
use parking_lot::RwLock;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::broadcast;

mod authoring;
mod connecting;
mod pipeline;
mod publishing;
use pipeline::of_column;

#[derive(Clone, Debug, Serialize)]
pub struct Activity {
    pub at: String,
    pub kind: String,
    pub message: String,
}

/// Marks a source as connecting for as long as it lives, also when nobody waits for the answer any more.
pub struct Connecting<'a> {
    app: &'a App,
    id: String,
}

impl Drop for Connecting<'_> {
    fn drop(&mut self) {
        {
            let mut running = self.app.connecting.write();
            if let Some(n) = running.get_mut(&self.id) {
                *n -= 1;
                if *n == 0 {
                    running.remove(&self.id);
                }
            }
        }
        self.app.emit("sources");
    }
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct SyncRecord {
    pub source: String,
    pub at: String,
    pub connected: bool,
    pub error: Option<String>,
    pub tables: usize,
}

/// Last evaluation of a rule's check.
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct RuleStatus {
    pub checked_at: String,
    pub revision: u64,
    pub violations: Option<usize>,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub sample: Vec<Vec<String>>,
    pub error: Option<String>,
    #[serde(default)]
    pub millis: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ViewPreview {
    pub columns: Vec<invariant_semantic::views::ViewColumn>,
    pub based_on: Vec<String>,
    pub uses_views: Vec<String>,
    pub result: invariant_query::hybrid::QueryResult,
}

#[derive(Clone, Debug, Serialize)]
pub struct MetricPreview {
    pub value: serde_json::Value,
    /// What the published calculation gives, when a name was asked for.
    pub current: Option<serde_json::Value>,
    pub base: String,
    pub columns: Vec<String>,
    pub data_type: String,
}

/// What publishing a set of proposals would do.
pub(crate) struct Compiled {
    pub cs: Changeset,
    pub ids: Vec<String>,
    /// Columns that get entity matching, whose values were just read or are still to be read.
    new_bindings: Vec<String>,
    unread: Vec<String>,
    /// Columns whose entity matching these switch off.
    switched_off: HashSet<String>,
    /// The proposals as they are right for the graph of now.
    pub approved: Vec<Proposal>,
}

pub struct App {
    pub ks: Arc<KnowledgeStore>,
    pub resolver: Resolver,
    pub review: ReviewQueue,
    pub engine: HybridEngine,
    pub policy: ExtractionPolicy,
    pub(crate) configs: RwLock<Vec<SourceConfig>>,
    secrets: RwLock<BTreeMap<String, SourceSecrets>>,
    secret_file: SecretFile,
    pub(crate) metas: RwLock<BTreeMap<String, SourceMeta>>,
    status: RwLock<BTreeMap<String, SourceStatus>>,
    /// How many attempts to connect a source are running or wait for their turn.
    connecting: RwLock<BTreeMap<String, usize>>,
    sync_history: RwLock<Vec<SyncRecord>>,
    activity: RwLock<Vec<Activity>>,
    rule_status: RwLock<BTreeMap<String, RuleStatus>>,
    pub events: broadcast::Sender<serde_json::Value>,
    dir: Option<PathBuf>,
    pub(crate) pipeline: tokio::sync::Mutex<()>,
    pub(crate) owners: RwLock<crate::owners::Owners>,
    /// Document text when there is no data directory (tests).
    pub(crate) memory_text: RwLock<BTreeMap<String, String>>,
    pub(crate) search_index: RwLock<Option<(u64, Arc<crate::search::SearchIndex>)>>,
    /// Searches for the same things in Wikidata.
    pub links: crate::linking::Linking,
    /// The search for relationships between tables.
    pub relations: crate::relate::Relations,
    /// What the values say about tables and columns that nobody described.
    pub(crate) recovered: crate::recover::Recovered,
    /// What the business is about, as the data says.
    pub discovery: crate::discovery::Discovery,
    /// The dictionaries, with the revision they were read from.
    lists: parking_lot::Mutex<(u64, Vec<Arc<SchemeProfile>>)>,
    /// Where the uploaded files are.
    storage: RwLock<invariant_query::storage::Storage>,
    /// The work of the sources that are paid by use.
    pub meter: Arc<invariant_query::meter::Meter>,
    /// What people wrote about tables and columns, of a revision.
    pub(crate) own_names: RwLock<Option<(u64, Arc<crate::names::Names>)>>,
    pub(crate) documentation: RwLock<Option<((u64, u64), Arc<crate::names::Documentation>)>>,
    pub(crate) words: RwLock<Option<(u64, Arc<invariant_semantic::glossary::Glossary>)>>,
    /// The concept pages of a revision: reading thousands takes longer than anything done with them.
    page_list: RwLock<Option<(u64, Vec<invariant_semantic::pages::PageInfo>)>>,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// As many new concepts are suggested at once.
const CONCEPTS: usize = 50;

impl App {
    pub fn open(dir: Option<&Path>, base_iri: &str) -> Result<Arc<App>> {
        App::open_with(dir, base_iri, None)
    }

    /// `key`: what the credentials of the sources are encrypted with.
    pub fn open_with(dir: Option<&Path>, base_iri: &str, key: Option<SecretKey>) -> Result<Arc<App>> {
        let ks = Arc::new(match dir {
            Some(d) => KnowledgeStore::open(d, base_iri)?,
            None => KnowledgeStore::in_memory(base_iri)?,
        });
        let review = ReviewQueue::open(ks.state.clone())?;
        // Configuration and secrets must parse; the rest is rebuilt if it cannot be read.
        let configs: Vec<SourceConfig> = ks.state.read("sources.json")?;
        let (secret_file, secrets) = SecretFile::open(ks.state.clone(), "secrets.json", key)?;
        let metas: BTreeMap<String, SourceMeta> = ks.state.read("source-metadata.json").unwrap_or_default();
        let rule_status: BTreeMap<String, RuleStatus> = ks.state.read("rule-status.json").unwrap_or_default();
        let sync_history: Vec<SyncRecord> = ks.state.read("source-sync-history.json").unwrap_or_default();
        // Without it nobody would be asked, so it has to be readable.
        let owners = ks.state.read(crate::owners::STATE)?;
        let resolver = Resolver::new(&ks);
        let (tx, _) = broadcast::channel(256);
        let meter = Arc::new(invariant_query::meter::Meter::open(Some(ks.state.clone())));
        let storage = match ks.state_path("uploads") {
            Some(folder) => invariant_query::storage::Storage::of_server(&folder)?,
            None => invariant_query::storage::Storage::nowhere(),
        };
        let app = Arc::new(App {
            storage: RwLock::new(storage),
            engine: HybridEngine::new(ks.clone()),
            ks,
            resolver,
            review,
            policy: ExtractionPolicy::default(),
            configs: RwLock::new(configs),
            secrets: RwLock::new(secrets),
            secret_file,
            metas: RwLock::new(metas),
            status: RwLock::new(BTreeMap::new()),
            connecting: RwLock::new(BTreeMap::new()),
            sync_history: RwLock::new(sync_history),
            activity: RwLock::new(vec![]),
            rule_status: RwLock::new(rule_status),
            events: tx,
            dir: dir.map(Path::to_path_buf),
            owners: RwLock::new(owners),
            pipeline: tokio::sync::Mutex::new(()),
            memory_text: RwLock::new(BTreeMap::new()),
            search_index: RwLock::new(None),
            meter,
            links: crate::linking::Linking::new()?,
            relations: Default::default(),
            discovery: Default::default(),
            lists: Default::default(),
            page_list: RwLock::new(None),
            words: RwLock::new(None),
            own_names: RwLock::new(None),
            recovered: Default::default(),
            documentation: RwLock::new(None),
        });
        app.ensure_foundation()?;
        Ok(app)
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn log(&self, kind: &str, message: impl Into<String>) {
        let a = Activity { at: now(), kind: kind.into(), message: message.into() };
        tracing::info!(kind, message = %a.message);
        let _ = self.events.send(serde_json::json!({"type": "activity", "activity": a}));
        let mut g = self.activity.write();
        g.push(a);
        let n = g.len();
        if n > 500 {
            g.drain(0..n - 500);
        }
    }

    pub fn activity(&self) -> Vec<Activity> {
        self.activity.read().iter().rev().cloned().collect()
    }

    pub(crate) fn emit(&self, kind: &str) {
        let _ = self.events.send(serde_json::json!({"type": kind, "revision": self.ks.head(), "review": self.review.counts()}));
    }

    /// The vocabulary to start with, and SHACL shapes. Published once as revision 1.
    fn ensure_foundation(&self) -> Result<()> {
        let i = &self.ks.iris;
        if self.ks.head() > 0 {
            return self.complete_foundation();
        }
        let mut cs = reference::starter_vocabulary(i);
        cs.extend(shacl::builtin_shapes(i)?);
        self.publish_semantic(cs, RevisionKind::Import, "invariant", "Foundation: starting vocabulary and SHACL shapes", vec![], None)?;
        self.resolver.rebuild(&self.ks);
        Ok(())
    }

    /// What the starting vocabulary has now and an older graph does not, once. What people changed or
    /// took away stays as it is.
    fn complete_foundation(&self) -> Result<()> {
        use invariant_core::graph::Lookup;
        use invariant_core::vocab::{dct, skos};
        let i = &self.ks.iris;
        let mut cs = reference::starter_vocabulary(i);
        {
            let v = self.ks.read();
            let version = cs.added.iter().find(|q| q.predicate.as_str() == reference::VERSION_INFO).cloned();
            if version.is_none_or(|q| v.store.contains(&q).unwrap_or(true)) {
                return Ok(());
            }
            let of: std::collections::HashMap<String, String> =
                cs.added.iter().filter(|q| q.predicate == skos::IN_SCHEME).filter_map(|q| Some((subject_of(q.clone())?, invariant_core::graph::iri_of(q.object.clone())?))).collect();
            cs.added.retain(|q| {
                let Some(s) = subject_of(q.clone()) else { return false };
                if v.store.contains(q).unwrap_or(true) || !v.store.known(of.get(&s).unwrap_or(&s)) {
                    return false;
                }
                // What people call something stays its only name in that language.
                ![dct::TITLE, skos::PREF_LABEL].contains(&q.predicate.as_ref()) || !v.store.known(&s)
            });
        }
        self.publish_semantic(cs, RevisionKind::Import, "invariant", "The starting vocabulary was completed", vec![], None)?;
        self.resolver.rebuild(&self.ks);
        Ok(())
    }

    /// How the credentials of the sources are stored.
    pub fn secret_file(&self) -> &SecretFile {
        &self.secret_file
    }

    pub fn resolve(&self, value: &str, field: Option<&str>) -> Resolution {
        self.resolver.get().resolve(value, field)
    }

    pub fn proposals_of(&self, kind: Option<ProposalKind>, status: Option<Status>) -> Vec<Proposal> {
        self.review.list().into_iter().filter(|p| kind.map(|k| p.kind == k).unwrap_or(true) && status.map(|s| p.status == s).unwrap_or(true)).collect()
    }

    /// The dictionaries with their entries, as they are published now.
    pub fn schemes(&self) -> Vec<Arc<SchemeProfile>> {
        let v = self.ks.read();
        let mut kept = self.lists.lock();
        if kept.0 != v.head || kept.1.is_empty() {
            *kept = (v.head, semantics::scheme_profiles(v.store));
        }
        kept.1.clone()
    }
}
