//! Business domains with one level of subdomains, and what belongs to them.
//!
//! A domain's slug names its graphs (`graph/{layer}/{slug}`). A table is in the domain it is
//! assigned to in RDF, or else in its source's default domain. Concepts, rules, views,
//! documents, classes, entities and properties are in the domain whose graph defines them.
//! That one is their home. Any number of other domains can include them too: such a domain says
//! so in its own graph with `dct:hasPart`, and nothing about the thing itself is repeated.
//! A change is asked for as a [`DomainChange`] and waits in Review. It is worked out against the
//! graph of the moment when it is published, as its own revision.

use crate::app::App;
use crate::waiting::told;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{Iris, Layer, TableRef, dct, inv, prov, rdf, rdfs, rr, skos};
use invariant_semantic::mapping;
use invariant_semantic::ontology::{Role, role_of_type};
use invariant_semantic::oxigraph::model::{GraphName, Literal, NamedNode, NamedNodeRef, NamedOrBlankNode, Quad, Term};
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::pages::{asset_quads, defines_page, graph_part};
use invariant_semantic::reference;
use invariant_semantic::review::{Evidence, Proposal, ProposalKind, Status};
use invariant_semantic::rules::{label_of, slugify};
use invariant_semantic::semantics::title_case;
use invariant_semantic::store::{Changeset, RevisionKind, quads_to_nquads};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Holds whatever was never given a domain. It cannot be edited.
const SHARED: &str = "shared";

#[derive(Clone, Debug, Default, Serialize)]
pub struct Member {
    pub iri: String,
    pub label: String,
    pub note: String,
    /// Comes with Invariant and cannot be moved.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fixed: bool,
    /// The domain that looks after it, where this one only includes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
}

impl Member {
    fn new(iri: String, label: String, note: String) -> Member {
        Member { iri, label, note, fixed: false, home: None }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct DomainInfo {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub parent: Option<String>,
    /// Every table mapped here, by assignment or by its source's default.
    pub tables: Vec<Member>,
    pub pages: Vec<Member>,
    pub semantic_resources: Vec<Member>,
    pub sets: Vec<Member>,
    pub metrics: Vec<Member>,
    pub rules: Vec<Member>,
    pub views: Vec<Member>,
    pub documents: Vec<Member>,
}

impl DomainInfo {
    /// All that can be placed. A metric goes with its concept.
    fn placed(&self) -> [&Vec<Member>; 7] {
        [&self.tables, &self.pages, &self.metrics, &self.semantic_resources, &self.rules, &self.views, &self.documents]
    }

    fn placed_mut(&mut self) -> [&mut Vec<Member>; 7] {
        [&mut self.tables, &mut self.pages, &mut self.metrics, &mut self.semantic_resources, &mut self.rules, &mut self.views, &mut self.documents]
    }

    /// What this domain is the home of.
    fn own(&self) -> impl Iterator<Item = &Member> {
        self.placed().into_iter().flatten().filter(|m| m.home.is_none())
    }
}

/// Where something is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub home: String,
    #[serde(default)]
    pub also: Vec<String>,
}

/// A table that can be mapped, with the domain it is in now.
#[derive(Clone, Debug, Serialize)]
pub struct TableDomain {
    pub iri: String,
    pub source: String,
    pub schema: String,
    pub name: String,
    pub domain: String,
}

#[derive(Clone, Debug, Default)]
struct Definition {
    title: Option<String>,
    description: String,
    parent: Option<String>,
}

/// What a move takes along, and how to recognise waiting changes about the same things.
#[derive(Default)]
struct Moving {
    quads: Vec<Quad>,
    /// The domains things leave.
    left: HashSet<String>,
    /// Moved tables, their columns and observed values.
    tables: HashSet<String>,
    /// Other moved subjects, each with the graph it was defined in.
    written: HashSet<(String, String)>,
    /// Moved pages, each with the graph of its "held in" links.
    held: HashSet<(String, String)>,
}

impl Moving {
    /// Is this statement of a waiting change about something that moves?
    fn concerns(&self, iris: &Iris, q: &Quad) -> bool {
        let (subject, graph) = (q.subject.to_string(), q.graph_name.to_string());
        if q.predicate.as_ref() == dct::SUBJECT && self.held.contains(&(q.object.to_string(), graph.clone())) {
            return true;
        }
        let of_table = q.predicate.as_ref() != dct::SUBJECT && self.tables.contains(&subject) && matches!(graph_part(iris, &q.graph_name), Some((Layer::Mappings | Layer::Data, _)));
        of_table || (q.predicate.as_ref() != inv::FORMALIZED_BY && self.written.contains(&(subject, graph)))
    }

