//! The revisioned knowledge store.
//!
//! * Oxigraph holds the **published** state only. Proposals never touch it.
//! * Every publish is a [`Changeset`] written to an append-only log *before* it is applied
//!   (write-ahead). The head revision is stored as a quad inside the same Oxigraph
//!   transaction as the data, so on restart the store knows exactly which log entries to
//!   replay. Replay is idempotent because RDF datasets are sets.
//! * Rollback is forward-only: it publishes the inverse of the revisions being undone.
//! * Each publication also writes what it says about every resource it changed into a graph of
//!   its own, which is never edited: see [`invariant_ledger`].
//! * A `RwLock` makes publishes atomic for SQL, SPARQL, MCP and the resolver index alike:
//!   readers hold the read side for the duration of a query.

use anyhow::{Context, Result, anyhow, bail};
use invariant_core::vocab::{self, Iris, Layer, inv, prov, rdf, rdfs, rr};
use invariant_ledger::{Ledger, Publication};
use invariant_state::State;
use oxigraph::io::{RdfFormat, RdfParser, RdfSerializer};
use oxigraph::model::*;
use oxigraph::sparql::{CancellationToken, QueryResults, SparqlEvaluator};
use oxigraph::store::{Store, Transaction};
use parking_lot::{Mutex, RwLock, RwLockReadGuard};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// From this many statements a change is written to its final place at once.
const LARGE: usize = 100_000;

#[derive(Clone, Debug, Default)]
pub struct Changeset {
    pub added: Vec<Quad>,
    pub removed: Vec<Quad>,
}

impl Changeset {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
    pub fn add(&mut self, s: impl Into<NamedOrBlankNode>, p: impl Into<NamedNode>, o: impl Into<Term>, g: &NamedNode) {
        self.added.push(Quad::new(s.into(), p.into(), o.into(), GraphName::NamedNode(g.clone())));
    }
    pub fn extend(&mut self, other: Changeset) {
        self.added.extend(other.added);
        self.removed.extend(other.removed);
    }
    pub fn inverse(&self) -> Changeset {
        Changeset { added: self.removed.clone(), removed: self.added.clone() }
    }
    /// Removes no-op pairs and duplicates, keeping the order of operations meaningful:
    /// a quad both removed and added ends up added.
    pub fn normalized(&self) -> Changeset {
        let added: BTreeSet<String> = self.added.iter().map(|q| q.to_string()).collect();
        let mut seen = HashSet::new();
        let mut out = Changeset::default();
        for q in &self.removed {
            let k = q.to_string();
            if !added.contains(&k) && seen.insert(format!("-{k}")) {
                out.removed.push(q.clone());
            }
        }
        for q in &self.added {
            if seen.insert(format!("+{}", q)) {
                out.added.push(q.clone());
            }
        }
        out
    }
    pub fn to_nquads(&self) -> (String, String) {
        (quads_to_nquads(&self.added), quads_to_nquads(&self.removed))
    }
    pub fn from_nquads(added: &str, removed: &str) -> Result<Changeset> {
        // Our own statements. Older ones can hold an address with a space, and still have to go.
        let own = |s: &str| RdfParser::from_format(RdfFormat::NQuads).lenient().for_reader(s.as_bytes()).collect::<Result<Vec<_>, _>>().map_err(|e| anyhow!("invalid N-Quads: {e}"));
        Ok(Changeset { added: own(added)?, removed: own(removed)? })
    }
}

pub fn quads_to_nquads(quads: &[Quad]) -> String {
    let mut ser = RdfSerializer::from_format(RdfFormat::NQuads).for_writer(Vec::new());
    for q in quads {
        ser.serialize_quad(q).expect("in-memory write");
    }
    String::from_utf8(ser.finish().expect("in-memory write")).expect("utf8")
}

