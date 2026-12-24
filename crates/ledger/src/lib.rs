//! The record of what was approved, as RDF that is written once and never edited.
//!
//! * **Versions.** Each publication writes, for every resource whose meaning it changed, a named
//!   graph with all that is said about that resource from then on. A later change makes another
//!   graph. A resource that was taken away gets an empty one, marked as a removal.
//! * **Decisions.** Each approval and rejection is a PROV activity with who, when and exactly
//!   which statements were agreed to. Nothing is published whose approval is not here.
//!
//! This is a store of its own, beside the published graph. Queries over the published graph read
//! the union of all its graphs, so an old version in the same store would be answered as if it
//! still held.
//!
//! Every graph has a digest in the index; [`Ledger::verify`] computes them again.

use anyhow::{Context, Result, anyhow, bail};
use invariant_core::vocab::{Iris, inv, nn, prov, rdf, rdfs};
use oxigraph::io::{RdfFormat, RdfParser, RdfSerializer};
use oxigraph::model::*;
use oxigraph::store::Store;
use parking_lot::Mutex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One approved state of a resource.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Version {
    pub iri: String,
    pub of: String,
    pub revision: u64,
    pub created_at: String,
    pub digest: String,
    /// The version before this one.
    pub previous: Option<String>,
    /// The approvals that came with the publication.
    pub approvals: Vec<String>,
    /// The resource was taken away; the graph is empty.
    pub removed: bool,
}

/// What a person, or a program in their place, decided about a proposal.
#[derive(Clone, Debug)]
pub struct Decision<'a> {
    pub proposal: &'a str,
    pub approved: bool,
    pub by: &'a str,
    pub title: &'a str,
    pub subject: &'a str,
    pub object: &'a str,
    pub proposed_by: &'a str,
    pub note: Option<&'a str>,
    /// Over everything that was agreed to, see [`Ledger::digest_of`].
    pub digest: String,
    /// The statements it would add and take away, where they are few enough to keep twice.
    pub added: &'a [Quad],
    pub removed: &'a [Quad],
    /// When it was decided, if that was before now.
    pub at: Option<&'a str>,
}

/// A decision as it is kept.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Decided {
    pub iri: String,
    pub approved: bool,
    pub by: String,
    pub at: String,
    pub digest: String,
}

/// What a publication changed, for [`Ledger::record`].
pub struct Publication<'a> {
    pub revision: u64,
    pub at: &'a str,
    pub author: &'a str,
    pub proposals: &'a [String],
    /// Every approval of the publication speaks for what is written, not only those that name a
    /// resource: for what is derived from all of them.
    pub every_approval: bool,
}

/// A person's decision about two records, each the address of its table and its key.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub a: (String, String),
    pub b: (String, String),
    pub same: bool,
    pub by: String,
}

pub struct Ledger {
    store: Store,
    /// One writer at a time: a version names the one before it.
    writing: Mutex<()>,
}

const VERSION: &str = "https://w3id.org/invariant/ns#Version";
const MATCH: &str = "https://w3id.org/invariant/ns#MatchDecision";
const FIRST_TABLE: &str = "https://w3id.org/invariant/ns#firstTable";
const FIRST_KEY: &str = "https://w3id.org/invariant/ns#firstKey";
const SECOND_TABLE: &str = "https://w3id.org/invariant/ns#secondTable";
const SECOND_KEY: &str = "https://w3id.org/invariant/ns#secondKey";
const DECIDED_BY: &str = "http://purl.org/dc/terms/creator";
const SAME: &str = "https://w3id.org/invariant/ns#same";
const SAME_AS: &str = "http://www.w3.org/2002/07/owl#sameAs";
const DIFFERENT_FROM: &str = "http://www.w3.org/2002/07/owl#differentFrom";
const REMOVAL: &str = "https://w3id.org/invariant/ns#Removal";
const APPROVAL: &str = "https://w3id.org/invariant/ns#Approval";
const REJECTION: &str = "https://w3id.org/invariant/ns#Rejection";
const DIGEST: &str = "https://w3id.org/invariant/ns#digest";
const PROPOSAL: &str = "https://w3id.org/invariant/ns#proposal";
const APPROVED_BY: &str = "https://w3id.org/invariant/ns#approval";
const SEQUENCE: &str = "https://w3id.org/invariant/ns#sequence";
const SPECIALIZATION_OF: &str = "http://www.w3.org/ns/prov#specializationOf";
const INVALIDATED_AT: &str = "http://www.w3.org/ns/prov#invalidatedAtTime";

