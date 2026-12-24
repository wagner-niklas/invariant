//! The review queue. Every change to meaning — a concept match, a code-list binding, a
//! value mapping, an alias, an external link — is a proposal with evidence. Nothing a
//! proposal contains reaches the published graph until a reviewer approves it and it is
//! published as part of a revision.

use crate::store::{Changeset, quads_to_nquads};
use anyhow::{Result, anyhow, bail};
use invariant_state::State;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(schemars::JsonSchema, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    ConceptMatch,
    CodeListBinding,
    ValueMapping,
    Alias,
    ExternalLink,
    /// Entries of a dictionary linked to Wikidata, with names and facts from there.
    WorldLinks,
    SchemaChange,
    StaleLink,
    Ambiguity,
    Relationship,
    View,
    Metric,
    Rule,
    Knowledge,
    SemanticResource,
    AssetPage,
    /// Names, descriptions and sensitivity of tables and columns, or the glossary behind them.
    Names,
    EntitySet,
    /// Entity matching is switched off for a column: its mappings are removed.
    Unbinding,
    /// Entities read from tables, places read from columns, or how entities belong together.
    Entities,
    /// A domain, or what belongs to it. It holds what to do, not statements: publishing does it.
    Domain,
}

impl ProposalKind {
    pub fn title(self) -> &'static str {
        match self {
            ProposalKind::ConceptMatch => "Concept match",
            ProposalKind::CodeListBinding => "Column dictionary",
            ProposalKind::ValueMapping => "Column exception",
            ProposalKind::Alias => "Alias",
            ProposalKind::ExternalLink => "External link",
            ProposalKind::WorldLinks => "Links to Wikidata",
            ProposalKind::SchemaChange => "Schema change",
            ProposalKind::StaleLink => "Stale link",
            ProposalKind::Ambiguity => "Ambiguity",
            ProposalKind::Relationship => "Relationship",
            ProposalKind::View => "View",
            ProposalKind::Metric => "Metric",
            ProposalKind::Rule => "Rule",
            ProposalKind::Knowledge => "Concept page",
            ProposalKind::SemanticResource => "Semantic resource",
            ProposalKind::AssetPage => "Asset page",
            ProposalKind::Names => "Names and descriptions",
            ProposalKind::EntitySet => "Value dictionary",
            ProposalKind::Unbinding => "Dictionary off",
            ProposalKind::Entities => "Entities",
            ProposalKind::Domain => "Domain",
        }
    }
}

#[derive(schemars::JsonSchema, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Approved,
    Rejected,
    Published,
    Superseded,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Evidence {
    pub label: String,
    pub detail: String,
    #[serde(default)]
    pub weight: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    /// Deduplication key: re-running discovery never creates the same proposal twice.
    pub key: String,
    pub kind: ProposalKind,
    pub domain: String,
    pub title: String,
    pub subject: String,
    pub object: String,
    pub confidence: f64,
    pub evidence: Vec<Evidence>,
    /// Who proposed it: `rules`, `llm:<provider>/<model>` or `human:<name>`.
    pub proposed_by: String,
    pub status: Status,
    pub created_at: String,
    pub reviewed_by: Option<String>,
    pub reviewed_at: Option<String>,
    pub published_in: Option<u64>,
    pub note: Option<String>,
    pub added: String,
    pub removed: String,
    /// Set where the statements are many: they are kept apart of their own and the two texts
    /// are empty. [`ReviewQueue::whole`] has them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aside: Option<Aside>,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// What is known about statements that are kept apart.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Aside {
    pub added: usize,
    pub removed: usize,
    pub digest: String,
}

/// From this size on, in bytes, statements are kept apart. The queue is written as a whole
/// each time somebody decides something.
const MANY: usize = 200_000;

fn statements(text: &str) -> usize {
    text.lines().filter(|l| !l.trim().is_empty()).count()
}

impl Proposal {
    /// How many statements it adds and removes.
    pub fn size(&self) -> (usize, usize) {
        self.aside.as_ref().map_or_else(|| (statements(&self.added), statements(&self.removed)), |a| (a.added, a.removed))
    }

    /// Two proposals with the same digest say the same.
    pub fn digest(&self) -> String {
        self.aside.as_ref().map_or_else(
            || {
                let mut h = Sha256::new();
                h.update(&self.added);
                h.update([0]);
                h.update(&self.removed);
                hex::encode(&h.finalize()[..12])
            },
            |a| a.digest.clone(),
        )
    }

