//! Who last changed a resource and who approved it, read from the revision log.

use crate::okf::{Change, Changes};
use crate::review::{Proposal, ReviewQueue};
use crate::store::{Changeset, KnowledgeStore, RevisionKind, RevisionMeta};
use anyhow::Result;
use chrono::{DateTime, Utc};
use invariant_core::vocab::inv;
use oxigraph::model::*;
use std::collections::{BTreeSet, HashMap, HashSet};

fn time(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.to_utc())
}

/// What a changeset says something about. Counting the rows again changes no meaning.
fn subjects(cs: &Changeset) -> HashSet<&str> {
    let measured = [inv::FINGERPRINT, inv::ROW_ESTIMATE, inv::DISTINCT_ESTIMATE];
    cs.added
        .iter()
        .chain(&cs.removed)
        .filter(|q| !measured.contains(&q.predicate.as_ref()))
        .filter_map(|q| if let NamedOrBlankNode::NamedNode(s) = &q.subject { Some(s.as_str()) } else { None })
        .collect()
}

/// A change that went through the review queue: written when it was proposed, approved later.
fn proposed(of: &[&Proposal]) -> Option<Change> {
    let last = of.iter().max_by_key(|p| time(&p.created_at))?;
    let mut reviewers = of.iter().map(|p| Some((p.reviewed_by.clone()?, time(p.reviewed_at.as_deref()?)?)));
    // One approval stands for the content only if the same reviewer approved all of it.
    let first = reviewers.next().flatten();
    let reviewed = reviewers.fold(first, |a, b| {
        let (a, b) = (a?, b?);
        (a.0 == b.0).then(|| (a.0, a.1.max(b.1)))
    });
    let at = time(&last.created_at)?;
    Some(Change { by: last.proposed_by.clone(), at, reviewed: reviewed.filter(|r| r.1 >= at) })
}

/// The last change up to revision `upto` of each resource in `wanted`. `graphs` are the graphs
/// they are described in: other revisions need not be read.
pub fn last_changes(ks: &KnowledgeStore, review: &ReviewQueue, upto: u64, graphs: &HashSet<&str>, wanted: &BTreeSet<String>) -> Result<Changes> {
    let mut open: HashSet<&str> = wanted.iter().map(String::as_str).collect();
    let mut out = Changes::new();
    let proposals: HashMap<String, Proposal> = review.list().into_iter().map(|p| (p.id.clone(), p)).collect();
    let revisions: Vec<RevisionMeta> = ks.revisions().into_iter().filter(|m| m.number <= upto).collect();
    for m in revisions.iter().rev() {
        if open.is_empty() {
            break;
        }
        if !m.graphs.is_empty() && !m.graphs.iter().any(|g| graphs.contains(g.as_str())) {
            continue;
        }
        let Some(published) = time(&m.created_at) else { continue };
        let cs = ks.read_changeset(m.number)?;
        let found: Vec<&str> = subjects(&cs).into_iter().filter_map(|s| open.take(s)).collect();
        let mut of: HashMap<&str, Vec<&Proposal>> = HashMap::new();
        if !found.is_empty() {
            for p in m.proposals.iter().filter_map(|id| proposals.get(id)) {
                // The statements of a large one are only in the revision.
                let cs = if p.aside.is_none() { Some(p.changeset()?) } else { None };
                let about = cs.as_ref().map(subjects);
                for s in found.iter().filter(|s| about.as_ref().is_none_or(|a| a.contains(*s))) {
                    of.entry(s).or_default().push(p);
                }
            }
        }
        for s in found {
            let change = of.get(s).and_then(|ps| proposed(ps)).unwrap_or_else(|| Change {
                // What publishing itself added follows from the proposals, but nobody read it.
                by: if m.kind == RevisionKind::Publish && !m.proposals.is_empty() { "invariant".into() } else { m.author.clone() },
                at: published,
                reviewed: None,
            });
            out.insert(s.to_string(), change);
        }
    }
    Ok(out)
}