/// Statements without the graph they are in, one per line and each once, in one order.
fn canonical<'a>(quads: impl Iterator<Item = &'a Quad>) -> BTreeSet<String> {
    quads.map(|q| format!("{} {} {} .", q.subject, q.predicate, q.object)).collect()
}

fn hex_of(lines: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    let mut h = Sha256::new();
    for l in lines {
        h.update(l.as_ref().as_bytes());
        h.update(b"\n");
    }
    hex::encode(h.finalize())
}

fn text(s: &str) -> Term {
    Literal::new_simple_literal(s).into()
}

fn time(s: &str) -> Term {
    Literal::new_typed_literal(s, invariant_core::vocab::xsd_datetime()).into()
}

fn value(t: Term) -> String {
    match t {
        Term::NamedNode(n) => n.into_string(),
        Term::Literal(l) => l.value().to_string(),
        other => other.to_string(),
    }
}

impl Ledger {
    pub fn in_memory() -> Result<Ledger> {
        Ok(Ledger { store: Store::new()?, writing: Mutex::new(()) })
    }

    pub fn open(dir: &Path) -> Result<Ledger> {
        Ok(Ledger { store: Store::open(dir).context("opening the ledger of approved versions")?, writing: Mutex::new(()) })
    }

    /// The raw store, to read with SPARQL. Writing goes through this type only.
    pub fn store(&self) -> &Store {
        &self.store
    }

    fn index(iris: &Iris) -> NamedNode {
        iris.system_graph("ledger")
    }

    fn one(&self, iris: &Iris, s: &NamedNode, p: &str) -> Option<String> {
        let g = Self::index(iris);
        self.store.quads_for_pattern(Some(s.as_ref().into()), Some(nn(p).as_ref()), None, Some(g.as_ref().into())).flatten().next().map(|q| value(q.object))
    }

    fn all(&self, iris: &Iris, s: &NamedNode, p: &str) -> Vec<String> {
        let g = Self::index(iris);
        let mut v: Vec<String> = self.store.quads_for_pattern(Some(s.as_ref().into()), Some(nn(p).as_ref()), None, Some(g.as_ref().into())).flatten().map(|q| value(q.object)).collect();
        v.sort();
        v
    }

    fn pointing(&self, iris: &Iris, p: &str, o: &Term) -> Vec<NamedNode> {
        let g = Self::index(iris);
        self.store
            .quads_for_pattern(None, Some(nn(p).as_ref()), Some(o.as_ref()), Some(g.as_ref().into()))
            .flatten()
            .filter_map(|q| match q.subject {
                NamedOrBlankNode::NamedNode(n) => Some(n),
                _ => None,
            })
            .collect()
    }

    /// The last revision whose versions are all written.
    pub fn head(&self, iris: &Iris) -> u64 {
        self.one(iris, &iris.base_node(), inv::HEAD.as_str()).and_then(|v| v.parse().ok()).unwrap_or(0)
    }

    pub fn version_iri(iris: &Iris, of: &str, revision: u64) -> NamedNode {
        let key = hex::encode(&Sha256::digest(of.as_bytes())[..16]);
        iris.node(&format!("version/{key}/{revision}"))
    }