    /// Found by discovery or suggested by a model, not asked for by a person or agent.
    pub fn found(&self) -> bool {
        self.proposed_by == "rules" || self.proposed_by.starts_with("llm:")
    }

    pub fn new(kind: ProposalKind, key: String, domain: &str, title: String, subject: String, object: String, confidence: f64, evidence: Vec<Evidence>, cs: &Changeset) -> Proposal {
        Proposal {
            id: uuid::Uuid::now_v7().to_string(),
            key,
            kind,
            domain: domain.to_string(),
            title,
            subject,
            object,
            confidence,
            evidence,
            proposed_by: "rules".into(),
            status: Status::Pending,
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            reviewed_by: None,
            reviewed_at: None,
            published_in: None,
            note: None,
            added: quads_to_nquads(&cs.added),
            removed: quads_to_nquads(&cs.removed),
            aside: None,
            flags: vec![],
            payload: serde_json::Value::Null,
        }
    }
    pub fn changeset(&self) -> Result<Changeset> {
        if self.aside.is_some() {
            bail!("the statements of \"{}\" are kept apart", self.title);
        }
        Changeset::from_nquads(&self.added, &self.removed)
    }
}

pub struct ReviewQueue {
    items: RwLock<Vec<Proposal>>,
    state: Arc<State>,
    /// Goes up when what waits may have changed.
    changes: AtomicU64,
}

/// The documents of the queue: the proposals, and the statements of large ones.
const QUEUE: &str = "review.json";
const APART: &str = "waiting-changes/";

fn file_of(p: &Proposal, a: &Aside) -> String {
    format!("{}-{}.json", p.id, a.digest)
}

/// How much waits. The values of one column that nothing explains are one question.
#[derive(Clone, Debug, Default, Serialize)]
pub struct QueueCounts {
    pub pending: usize,
    /// How many of the pending ones were found, not asked for.
    pub found: usize,
    /// How many of those are relationships between tables.
    pub connections: usize,
    /// The found ones by kind, so that each is offered where it belongs.
    pub kinds: std::collections::BTreeMap<ProposalKind, usize>,
    pub approved: usize,
    pub rejected: usize,
    pub published: usize,
}

impl ReviewQueue {
    pub fn open(state: Arc<State>) -> Result<ReviewQueue> {
        let items: Vec<Proposal> = state.read(QUEUE)?;
        let queue = ReviewQueue { items: RwLock::new(items), state, changes: AtomicU64::new(0) };
        queue.tidy(&queue.items.read());
        Ok(queue)
    }

    /// Keeps the statements apart if they are many.
    fn set_aside(&self, p: &mut Proposal) -> Result<()> {
        if p.aside.is_some() || p.added.len() + p.removed.len() < MANY {
            return Ok(());
        }
        let ((added, removed), digest) = (p.size(), p.digest());
        let aside = Aside { added, removed, digest };
        let (name, texts) = (file_of(p, &aside), (std::mem::take(&mut p.added), std::mem::take(&mut p.removed)));
        self.state.write(&format!("{APART}{name}"), &texts)?;
        p.aside = Some(aside);
        Ok(())
    }

    /// The proposal with all of its statements.
    pub fn whole(&self, p: &Proposal) -> Result<Proposal> {
        let Some(a) = &p.aside else { return Ok(p.clone()) };
        let name = file_of(p, a);
        let gone = || anyhow!("the statements of \"{}\" are not kept any more; look at its revision, or let it be found again", p.title);
        let kept = self.state.get(&format!("{APART}{name}"))?.ok_or_else(gone)?;
        let (added, removed) = serde_json::from_slice(&kept)?;
        let whole = Proposal { added, removed, aside: None, ..p.clone() };
        if whole.digest() != a.digest {
            bail!("the kept statements of \"{}\" are damaged; reject it and let it be found again", p.title);
        }
        Ok(whole)
    }

    /// Removes the files nobody can publish any more. A published change is in its revision.
    fn tidy(&self, items: &[Proposal]) {
        let needed: HashSet<String> = items.iter().filter(|p| !matches!(p.status, Status::Published | Status::Superseded)).filter_map(|p| Some(file_of(p, p.aside.as_ref()?))).collect();
        for name in self.state.names(APART).unwrap_or_default() {
            if !needed.contains(&name[APART.len()..]) {
                // What could not be removed now is removed the next time.
                let _ = self.state.remove(&name);
            }
        }
    }