pub fn parse_nquads(s: &str) -> Result<Vec<Quad>> {
    RdfParser::from_format(RdfFormat::NQuads).for_reader(s.as_bytes()).collect::<Result<Vec<_>, _>>().map_err(|e| anyhow!("invalid N-Quads: {e}"))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RevisionKind {
    Publish,
    Rollback,
    Import,
    Discovery,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RevisionMeta {
    pub number: u64,
    pub kind: RevisionKind,
    pub author: String,
    pub message: String,
    pub created_at: String,
    pub added: usize,
    pub removed: usize,
    #[serde(default)]
    pub proposals: Vec<String>,
    #[serde(default)]
    pub rolled_back_to: Option<u64>,
    #[serde(default)]
    pub graphs: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RecoveryReport {
    pub store_head: u64,
    pub log_head: u64,
    pub replayed: Vec<u64>,
    pub millis: f64,
    pub quads: usize,
}

pub struct KnowledgeStore {
    store: Store,
    dir: Option<PathBuf>,
    /// What the app keeps beside the graph. In memory when there is no data directory.
    pub state: Arc<State>,
    pub iris: Iris,
    /// What was approved, written once.
    pub ledger: Ledger,
    /// Held while a revision is made. Readers go on with the one before.
    publishing: Mutex<()>,
    /// Held only while the new revision takes its place.
    lock: RwLock<()>,
    revisions: RwLock<Vec<RevisionMeta>>,
    /// Changesets kept in memory when there is no data directory.
    mem_log: RwLock<Vec<Changeset>>,
    /// A change since the start has gone through everything that is published.
    complete: AtomicBool,
    pub recovery: Option<RecoveryReport>,
}

thread_local! {
    /// The stores that this thread reads at the moment, by address, once for each view.
    static READS: RefCell<Vec<usize>> = const { RefCell::new(vec![]) };
}

/// Notes that a thread holds a view, for as long as it does.
struct Reads(usize);

impl Drop for Reads {
    fn drop(&mut self) {
        READS.with(|r| {
            let mut r = r.borrow_mut();
            if let Some(i) = r.iter().rposition(|x| *x == self.0) {
                r.swap_remove(i);
            }
        });
    }
}

/// A read guard: the published state cannot change while it is held.
pub struct ReadView<'a> {
    _g: RwLockReadGuard<'a, ()>,
    _reads: Reads,
    pub store: &'a Store,
    pub head: u64,
}

#[derive(Clone, Debug)]
pub struct SparqlTable {
    pub variables: Vec<String>,
    pub rows: Vec<Vec<Option<Term>>>,
}

#[derive(Clone, Debug)]
pub enum SparqlOutput {
    Table(SparqlTable),
    Boolean { value: bool },
    Graph { nquads: String, count: usize },
}

impl KnowledgeStore {
    pub fn in_memory(base: &str) -> Result<Self> {
        Ok(KnowledgeStore {
            store: Store::new()?,
            dir: None,
            state: Arc::new(State::in_memory()?),
            iris: Iris::new(base),
            ledger: Ledger::in_memory()?,
            publishing: Mutex::new(()),
            lock: RwLock::new(()),
            revisions: RwLock::new(vec![]),
            mem_log: RwLock::new(vec![]),
            complete: AtomicBool::new(false),
            recovery: None,
        })
    }

    /// Opens (or creates) a durable store and replays any revisions that were logged but
    /// not yet applied when the process stopped.
    pub fn open(dir: &Path, base: &str) -> Result<Self> {
        let t0 = Instant::now();
        if let Some(own) = crate::archive::base_of(dir).filter(|b| Iris::new(b).base != Iris::new(base).base) {
            bail!("the knowledge in {} belongs to {own}. Start with --base-iri {own}", dir.display());
        }
        fs::create_dir_all(dir.join("revisions"))?;
        let store = Store::open(dir.join("graph")).context("opening RocksDB graph store")?;
        let mut ks = KnowledgeStore {
            store,
            dir: Some(dir.to_path_buf()),
            state: Arc::new(State::open(dir)?),
            iris: Iris::new(base),
            ledger: Ledger::open(&dir.join("ledger"))?,
            publishing: Mutex::new(()),
            lock: RwLock::new(()),
            revisions: RwLock::new(vec![]),
            mem_log: RwLock::new(vec![]),
            complete: AtomicBool::new(false),
            recovery: None,
        };
        let metas = ks.read_log_metas()?;
        let store_head = ks.store_head()?;
        let log_head = metas.last().map(|m| m.number).unwrap_or(0);
        let mut replayed = vec![];
        for m in metas.iter().filter(|m| m.number > store_head) {
            let cs = ks.read_changeset(m.number)?;
            ks.apply(&cs, m)?;
            replayed.push(m.number);
        }
        *ks.revisions.write() = metas;
        ks.catch_up_ledger()?;
        ks.recovery = Some(RecoveryReport { store_head, log_head, replayed, millis: t0.elapsed().as_secs_f64() * 1000.0, quads: ks.store.len()? });
        Ok(ks)
    }

    pub fn raw(&self) -> &Store {
        &self.store
    }

    /// A function that reads is often called by one that does. Whoever reads already does not
    /// queue behind a publish, which would itself wait for that first view to end.
    pub fn read(&self) -> ReadView<'_> {
        let me = std::ptr::from_ref(self) as usize;
        let again = READS.with(|r| r.borrow().contains(&me));
        let g = if again { self.lock.read_recursive() } else { self.lock.read() };
        READS.with(|r| r.borrow_mut().push(me));
        let head = self.revisions.read().last().map(|m| m.number).unwrap_or(0);
        ReadView { _g: g, _reads: Reads(me), store: &self.store, head }
    }

    pub fn head(&self) -> u64 {
        self.revisions.read().last().map(|m| m.number).unwrap_or(0)
    }

    pub fn revisions(&self) -> Vec<RevisionMeta> {
        self.revisions.read().clone()
    }

    pub fn len(&self) -> usize {
        self.store.len().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn state_graph(&self) -> NamedNode {
        self.iris.system_graph("state")
    }

    fn store_head(&self) -> Result<u64> {
        let g = self.state_graph();
        for q in self.store.quads_for_pattern(Some(g.as_ref().into()), Some(inv::HEAD), None, Some(g.as_ref().into())) {
            if let Term::Literal(l) = q?.object {
                return Ok(l.value().parse().unwrap_or(0));
            }
        }
        Ok(0)
    }

    fn rev_paths(&self, n: u64) -> Option<(PathBuf, PathBuf, PathBuf)> {
        self.dir.as_ref().map(|d| {
            let r = d.join("revisions");
            (r.join(format!("{n:08}.json")), r.join(format!("{n:08}.add.nq")), r.join(format!("{n:08}.del.nq")))
        })
    }

    fn read_log_metas(&self) -> Result<Vec<RevisionMeta>> {
        let Some(d) = &self.dir else { return Ok(vec![]) };
        let mut metas = vec![];
        for e in fs::read_dir(d.join("revisions"))? {
            let p = e?.path();
            if p.extension().and_then(|s| s.to_str()) == Some("json") {
                let m: RevisionMeta = serde_json::from_slice(&fs::read(&p)?).with_context(|| format!("reading {}", p.display()))?;
                metas.push(m);
            }
        }
        metas.sort_by_key(|m| m.number);
        // A revision is only valid if its data files are complete (meta is written last).
        Ok(metas)
    }

    pub fn read_changeset(&self, n: u64) -> Result<Changeset> {
        if let Some((_, add, del)) = self.rev_paths(n) {
            let parse = |p: &Path| -> Result<Vec<Quad>> {
                let f = fs::File::open(p)?;
                // Our own statements, as in `from_nquads`.
                RdfParser::from_format(RdfFormat::NQuads).lenient().for_reader(BufReader::new(f)).collect::<Result<Vec<_>, _>>().map_err(|e| anyhow!("{}: {e}", p.display()))
            };
            Ok(Changeset { added: parse(&add)?, removed: parse(&del)? })
        } else {
            self.mem_log.read().get((n - 1) as usize).cloned().ok_or_else(|| anyhow!("revision {n} not found"))
        }
    }

    fn write_log(&self, meta: &RevisionMeta, cs: &Changeset) -> Result<()> {
        if let Some((json, add, del)) = self.rev_paths(meta.number) {
            for (p, quads) in [(&add, &cs.added), (&del, &cs.removed)] {
                let f = fs::File::create(p)?;
                let mut ser = RdfSerializer::from_format(RdfFormat::NQuads).for_writer(BufWriter::new(f));
                for q in quads {
                    ser.serialize_quad(q)?;
                }
                let w = ser.finish()?;
                w.into_inner().map_err(|e| anyhow!("{e}"))?.sync_all()?;
            }
            // The meta file marks the entry complete; write atomically.
            let tmp = json.with_extension("json.tmp");
            {
                let mut f = fs::File::create(&tmp)?;
                f.write_all(&serde_json::to_vec_pretty(meta)?)?;
                f.sync_all()?;
            }
            fs::rename(&tmp, &json)?;
        } else {
            self.mem_log.write().push(cs.clone());
        }
        Ok(())
    }

    /// The PROV-O record of a revision (system graph, excluded from domain exports). What was
    /// published is an entity; publishing it is an activity. PROV keeps the two apart.
    fn provenance(&self, meta: &RevisionMeta) -> Vec<Quad> {
        let (rev, act, who) = (self.iris.revision(meta.number), self.iris.publication(meta.number), self.iris.agent(&meta.author));
        let at = Literal::new_typed_literal(&meta.created_at, vocab::xsd_datetime());
        let mut out: Vec<(&NamedNode, NamedNodeRef, Term)> = vec![
            (&rev, rdf::TYPE, inv::REVISION.into()),
            (&rev, rdf::TYPE, prov::ENTITY.into()),
            (&rev, inv::REVISION_NUMBER, Literal::from(meta.number as i64).into()),
            (&rev, rdfs::LABEL, Literal::new_simple_literal(&meta.message).into()),
            (&rev, prov::WAS_ATTRIBUTED_TO, who.clone().into()),
            (&rev, prov::GENERATED_AT, at.clone().into()),
            (&rev, prov::WAS_GENERATED_BY, act.clone().into()),
            (&act, rdf::TYPE, prov::ACTIVITY.into()),
            (&act, prov::WAS_ASSOCIATED_WITH, who.clone().into()),
            (&act, prov::ENDED_AT, at.into()),
            (&who, rdf::TYPE, prov::AGENT.into()),
        ];
        if meta.number > 1 {
            out.push((&rev, prov::WAS_REVISION_OF, self.iris.revision(meta.number - 1).into()));
        }
        let g = GraphName::NamedNode(self.iris.system_graph("revisions"));
        out.into_iter().map(|(s, p, o)| Quad::new(s.clone(), p.into_owned(), o, g.clone())).collect()
    }

    fn apply(&self, cs: &Changeset, meta: &RevisionMeta) -> Result<()> {
        self.finish(self.started(cs)?, meta)?;
        self.settle(cs)
    }

    /// Writes a large change to its final place. Left in the log of the database, it would be read
    /// again at every start until something else makes the database do so.
    fn settle(&self, cs: &Changeset) -> Result<()> {
        if self.dir.is_some() && cs.added.len() + cs.removed.len() > LARGE {
            self.store.flush()?;
        }
        Ok(())
    }

    /// The graph as it will be. Nobody else sees it before [`Self::finish`].
    fn started(&self, cs: &Changeset) -> Result<Transaction<'_>> {
        let mut t = self.store.start_transaction()?;
        for q in &cs.removed {
            t.remove(q);
        }
        for q in &cs.added {
            t.insert(q);
        }
        Ok(t)
    }

    fn finish(&self, mut t: Transaction<'_>, meta: &RevisionMeta) -> Result<()> {
        let state = self.state_graph();
        let old: Vec<Quad> = t.quads_for_pattern(Some(state.as_ref().into()), Some(inv::HEAD), None, Some(state.as_ref().into())).collect::<Result<_, _>>()?;
        for q in old {
            t.remove(&q);
        }
        let gq = |s: &NamedNode, p: NamedNodeRef, o: Term, g: &NamedNode| Quad::new(s.clone(), p.into_owned(), o, GraphName::NamedNode(g.clone()));
        t.insert(&gq(&state, inv::HEAD, Literal::from(meta.number as i64).into(), &state));
        for q in self.provenance(meta) {
            t.insert(&q);
        }
        t.commit()?;
        Ok(())
    }

    /// Publishes a changeset as a new revision. Returns the revision metadata.
    pub fn publish(&self, cs: Changeset, kind: RevisionKind, author: &str, message: &str, proposals: Vec<String>) -> Result<RevisionMeta> {
        self.publish_checked(cs, kind, author, message, proposals, None, |_, _, _| Ok(()))
    }

    /// Validate against the same published state that the revision will update. The check gets
    /// the state before and the one after; it must not start a transaction of its own.
    pub fn publish_checked(
        &self,
        cs: Changeset,
        kind: RevisionKind,
        author: &str,
        message: &str,
        proposals: Vec<String>,
        expected_head: Option<u64>,
        check: impl FnOnce(&Store, &Transaction<'_>, &Changeset) -> Result<()>,
    ) -> Result<RevisionMeta> {
        let _p = self.publishing.lock();
        if expected_head.is_some_and(|head| head != self.head()) {
            bail!("the published revision changed; retry against the current revision");
        }
        self.commit(cs, kind, author, message, proposals, None, check)
    }

    /// What a changeset would really change.
    fn effective(&self, cs: Changeset) -> Result<(Changeset, bool)> {
        let mut cs = cs.normalized();
        crate::edits::keep_glossary_name(&self.store, &self.iris, &mut cs);
        // Drop no-ops so revisions record real changes only.
        let mut candidate = Changeset::default();
        for q in cs.added {
            if !self.store.contains(&q)? {
                candidate.added.push(q);
            }
        }
        for q in cs.removed {
            if self.store.contains(&q)? {
                candidate.removed.push(q);
            }
        }
        // What observed values denote follows from the dictionaries: it is part of the revision.
        let about_values = crate::matching::touches(&candidate);
        Ok((crate::matching::complete(&self.store, candidate, !self.complete.load(Ordering::Relaxed))?, about_values))
    }

    /// Runs the check of a publication on a change and publishes nothing.
    pub fn check_only(&self, cs: Changeset, check: impl FnOnce(&Store, &Transaction<'_>, &Changeset) -> Result<()>) -> Result<()> {
        let _p = self.publishing.lock();
        let (cs, _) = self.effective(cs)?;
        let t = self.started(&cs)?;
        check(&self.store, &t, &cs)
    }

    fn commit(
        &self,
        cs: Changeset,
        kind: RevisionKind,
        author: &str,
        message: &str,
        proposals: Vec<String>,
        rolled_back_to: Option<u64>,
        check: impl FnOnce(&Store, &Transaction<'_>, &Changeset) -> Result<()>,
    ) -> Result<RevisionMeta> {
        let (cs, about_values) = self.effective(cs)?;
        // Checked and published in one transaction: a million statements are written once.
        let t = self.started(&cs)?;
        check(&self.store, &t, &cs)?;
        let number = self.head() + 1;
        if self.rev_paths(number).is_some_and(|(path, _, _)| path.exists()) {
            bail!("revision {number} is already in the log; restart to recover before publishing");
        }
        let mut graphs: BTreeSet<String> = BTreeSet::new();
        for q in cs.added.iter().chain(cs.removed.iter()) {
            if let GraphName::NamedNode(g) = &q.graph_name {
                graphs.insert(g.as_str().to_string());
            }
        }
        let meta = RevisionMeta {
            number,
            kind,
            author: author.to_string(),
            message: message.to_string(),
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            added: cs.added.len(),
            removed: cs.removed.len(),
            proposals,
            rolled_back_to,
            graphs: graphs.into_iter().collect(),
        };
        self.write_log(&meta, &cs)?;
        let changed = changed_resources(&self.iris, &cs, &|s| t.quads_for_pattern(Some(s), None, None, None).map(|q| Ok(q?)).collect(), &|b| {
            // What led to a node that is gone is only found where it still is.
            let o: Term = b.clone().into();
            let mut all: Vec<Quad> = t.quads_for_pattern(None, None, Some(o.as_ref()), None).collect::<Result<_, _>>()?;
            all.extend(self.store.quads_for_pattern(None, None, Some(o.as_ref()), None).collect::<Result<Vec<_>, _>>()?);
            Ok(all)
        })?;
        self.record(&meta, &changed)?;
        {
            let _w = self.lock.write();
            self.finish(t, &meta)?;
            self.revisions.write().push(meta.clone());
        }
        self.complete.fetch_or(about_values, Ordering::Relaxed);
        self.settle(&cs)?;
        if maps(&cs) {
            self.record_mappings(&meta)?;
        }
        Ok(meta)
    }

    fn record(&self, meta: &RevisionMeta, changed: &BTreeMap<String, Vec<Quad>>) -> Result<()> {
        let publication = Publication { revision: meta.number, at: &meta.created_at, author: &meta.author, proposals: &meta.proposals, every_approval: false };
        self.ledger.record(&self.iris, &publication, changed).context("recording the approved versions")?;
        Ok(())
    }

    /// The mappings of each source in R2RML, as they are from this revision on. What the
    /// mappings say is written once: a source whose mappings did not change gets no new version.
    fn record_mappings(&self, meta: &RevisionMeta) -> Result<()> {
        let system = format!("{}graph/system/", self.iris.base);
        let quads: Vec<Quad> = self.store.iter().filter(|q| !matches!(q, Ok(Quad { graph_name: GraphName::NamedNode(g), .. }) if g.as_str().starts_with(&system))).collect::<Result<_, _>>()?;
        let mut changed = BTreeMap::new();
        for m in crate::r2rml::write(&self.iris, &quads)?.files {
            let subject = self.iris.node(&format!("mapping/{}", vocab::enc(&m.source)));
            let triples = RdfParser::from_format(RdfFormat::Turtle).with_base_iri(subject.as_str())?.for_reader(m.turtle.as_slice()).collect::<Result<Vec<_>, _>>()?;
            changed.insert(subject.into_string(), triples);
        }
        let publication = Publication { revision: meta.number, at: &meta.created_at, author: &meta.author, proposals: &meta.proposals, every_approval: true };
        self.ledger.record(&self.iris, &publication, &changed).context("recording the R2RML mappings")?;
        Ok(())
    }

    /// Writes the versions that are missing, from the log: after a restart that interrupted a
    /// publication.
    fn catch_up_ledger(&self) -> Result<()> {
        let done = self.ledger.head(&self.iris);
        let metas: Vec<RevisionMeta> = self.revisions().into_iter().filter(|m| m.number > done).collect();
        if metas.is_empty() {
            return Ok(());
        }
        let then = if done == 0 { Store::new()? } else { self.dataset_at(done)? };
        for m in &metas {
            let cs = self.read_changeset(m.number)?;
            let mut pointed: Vec<Quad> = vec![];
            for q in &cs.removed {
                if matches!(q.object, Term::BlankNode(_)) {
                    pointed.push(q.clone());
                }
            }
            let mut t = then.start_transaction()?;
            cs.removed.iter().for_each(|q| t.remove(q));
            cs.added.iter().for_each(|q| t.insert(q));
            t.commit()?;
            let changed = changed_resources(&self.iris, &cs, &|s| then.quads_for_pattern(Some(s), None, None, None).map(|q| Ok(q?)).collect(), &|b| {
                let o: Term = b.clone().into();
                let mut all: Vec<Quad> = then.quads_for_pattern(None, None, Some(o.as_ref()), None).collect::<Result<_, _>>()?;
                all.extend(pointed.iter().filter(|q| q.object == o).cloned());
                Ok(all)
            })?;
            self.record(m, &changed)?;
        }
        if metas.iter().any(|m| m.number > 0) {
            self.record_mappings(metas.last().context("no revision")?)?;
        }
        Ok(())
    }

    /// Restores the published state of revision `target` by publishing the inverse of
    /// every later revision as one new revision.
    pub fn rollback(&self, target: u64, author: &str) -> Result<RevisionMeta> {
        self.rollback_checked(target, author, |_, _, _| Ok(()))
    }

    pub fn rollback_checked(&self, target: u64, author: &str, check: impl FnOnce(&Store, &Transaction<'_>, &Changeset) -> Result<()>) -> Result<RevisionMeta> {
        let _p = self.publishing.lock();
        let head = self.head();
        if target >= head {
            bail!("revision {target} is not before the head ({head})");
        }
        let mut restore = HashMap::new();
        for n in ((target + 1)..=head).rev() {
            let cs = self.read_changeset(n)?;
            // The oldest intervening operation determines the quad's target state.
            restore.extend(cs.added.into_iter().map(|q| (q, false)));
            restore.extend(cs.removed.into_iter().map(|q| (q, true)));
        }
        let mut cs = Changeset::default();
        for (quad, present) in restore {
            if present {
                cs.added.push(quad);
            } else {
                cs.removed.push(quad);
            }
        }
        self.commit(cs, RevisionKind::Rollback, author, &format!("Roll back to revision {target}"), vec![], Some(target), check)
    }

    /// Materialises the dataset as it was at revision `n` (system graphs excluded).
    pub fn dataset_at(&self, n: u64) -> Result<Store> {
        let view = self.read();
        let out = Store::new()?;
        let sys = format!("{}graph/system/", self.iris.base);
        let mut l = out.bulk_loader();
        l.load_quads(view.store.iter().filter_map(|q| q.ok()).filter(|q| match &q.graph_name {
            GraphName::NamedNode(g) => !g.as_str().starts_with(&sys),
            _ => true,
        }))?;
        l.commit()?;
        for r in ((n + 1)..=view.head).rev() {
            let cs = self.read_changeset(r)?;
            let mut t = out.start_transaction()?;
            for q in &cs.added {
                t.remove(q);
            }
            for q in &cs.removed {
                t.insert(q);
            }
            t.commit()?;
        }
        Ok(out)
    }

    /// Runs a read-only SPARQL query with safely substituted parameters (never string
    /// interpolation). Updates are rejected by the parser call.
    pub fn sparql(&self, query: &str, params: &[(String, Term)]) -> Result<SparqlOutput> {
        self.sparql_in(query, params, None)
    }

    pub fn sparql_in(&self, query: &str, params: &[(String, Term)], dataset: Option<&Dataset>) -> Result<SparqlOutput> {
        run_sparql_in(self.read().store, &self.iris, query, params, dataset)
    }

    /// Runs a query that is parsed already. Like [`Self::sparql_in`] otherwise.
    #[expect(deprecated, reason = "the evaluator takes nothing else")]
    pub fn query(&self, query: impl Into<oxigraph::sparql::Query>, dataset: Option<&Dataset>) -> Result<SparqlOutput> {
        execute(self.read().store, SparqlEvaluator::new().for_query(query), dataset, &mut |_| true)
    }
    /// The same for a query that somebody may stop waiting for: it ends when `stop` is cancelled,
    /// or when `more` says that so many bytes more do not fit.
    pub fn query_until(
        &self,
        query: Asked<'_>,
        dataset: Option<&Dataset>,
        stop: CancellationToken,
        more: &mut dyn FnMut(usize) -> bool,
        services: impl FnOnce(SparqlEvaluator) -> SparqlEvaluator,
    ) -> Result<SparqlOutput> {
        let query = match query {
            Asked::Query(q) => q,
            Asked::Text(text, params) => {
                let bound = checked(&self.iris, text, params)?;
                spargebra::SparqlParser::new().parse_query(&bound).map_err(|e| anyhow!("SPARQL error after binding parameters: {e}"))?
            }
        };
        execute(self.read().store, services(invariant_core::stopping::evaluator(stop)).for_query(invariant_core::stopping::watched(query)), dataset, more)
    }

    pub fn iter_graph(&self, g: &NamedNode) -> Vec<Quad> {
        self.store.quads_for_pattern(None, None, None, Some(g.as_ref().into())).filter_map(|q| q.ok()).collect()
    }

    pub fn graphs(&self) -> Vec<NamedNode> {
        self.store
            .named_graphs()
            .filter_map(|g| match g.ok()? {
                NamedOrBlankNode::NamedNode(n) => Some(n),
                _ => None,
            })
            .collect()
    }

    /// A file or folder in the data directory. Documents are in [`Self::state`].
    pub fn state_path(&self, name: &str) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(name))
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }
}

/// Whether a change can alter what R2RML says.
fn maps(cs: &Changeset) -> bool {
    let of = [
        rr::PREDICATE,
        rr::PREDICATE_OBJECT_MAP,
        rr::PARENT_TRIPLES_MAP,
        rr::JOIN_CONDITION,
        rr::CHILD,
        rr::PARENT,
        rr::COLUMN,
        rr::CLASS,
        inv::COMPARED_WITHOUT,
        inv::USES_CODE_LIST,
        inv::IDENTIFIED_BY,
        inv::ENTITY_CLASS,
        inv::PRIMARY_KEY,
    ];
    cs.added.iter().chain(&cs.removed).any(|q| of.contains(&q.predicate.as_ref()))
}

/// Whether a statement can be part of a definition. What a source says of itself is observed and
/// not decided by anybody, and the bookkeeping of the store is its own.
fn defines(iris: &Iris, g: &GraphName) -> bool {
    let GraphName::NamedNode(g) = g else { return true };
    let base = &iris.base;
    !(g.as_str().starts_with(&format!("{base}graph/system/")) || g.as_str().starts_with(&format!("{base}graph/{}/", Layer::Sources.slug())))
}

type About<'a> = &'a dyn Fn(NamedOrBlankNodeRef<'_>) -> Result<Vec<Quad>>;
type Pointing<'a> = &'a dyn Fn(&BlankNode) -> Result<Vec<Quad>>;

/// Every resource a change says something new about, with all that is said about it afterwards.
/// Nodes without a name belong to the resource that leads to them.
fn changed_resources(iris: &Iris, cs: &Changeset, about: About<'_>, pointing: Pointing<'_>) -> Result<BTreeMap<String, Vec<Quad>>> {
    let mut named: BTreeSet<NamedNode> = BTreeSet::new();
    let mut blank: Vec<BlankNode> = vec![];
    let mut seen: HashSet<BlankNode> = HashSet::new();
    for q in cs.added.iter().chain(&cs.removed).filter(|q| defines(iris, &q.graph_name)) {
        match &q.subject {
            NamedOrBlankNode::NamedNode(n) => drop(named.insert(n.clone())),
            NamedOrBlankNode::BlankNode(b) => blank.push(b.clone()),
        }
    }
    while let Some(b) = blank.pop() {
        if !seen.insert(b.clone()) {
            continue;
        }
        for q in pointing(&b)?.into_iter().filter(|q| defines(iris, &q.graph_name)) {
            match q.subject {
                NamedOrBlankNode::NamedNode(n) => drop(named.insert(n)),
                NamedOrBlankNode::BlankNode(b) => blank.push(b),
            }
        }
    }
    let mut out = BTreeMap::new();
    for resource in named {
        let mut quads = vec![];
        let mut open = vec![NamedOrBlankNode::from(resource.clone())];
        let mut read = HashSet::new();
        while let Some(s) = open.pop() {
            for q in about(s.as_ref())?.into_iter().filter(|q| defines(iris, &q.graph_name)) {
                if let Term::BlankNode(b) = &q.object
                    && read.insert(b.clone())
                {
                    open.push(b.clone().into());
                }
                quads.push(q);
            }
        }
        out.insert(resource.into_string(), quads);
    }
    Ok(out)
}

/// The graphs a request names outside its query (SPARQL 1.1 Protocol, 2.1.4). They take the
/// place of FROM and FROM NAMED.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dataset {
    pub default: Vec<NamedNode>,
    pub named: Vec<NamedNode>,
}

/// A query that is read already, or its text with the parameters in it.
#[allow(clippy::large_enum_variant, reason = "made once for each query and passed on")]
pub enum Asked<'a> {
    Query(spargebra::Query),
    Text(&'a str, &'a [(String, Term)]),
}

/// An answer that did not fit into the memory it may use.
#[derive(Debug)]
pub struct TooLarge;

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the answer is too large for the memory it may use")
    }
}