    fn version(&self, iris: &Iris, v: &NamedNode) -> Option<Version> {
        Some(Version {
            iri: v.as_str().to_string(),
            of: self.one(iris, v, SPECIALIZATION_OF)?,
            revision: self.one(iris, v, inv::REVISION_NUMBER.as_str())?.parse().ok()?,
            created_at: self.one(iris, v, prov::GENERATED_AT.as_str())?,
            digest: self.one(iris, v, DIGEST)?,
            previous: self.one(iris, v, prov::WAS_REVISION_OF.as_str()),
            approvals: self.all(iris, v, APPROVED_BY),
            removed: self.one(iris, v, INVALIDATED_AT).is_some(),
        })
    }

    /// The versions of a resource, the oldest first.
    pub fn versions(&self, iris: &Iris, of: &str) -> Vec<Version> {
        let Ok(of) = NamedNode::new(of) else { return vec![] };
        let mut all: Vec<Version> = self.pointing(iris, SPECIALIZATION_OF, &of.into()).iter().filter_map(|v| self.version(iris, v)).collect();
        all.sort_by_key(|v| v.revision);
        all
    }

    /// The version that held at a revision, if the resource was there then.
    pub fn version_at(&self, iris: &Iris, of: &str, revision: u64) -> Option<Version> {
        self.versions(iris, of).into_iter().rev().find(|v| v.revision <= revision).filter(|v| !v.removed)
    }

    /// The statements of one version or decision, in that graph.
    pub fn graph(&self, graph: &str) -> Result<Vec<Quad>> {
        let g = NamedNode::new(graph).map_err(|e| anyhow!("{graph} is no address: {e}"))?;
        self.store.quads_for_pattern(None, None, None, Some(g.as_ref().into())).map(|q| Ok(q?)).collect()
    }

    pub fn has_graph(&self, graph: &str) -> bool {
        NamedNode::new(graph).is_ok_and(|g| self.store.contains_named_graph(&NamedOrBlankNode::NamedNode(g)).unwrap_or(false))
    }

    fn digest_of_graph(&self, g: &NamedNode) -> Result<String> {
        let quads: Vec<Quad> = self.store.quads_for_pattern(None, None, None, Some(g.as_ref().into())).collect::<Result<_, _>>()?;
        Ok(hex_of(canonical(quads.iter())))
    }