    /// Observed values, their assertions and metrics may so far be named only in proposals.
    fn include_waiting(&mut self, waiting: &[Proposal]) {
        let added: Vec<Quad> = waiting.iter().filter_map(|p| p.changeset().ok()).flat_map(|c| c.added).collect();
        // Field values first, then the assertions about them.
        for predicate in [inv::FIELD, rdf::SUBJECT] {
            for q in added.iter().filter(|q| q.predicate.as_ref() == predicate) {
                if self.tables.contains(&q.object.to_string()) {
                    self.tables.insert(q.subject.to_string());
                }
            }
        }
        for q in added.iter().filter(|q| q.predicate.as_ref() == inv::CALCULATES) {
            let graph = q.graph_name.to_string();
            if self.written.contains(&(q.object.to_string(), graph.clone())) {
                self.written.insert((q.subject.to_string(), graph));
            }
        }
    }
}

/// Classes, entities and properties, as opposed to glossary concepts.
fn is_formal(kind: &NamedNode) -> bool {
    role_of_type(kind.as_ref()).is_some_and(|role| role != Role::Concept)
}

/// The statements about a resource in one graph, with its blank nodes and quoted evidence.
fn described(store: &Store, iri: &str, graph: &GraphName) -> Vec<Quad> {
    let mut out: Vec<Quad> = vec![];
    let mut seen = HashSet::new();
    let mut next: Vec<NamedOrBlankNode> = vec![NamedNode::new_unchecked(iri).into()];
    while let Some(subject) = next.pop() {
        if !seen.insert(subject.clone()) {
            continue;
        }
        for q in store.quads_for_pattern(Some(subject.as_ref()), None, None, Some(graph.as_ref())).flatten() {
            match &q.object {
                Term::BlankNode(b) => next.push(b.clone().into()),
                Term::NamedNode(n) if q.predicate.as_ref() == inv::EVIDENCE || ["http://www.w3.org/ns/oa#hasTarget", "http://www.w3.org/ns/oa#hasSelector"].contains(&q.predicate.as_str()) => {
                    next.push(n.clone().into())
                }
                _ => {}
            }
            out.push(q);
        }
    }
    out
}

/// What somebody wants to be different.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum DomainChange {
    Create {
        title: String,
        description: String,
        parent: Option<String>,
    },
    Update {
        slug: String,
        title: String,
        description: String,
        parent: Option<String>,
    },
    Delete {
        slug: String,
    },
    /// These get a new home.
    Move {
        items: Vec<String>,
        slug: String,
    },
    /// These belong to one more domain.
    Include {
        items: Vec<String>,
        slug: String,
    },
    Leave {
        items: Vec<String>,
        slug: String,
    },
    /// All domains of one thing.
    Place {
        iri: String,
        to: Place,
    },
}

/// A domain that somebody has to agree to first. Things can be put into it already.
#[derive(Clone, Debug, Serialize)]
pub struct WaitingDomain {
    pub slug: String,
    pub title: String,
    pub parent: Option<String>,
    pub proposal: String,
}

impl App {
    fn waiting_changes(&self) -> Vec<(Proposal, DomainChange)> {
        self.review
            .list()
            .into_iter()
            .filter(|p| p.kind == ProposalKind::Domain && matches!(p.status, Status::Pending | Status::Approved))
            .filter_map(|p| {
                let c = serde_json::from_value(p.payload["domain"].clone()).ok()?;
                Some((p, c))
            })
            .collect()
    }

    pub fn waiting_domains(&self) -> Vec<WaitingDomain> {
        self.waiting_changes()
            .into_iter()
            .filter_map(|(p, c)| match c {
                DomainChange::Create { title, parent, .. } => Some(WaitingDomain { slug: slugify(&title), title, parent, proposal: p.id }),
                _ => None,
            })
            .collect()
    }

    /// Puts a change of the domains into Review.
    pub fn propose_domain(&self, mut change: DomainChange, who: &str) -> Result<Proposal> {
        use DomainChange::*;
        if let Create { title, description, .. } | Update { title, description, .. } = &mut change {
            (*title, *description) = (title.trim().into(), description.trim().into());
        }
        let (all, new) = (self.domains(), self.waiting_domains());
        let title_of = |slug: &str| {
            all.iter()
                .find(|d| d.slug == slug && slug != SHARED)
                .map(|d| d.title.clone())
                .or_else(|| new.iter().find(|d| d.slug == slug).map(|d| d.title.clone()))
                .ok_or_else(|| anyhow!("there is no domain \"{slug}\""))
        };
        let label = |iri: &str| -> Result<String> {
            self.place_in(&all, iri)?;
            Ok(all.iter().flat_map(|d| d.own()).find(|m| m.iri == iri).map_or_else(|| iri.into(), |m| m.label.clone()))
        };
        let listed = |items: &[String]| -> Result<(String, Vec<Evidence>)> {
            let names = items.iter().map(|i| label(i)).collect::<Result<Vec<_>>>()?;
            let what = match &names[..] {
                [] => bail!("choose what to change"),
                [one] => one.clone(),
                all => format!("{} items", all.len()),
            };
            let mut shown: Vec<Evidence> = names.iter().take(30).map(|n| told("Item", n)).collect();
            if names.len() > 30 {
                shown.push(told("Item", format!("{} more", names.len() - 30)))
            }
            Ok((what, shown))
        };
        let about = |description: &str, parent: &Option<String>| -> Result<Vec<Evidence>> {
            let mut e = vec![];
            if !description.is_empty() {
                e.push(told("Description", description))
            }
            if let Some(p) = parent {
                e.push(told("Part of", title_of(p)?))
            }
            Ok(e)
        };
        let (slug, title, evidence) = match &change {
            Create { title, description, parent } => {
                let slug = slugify(title);
                // One that is new itself is checked when this is published.
                self.check_domain(&slug, title, description, parent.as_deref().filter(|p| !new.iter().any(|d| d.slug == *p)))?;
                if slug == SHARED || all.iter().any(|d| d.slug == slug) {
                    bail!("there is already a domain called {title}")
                }
                if new.iter().any(|d| d.slug == slug) {
                    bail!("a domain called {title} waits in Review already")
                }
                (slug, format!("New domain {title}"), about(description, parent)?)
            }
            Update { slug, title, description, parent } => {
                let was = title_of(slug)?;
                self.check_domain(slug, title, description, parent.as_deref())?;
                (slug.clone(), if was == *title { format!("Change domain {title}") } else { format!("Rename domain {was} to {title}") }, about(description, parent)?)
            }
            Delete { slug } => (slug.clone(), format!("Delete domain {}", check_deletion(&all, slug)?.title), vec![]),
            Move { items, slug } => {
                let (what, e) = listed(items)?;
                (slug.clone(), format!("Move {what} to {}", title_of(slug)?), e)
            }
            Include { items, slug } => {
                let (what, e) = listed(items)?;
                (slug.clone(), format!("Add {what} to {}", title_of(slug)?), e)
            }
            Leave { items, slug } => {
                let (what, e) = listed(items)?;
                (slug.clone(), format!("Take {what} out of {}", title_of(slug)?), e)
            }
            Place { iri, to } => {
                let names = std::iter::once(&to.home).filter(|h| *h != SHARED).chain(&to.also).map(|d| title_of(d)).collect::<Result<Vec<_>>>()?;
                let what = label(iri)?;
                (to.home.clone(), if names.is_empty() { format!("Take {what} out of its domains") } else { format!("Put {what} in {}", names.join(", ")) }, vec![])
            }
        };
        // The last word about the same thing counts.
        let same = |other: &DomainChange| match (other, &change) {
            (Place { iri: a, .. }, Place { iri: b, .. }) | (Update { slug: a, .. }, Update { slug: b, .. }) => a == b,
            (a, b) => a == b,
        };
        let older: Vec<String> = self.waiting_changes().into_iter().filter(|(_, c)| same(c)).map(|(p, _)| p.id).collect();
        self.review.supersede(&older, "replaced by a newer choice")?;
        let mut p = Proposal::new(
            ProposalKind::Domain,
            format!("domain:{}", uuid::Uuid::now_v7()),
            &slug,
            title,
            self.ks.iris.domain(&slug).into_string(),
            String::new(),
            1.0,
            evidence,
            &Changeset::default(),
        );
        p.proposed_by = who.into();
        p.payload = serde_json::json!({"domain": change});
        self.submit_one(p, "Waits for review")
    }