impl std::error::Error for TooLarge {}

/// The text with its prefixes and the values of its parameters.
fn checked(iris: &Iris, query: &str, params: &[(String, Term)]) -> Result<String> {
    let full = if query.to_ascii_uppercase().contains("PREFIX INV:") { query.to_string() } else { format!("{}{}", vocab::sparql_prologue(iris), query) };
    // Check the query as written first, so syntax errors point at the user's text.
    let _ = SparqlEvaluator::new().parse_query(&full).map_err(|e| anyhow!("SPARQL syntax error: {e}"))?;
    bind_params(&full, params)
}

pub fn run_sparql_in(store: &Store, iris: &Iris, query: &str, params: &[(String, Term)], dataset: Option<&Dataset>) -> Result<SparqlOutput> {
    let bound = checked(iris, query, params)?;
    let prepared = SparqlEvaluator::new().parse_query(&bound).map_err(|e| anyhow!("SPARQL error after binding parameters: {e}"))?;
    execute(store, prepared, dataset, &mut |_| true)
}

/// The published statements are kept in one named graph per layer and domain. A pattern outside
/// GRAPH reads all of them, unless the query says otherwise with FROM.
fn execute(store: &Store, mut prepared: oxigraph::sparql::PreparedSparqlQuery, dataset: Option<&Dataset>, more: &mut dyn FnMut(usize) -> bool) -> Result<SparqlOutput> {
    if let Some(d) = dataset {
        prepared.dataset_mut().set_default_graph(d.default.iter().cloned().map(Into::into).collect());
        prepared.dataset_mut().set_available_named_graphs(d.named.iter().cloned().map(Into::into).collect());
    } else if prepared.dataset().is_default_dataset() {
        prepared.dataset_mut().set_default_graph_as_union();
    }
    match prepared.on_store(store).execute().map_err(|e| anyhow!("SPARQL error: {e}"))? {
        QueryResults::Solutions(sols) => {
            let variables: Vec<String> = sols.variables().iter().map(|v| v.as_str().to_string()).collect();
            let mut rows = vec![];
            for s in sols {
                let s = s.map_err(|e| anyhow!("SPARQL error: {e}"))?;
                let row = s.values().to_vec();
                if !more(row.iter().map(|t| 48 + t.as_ref().map_or(0, length)).sum()) {
                    return Err(TooLarge.into());
                }
                rows.push(row);
            }
            Ok(SparqlOutput::Table(SparqlTable { variables, rows }))
        }
        QueryResults::Boolean(b) => Ok(SparqlOutput::Boolean { value: b }),
        QueryResults::Graph(triples) => {
            let mut ser = RdfSerializer::from_format(RdfFormat::NTriples).for_writer(Vec::new());
            let mut count = 0;
            for t in triples {
                let t = t.map_err(|e| anyhow!("SPARQL error: {e}"))?;
                if !more(t.predicate.as_str().len() + length(&t.object) + 60) {
                    return Err(TooLarge.into());
                }
                ser.serialize_triple(&t)?;
                count += 1;
            }
            Ok(SparqlOutput::Graph { nquads: String::from_utf8(ser.finish()?)?, count })
        }
    }
}