    /// Whoever keeps something made from relationships that wait makes it again when this number
    /// is another one.
    pub fn relationships_changed(&self) -> u64 {
        self.changes.load(Ordering::SeqCst)
    }

    fn changed<'a>(&self, mut what: impl Iterator<Item = &'a Proposal>) {
        if what.any(|p| p.kind == ProposalKind::Relationship) {
            self.changes.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn save(&self, items: &[Proposal]) -> Result<()> {
        self.state.write(QUEUE, items)?;
        if items.iter().any(|p| p.aside.is_some()) {
            self.tidy(items);
        }
        Ok(())
    }

    /// Adds proposals, skipping keys that already exist unless the earlier one was
    /// rejected/superseded and the evidence changed. Returns the number added.
    pub fn submit(&self, props: Vec<Proposal>) -> Result<Vec<String>> {
        let mut items = self.items.write();
        let mut added = vec![];
        for mut p in props {
            self.set_aside(&mut p)?;
            // What people define or select is changed again after it was published; what discovery finds is not asked twice.
            let defined = matches!(p.kind, ProposalKind::View | ProposalKind::Metric | ProposalKind::Rule | ProposalKind::SchemaChange | ProposalKind::Entities | ProposalKind::Domain);
            let existing = items.iter().position(|e| e.key == p.key && (matches!(e.status, Status::Pending | Status::Approved) || e.status == Status::Published && !defined));
            match existing {
                Some(i) if items[i].status == Status::Pending && items[i].digest() != p.digest() => {
                    // Same question, new content (for example the source changed): refresh it.
                    let id = items[i].id.clone();
                    let mut p = self.whole(&p)?;
                    p.id = id.clone();
                    self.set_aside(&mut p)?;
                    items[i] = p;
                    added.push(id);
                }
                Some(_) => {}
                None => {
                    added.push(p.id.clone());
                    items.push(p);
                }
            }
        }
        self.save(&items)?;
        self.changed(items.iter().rev().filter(|p| added.contains(&p.id)));
        Ok(added)
    }

    pub fn list(&self) -> Vec<Proposal> {
        self.items.read().clone()
    }

    pub fn get(&self, id: &str) -> Option<Proposal> {
        self.items.read().iter().find(|p| p.id == id).cloned()
    }

    pub fn find_key(&self, key: &str) -> Option<Proposal> {
        self.items.read().iter().rev().find(|p| p.key == key).cloned()
    }

    /// Changes proposals still waiting, for example after what they are about moved to
    /// another domain. `change` says whether it changed the proposal.
    pub fn update_waiting(&self, mut change: impl FnMut(&mut Proposal) -> Result<bool>) -> Result<usize> {
        let mut items = self.items.write();
        // Nothing is kept unless every change succeeds.
        let mut next = items.clone();
        let mut changed = 0;
        for p in next.iter_mut().filter(|p| matches!(p.status, Status::Pending | Status::Approved)) {
            let mut whole = self.whole(p)?;
            if change(&mut whole)? {
                self.set_aside(&mut whole)?;
                *p = whole;
                changed += 1;
            }
        }
        if changed > 0 {
            self.save(&next)?;
            *items = next;
        }
        Ok(changed)
    }

    pub fn counts(&self) -> QueueCounts {
        let items = self.items.read();
        let mut c = QueueCounts::default();
        let mut columns = std::collections::HashSet::new();
        for p in items.iter() {
            match p.status {
                Status::Pending if p.kind == ProposalKind::Ambiguity && p.payload["field"].as_str().is_some_and(|f| !columns.insert(f)) => {}
                Status::Pending => {
                    c.pending += 1;
                    if p.found() {
                        c.found += 1;
                        *c.kinds.entry(p.kind).or_default() += 1;
                    }
                    c.connections += usize::from(p.found() && p.kind == ProposalKind::Relationship);
                }
                Status::Approved => c.approved += 1,
                Status::Rejected => c.rejected += 1,
                Status::Published => c.published += 1,
                Status::Superseded => {}
            }
        }
        c
    }

    pub fn decide(&self, id: &str, approve: bool, reviewer: &str, note: Option<String>) -> Result<Proposal> {
        let mut items = self.items.write();
        let p = items.iter_mut().find(|p| p.id == id).ok_or_else(|| anyhow!("proposal {id} not found"))?;
        Self::settle(p, approve, reviewer, note)?;
        let out = p.clone();
        self.save(&items)?;
        self.changed(std::iter::once(&out));
        Ok(out)
    }

    /// Decides many at once and saves once. Returns how many were decided and what failed.
    pub fn decide_all(&self, ids: &[String], approve: bool, reviewer: &str) -> Result<(usize, Vec<String>)> {
        let mut items = self.items.write();
        let at: HashMap<String, usize> = items.iter().enumerate().map(|(i, p)| (p.id.clone(), i)).collect();
        let (mut done, mut errors) = (0, vec![]);
        for id in ids {
            match at.get(id).ok_or_else(|| anyhow!("not found")).and_then(|i| Self::settle(&mut items[*i], approve, reviewer, None)) {
                Ok(()) => done += 1,
                Err(e) => errors.push(format!("{id}: {e:#}")),
            }
        }
        self.save(&items)?;
        self.changed(at.iter().filter(|(id, _)| ids.contains(id)).map(|(_, i)| &items[*i]));
        Ok((done, errors))
    }

    fn settle(p: &mut Proposal, approve: bool, reviewer: &str, note: Option<String>) -> Result<()> {
        if !matches!(p.status, Status::Pending | Status::Approved | Status::Rejected) {
            bail!("proposal is {:?} and can no longer change", p.status);
        }
        p.status = if approve { Status::Approved } else { Status::Rejected };
        p.reviewed_by = Some(reviewer.to_string());
        p.reviewed_at = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        if note.is_some() {
            p.note = note;
        }
        Ok(())
    }

    /// Puts approved proposals back to those that wait, for example because publishing failed.
    pub fn reopen(&self, ids: &[String]) -> Result<()> {
        let mut items = self.items.write();
        for p in items.iter_mut().filter(|p| p.status == Status::Approved && ids.contains(&p.id)) {
            (p.status, p.reviewed_by, p.reviewed_at) = (Status::Pending, None, None);
        }
        self.save(&items)
    }

    /// Whether somebody rejected exactly this before.
    pub fn refused(&self, p: &Proposal) -> bool {
        self.find_key(&p.key).is_some_and(|old| old.status == Status::Rejected && old.digest() == p.digest())
    }

    /// Edits a pending proposal (for example to change a link type to identity).
    pub fn update<F: FnOnce(&mut Proposal) -> Result<()>>(&self, id: &str, f: F) -> Result<Proposal> {
        let mut items = self.items.write();
        let p = items.iter_mut().find(|p| p.id == id).ok_or_else(|| anyhow!("proposal {id} not found"))?;
        if p.status != Status::Pending {
            bail!("only pending proposals can be edited");
        }
        f(p)?;
        let out = p.clone();
        self.save(&items)?;
        Ok(out)
    }

    /// Retires proposals that a later decision replaced, so the same question can be asked
    /// again.
    pub fn supersede(&self, ids: &[String], why: &str) -> Result<()> {
        let mut items = self.items.write();
        for p in items.iter_mut() {
            if ids.contains(&p.id) && p.status != Status::Superseded {
                p.status = Status::Superseded;
                p.flags.push(why.to_string());
            }
        }
        self.changed(items.iter().filter(|p| ids.contains(&p.id)));
        self.save(&items)
    }

    pub fn approved_unpublished(&self) -> Vec<Proposal> {
        self.items.read().iter().filter(|p| p.status == Status::Approved).cloned().collect()
    }

    pub fn mark_published(&self, ids: &[String], revision: u64) -> Result<()> {
        let mut items = self.items.write();
        for p in items.iter_mut() {
            if ids.contains(&p.id) {
                p.status = Status::Published;
                p.published_in = Some(revision);
            }
        }
        self.save(&items)
    }

    /// Marks proposals as superseded (for example when a rollback undoes them).
    pub fn mark_rolled_back(&self, after_revision: u64) -> Result<usize> {
        let mut items = self.items.write();
        let mut n = 0;
        for p in items.iter_mut() {
            if p.status == Status::Published && p.published_in.map(|r| r > after_revision).unwrap_or(false) {
                p.status = Status::Superseded;
                p.flags.push(format!("rolled back to revision {after_revision}"));
                n += 1;
            }
        }
        self.save(&items)?;
        Ok(n)
    }
}