    /// Does what an approved proposal says.
    pub(crate) async fn apply_domain(self: &Arc<Self>, p: &Proposal, who: &str) -> Result<()> {
        use DomainChange::*;
        let change = serde_json::from_value(p.payload["domain"].clone())?;
        // Its owner agreed when it was approved.
        invariant_query::person::acting(crate::owners::Person { admin: true, ..Default::default() }, async {
            match change {
                Create { title, description, parent } => self.create_domain(&title, &description, parent.as_deref(), who).await.map(drop),
                Update { slug, title, description, parent } => self.update_domain(&slug, &title, &description, parent.as_deref(), who).await,
                Delete { slug } => self.delete_domain(&slug, who).await,
                Move { items, slug } => self.assign(&items, &slug, who).await.map(drop),
                Include { items, slug } => self.add_to_domain(&items, &slug, who).await.map(drop),
                Leave { items, slug } => self.leave_domain(&items, &slug, who).await.map(drop),
                Place { iri, to } => self.set_domains(&iri, &to, who).await,
            }
        })
        .await
        .map_err(|e| anyhow!("\"{}\": {e:#}", p.title))?;
        self.review.mark_published(std::slice::from_ref(&p.id), self.ks.head())
    }

    /// What a change of domains states, for checking it before it is agreed to. Moving things
    /// only changes where statements that were checked before are kept.
    pub(crate) fn domain_statements(&self, change: DomainChange) -> Changeset {
        match change {
            DomainChange::Create { title, description, parent } => self.define(&slugify(title.trim()), title.trim(), description.trim(), parent.as_deref()),
            DomainChange::Update { slug, title, description, parent } => self.define(&slug, title.trim(), description.trim(), parent.as_deref()),
            DomainChange::Delete { slug } => Changeset { added: vec![], removed: self.definition_quads(&slug) },
            _ => Changeset::default(),
        }
    }

    fn domain_slug(&self, iri: &str) -> Option<String> {
        iri.strip_prefix(&format!("{}domain/", self.ks.iris.base)).map(str::to_string)
    }

    pub(crate) fn assigned_domain(&self, table: &TableRef) -> Option<String> {
        let v = self.ks.read();
        let t = self.ks.iris.table(table);
        v.store.quads_for_pattern(Some(t.as_ref().into()), Some(inv::IN_DOMAIN), None, None).flatten().find_map(|q| if let Term::NamedNode(d) = q.object { self.domain_slug(d.as_str()) } else { None })
    }

    /// Domains someone defined here (others exist only because something names them).
    fn definitions(&self) -> BTreeMap<String, Definition> {
        let v = self.ks.read();
        let mut out = BTreeMap::new();
        for q in v.store.quads_for_pattern(None, Some(rdf::TYPE), Some(inv::DOMAIN_CLASS.into()), None).flatten() {
            let NamedOrBlankNode::NamedNode(d) = q.subject else { continue };
            let Some(slug) = self.domain_slug(d.as_str()) else { continue };
            let mut def = Definition::default();
            for q in v.store.quads_for_pattern(Some(d.as_ref().into()), None, None, None).flatten() {
                match q.object {
                    Term::Literal(l) if q.predicate.as_ref() == rdfs::LABEL => def.title = Some(l.value().to_string()),
                    Term::Literal(l) if q.predicate.as_ref() == dct::DESCRIPTION => def.description = l.value().to_string(),
                    Term::NamedNode(p) if q.predicate.as_ref() == dct::IS_PART_OF => def.parent = self.domain_slug(p.as_str()),
                    _ => {}
                }
            }
            out.insert(slug, def);
        }
        out
    }

