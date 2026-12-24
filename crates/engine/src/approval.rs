//! What it takes to approve a change, and what is written down about it.
//!
//! A change is checked with SHACL and the graph rules, as it would be published, before anybody
//! can approve it. Each approval and rejection is then recorded in the ledger
//! ([`invariant_ledger`]) with a digest of what was agreed to, and publishing refuses a
//! proposal whose record does not fit what it says by now. The review queue is where changes wait;
//! it is not what says that they were approved.

use crate::app::App;
use crate::domains::DomainChange;
use anyhow::{Result, anyhow, bail};
use invariant_ledger::{Decision, Ledger};
use invariant_semantic::review::{Proposal, ProposalKind, Status};
use invariant_semantic::store::Changeset;
use serde_json::Value;

/// Parts of a proposal that may change while it waits without changing what it says: where it is
/// kept, what it was compared with, and how to undo it.
fn agreed(kind: ProposalKind, payload: &Value) -> Value {
    let mut p = payload.clone();
    if let Value::Object(map) = &mut p {
        for gone in ["expected", "undo"] {
            map.remove(gone);
        }
        // For a change of domains this is the change itself.
        if kind != ProposalKind::Domain {
            map.remove("domain");
            for inner in ["page", "asset_page", "metric"] {
                if let Some(Value::Object(o)) = map.get_mut(inner) {
                    o.remove("domain");
                }
            }
        }
    }
    p
}

impl App {
    /// The statements of a proposal and the digest of all that agreeing to it means.
    fn agreement(&self, p: &Proposal) -> Result<(Changeset, String)> {
        let cs = self.review.whole(p)?.changeset()?;
        let kind = format!("{:?}", p.kind);
        let digest = Ledger::digest_of(&kind, &cs.added, &cs.removed, &agreed(p.kind, &p.payload).to_string());
        Ok((cs, digest))
    }

    /// Fails unless the last decision about a proposal approved what it says now.
    pub(crate) fn approved_as_it_is(&self, p: &Proposal) -> Result<()> {
        let digest = self.agreement(p)?.1;
        match self.ks.ledger.decision(&self.ks.iris, &p.id) {
            Some(d) if d.approved && d.digest == digest => Ok(()),
            Some(d) if d.approved => bail!("\"{}\" changed after it was approved; look at it again", p.title),
            _ => bail!("\"{}\" has no recorded approval", p.title),
        }
    }

    /// The SHACL shapes and graph rules on what publishing these would give.
    fn publishable(&self, set: &[Proposal], reviewer: &str) -> Result<()> {
        let (domains, others): (Vec<&Proposal>, Vec<&Proposal>) = set.iter().partition(|p| p.kind == ProposalKind::Domain);
        let mut cs = Changeset::default();
        for p in domains {
            cs.extend(self.domain_statements(serde_json::from_value::<DomainChange>(p.payload["domain"].clone())?));
        }
        let others: Vec<Proposal> = others.into_iter().filter(|p| p.key != crate::waiting::RELATIONS || set.len() == 1).cloned().collect();
        if !others.is_empty() {
            cs.extend(self.compile(&others, reviewer)?.cs);
        }
        self.check_statements(cs)
    }

    /// Refuses an approval of changes that could not be published: with those approved already,
    /// or by themselves where one of those is what stands in the way.
    fn may_be_approved(&self, new: &[Proposal], reviewer: &str) -> Result<()> {
        let waiting: Vec<Proposal> = self.review.approved_unpublished().into_iter().filter(|p| new.iter().all(|n| n.id != p.id)).collect();
        let together: Vec<Proposal> = waiting.iter().chain(new).cloned().collect();
        let Err(e) = self.publishable(&together, reviewer) else { return Ok(()) };
        if !waiting.is_empty() && self.publishable(&waiting, reviewer).is_err() {
            return self.publishable(new, reviewer);
        }
        Err(e)
    }

    /// Approves or rejects, and records it. Returns how many were decided and what failed.
    /// Approvals are checked together first: none is given if the change cannot be published.
    pub(crate) fn settle_all(&self, ids: &[String], approve: bool, reviewer: &str, note: Option<&str>) -> Result<(usize, Vec<String>)> {
        let (mut open, mut errors) = (vec![], vec![]);
        for id in ids {
            match self.review.get(id) {
                Some(p) if matches!(p.status, Status::Pending | Status::Approved | Status::Rejected) => open.push(p),
                Some(p) => errors.push(format!("{id}: proposal is {:?} and can no longer change", p.status)),
                None => errors.push(format!("{id}: not found")),
            }
        }
        if open.is_empty() {
            return Ok((0, errors));
        }
        if approve {
            let changes: Vec<Proposal> = open.iter().filter(|p| p.kind != ProposalKind::Ambiguity).cloned().collect();
            if !changes.is_empty() {
                self.may_be_approved(&changes, reviewer)?;
            }
        }
        let mut statements = Vec::with_capacity(open.len());
        for p in &open {
            // What was worked out again while it was checked is what gets approved.
            let p = self.review.get(&p.id).ok_or_else(|| anyhow!("proposal {} not found", p.id))?;
            let (cs, digest) = self.agreement(&p)?;
            statements.push((p, cs, digest));
        }
        let decisions: Vec<Decision<'_>> = statements.iter().map(|(p, cs, digest)| decision(p, cs, digest.clone(), approve, reviewer, note, None)).collect();
        self.ks.ledger.decide(&self.ks.iris, &decisions)?;
        let ids: Vec<String> = statements.iter().map(|s| s.0.id.clone()).collect();
        let done = if ids.len() == 1 {
            self.review.decide(&ids[0], approve, reviewer, note.map(str::to_string))?;
            (1, vec![])
        } else {
            self.review.decide_all(&ids, approve, reviewer)?
        };
        errors.extend(done.1);
        Ok((done.0, errors))
    }
}

/// From this many statements on, only their digest is kept with the decision.
const KEPT: usize = 5_000;

fn decision<'a>(p: &'a Proposal, cs: &'a Changeset, digest: String, approved: bool, by: &'a str, note: Option<&'a str>, at: Option<&'a str>) -> Decision<'a> {
    let small = cs.added.len() + cs.removed.len() <= KEPT;
    Decision {
        proposal: &p.id,
        approved,
        by,
        title: &p.title,
        subject: &p.subject,
        object: &p.object,
        proposed_by: &p.proposed_by,
        note,
        digest,
        added: if small { &cs.added } else { &[] },
        removed: if small { &cs.removed } else { &[] },
        at,
    }
}