/// The characters of a term, about.
fn length(t: &Term) -> usize {
    match t {
        Term::NamedNode(n) => n.as_str().len(),
        Term::Literal(l) => l.value().len(),
        _ => 32,
    }
}

/// JSON shape of a term, following the SPARQL 1.2 Query Results JSON format.
pub fn term_json(t: &Term) -> serde_json::Value {
    use serde_json::json;
    match t {
        Term::NamedNode(n) => json!({"type": "uri", "value": n.as_str()}),
        Term::BlankNode(b) => json!({"type": "bnode", "value": b.as_str()}),
        Term::Literal(l) => {
            if let Some(lang) = l.language() {
                #[cfg_attr(not(feature = "validation"), allow(unused_mut))]
                let mut out = json!({"type": "literal", "value": l.value(), "xml:lang": lang});
                #[cfg(feature = "validation")]
                if let Some(d) = l.direction() {
                    out["its:dir"] = json!(d.to_string());
                }
                out
            } else if l.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#string" {
                json!({"type": "literal", "value": l.value()})
            } else {
                json!({"type": "literal", "value": l.value(), "datatype": l.datatype().as_str()})
            }
        }
        #[cfg(feature = "validation")]
        Term::Triple(t) => {
            let subject = Term::from(t.subject.clone());
            json!({"type": "triple", "value": {"subject": term_json(&subject), "predicate": {"type": "uri", "value": t.predicate.as_str()}, "object": term_json(&t.object)}})
        }
    }
}