    /// Writes the versions of one publication. `changed` has each resource with everything that
    /// is said about it now; nothing where it was taken away. Writing the same publication again
    /// changes nothing, which is what a restart after a crash does.
    pub fn record(&self, iris: &Iris, publication: &Publication<'_>, changed: &BTreeMap<String, Vec<Quad>>) -> Result<Vec<Version>> {
        let _one = self.writing.lock();
        let index = GraphName::NamedNode(Self::index(iris));
        // Which approvals speak about which resource. One whose statements were too many to
        // keep speaks for all of the publication.
        let approvals: Vec<(String, Option<BTreeSet<String>>)> = publication
            .proposals
            .iter()
            .filter_map(|p| self.decision(iris, p).filter(|d| d.approved))
            .map(|d| {
                let about: BTreeSet<String> = ["added", "removed"].iter().flat_map(|part| self.graph(&format!("{}/{part}", d.iri)).unwrap_or_default()).map(|q| q.subject.to_string()).collect();
                (d.iri, (!about.is_empty()).then_some(about))
            })
            .collect();
        // Only ever added to, so nothing has to be read back while it is written: a transaction
        // that can be read costs many times as much.
        let mut new: Vec<Quad> = vec![];
        let mut gone: Vec<NamedNode> = vec![];
        let mut out = vec![];
        for (of, quads) in changed {
            let subject = NamedNode::new(of).map_err(|e| anyhow!("{of} is no address: {e}"))?;
            let lines = canonical(quads.iter());
            let digest = hex_of(&lines);
            let before = self.versions(iris, of).into_iter().rfind(|v| v.revision < publication.revision);
            let removed = quads.is_empty();
            match &before {
                // Nothing it says changed, for example only where it is kept.
                Some(b) if b.digest == digest && b.removed == removed => continue,
                None if removed => continue,
                _ => {}
            }
            let v = Self::version_iri(iris, of, publication.revision);
            if removed {
                gone.push(v.clone());
            }
            if let Some(there) = self.version(iris, &v) {
                if there.digest != digest {
                    bail!("version {} is written already and says something else; approved versions are never edited", v.as_str());
                }
                out.push(there);
                continue;
            }
            let graph = GraphName::NamedNode(v.clone());
            new.extend(quads.iter().map(|q| Quad::new(q.subject.clone(), q.predicate.clone(), q.object.clone(), graph.clone())));
            let about = subject.to_string();
            let mine: Vec<String> = approvals.iter().filter(|a| publication.every_approval || a.1.as_ref().is_none_or(|s| s.contains(&about))).map(|a| a.0.clone()).collect();
            let mut say = |p: NamedNodeRef<'_>, o: Term| new.push(Quad::new(v.clone(), p.into_owned(), o, index.clone()));
            say(rdf::TYPE, nn(VERSION).into());
            say(rdf::TYPE, prov::ENTITY.into_owned().into());
            if removed {
                say(rdf::TYPE, nn(REMOVAL).into());
                say(nn(INVALIDATED_AT).as_ref(), time(publication.at));
            }
            say(nn(SPECIALIZATION_OF).as_ref(), subject.into());
            say(inv::REVISION_NUMBER, Literal::from(publication.revision as i64).into());
            say(prov::GENERATED_AT, time(publication.at));
            say(prov::WAS_GENERATED_BY, iris.publication(publication.revision).into());
            say(prov::WAS_ATTRIBUTED_TO, iris.agent(publication.author).into());
            say(nn(DIGEST).as_ref(), text(&digest));
            if let Some(b) = &before {
                say(prov::WAS_REVISION_OF, nn(&b.iri).into());
            }
            for a in &mine {
                say(nn(APPROVED_BY).as_ref(), nn(a).into());
            }
            out.push(Version {
                iri: v.into_string(),
                of: of.clone(),
                revision: publication.revision,
                created_at: publication.at.to_string(),
                digest,
                previous: before.map(|b| b.iri),
                approvals: mine,
                removed,
            });
        }
        self.store.extend(new)?;
        // Last, as it says that all versions are written. After a crash before this they are
        // recorded again, which finds them.
        let mut t = self.store.start_transaction()?;
        for v in gone {
            // It has no statements that would make the graph.
            t.insert_named_graph(&NamedOrBlankNode::NamedNode(v));
        }
        let base = iris.base_node();
        for q in t.quads_for_pattern(Some(base.as_ref().into()), Some(inv::HEAD), None, Some(index.as_ref())).collect::<Result<Vec<_>, _>>()? {
            t.remove(&q);
        }
        let head = publication.revision.max(self.head(iris));
        t.insert(&Quad::new(base, inv::HEAD.into_owned(), Literal::from(head as i64), index));
        t.commit()?;
        Ok(out)
    }

    /// Over everything somebody agrees to: the statements, without the graph each is in, and what
    /// else the proposal says to do.
    pub fn digest_of(kind: &str, added: &[Quad], removed: &[Quad], rest: &str) -> String {
        let mut lines: Vec<String> = vec![kind.to_string()];
        lines.extend(canonical(added.iter()).into_iter().map(|l| format!("+ {l}")));
        lines.extend(canonical(removed.iter()).into_iter().map(|l| format!("- {l}")));
        lines.push(rest.to_string());
        hex_of(lines)
    }

