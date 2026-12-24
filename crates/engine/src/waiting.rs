//! Nothing that says what the data means is live before a person agreed to it.
//!
//! What was read from tables, and what somebody typed, is a proposal first. This is the part that
//! puts larger findings into Review, checks that they are still right when somebody publishes
//! them, and takes back what was chosen for them when somebody says no.

use crate::app::App;
use crate::discovery::{Chosen, relationships::Wording};
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{rdf, skos};
use invariant_semantic::oxigraph::model::{NamedNode, NamedOrBlankNode, Term};
use invariant_semantic::review::{Evidence, Proposal, ProposalKind, Status};
use invariant_semantic::store::{Changeset, RevisionMeta};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// The question under which all relationships between entities wait.
pub(crate) const RELATIONS: &str = "entity-relations";

/// Something found or changed that a person has to look at.
pub(crate) struct Finding {
    /// The same key is the same question: a newer answer takes the place of the one that waits.
    pub key: String,
    pub domain: String,
    pub title: String,
    pub subject: String,
    pub evidence: Vec<Evidence>,
    /// The columns whose values it reads.
    pub columns: Vec<String>,
    /// Somebody asked for just this, so it is asked again even if it was rejected before.
    pub asked: bool,
    pub more: Value,
}

pub(crate) fn told(label: &str, detail: impl Into<String>) -> Evidence {
    Evidence { label: label.into(), detail: detail.into(), weight: 0.0 }
}

/// Counts what is on its way, also when that ends early.
struct Following(Arc<App>);
impl Drop for Following {
    fn drop(&mut self) {
        self.0.discovery.following.fetch_sub(1, Ordering::SeqCst);
        self.0.emit("entities");
    }
}

impl App {
    /// Puts a change into Review, in the place of an older one with the same key.
    pub(crate) fn put_forward(&self, f: Finding, cs: &Changeset, head: u64, who: &str) -> Result<Proposal> {
        let mut p = Proposal::new(ProposalKind::Entities, f.key, &f.domain, f.title, f.subject, String::new(), 1.0, f.evidence, cs);
        p.proposed_by = who.into();
        p.payload = f.more;
        p.payload["head"] = json!(head);
        p.payload["columns"] = json!(f.columns);
        // Taking much away is said where everybody sees it, also next to many others.
        p.flags = self.effect(cs).warnings;
        if !f.asked
            && self.review.refused(&p)
            && let Some(old) = self.review.find_key(&p.key)
        {
            return Ok(old);
        }
        if let Some(old) = self.review.find_key(&p.key).filter(|o| matches!(o.status, Status::Pending | Status::Approved)) {
            if old.digest() == p.digest() {
                return Ok(old);
            }
            if !old.payload["undo"].is_null() {
                p.payload["undo"] = old.payload["undo"].clone();
            }
            if old.status == Status::Approved {
                self.review.supersede(&[old.id], "something else was found meanwhile")?;
            }
        }
        self.submit_one(p, "Waits for review")
    }

    /// There is nothing to change any more, so nobody has to look at it.
    pub(crate) fn no_longer_waits(&self, key: &str) -> Result<()> {
        if let Some(old) = self.review.find_key(key).filter(|o| matches!(o.status, Status::Pending | Status::Approved)) {
            self.review.supersede(&[old.id], "nothing is left to change")?;
            self.emit("review");
        }
        Ok(())
    }

    /// Remembers what was chosen before, for when somebody rejects the proposal.
    pub(crate) fn undo_with(&self, id: &str, of: &str, key: &str, before: Value) -> Result<()> {
        self.review
            .update(id, |p| {
                if p.payload["undo"][of].get(key).is_none() {
                    p.payload["undo"][of][key] = before;
                }
                Ok(())
            })
            .map(drop)
    }

    /// Somebody said no: what was chosen for it is as it was.
    pub(crate) fn take_back(&self, p: &Proposal) -> Result<()> {
        let undo = &p.payload["undo"];
        if undo.is_null() {
            return Ok(());
        }
        let types: BTreeMap<String, Option<Chosen>> = serde_json::from_value(undo["types"].clone()).unwrap_or_default();
        let relations: BTreeMap<String, Option<Wording>> = serde_json::from_value(undo["relations"].clone()).unwrap_or_default();
        for slug in types.keys() {
            self.discovery.found.lock().remove(slug);
        }
        self.choose(|c| c.restore(types, relations))
    }