pub fn term_plain(t: &Term) -> String {
    match t {
        Term::NamedNode(n) => n.as_str().to_string(),
        Term::BlankNode(b) => format!("_:{}", b.as_str()),
        Term::Literal(l) => l.value().to_string(),
        #[cfg(feature = "validation")]
        Term::Triple(_) => t.to_string(),
    }
}

impl SparqlOutput {
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            SparqlOutput::Table(t) => json!({
                "head": {"vars": t.variables},
                "results": {"bindings": t.rows.iter().map(|r| {
                    let mut m = serde_json::Map::new();
                    for (v, val) in t.variables.iter().zip(r) {
                        if let Some(val) = val { m.insert(v.clone(), term_json(val)); }
                    }
                    serde_json::Value::Object(m)
                }).collect::<Vec<_>>()}
            }),
            SparqlOutput::Boolean { value } => json!({"head": {}, "boolean": value}),
            SparqlOutput::Graph { nquads, count } => json!({"ntriples": nquads, "count": count}),
        }
    }
    /// Keeps the first rows or statements. Says how many there are, and whether some were left out.
    pub fn first(&mut self, most: usize) -> (usize, bool) {
        let count = match self {
            SparqlOutput::Table(t) => {
                let n = t.rows.len();
                t.rows.truncate(most);
                n
            }
            SparqlOutput::Graph { nquads, count } => {
                // N-Quads escapes line breaks inside literals, so a line is a whole statement.
                if *count > most {
                    let end = most.checked_sub(1).and_then(|n| nquads.match_indices('\n').nth(n)).map_or(0, |(at, _)| at + 1);
                    nquads.truncate(end);
                }
                *count
            }
            SparqlOutput::Boolean { .. } => 1,
        };
        (count, count > most && !matches!(self, SparqlOutput::Boolean { .. }))
    }
    pub fn table(self) -> Result<SparqlTable> {
        match self {
            SparqlOutput::Table(t) => Ok(t),
            _ => bail!("expected a SELECT query"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(s: &str, o: &str, g: &str) -> Quad {
        Quad::new(NamedNode::new_unchecked(s), NamedNode::new_unchecked("https://x/p"), Literal::new_simple_literal(o), GraphName::NamedNode(NamedNode::new_unchecked(g)))
    }

    /// A second read behind a waiting publish must not stop all three for good.
    #[test]
    fn who_reads_may_read_again_while_a_publish_waits() {
        let ks = std::sync::Arc::new(KnowledgeStore::in_memory("https://example.test/").unwrap());
        let (done, end) = std::sync::mpsc::channel();
        let store = ks.clone();
        std::thread::spawn(move || {
            let first = store.read();
            let other = store.clone();
            let publish = std::thread::spawn(move || drop(other.lock.write()));
            // Nobody new gets in once the publish waits.
            while store.lock.try_read().is_some() {
                std::thread::yield_now();
            }
            drop(store.read());
            drop(first);
            publish.join().unwrap();
            drop(store.read());
            done.send(READS.with(|r| r.borrow().len())).unwrap();
        });
        assert_eq!(end.recv_timeout(std::time::Duration::from_secs(20)), Ok(0), "it stands still, or a view was not given back");
    }

    #[test]
    fn publish_rollback_and_recover() {
        let dir = tempfile::tempdir().unwrap();
        let base = "https://kg.test.example/";
        {
            let ks = KnowledgeStore::open(dir.path(), base).unwrap();
            let mut a = Changeset::default();
            a.added.push(q("https://x/a", "1", "https://x/g"));
            ks.publish(a, RevisionKind::Publish, "alice", "first", vec![]).unwrap();
            let mut b = Changeset::default();
            b.added.push(q("https://x/b", "2", "https://x/g"));
            b.removed.push(q("https://x/a", "1", "https://x/g"));
            ks.publish(b, RevisionKind::Publish, "alice", "second", vec![]).unwrap();
            assert!(ks.raw().contains(&q("https://x/b", "2", "https://x/g")).unwrap());
            let at1 = ks.dataset_at(1).unwrap();
            assert!(at1.contains(&q("https://x/a", "1", "https://x/g")).unwrap());
            assert!(!at1.contains(&q("https://x/b", "2", "https://x/g")).unwrap());
            ks.rollback(1, "bob").unwrap();
            assert!(ks.raw().contains(&q("https://x/a", "1", "https://x/g")).unwrap());
            assert_eq!(ks.head(), 3);
        }
        // Simulate a crash after the log write but before apply: write a log entry by hand.
        {
            let ks = KnowledgeStore::open(dir.path(), base).unwrap();
            assert_eq!(ks.recovery.as_ref().unwrap().replayed.len(), 0);
            let mut c = Changeset::default();
            c.added.push(q("https://x/c", "3", "https://x/g"));
            let meta = RevisionMeta {
                number: 4,
                kind: RevisionKind::Publish,
                author: "crash".into(),
                message: "logged only".into(),
                created_at: chrono::Utc::now().to_rfc3339(),
                added: 1,
                removed: 0,
                proposals: vec![],
                rolled_back_to: None,
                graphs: vec![],
            };
            ks.write_log(&meta, &c).unwrap();
        }
        let ks = KnowledgeStore::open(dir.path(), base).unwrap();
        assert_eq!(ks.recovery.as_ref().unwrap().replayed, vec![4]);
        // No resource is both an entity and an activity, which PROV forbids.
        let both = |ks: &KnowledgeStore| ks.sparql("ASK { ?x a prov:Activity, prov:Entity }", &[]).unwrap().to_json()["boolean"] == true;
        let acts = |ks: &KnowledgeStore| {
            ks.sparql("SELECT ?r { ?r a inv:Revision ; prov:wasGeneratedBy [ prov:wasAssociatedWith ?who ] ; prov:wasAttributedTo ?who }", &[]).unwrap().table().unwrap().rows.len()
        };
        assert!(!both(&ks) && acts(&ks) == 4);
        assert!(ks.raw().contains(&q("https://x/c", "3", "https://x/g")).unwrap());
        assert_eq!(ks.head(), 4);
    }

    #[test]
    fn rollback_restores_a_quad_changed_in_multiple_revisions() {
        let ks = KnowledgeStore::in_memory("https://kg.test.example/").unwrap();
        let first = q("https://x/a", "1", "https://x/g");
        let later = q("https://x/b", "2", "https://x/g");
        for cs in [
            Changeset { added: vec![first.clone()], removed: vec![] },
            Changeset { added: vec![later.clone()], removed: vec![first.clone()] },
            Changeset { added: vec![first.clone()], removed: vec![later.clone()] },
            Changeset { added: vec![later.clone()], removed: vec![first.clone()] },
        ] {
            ks.publish(cs, RevisionKind::Publish, "alice", "edit", vec![]).unwrap();
        }
        let rev = ks.rollback(1, "alice").unwrap();
        assert_eq!(rev.rolled_back_to, Some(1));
        assert!(ks.raw().contains(&first).unwrap());
        assert!(!ks.raw().contains(&later).unwrap());
    }
}

/// Binds parameters with a `VALUES` block at the start of the query's WHERE group, so a
/// parameter may be used anywhere in the pattern (Oxigraph's `substitute_variable` only binds
/// projected variables). Values are written by Oxigraph's own term serializer, which escapes
/// them, and the result is parsed again: this is binding, not string interpolation.
pub fn bind_params(query: &str, params: &[(String, Term)]) -> Result<String> {
    if params.is_empty() {
        return Ok(query.to_string());
    }
    let mut vars = String::new();
    let mut vals = String::new();
    for (name, term) in params {
        let v = Variable::new(name.trim_start_matches(['?', '$'])).map_err(|e| anyhow!("bad parameter name {name}: {e}"))?;
        if matches!(term, Term::BlankNode(_)) {
            bail!("parameter {name} cannot be a blank node");
        }
        vars.push_str(&format!(" {v}"));
        vals.push_str(&format!(" {term}"));
    }
    let at = where_brace(query).ok_or_else(|| anyhow!("could not find the query's WHERE clause to bind parameters"))?;
    Ok(format!("{} VALUES ({vars} ) {{ ({vals} ) }} {}", &query[..=at], &query[at + 1..]))
}

/// Byte offset of the `{` that opens the WHERE group: the first top-level `{`, or for
/// CONSTRUCT with a template, the one after the template. Skips strings, IRIs and comments.
fn where_brace(q: &str) -> Option<usize> {
    let b = q.as_bytes();
    let upper = q.to_ascii_uppercase();
    let construct_template = {
        // CONSTRUCT { … } WHERE { … } has two top-level groups; CONSTRUCT WHERE { … } has one.
        upper.find("CONSTRUCT").map(|i| !upper[i + 9..].trim_start().starts_with("WHERE")).unwrap_or(false)
    };
    let mut skip_first = construct_template;
    let mut depth = 0i32;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' | b'\'' => {
                let quote = b[i];
                let long = i + 2 < b.len() && b[i + 1] == quote && b[i + 2] == quote;
                i += if long { 3 } else { 1 };
                while i < b.len() {
                    if b[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if b[i] == quote && (!long || (i + 2 < b.len() && b[i + 1] == quote && b[i + 2] == quote)) {
                        i += if long { 2 } else { 0 };
                        break;
                    }
                    i += 1;
                }
            }
            b'<' => {
                // An IRI has no whitespace before its closing '>'; otherwise it is an operator.
                if let Some(end) = q[i + 1..].find(|c: char| c == '>' || c.is_whitespace())
                    && q.as_bytes()[i + 1 + end] == b'>'
                {
                    i += end + 1;
                }
            }
            b'{' => {
                if depth == 0 {
                    if skip_first {
                        skip_first = false;
                    } else {
                        return Some(i);
                    }
                }
                depth += 1;
            }
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod bind_tests {
    use super::*;

    #[test]
    fn binds_unprojected_variables_safely() {
        let iri: Term = NamedNode::new_unchecked("http://example.com/a").into();
        let nasty: Term = Literal::new_simple_literal("x\" } DROP ALL #").into();
        let q = "PREFIX ex: <http://example.com/#> SELECT ?s WHERE { ?s ex:p ?o FILTER(?o != \"{\") }";
        let out = bind_params(q, &[("o".into(), iri.clone()), ("t".into(), nasty)]).unwrap();
        assert!(out.contains("VALUES ( ?o ?t ) { ( <http://example.com/a> \"x\\\" } DROP ALL #\" ) }"), "{out}");
        let _ = SparqlEvaluator::new().parse_query(&out).unwrap();
        let c = "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }";
        let out = bind_params(c, &[("s".into(), iri)]).unwrap();
        assert!(out.starts_with("CONSTRUCT { ?s ?p ?o } WHERE { VALUES"), "{out}");
    }
}