    /// Writes down decisions, all or none.
    pub fn decide(&self, iris: &Iris, decisions: &[Decision<'_>]) -> Result<Vec<Decided>> {
        let _one = self.writing.lock();
        let index = GraphName::NamedNode(Self::index(iris));
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut new: Vec<Quad> = vec![];
        let mut out = vec![];
        for d in decisions {
            let at = d.at.unwrap_or(&now);
            let id = uuid::Uuid::now_v7().to_string();
            let a = iris.node(&format!("approval/{id}"));
            let graph = GraphName::NamedNode(a.clone());
            let class = nn(if d.approved { APPROVAL } else { REJECTION });
            let proposal = iris.node(&format!("proposal/{}", invariant_core::vocab::enc(d.proposal)));
            let mut say = |p: NamedNodeRef<'_>, o: Term, g: &GraphName| new.push(Quad::new(a.clone(), p.into_owned(), o, g.clone()));
            for g in [&graph, &index] {
                say(rdf::TYPE, class.clone().into(), g);
                say(rdf::TYPE, prov::ACTIVITY.into_owned().into(), g);
                say(nn(PROPOSAL).as_ref(), proposal.clone().into(), g);
                say(nn(DIGEST).as_ref(), text(&d.digest), g);
                say(prov::WAS_ASSOCIATED_WITH, iris.agent(d.by).into(), g);
                say(rdfs::LABEL, text(d.by), g);
                say(prov::ENDED_AT, time(at), g);
                // Ids are of version 7, which sorts by the time they were made.
                say(nn(SEQUENCE).as_ref(), text(&id), g);
            }
            say(rdfs::COMMENT, text(d.title), &graph);
            say(nn("https://w3id.org/invariant/ns#proposedBy").as_ref(), iris.agent(d.proposed_by).into(), &graph);
            for (p, v) in [("about", d.subject), ("object", d.object)] {
                if !v.is_empty() {
                    let o = NamedNode::new(v).map(Term::from).unwrap_or_else(|_| text(v));
                    say(nn(&format!("https://w3id.org/invariant/ns#{p}")).as_ref(), o, &graph);
                }
            }
            if let Some(note) = d.note.filter(|n| !n.is_empty()) {
                say(nn("http://www.w3.org/2004/02/skos/core#note").as_ref(), text(note), &graph);
            }
            for (part, quads) in [("added", d.added), ("removed", d.removed)] {
                if quads.is_empty() {
                    continue;
                }
                let g = nn(&format!("{}/{part}", a.as_str()));
                new.extend(quads.iter().map(|q| Quad::new(q.subject.clone(), q.predicate.clone(), q.object.clone(), GraphName::NamedNode(g.clone()))));
                new.push(Quad::new(a.clone(), nn(&format!("https://w3id.org/invariant/ns#{part}")), g, graph.clone()));
            }
            out.push(Decided { iri: a.into_string(), approved: d.approved, by: d.by.into(), at: at.to_string(), digest: d.digest.clone() });
        }
        self.store.extend(new)?;
        Ok(out)
    }

    pub fn decision(&self, iris: &Iris, proposal: &str) -> Option<Decided> {
        let p = iris.node(&format!("proposal/{}", invariant_core::vocab::enc(proposal)));
        let last = self.pointing(iris, PROPOSAL, &p.into()).into_iter().max_by_key(|a| self.one(iris, a, SEQUENCE))?;
        Some(Decided {
            approved: self.all(iris, &last, rdf::TYPE.as_str()).iter().any(|t| t == APPROVAL),
            by: self.one(iris, &last, rdfs::LABEL.as_str())?,
            at: self.one(iris, &last, prov::ENDED_AT.as_str())?,
            digest: self.one(iris, &last, DIGEST)?,
            iri: last.into_string(),
        })
    }

    /// Computes every digest again. Says which versions do not hold what was written.
    pub fn verify(&self, iris: &Iris) -> Result<Vec<String>> {
        let mut wrong = vec![];
        for v in self.pointing(iris, rdf::TYPE.as_str(), &nn(VERSION).into()) {
            if self.one(iris, &v, DIGEST) != Some(self.digest_of_graph(&v)?) {
                wrong.push(v.into_string());
            }
        }
        wrong.sort();
        Ok(wrong)
    }

    /// Everything, as N-Quads, to take along to another server.
    pub fn write_to(&self, to: impl std::io::Write) -> Result<()> {
        let mut out = RdfSerializer::from_format(RdfFormat::NQuads).for_writer(to);
        for q in self.store.iter() {
            out.serialize_quad(&q?)?;
        }
        out.finish()?.flush()?;
        Ok(())
    }

    /// Reads what [`Self::write_to`] wrote into an empty ledger, and checks it.
    pub fn read_from(&self, iris: &Iris, from: impl std::io::Read) -> Result<()> {
        if !self.store.is_empty()? {
            bail!("the ledger is not empty");
        }
        let mut t = self.store.start_transaction()?;
        for q in RdfParser::from_format(RdfFormat::NQuads).lenient().for_reader(from) {
            t.insert(&q?);
        }
        t.commit()?;
        // A removal has an empty graph, which N-Quads cannot say.
        for v in self.pointing(iris, rdf::TYPE.as_str(), &nn(REMOVAL).into()) {
            self.store.insert_named_graph(&NamedOrBlankNode::NamedNode(v))?;
        }
        let wrong = self.verify(iris)?;
        if !wrong.is_empty() {
            bail!("approved versions are damaged: {}", wrong.join(", "));
        }
        Ok(())
    }

    /// The address of one record of a table, for saying that two are one thing or are not.
    fn record_iri(iris: &Iris, (table, key): (&str, &str)) -> NamedNode {
        let both = hex_of([table, key]);
        iris.node(&format!("record/{}", &both[..32]))
    }

    /// What a person said about pairs of records. Each is a graph with one statement,
    /// `owl:sameAs` or `owl:differentFrom`; the latest about a pair counts.
    pub fn decide_matches(&self, iris: &Iris, matches: &[Match]) -> Result<()> {
        let _one = self.writing.lock();
        let index = GraphName::NamedNode(Self::index(iris));
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut t = self.store.start_transaction()?;
        for m in matches {
            let g = iris.node(&format!("match/{}", uuid::Uuid::now_v7()));
            let (a, b) = (Self::record_iri(iris, (&m.a.0, &m.a.1)), Self::record_iri(iris, (&m.b.0, &m.b.1)));
            let relation = nn(if m.same { SAME_AS } else { DIFFERENT_FROM });
            t.insert(Quad::new(a, relation, b, GraphName::NamedNode(g.clone())).as_ref());
            let mut say = |p: NamedNodeRef<'_>, o: Term| t.insert(Quad::new(g.clone(), p.into_owned(), o, index.clone()).as_ref());
            say(rdf::TYPE, nn(MATCH).into());
            say(nn(FIRST_TABLE).as_ref(), text(&m.a.0));
            say(nn(FIRST_KEY).as_ref(), text(&m.a.1));
            say(nn(SECOND_TABLE).as_ref(), text(&m.b.0));
            say(nn(SECOND_KEY).as_ref(), text(&m.b.1));
            say(nn(SAME).as_ref(), Literal::from(m.same).into());
            say(prov::WAS_ATTRIBUTED_TO, iris.agent(&m.by).into());
            say(nn(DECIDED_BY).as_ref(), text(&m.by));
            say(prov::ENDED_AT, time(&now));
        }
        t.commit()?;
        Ok(())
    }

    /// The decision that counts for each pair, the oldest first.
    pub fn matches(&self, iris: &Iris) -> Vec<Match> {
        let mut all = self.pointing(iris, rdf::TYPE.as_str(), &nn(MATCH).into());
        all.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        let mut out: Vec<Match> = vec![];
        let mut seen = BTreeSet::new();
        for g in all.iter().rev() {
            let get = |p: &str| self.one(iris, g, p);
            let (Some(a0), Some(a1), Some(b0), Some(b1), Some(same)) = (get(FIRST_TABLE), get(FIRST_KEY), get(SECOND_TABLE), get(SECOND_KEY), get(SAME)) else { continue };
            let (a, b) = ((a0, a1), (b0, b1));
            let pair = if a <= b { (a.clone(), b.clone()) } else { (b.clone(), a.clone()) };
            if seen.insert(pair) {
                out.push(Match { a, b, same: same == "true", by: get(DECIDED_BY).unwrap_or_default() });
            }
        }
        out.reverse();
        out
    }

    pub fn is_empty(&self) -> bool {
        self.store.is_empty().unwrap_or(true)
    }
}