    /// The proposal with its statements, as they are right for the graph of now. What changed
    /// since somebody looked at it is not published unseen.
    pub(crate) fn as_approved(&self, p: &Proposal) -> Result<Proposal> {
        let mut whole = self.review.whole(p)?;
        let write = |whole: &mut Proposal, cs: Changeset| (whole.added, whole.removed) = cs.to_nquads();
        if p.kind == ProposalKind::Names {
            // It holds what somebody wrote, so it is applied to the names of now.
            if let Ok(changes) = serde_json::from_value::<Vec<_>>(p.payload["changes"].clone()) {
                write(&mut whole, self.names_changeset(&changes)?);
            } else if let Ok(entries) = serde_json::from_value::<Vec<_>>(p.payload["entries"].clone()) {
                write(&mut whole, self.glossary_changeset(&entries)?.0);
            }
        }
        if p.kind != ProposalKind::Entities || p.payload["head"].as_u64() == Some(self.ks.head()) {
            return Ok(whole);
        }
        if p.key.starts_with("property:") {
            let now = self.property_as_approved(p, whole.changeset()?)?;
            write(&mut whole, now);
            return Ok(whole);
        }
        if p.key.starts_with("meaning:") {
            let now = self.meaning_as_approved(p)?;
            write(&mut whole, now);
            return Ok(whole);
        }
        if let Some(slug) = p.key.strip_prefix("entities:")
            && self.found_at(slug).as_deref() == p.payload["at"].as_str()
        {
            let (now, ..) = self.found_changeset(slug)?;
            // Less than somebody saw is fine: the rest is there by now. More is not.
            let (added, removed) = now.to_nquads();
            let seen = |then: &str, now: &str| {
                let then: HashSet<&str> = then.lines().collect();
                now.lines().all(|l| then.contains(l))
            };
            let same = seen(&whole.added, &added) && seen(&whole.removed, &removed);
            (whole.added, whole.removed) = (added, removed);
            if !same {
                self.review.reopen(std::slice::from_ref(&p.id))?;
                self.propose_entities(slug, &p.proposed_by)?;
                bail!("\"{}\": something else was published meanwhile, so this was worked out again. Look at it once more", p.title);
            }
            return Ok(whole);
        }
        let cs = whole.changeset()?;
        let v = self.ks.read();
        let new: HashSet<String> = cs.added.iter().filter(|q| q.predicate == rdf::TYPE || q.predicate == skos::IN_SCHEME).map(|q| q.subject.to_string()).collect();
        let entity = format!("{}entity/", self.ks.iris.base);
        let there = |n: &NamedNode| !n.as_str().starts_with(&entity) || new.contains(&n.to_string()) || v.store.known(n.as_str());
        let right = cs.removed.iter().all(|q| v.store.contains(q).unwrap_or(false))
            && cs.added.iter().all(|q| !matches!(&q.object, Term::NamedNode(o) if !there(o)) && !matches!(&q.subject, NamedOrBlankNode::NamedNode(s) if !there(s)));
        drop(v);
        if !right {
            self.review.supersede(std::slice::from_ref(&p.id), "the graph changed meanwhile")?;
            self.emit("review");
            bail!("\"{}\": what it is about changed meanwhile, so it was taken back. Let it be found again under Extraction", p.title);
        }
        Ok(whole)
    }

    /// Approves these and publishes them as one revision. If that fails they wait as before.
    pub async fn approve_and_publish(self: &Arc<Self>, ids: &[String], who: &str, message: Option<String>) -> Result<RevisionMeta> {
        let chosen: Vec<Proposal> = ids
            .iter()
            .map(|id| self.review.get(id).filter(|p| matches!(p.status, Status::Pending | Status::Approved)).ok_or_else(|| anyhow!("one of them was decided meanwhile; look again")))
            .collect::<Result<_>>()?;
        if let Some(p) = chosen.iter().find(|p| p.kind == ProposalKind::Ambiguity) {
            bail!("\"{}\" is a question; there is nothing to approve", p.title);
        }
        for p in chosen.iter().filter(|p| p.status == Status::Pending) {
            self.may_approve(p).map_err(|e| e.context(format!("\"{}\"", p.title)))?;
        }
        let waited: Vec<String> = chosen.iter().filter(|p| p.status == Status::Pending).map(|p| p.id.clone()).collect();
        if let Some(e) = self.settle_all(&waited, true, who, None)?.1.first() {
            bail!("{e}");
        }
        let message = message.or_else(|| match &chosen[..] {
            [one] => Some(one.title.clone()),
            _ => None,
        });
        let done = self.publish_only(who, message, Some(ids)).await;
        if done.is_err() {
            self.review.reopen(&waited)?;
        }
        self.emit("review");
        done
    }

    /// After entities or relationships between columns went live: others can name them now, so
    /// what belongs together, and the columns that hold such names, are looked for and wait for
    /// review too.
    pub(crate) fn follow_up(self: &Arc<Self>, published: &[Proposal]) {
        let read: Vec<&Proposal> = published.iter().filter(|p| p.kind == ProposalKind::Entities && p.key != RELATIONS && !p.key.starts_with("values:")).collect();
        let Some(first) = read.first().copied().or_else(|| published.iter().find(|p| p.kind == ProposalKind::Relationship)) else { return };
        let who = first.proposed_by.clone();
        let with_paid = read.iter().any(|p| p.payload["paid"] == true);
        let concerned = self.types_concerned(published);
        self.discovery.following.fetch_add(1, Ordering::SeqCst);
        let on_its_way = Following(self.clone());
        self.emit("entities");
        tokio::spawn(async move {
            let app = on_its_way.0.clone();
            let _one = app.discovery.turn.lock().await;
            while app.discovery.progress.lock().running {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            // First, as what the columns name depends on it.
            if let Err(e) = app.properties_follow(&concerned, with_paid, &who).await {
                app.log("error", format!("The values of properties could not be read: {e:#}"));
            }
            if let Err(e) = app.learn_lists() {
                app.log("error", format!("Columns could not be compared with the dictionaries: {e:#}"));
            }
            if let Err(e) = app.read_fitting(None, with_paid, &who).await {
                app.log("error", format!("Columns that a dictionary fits could not be read: {e:#}"));
            }
            if let Err(e) = app.read_new_references(with_paid).await {
                app.log("error", format!("Columns that name entities could not be read: {e:#}"));
            }
            if let Err(e) = app.propose_relationships(&who).await {
                app.log("error", format!("Relationships between entities could not be read: {e:#}"));
            }
        });
    }
}