    /// Selected tables and the domain each one is in.
    pub fn table_domains(&self) -> Vec<TableDomain> {
        let mut out = vec![];
        for m in self.metas() {
            for t in &m.tables {
                out.push(TableDomain {
                    iri: self.ks.iris.table(&t.table).into_string(),
                    source: m.id.clone(),
                    schema: t.table.schema.clone(),
                    name: t.table.sql_name(),
                    domain: self.domain_of(&t.table),
                });
            }
        }
        out
    }

    /// All domains with what belongs to each: defined ones and those merely in use.
    pub fn domains(&self) -> Vec<DomainInfo> {
        fn entry<'a>(all: &'a mut BTreeMap<String, DomainInfo>, slug: &str) -> &'a mut DomainInfo {
            let slug = if slug.is_empty() || slug.starts_with("source:") { SHARED } else { slug };
            all.entry(slug.to_string()).or_insert_with(|| DomainInfo { slug: slug.to_string(), title: title_case(&slug.replace('-', " ")), ..Default::default() })
        }
        let mut all = BTreeMap::new();
        for (slug, def) in self.definitions() {
            let d = entry(&mut all, &slug);
            d.title = def.title.unwrap_or_else(|| d.title.clone());
            d.description = def.description;
            d.parent = def.parent;
        }
        let included = self.included();
        let mut table_domains: HashMap<String, Vec<String>> = HashMap::new();
        for t in self.table_domains() {
            table_domains.insert(t.iri.clone(), std::iter::once(&t.domain).chain(included.get(&t.iri).into_iter().flatten()).cloned().collect());
            entry(&mut all, &t.domain).tables.push(Member::new(t.iri, t.name, t.source));
        }
        for p in self.pages() {
            if let Some(m) = &p.metric {
                entry(&mut all, &p.domain).metrics.push(Member::new(p.iri.clone(), p.title.clone(), m.name.clone()));
            }
            entry(&mut all, &p.domain).pages.push(Member::new(p.iri, p.title, p.status));
        }
        {
            let view = self.ks.read();
            let iris = &self.ks.iris;
            let mut seen = BTreeSet::new();
            for quad in view.store.quads_for_pattern(None, Some(rdf::TYPE), None, None).flatten() {
                let (NamedOrBlankNode::NamedNode(subject), Term::NamedNode(kind), GraphName::NamedNode(graph)) = (quad.subject, quad.object, quad.graph_name) else { continue };
                if !iris.is_local(subject.as_str()) || !iris.is_local(graph.as_str()) || !is_formal(&kind) {
                    continue;
                }
                let Some(domain) = view.store.text(graph.as_str(), inv::DOMAIN) else { continue };
                if seen.insert((domain.clone(), subject.as_str().to_string())) {
                    entry(&mut all, &domain).semantic_resources.push(Member {
                        label: label_of(view.store, subject.as_str()),
                        fixed: self.fixed(subject.as_str()),
                        iri: subject.into_string(),
                        note: String::new(),
                        home: None,
                    });
                }
            }
        }
        for (r, _) in self.rules() {
            entry(&mut all, &r.domain).rules.push(Member { iri: r.iri, label: r.title, note: r.severity, fixed: r.builtin, home: None });
        }
        for v in self.views() {
            entry(&mut all, &v.domain).views.push(Member::new(v.iri, v.name, String::new()));
        }
        for d in self.documents() {
            entry(&mut all, &d.domain).documents.push(Member::new(d.iri, d.title, String::new()));
        }
        // What other domains include, as it is listed at home.
        let mut also: Vec<(String, usize, Member)> = vec![];
        for (home, d) in &all {
            for (kind, m) in d.placed().into_iter().enumerate().flat_map(|(kind, list)| list.iter().map(move |m| (kind, m))) {
                for slug in included.get(&m.iri).into_iter().flatten().filter(|slug| *slug != home) {
                    also.push((slug.clone(), kind, Member { home: Some(home.clone()), ..m.clone() }));
                }
            }
        }
        for (slug, kind, m) in also {
            let list = &mut entry(&mut all, &slug).placed_mut()[kind];
            if !list.iter().any(|x| x.iri == m.iri) {
                list.push(m);
            }
        }
        // An entity set belongs to every domain whose columns use it.
        for s in self.entity_sets() {
            let mut used: BTreeSet<&str> = s.columns.iter().filter_map(|(c, _)| table_domains.get(c.rsplit_once('/')?.0)).flatten().map(String::as_str).collect();
            if used.is_empty() {
                used.insert(SHARED);
            }
            for slug in used {
                entry(&mut all, slug).sets.push(Member::new(s.iri.clone(), s.title.clone(), s.values.to_string()));
            }
        }
        all.into_values().collect()
    }

    /// The domains that include something beside its home, by what they include.
    pub fn included(&self) -> HashMap<String, Vec<String>> {
        let v = self.ks.read();
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for q in v.store.quads_for_pattern(None, Some(dct::HAS_PART), None, None).flatten() {
            let (NamedOrBlankNode::NamedNode(d), Term::NamedNode(item)) = (&q.subject, &q.object) else { continue };
            let Some(slug) = self.domain_slug(d.as_str()) else { continue };
            let list = out.entry(item.as_str().to_string()).or_default();
            if !list.contains(&slug) {
                list.push(slug);
            }
        }
        out.values_mut().for_each(|l| l.sort());
        out
    }

    /// The statements by which a domain includes something.
    fn including(&self, slug: &str, iri: &str) -> Vec<Quad> {
        let v = self.ks.read();
        v.store.pointing(dct::HAS_PART, iri).filter(|q| q.subject == NamedOrBlankNode::NamedNode(self.ks.iris.domain(slug))).collect()
    }

    fn include(&self, slug: &str, iri: &str, cs: &mut Changeset) {
        let graph = self.graph_of(Layer::Concepts, slug, cs);
        cs.added.push(Quad::new(self.ks.iris.domain(slug), dct::HAS_PART.into_owned(), NamedNode::new_unchecked(iri), graph));
    }

    fn definition_quads(&self, slug: &str) -> Vec<Quad> {
        let v = self.ks.read();
        let d = self.ks.iris.domain(slug);
        v.store.quads_for_pattern(Some(d.as_ref().into()), None, None, None).flatten().collect()
    }

    fn graph_of(&self, layer: Layer, slug: &str, cs: &mut Changeset) -> GraphName {
        let graph = self.ks.iris.graph(layer, slug);
        if self.ks.read().store.text(graph.as_str(), inv::DOMAIN).is_none() {
            cs.extend(reference::graph_description(&self.ks.iris, layer, slug, slug, &format!("{} {}", title_case(slug), layer.slug())));
        }
        graph.into()
    }

    /// The definition of one domain, replacing whatever was stated before.
    fn define(&self, slug: &str, title: &str, description: &str, parent: Option<&str>) -> Changeset {
        let mut cs = Changeset { added: vec![], removed: self.definition_quads(slug).into_iter().filter(|q| q.predicate.as_ref() != dct::HAS_PART).collect() };
        let g = self.graph_of(Layer::Concepts, slug, &mut cs);
        let d = self.ks.iris.domain(slug);
        let mut add = |p: NamedNode, o: Term| cs.added.push(Quad::new(d.clone(), p, o, g.clone()));
        add(rdf::TYPE.into_owned(), inv::DOMAIN_CLASS.into_owned().into());
        add(rdfs::LABEL.into_owned(), Literal::new_language_tagged_literal_unchecked(title, "en").into());
        if !description.is_empty() {
            add(dct::DESCRIPTION.into_owned(), Literal::new_simple_literal(description).into());
        }
        if let Some(p) = parent {
            add(dct::IS_PART_OF.into_owned(), self.ks.iris.domain(p).into());
        }
        cs
    }

    /// A title, description and parent that keep the tree at two levels.
    fn check_domain(&self, slug: &str, title: &str, description: &str, parent: Option<&str>) -> Result<()> {
        if title.is_empty() || title.chars().count() > 80 {
            bail!("a domain needs a name of at most 80 characters");
        }
        if description.chars().count() > 1000 {
            bail!("keep the description under 1000 characters");
        }
        let Some(p) = parent else { return Ok(()) };
        let all = self.domains();
        let Some(above) = all.iter().find(|d| d.slug == p) else { bail!("there is no domain \"{p}\"") };
        if p == slug || p == SHARED || above.parent.is_some() {
            bail!("a subdomain goes under a top-level domain");
        }
        if all.iter().any(|d| d.parent.as_deref() == Some(slug)) {
            bail!("this domain has subdomains of its own, so it cannot move under another");
        }
        Ok(())
    }

    fn apply_domain_change(&self, cs: Changeset, who: &str, message: String) -> Result<()> {
        self.publish_semantic(cs, RevisionKind::Publish, who, &message, vec![], None)?;
        self.resolver.rebuild(&self.ks);
        self.log("domain", message);
        self.emit("published");
        Ok(())
    }

    pub async fn create_domain(self: &Arc<Self>, title: &str, description: &str, parent: Option<&str>, who: &str) -> Result<String> {
        let _pipeline = self.pipeline.lock().await;
        let (title, description) = (title.trim(), description.trim());
        let slug = slugify(title);
        self.check_domain(&slug, title, description, parent)?;
        if slug == SHARED || self.domains().iter().any(|d| d.slug == slug) {
            bail!("there is already a domain called {title}");
        }
        self.apply_domain_change(self.define(&slug, title, description, parent), who, format!("Created domain {title}"))?;
        Ok(slug)
    }

    /// Renames, describes or moves a domain. Its slug, and so its graphs, stay.
    pub async fn update_domain(self: &Arc<Self>, slug: &str, title: &str, description: &str, parent: Option<&str>, who: &str) -> Result<()> {
        self.may_change_in([slug])?;
        let _pipeline = self.pipeline.lock().await;
        let (title, description) = (title.trim(), description.trim());
        if slug == SHARED || !self.domains().iter().any(|d| d.slug == slug) {
            bail!("there is no domain to edit called \"{slug}\"");
        }
        self.check_domain(slug, title, description, parent)?;
        self.apply_domain_change(self.define(slug, title, description, parent), who, format!("Changed domain {title}"))
    }

    pub async fn delete_domain(self: &Arc<Self>, slug: &str, who: &str) -> Result<()> {
        self.may_change_in([slug])?;
        let _pipeline = self.pipeline.lock().await;
        let all = self.domains();
        let d = check_deletion(&all, slug)?;
        let cs = Changeset { added: vec![], removed: self.definition_quads(slug) };
        if cs.removed.is_empty() {
            bail!("{} is only in use by name and has nothing to delete", d.title);
        }
        self.apply_domain_change(cs, who, format!("Deleted domain {}", d.title))
    }

    /// Puts tables, concept pages, rules, views, documents, classes, entities and properties
    /// into a domain, with everything stated about them. Identifiers never change.
    pub async fn assign(self: &Arc<Self>, items: &[String], slug: &str, who: &str) -> Result<usize> {
        self.may_change_in([slug])?;
        let _pipeline = self.pipeline.lock().await;
        let target = target(&self.domains(), slug)?;
        self.move_home(items, slug, Changeset::default(), who, |moved| format!("Moved {moved} item(s) to {target}"))
    }

    /// Where something is, or why it cannot be placed.
    fn place_in(&self, all: &[DomainInfo], iri: &str) -> Result<Place> {
        if self.fixed(iri) {
            bail!("{iri} is part of Invariant and stays where it is");
        }
        let home = all.iter().find(|d| d.own().any(|m| m.iri == iri)).ok_or_else(|| anyhow!("{iri} is not a table, concept, rule, view, document, class, entity or property"))?;
        let also = all.iter().filter(|d| d.slug != home.slug && d.placed().into_iter().flatten().any(|m| m.iri == iri)).map(|d| d.slug.clone()).collect();
        Ok(Place { home: home.slug.clone(), also })
    }

    /// Lets a domain include more things. What had no domain so far gets this one as its home;
    /// everything else stays at home and is in both.
    pub async fn add_to_domain(self: &Arc<Self>, items: &[String], slug: &str, who: &str) -> Result<usize> {
        self.may_change_in([slug])?;
        let _pipeline = self.pipeline.lock().await;
        let all = self.domains();
        let target = target(&all, slug)?;
        let (mut homeless, mut cs, mut added) = (vec![], Changeset::default(), 0);
        for iri in items.iter().collect::<BTreeSet<_>>() {
            let place = self.place_in(&all, iri)?;
            if place.home == slug || place.also.iter().any(|d| d == slug) {
                continue;
            }
            if place.home == SHARED {
                homeless.push(iri.clone());
            } else {
                self.include(slug, iri, &mut cs);
                added += 1;
            }
        }
        Ok(added + self.move_home(&homeless, slug, cs, who, |moved| format!("Added {} item(s) to {target}", added + moved))?)
    }

    /// Says all domains of one thing: its home and the others that include it.
    pub async fn set_domains(self: &Arc<Self>, iri: &str, to: &Place, who: &str) -> Result<()> {
        self.may_change_in(to.also.iter().chain([&to.home]).map(String::as_str))?;
        let _pipeline = self.pipeline.lock().await;
        let all = self.domains();
        let now = self.place_in(&all, iri)?;
        self.put(&all, iri, &now, to, who)
    }

    /// Takes things out of a domain. What was at home there moves to the next domain that
    /// includes it; without one it has no domain.
    pub async fn leave_domain(self: &Arc<Self>, items: &[String], slug: &str, who: &str) -> Result<usize> {
        self.may_change_in([slug])?;
        let _pipeline = self.pipeline.lock().await;
        let all = self.domains();
        let title = target(&all, slug)?;
        let (mut homes, mut cs): (BTreeMap<String, Vec<String>>, _) = (BTreeMap::new(), Changeset::default());
        let items: BTreeSet<_> = items.iter().collect();
        for iri in &items {
            let mut now = self.place_in(&all, iri)?;
            if now.home == slug {
                let next = if now.also.is_empty() { SHARED.into() } else { now.also.remove(0) };
                homes.entry(next).or_default().push((*iri).clone());
            } else if now.also.iter().any(|d| d == slug) {
                cs.removed.extend(self.including(slug, iri));
            } else {
                bail!("{iri} is not in {title}");
            }
        }
        let message = |_| format!("Took {} item(s) out of {title}", items.len());
        if homes.is_empty() {
            self.move_home(&[], SHARED, cs, who, message)?;
            return Ok(items.len());
        }
        for (home, list) in homes {
            self.move_home(&list, &home, std::mem::take(&mut cs), who, message)?;
        }
        Ok(items.len())
    }

    fn put(self: &Arc<Self>, all: &[DomainInfo], iri: &str, now: &Place, to: &Place, who: &str) -> Result<()> {
        let mut names = vec![];
        for slug in std::iter::once(&to.home).filter(|h| *h != SHARED).chain(&to.also) {
            names.push(target(all, slug)?);
        }
        let mut cs = Changeset::default();
        for slug in now.also.iter().filter(|d| **d != to.home && !to.also.contains(d)) {
            cs.removed.extend(self.including(slug, iri));
        }
        for slug in to.also.iter().collect::<BTreeSet<_>>().into_iter().filter(|d| **d != to.home && !now.also.contains(d)) {
            self.include(slug, iri, &mut cs);
        }
        let label = all.iter().flat_map(|d| d.own()).find(|m| m.iri == iri).map(|m| m.label.clone()).unwrap_or_default();
        let message = if names.is_empty() { format!("Took {label} out of its domains") } else { format!("Put {label} in {}", names.join(", ")) };
        self.move_home(&[iri.to_string()], &to.home, cs, who, |_| message.clone())?;
        Ok(())
    }

    /// Gives things a new home, with everything stated about them, and publishes that together
    /// with `cs`. Returns how many moved.
    fn move_home(self: &Arc<Self>, items: &[String], slug: &str, mut cs: Changeset, who: &str, message: impl Fn(usize) -> String) -> Result<usize> {
        let tables: HashMap<String, (TableRef, Vec<String>)> = self
            .metas()
            .into_iter()
            .flat_map(|m| m.tables)
            .map(|t| {
                let columns = t.columns.iter().map(|c| self.ks.iris.column(&t.column_ref(&c.name)).into_string()).collect();
                (self.ks.iris.table(&t.table).into_string(), (t.table, columns))
            })
            .collect();
        let mut moving = Moving::default();
        let mut moved = 0;
        for iri in items.iter().collect::<BTreeSet<_>>() {
            moved += usize::from(match tables.get(iri) {
                Some((table, columns)) => self.move_table(iri, table, columns, slug, &mut cs, &mut moving),
                None => self.move_written(iri, slug, &mut moving)?,
            });
            // At home it is not also included.
            cs.removed.extend(self.including(slug, iri));
        }
        if moved == 0 && cs.is_empty() {
            return Ok(0);
        }
        let mut layers = BTreeSet::new();
        for q in std::mem::take(&mut moving.quads) {
            let Some((layer, _)) = graph_part(&self.ks.iris, &q.graph_name) else { continue };
            let graph: GraphName = self.ks.iris.graph(layer, slug).into();
            if q.graph_name != graph {
                layers.insert(layer);
                // Who reviewed it is described in the same graph.
                if let (prov::WAS_ATTRIBUTED_TO, Term::NamedNode(who)) = (q.predicate.as_ref(), &q.object) {
                    let v = self.ks.read();
                    cs.added.extend(
                        v.store.quads_for_pattern(Some(who.as_ref().into()), None, None, Some(q.graph_name.as_ref())).flatten().map(|a| Quad::new(a.subject, a.predicate, a.object, graph.clone())),
                    );
                }
                cs.added.push(Quad::new(q.subject.clone(), q.predicate.clone(), q.object.clone(), graph));
                cs.removed.push(q);
            }
        }
        let waiting: Vec<Proposal> = self.review.list().iter().filter(|p| matches!(p.status, Status::Pending | Status::Approved)).map(|p| self.review.whole(p)).collect::<Result<_>>()?;
        moving.include_waiting(&waiting);
        // Edits based on the current version of a page stay based on it after the move.
        let current: Vec<&Proposal> = waiting.iter().filter(|p| p.payload["expected"].as_str().is_some_and(|v| v == self.page_version(p))).collect();
        for p in &waiting {
            let change = p.changeset()?;
            layers.extend(change.added.iter().filter(|q| moving.concerns(&self.ks.iris, q)).filter_map(|q| Some(graph_part(&self.ks.iris, &q.graph_name)?.0)));
        }
        for layer in layers {
            self.graph_of(layer, slug, &mut cs);
        }
        // As when a page is written there: the graph also says what the glossary is.
        let scheme = self.ks.iris.concept_scheme();
        if let Some(graph) = cs.added.iter().find(|q| q.predicate.as_ref() == skos::IN_SCHEME && q.object == scheme.clone().into()).map(|q| q.graph_name.clone()) {
            cs.added.push(Quad::new(scheme.clone(), rdf::TYPE.into_owned(), skos::CONCEPT_SCHEME.into_owned(), graph.clone()));
            cs.added.push(Quad::new(scheme, dct::TITLE.into_owned(), invariant_semantic::edits::glossary_title(), graph));
        }
        self.apply_domain_change(cs, who, message(moved))?;
        let versions: HashMap<&str, String> = current.into_iter().map(|p| (p.id.as_str(), self.page_version(p))).collect();
        self.review.update_waiting(|p| {
            let mut change = p.changeset()?;
            let mut hit = false;
            for q in change.added.iter_mut().chain(change.removed.iter_mut()).filter(|q| moving.concerns(&self.ks.iris, q)) {
                let Some((layer, _)) = graph_part(&self.ks.iris, &q.graph_name) else { continue };
                q.graph_name = self.ks.iris.graph(layer, slug).into();
                hit = true;
            }
            if hit {
                p.added = quads_to_nquads(&change.added);
                p.removed = quads_to_nquads(&change.removed);
                let named = |d: Option<&str>| d.is_some_and(|d| moving.left.contains(d));
                if named(Some(&p.domain)) {
                    p.domain = slug.to_string();
                }
                for at in ["/domain", "/page/domain", "/asset_page/domain", "/metric/domain"] {
                    if let Some(d) = p.payload.pointer_mut(at).filter(|d| named(d.as_str())) {
                        *d = slug.into();
                    }
                }
            }
            if let Some(version) = versions.get(p.id.as_str()).filter(|v| p.payload["expected"] != v.as_str()) {
                p.payload["expected"] = version.as_str().into();
                hit = true;
            }
            Ok(hit)
        })?;
        Ok(moved)
    }

    /// A table is assigned by a statement; its value meanings and description page follow.
    fn move_table(&self, iri: &str, table: &TableRef, columns: &[String], slug: &str, cs: &mut Changeset, moving: &mut Moving) -> bool {
        let from = self.domain_of(table);
        if from == slug {
            return false;
        }
        let t = NamedNode::new_unchecked(iri);
        let mappings = self.graph_of(Layer::Mappings, slug, cs);
        let mapped = self.table_mapping_quads(iri, columns);
        moving.left.insert(from);
        moving.tables.extend(mapped.iter().map(|q| q.subject.to_string()));
        moving.tables.extend(std::iter::once(iri).chain(columns.iter().map(String::as_str)).map(|s| format!("<{s}>")));
        moving.quads.extend(mapped);
        let v = self.ks.read();
        moving.quads.extend(asset_quads(v.store, &self.ks.iris, iri));
        for x in std::iter::once(iri).chain(columns.iter().map(String::as_str)) {
            moving.quads.extend(invariant_semantic::documentation::quads(v.store, &self.ks.iris, x).into_iter().filter(|q| x != iri || q.predicate.as_ref() != dct::DESCRIPTION));
        }
        cs.removed.extend(v.store.quads_for_pattern(Some(t.as_ref().into()), Some(inv::IN_DOMAIN), None, None).flatten());
        cs.added.push(Quad::new(t, inv::IN_DOMAIN.into_owned(), self.ks.iris.domain(slug), mappings));
        true
    }

    /// Everything else is in the domain whose graph defines it, so its statements move. A
    /// page takes its metric and its "held in" links along, a class the links to its concepts.
    fn move_written(&self, iri: &str, slug: &str, moving: &mut Moving) -> Result<bool> {
        let iris = &self.ks.iris;
        if self.fixed(iri) {
            bail!("{iri} is part of Invariant and stays where it is");
        }
        let v = self.ks.read();
        let types: Vec<Quad> = v.store.about(iri).into_iter().filter(|q| q.predicate.as_ref() == rdf::TYPE).collect();
        let mut homes = BTreeMap::new();
        for q in &types {
            let (Term::NamedNode(kind), Some((layer, name))) = (&q.object, graph_part(iris, &q.graph_name)) else { continue };
            let page = defines_page(iris, q);
            let resource = is_formal(kind);
            let other = match layer {
                Layer::Rules => kind.as_ref() == inv::RULE,
                Layer::Data => kind.as_ref() == rr::R2RML_VIEW || kind.as_ref() == inv::DOCUMENT,
                _ => false,
            };
            if page || resource || other {
                let home = homes.entry(q.graph_name.to_string()).or_insert((q.graph_name.clone(), name, false, false));
                home.2 |= page;
                home.3 |= resource;
            }
        }
        if homes.is_empty() {
            bail!("{iri} is not a table, concept, rule, view, document, class, entity or property");
        }
        homes.retain(|_, home| home.1 != slug);
        let mut parts = vec![iri.to_string()];
        parts.extend(v.store.subjects(dct::IS_PART_OF, iri));
        parts.extend(v.store.iris(iri, NamedNodeRef::new_unchecked("http://www.w3.org/ns/shacl#sparql")));
        for (graph, name, page, resource) in homes.values() {
            for part in &parts {
                moving.quads.extend(described(v.store, part, graph));
                moving.written.insert((format!("<{part}>"), graph.to_string()));
            }
            if *page {
                // Links to a class defined here belong to the class.
                moving.quads.retain(|q| !(q.predicate.as_ref() == inv::FORMALIZED_BY && q.graph_name == *graph && q.subject.to_string() == format!("<{iri}>")
                    && matches!(&q.object, Term::NamedNode(o) if o.as_str() != iri && v.store.about(o.as_str()).iter().any(|t| t.graph_name == *graph && t.predicate.as_ref() == rdf::TYPE && matches!(&t.object, Term::NamedNode(k) if is_formal(k))))));
                let mappings: GraphName = iris.graph(Layer::Mappings, name).into();
                moving.quads.extend(v.store.pointing(dct::SUBJECT, iri).filter(|q| q.graph_name == mappings));
                moving.held.insert((format!("<{iri}>"), mappings.to_string()));
                for m in v.store.subjects(inv::CALCULATES, iri) {
                    moving.quads.extend(v.store.about(&m));
                    moving.written.insert((format!("<{m}>"), graph.to_string()));
                }
            }
            if *resource {
                moving.quads.extend(v.store.pointing(inv::FORMALIZED_BY, iri).filter(|q| q.graph_name == *graph));
            }
            moving.left.insert(name.clone());
        }
        Ok(!homes.is_empty())
    }

    /// Built-in rules and the geography classes come with Invariant and have no other home.
    fn fixed(&self, iri: &str) -> bool {
        iri.starts_with(self.ks.iris.rule("builtin-").as_str()) || iri.starts_with(self.ks.iris.ontology_term("geo", "").as_str())
    }

    /// The mappings that belong to a table: its own and its columns' links, observed values
    /// and their assertions. Links from concept pages stay with the page.
    fn table_mapping_quads(&self, table: &str, columns: &[String]) -> Vec<Quad> {
        let mut out = vec![];
        for subject in std::iter::once(table).chain(columns.iter().map(String::as_str)) {
            let v = self.ks.read();
            let n = NamedNode::new_unchecked(subject.to_string());
            let class = mapping::subject_map(subject);
            let said = v
                .store
                .quads_for_pattern(Some(n.as_ref().into()), Some(inv::USES_CODE_LIST), None, None)
                .flatten()
                .chain(v.store.quads_for_pattern(Some(class.as_ref().into()), Some(rr::CLASS), None, None).flatten())
                .chain(mapping::property_statements(v.store, subject));
            out.extend(said.filter(|q| q.graph_name.to_string().contains("/graph/mappings/")));
        }
        for column in columns {
            out.extend(self.column_mapping_quads(column).into_iter().filter(|q| q.predicate.as_ref() != inv::FINGERPRINT && q.predicate.as_ref() != inv::USES_CODE_LIST && !mapping::assigns(q)));
        }
        out
    }
}

/// Why a domain cannot go yet.
fn check_deletion<'a>(all: &'a [DomainInfo], slug: &str) -> Result<&'a DomainInfo> {
    let d = all.iter().find(|d| d.slug == slug).ok_or_else(|| anyhow!("there is no domain \"{slug}\""))?;
    let held = d.own().map(|m| m.iri.as_str()).collect::<BTreeSet<_>>().len();
    if held > 0 {
        bail!("{} still holds {held} item(s); move them first", d.title);
    }
    if all.iter().any(|c| c.parent.as_deref() == Some(slug)) {
        bail!("{} has subdomains; move or delete them first", d.title);
    }
    Ok(d)
}

/// The title of a domain that things can be put into.
fn target(all: &[DomainInfo], slug: &str) -> Result<String> {
    all.iter().find(|d| d.slug == slug && d.slug != SHARED).map(|d| d.title.clone()).ok_or_else(|| anyhow!("there is no domain \"{slug}\""))
}
