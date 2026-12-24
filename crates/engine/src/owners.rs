//! Who may approve a change. A definition names its owner, such as `Finance`; an administrator says
//! which people that is, the owner and their delegates. A domain can have an owner too, for all in
//! it that has none of its own. Administrators may always approve. What nobody owns, everybody who
//! may review can approve.
//!
//! The server says who is asking with [`acting`]. Every approval and every change that is published
//! without one passes the checks here.

use crate::app::App;
use anyhow::{Result, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::inv;
pub use invariant_query::person::{Person, person};
use invariant_semantic::oxigraph::model::*;
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::review::Proposal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub(crate) const STATE: &str = "owners.json";

#[derive(schemars::JsonSchema, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Owners {
    /// The email addresses of the accounts that decide for an owner.
    pub people: BTreeMap<String, Vec<String>>,
    /// The owner of a domain, by its short name.
    pub domains: BTreeMap<String, String>,
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

impl Owners {
    fn may(&self, person: &Person, owner: &str) -> bool {
        let Some(email) = &person.email else { return person.admin };
        person.admin
            || (owner.contains('@') && same(owner, email))
            || self.people.iter().any(|(name, all)| name.trim().to_lowercase() == owner.trim().to_lowercase() && all.iter().any(|e| same(e, email)))
    }
}

/// The owner that is published for a thing. Who uploaded a document does not own a definition.
fn owner(store: &Store, iri: &str) -> Option<String> {
    let about = store.iri(iri, inv::CALCULATES);
    store.text(iri, inv::OWNER).or_else(|| store.text(&about?, inv::OWNER)).filter(|o| !o.trim().is_empty() && !store.is_a(iri, inv::DOCUMENT))
}

fn owners_of<'a>(store: &Store, quads: impl Iterator<Item = &'a Quad>) -> BTreeSet<String> {
    let subjects: HashSet<&str> = quads.filter_map(|q| if let NamedOrBlankNode::NamedNode(n) = &q.subject { Some(n.as_str()) } else { None }).collect();
    subjects.into_iter().filter_map(|s| owner(store, s)).collect()
}

fn refuse(missing: &[String]) -> anyhow::Error {
    anyhow::anyhow!("{} owns this. Only the owner, a delegate or an administrator can approve it. An administrator says who that is under Settings, Access", missing.join(" and "))
}

impl App {
    pub fn owners(&self) -> Owners {
        self.owners.read().clone()
    }

    pub fn set_owners(&self, mut to: Owners) -> Result<()> {
        to.people = to.people.into_iter().map(|(name, all)| (name.trim().to_string(), all.into_iter().map(|e| e.trim().to_lowercase()).filter(|e| !e.is_empty()).collect())).collect();
        to.domains.retain(|_, owner| !owner.trim().is_empty());
        let mut names = HashSet::new();
        if let Some(name) = to.people.keys().find(|n| n.is_empty() || !names.insert(n.to_lowercase())) {
            bail!("{}", if name.is_empty() { "an owner needs a name".into() } else { format!("{name} is there twice") });
        }
        self.ks.state.write(STATE, &to)?;
        *self.owners.write() = to;
        self.emit("review");
        Ok(())
    }

    /// Who has to agree to a proposal. The owner that is published counts, not the one that the
    /// proposal would like to have.
    pub fn owners_for(&self, p: &Proposal) -> Result<BTreeSet<String>> {
        let whole = self.review.whole(p).unwrap_or_else(|_| p.clone());
        let cs = if whole.aside.is_none() { whole.changeset()? } else { Default::default() };
        let v = self.ks.read();
        let mut out = owners_of(v.store, cs.added.iter().chain(&cs.removed));
        out.extend([&p.subject, &p.object].into_iter().filter_map(|i| owner(v.store, i)));
        if out.is_empty() {
            // Names can be proposed for tables of several domains at once.
            let named = p.payload["changes"].as_array().into_iter().flatten().filter_map(|c| c["iri"].as_str()).filter_map(|i| self.physical_domain()(i));
            let domains: BTreeSet<String> = named.chain([p.domain.clone()]).collect();
            let known = self.owners.read();
            out.extend(domains.iter().filter_map(|d| known.domains.get(d).cloned()));
        }
        if out.is_empty() {
            out.extend(
                cs.added
                    .iter()
                    .filter(|q| q.predicate == inv::OWNER)
                    .filter(|q| !cs.added.iter().any(|t| t.subject == q.subject && t.object == Term::from(inv::DOCUMENT.into_owned())))
                    .filter_map(|q| if let Term::Literal(l) = &q.object { Some(l.value().to_string()) } else { None }),
            );
        }
        Ok(out)
    }

    /// Whether whoever asks may approve a proposal.
    pub(crate) fn may_approve(&self, p: &Proposal) -> Result<()> {
        let Some(person) = person().filter(|p| !p.admin) else { return Ok(()) };
        self.may_decide_for(&person, self.owners_for(p)?)
    }

    fn may_decide_for(&self, person: &Person, owners: BTreeSet<String>) -> Result<()> {
        let known = self.owners.read();
        let missing: Vec<String> = owners.into_iter().filter(|o| !known.may(person, o)).collect();
        if missing.is_empty() { Ok(()) } else { Err(refuse(&missing)) }
    }

    /// The same for a metric that somebody vouches for the result of.
    pub(crate) fn may_vouch_for(&self, metrics: &[String]) -> Result<()> {
        let Some(person) = person().filter(|p| !p.admin) else { return Ok(()) };
        let owners = {
            let v = self.ks.read();
            metrics.iter().filter_map(|m| owner(v.store, self.ks.iris.metric(m).as_str())).collect()
        };
        self.may_decide_for(&person, owners)
    }

    /// Nobody gets around an owner with an import, a rollback or a change that is never reviewed.
    pub(crate) fn may_change<'a>(&self, store: &Store, quads: impl Iterator<Item = &'a Quad>) -> Result<()> {
        let Some(person) = person().filter(|p| !p.admin) else { return Ok(()) };
        self.may_decide_for(&person, owners_of(store, quads))
    }

    /// The same for what has no owner of its own, such as tables and their names.
    pub(crate) fn may_change_in<'a>(&self, domains: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let Some(person) = person().filter(|p| !p.admin) else { return Ok(()) };
        let owners = {
            let known = self.owners.read();
            domains.into_iter().filter_map(|d| known.domains.get(d).cloned()).collect()
        };
        self.may_decide_for(&person, owners)
    }
}
