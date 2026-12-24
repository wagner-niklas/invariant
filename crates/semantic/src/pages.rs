//! Concept pages and asset pages.
//!
//! A concept page is a `skos:Concept` with header fields, a Markdown body and typed links. "Held in" links live in the mappings graph
//! (`column dct:subject page`) because that is what lets SQL, SPARQL and Ask use the
//! concept. An asset page is a description and a Markdown body on a table, view or document.
//! Both are edited through proposals.

use crate::mapping;
use crate::reference;
use crate::review::{Evidence, Proposal, ProposalKind};
use crate::rules::{label_of, slugify};
use crate::store::Changeset;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::{Lookup, en, lit};
use invariant_core::vocab::{Iris, Layer, dcat, dct, inv, prov, rdf, rdfs, rr, skos};
use oxigraph::model::*;
use oxigraph::store::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};

fn node(s: &str) -> NamedNode {
    NamedNode::new_unchecked(s)
}

#[derive(schemars::JsonSchema, Clone, Debug, Default, Serialize, Deserialize)]
pub struct PageSpec {
    /// IRI of the page; empty for a new one.
    #[serde(default)]
    pub id: String,
    /// Version returned by the page API when the editor opened.
    #[serde(default)]
    pub expected: Option<String>,
    pub title: String,
    #[serde(default)]
    pub synonyms: Vec<String>,
    #[serde(default)]
    pub definition: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub markdown: String,
    #[serde(default)]
    pub status: String,
    /// Columns, view columns, tables, views or documents that hold this concept.
    #[serde(default)]
    pub held_in: Vec<String>,
    /// Code list or entity set whose members are the concept's values.
    #[serde(default)]
    pub values: Option<String>,
    #[serde(default)]
    pub broader: Vec<String>,
    #[serde(default)]
    pub related: Vec<String>,
    /// Documents or URLs the page was written from.
    #[serde(default)]
    pub sources: Vec<String>,
    /// Untyped links: dashboards and the like.
    #[serde(default)]
    pub assets: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ref {
    pub iri: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Quote {
    pub source: String,
    pub quote: String,
    /// Fingerprint of the source when the quote was taken.
    pub fingerprint: Option<String>,
    /// Filled by the server: current, changed or unknown.
    pub freshness: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PageInfo {
    pub iri: String,
    pub version: String,
    pub title: String,
    pub synonyms: Vec<String>,
    pub definition: String,
    pub domain: String,
    pub owner: String,
    pub markdown: String,
    pub status: String,
    pub held_in: Vec<Ref>,
    pub values: Option<Ref>,
    pub value_count: usize,
    pub broader: Vec<Ref>,
    pub narrower: Vec<Ref>,
    pub related: Vec<Ref>,
    pub formalized_by: Vec<Ref>,
    pub sources: Vec<Ref>,
    pub assets: Vec<Ref>,
    pub evidence: Vec<Quote>,
    /// How the concept is calculated, where it is a number.
    pub metric: Option<crate::metrics::MetricInfo>,
}

/// The layer and name of one of this installation's graphs, `graph/{layer}/{name}`.
pub fn graph_part(iris: &Iris, g: &GraphName) -> Option<(Layer, String)> {
    let GraphName::NamedNode(g) = g else { return None };
    let rest = g.as_str().strip_prefix(&format!("{}graph/", iris.base))?;
    let mut it = rest.splitn(2, '/');
    let l = Layer::from_slug(it.next()?)?;
    Some((l, invariant_core::vocab::dec(it.next().unwrap_or(""))))
}

fn iri_objects(quads: &[Quad], p: NamedNodeRef) -> Vec<String> {
    let mut v: Vec<String> = quads.iter().filter(|q| q.predicate.as_ref() == p).filter_map(|q| if let Term::NamedNode(n) = &q.object { Some(n.as_str().to_string()) } else { None }).collect();
    v.sort();
    v.dedup();
    v
}

fn literal(quads: &[Quad], p: NamedNodeRef) -> Option<String> {
    let mut best: Option<(u8, &str)> = None;
    for q in quads.iter().filter(|q| q.predicate.as_ref() == p) {
        if let Term::Literal(l) = &q.object {
            let r = match l.language() {
                Some("en") => 0,
                None => 1,
                _ => 2,
            };
            if best.map(|b| r < b.0).unwrap_or(true) {
                best = Some((r, l.value()));
            }
        }
    }
    best.map(|b| b.1.to_string())
}

pub fn fingerprint(quads: &[Quad]) -> String {
    let mut lines: Vec<String> = quads.iter().map(|q| q.to_string()).collect();
    lines.sort();
    lines.dedup();
    hex::encode(Sha256::digest(lines.join("\n").as_bytes()))
}

/// Is this resource a concept page? (A concept in a concepts graph, or an older knowledge
/// document, which pages replace.)
pub fn is_page(store: &Store, iris: &Iris, iri: &str) -> bool {
    let Ok(n) = NamedNode::new(iri) else { return false };
    store.quads_for_pattern(Some(n.as_ref().into()), Some(rdf::TYPE), None, None).flatten().any(|q| defines_page(iris, &q))
}

/// Does this statement make its subject a concept page?
pub fn defines_page(iris: &Iris, q: &Quad) -> bool {
    q.predicate.as_ref() == rdf::TYPE && matches!(graph_part(iris, &q.graph_name), Some((Layer::Concepts, _))) && q.object.as_ref() == skos::CONCEPT.into()
}

/// Statements observed when building a page proposal.
pub fn page_snapshot(store: &Store, iris: &Iris, id: &str) -> Vec<Quad> {
    let Ok(n) = NamedNode::new(id) else { return vec![] };
    let mut out: Vec<Quad> = store.about(n.as_str()).into_iter().filter(|q| matches!(graph_part(iris, &q.graph_name), Some((Layer::Concepts, _)))).collect();
    // Quoted evidence (annotations) stays attached: an edit never drops provenance.
    let evidence = format!("{}evidence", invariant_core::vocab::INV);
    out.retain(|q| q.predicate.as_str() != evidence && q.predicate.as_ref() != prov::WAS_DERIVED_FROM);
    let assigned = store.pointing(dct::SUBJECT, id).chain(store.pointing(rr::CLASS, id)).chain(mapping::saying(store, id));
    out.extend(assigned.filter(|q| matches!(graph_part(iris, &q.graph_name), Some((Layer::Mappings, _)))));
    out
}

/// All pages, by title.
pub fn list(store: &Store, iris: &Iris) -> Vec<PageInfo> {
    let mut ids = BTreeSet::new();
    for q in store.pointing(rdf::TYPE, skos::CONCEPT.as_str()) {
        if let (NamedOrBlankNode::NamedNode(s), Some((Layer::Concepts, _))) = (&q.subject, graph_part(iris, &q.graph_name)) {
            ids.insert(s.as_str().to_string());
        }
    }
    let mut out: Vec<PageInfo> = ids.iter().filter_map(|id| get(store, iris, id)).collect();
    out.sort_by_key(|a| a.title.to_lowercase());
    out
}

pub fn get(store: &Store, iris: &Iris, id: &str) -> Option<PageInfo> {
    if !is_page(store, iris, id) {
        return None;
    }
    let q: Vec<Quad> = store.about(id).into_iter().filter(|q| matches!(graph_part(iris, &q.graph_name), Some((Layer::Concepts, _)))).collect();
    let refs = |v: Vec<String>| v.into_iter().map(|iri| Ref { label: label_of(store, &iri), iri }).collect::<Vec<_>>();
    let page_graph = q.iter().find(|x| x.predicate.as_ref() == rdf::TYPE && x.object.as_ref() == skos::CONCEPT.into()).map(|x| &x.graph_name)?;
    let domain = graph_part(iris, page_graph)?.1;
    let mut synonyms: Vec<String> = q
        .iter()
        .filter(|x| x.predicate.as_ref() == skos::ALT_LABEL)
        .filter_map(|x| match &x.object {
            Term::Literal(l) if matches!(l.language(), None | Some("en")) => Some(l.value().to_string()),
            _ => None,
        })
        .collect();
    synonyms.sort();
    synonyms.dedup();
    let held: BTreeSet<String> = store.subjects(dct::SUBJECT, id).into_iter().collect();
    let narrower: BTreeSet<String> = store.subjects(skos::BROADER, id).into_iter().collect();
    let values = iri_objects(&q, inv::VALUES_FROM).into_iter().next();
    let value_count = values.as_ref().map(|s| store.pointing(skos::IN_SCHEME, s).count()).unwrap_or(0);
    let title = literal(&q, skos::PREF_LABEL).or_else(|| literal(&q, dct::TITLE)).unwrap_or_else(|| label_of(store, id));
    let mut sources = iri_objects(&q, dct::SOURCE);
    sources.extend(iri_objects(&q, prov::WAS_DERIVED_FROM));
    sources.sort();
    sources.dedup();
    Some(PageInfo {
        iri: id.to_string(),
        version: fingerprint(&page_snapshot(store, iris, id)),
        title,
        synonyms,
        definition: literal(&q, skos::DEFINITION).unwrap_or_default(),
        domain,
        owner: literal(&q, inv::OWNER).unwrap_or_default(),
        markdown: literal(&q, inv::MARKDOWN).unwrap_or_default(),
        status: q
            .iter()
            .find_map(|statement| match &statement.object {
                Term::Literal(value) if &statement.graph_name == page_graph && statement.predicate == inv::STATUS => Some(value.value().to_string()),
                _ => None,
            })
            .unwrap_or_else(|| "published".into()),
        held_in: held.into_iter().map(|iri| Ref { label: asset_label(store, iris, &iri), iri }).collect(),
        values: values.map(|iri| Ref { label: label_of(store, &iri), iri }),
        value_count,
        broader: refs(iri_objects(&q, skos::BROADER)),
        narrower: refs(narrower.into_iter().collect()),
        related: refs(iri_objects(&q, skos::RELATED)),
        formalized_by: refs(store.iris(id, inv::FORMALIZED_BY)),
        sources: refs(sources),
        assets: refs(iri_objects(&q, dct::RELATION)),
        evidence: evidence(store, &q),
        metric: crate::metrics::of_concept(store, iris, id),
    })
}

/// Quoted passages recorded as Web Annotations.
fn evidence(store: &Store, page: &[Quad]) -> Vec<Quote> {
    let pred = format!("{}evidence", invariant_core::vocab::INV);
    let mut out = vec![];
    for q in page.iter().filter(|q| q.predicate.as_str() == pred) {
        let Term::NamedNode(ann) = &q.object else { continue };
        let a = store.about(ann.as_str());
        let Some(source) = iri_objects(&a, prov::WAS_DERIVED_FROM).into_iter().next() else { continue };
        let target = iri_objects(&a, node("http://www.w3.org/ns/oa#hasTarget").as_ref()).into_iter().next();
        let selector = target.and_then(|t| iri_objects(&store.about(&t), node("http://www.w3.org/ns/oa#hasSelector").as_ref()).into_iter().next());
        let quote = selector.and_then(|s| literal(&store.about(&s), node("http://www.w3.org/ns/oa#exact").as_ref())).unwrap_or_default();
        let fingerprint = literal(&a, node(&format!("{}sourceFingerprint", invariant_core::vocab::INV)).as_ref());
        out.push(Quote { source, quote, fingerprint, freshness: None });
    }
    out
}

/// A column reads as `table.column`, a view column as `view.column`.
pub fn asset_label(store: &Store, iris: &Iris, iri: &str) -> String {
    if let Some(c) = crate::semantics::column_ref_from_iri(iris, iri) {
        return format!("{}.{}", c.table.sql_name(), c.column);
    }
    if let Some(t) = crate::semantics::table_ref_from_iri(iris, iri) {
        return t.sql_name();
    }
    if let Some(v) = store.iri(iri, dct::IS_PART_OF) {
        return format!("views.{}.{}", label_of(store, &v), label_of(store, iri));
    }
    label_of(store, iri)
}

fn validate(store: &Store, iris: &Iris, spec: &PageSpec) -> Result<()> {
    let t = spec.title.trim();
    if t.is_empty() || t.len() > 300 {
        bail!("a page needs a title of at most 300 characters");
    }
    if spec.definition.trim().is_empty() {
        bail!("a page needs a one or two sentence definition");
    }
    if spec.markdown.len() > 1_000_000 {
        bail!("the page body is too large");
    }
    if !["published", "certified", "deprecated"].contains(&spec.status.as_str()) {
        bail!("status is published, certified or deprecated");
    }
    let known = |i: &str| -> Result<()> {
        let n = NamedNode::new(i).map_err(|_| anyhow!("{i} is not an IRI"))?;
        if !store.known(n.as_str()) {
            bail!("{i} is not in the published graph");
        }
        Ok(())
    };
    for i in spec.held_in.iter() {
        known(i)?;
    }
    for i in spec.broader.iter().chain(&spec.related) {
        if i == &spec.id {
            bail!("a page cannot link to itself");
        }
        if !is_page(store, iris, i) {
            bail!("{i} is not a concept page");
        }
    }
    if let Some(v) = &spec.values {
        let n = NamedNode::new(v).map_err(|_| anyhow!("{v} is not an IRI"))?;
        if !store.is_a(n.as_str(), skos::CONCEPT_SCHEME) {
            bail!("{v} is not a published value dictionary");
        }
    }
    for i in spec.sources.iter().chain(&spec.assets) {
        let n = NamedNode::new(i).map_err(|_| anyhow!("{i} is not an IRI or URL"))?;
        if !iris.is_local(n.as_str()) && !(n.as_str().starts_with("https://") || n.as_str().starts_with("http://") || n.as_str().starts_with("urn:")) {
            bail!("{i} must be an https URL or a resource in this graph");
        }
    }
    Ok(())
}

pub fn changeset(iris: &Iris, spec: &PageSpec) -> Changeset {
    let g = iris.graph(Layer::Concepts, &spec.domain);
    let mg = iris.graph(Layer::Mappings, &spec.domain);
    let title_case = crate::semantics::title_case(&spec.domain);
    let mut cs = reference::graph_description(iris, Layer::Concepts, &spec.domain, &spec.domain, &format!("{title_case} concepts"));
    if !spec.held_in.is_empty() {
        cs.extend(reference::graph_description(iris, Layer::Mappings, &spec.domain, &spec.domain, &format!("{title_case} mappings")));
    }
    let c = node(&spec.id);
    let scheme = iris.concept_scheme();
    cs.add(scheme.clone(), rdf::TYPE.into_owned(), skos::CONCEPT_SCHEME.into_owned(), &g);
    cs.add(scheme.clone(), dct::TITLE.into_owned(), crate::edits::glossary_title(), &g);
    cs.add(c.clone(), rdf::TYPE.into_owned(), skos::CONCEPT.into_owned(), &g);
    cs.add(c.clone(), skos::IN_SCHEME.into_owned(), scheme, &g);
    cs.add(c.clone(), skos::PREF_LABEL.into_owned(), en(spec.title.trim()), &g);
    cs.add(c.clone(), rdfs::LABEL.into_owned(), en(spec.title.trim()), &g);
    for s in spec.synonyms.iter().map(|s| s.trim()).filter(|s| !s.is_empty() && *s != spec.title.trim()) {
        cs.add(c.clone(), skos::ALT_LABEL.into_owned(), en(s), &g);
    }
    cs.add(c.clone(), skos::DEFINITION.into_owned(), en(spec.definition.trim()), &g);
    cs.add(c.clone(), rdfs::COMMENT.into_owned(), en(spec.definition.trim()), &g);
    cs.add(c.clone(), inv::STATUS.into_owned(), lit(&spec.status), &g);
    if !spec.owner.trim().is_empty() {
        cs.add(c.clone(), inv::OWNER.into_owned(), lit(spec.owner.trim()), &g);
    }
    if !spec.markdown.trim().is_empty() {
        cs.add(c.clone(), inv::MARKDOWN.into_owned(), lit(&spec.markdown), &g);
    }
    if let Some(v) = &spec.values {
        cs.add(c.clone(), inv::VALUES_FROM.into_owned(), node(v), &g);
    }
    for i in &spec.broader {
        cs.add(c.clone(), skos::BROADER.into_owned(), node(i), &g);
    }
    for i in &spec.related {
        cs.add(c.clone(), skos::RELATED.into_owned(), node(i), &g);
    }
    for i in &spec.sources {
        cs.add(c.clone(), dct::SOURCE.into_owned(), node(i), &g);
    }
    for i in &spec.assets {
        cs.add(c.clone(), dct::RELATION.into_owned(), node(i), &g);
    }
    for h in &spec.held_in {
        cs.add(node(h), dct::SUBJECT.into_owned(), c.clone(), &mg);
    }
    cs
}

fn new_id(store: &Store, iris: &Iris, title: &str) -> String {
    let base = slugify(title);
    for i in 1.. {
        let slug = if i == 1 { base.clone() } else { format!("{base}-{i}") };
        let c = iris.concept(&slug);
        if !store.known(c.as_str()) {
            return c.into_string();
        }
    }
    unreachable!()
}

/// Project the existing form through the same RDF writer and compare only form fields.
/// A statement outside that projection is never deleted by the editor.
fn page_edit(store: &Store, iris: &Iris, spec: &PageSpec, page: PageInfo) -> Result<Changeset> {
    let previous = PageSpec {
        id: page.iri,
        expected: None,
        title: page.title,
        synonyms: page.synonyms,
        definition: page.definition,
        domain: page.domain,
        owner: page.owner,
        markdown: page.markdown,
        status: page.status,
        held_in: page.held_in.into_iter().map(|r| r.iri).collect(),
        values: page.values.map(|r| r.iri),
        broader: page.broader.into_iter().map(|r| r.iri).collect(),
        related: page.related.into_iter().map(|r| r.iri).collect(),
        sources: page.sources.into_iter().map(|r| r.iri).collect(),
        assets: page.assets.into_iter().map(|r| r.iri).collect(),
    };
    let before: HashSet<_> = changeset(iris, &previous).added.into_iter().collect();
    let after: HashSet<_> = changeset(iris, spec).added.into_iter().collect();
    let subject = NamedOrBlankNode::NamedNode(node(&spec.id));
    let mut result = Changeset::default();
    for q in before.difference(&after) {
        if (q.subject == subject || q.predicate == dct::SUBJECT) && store.contains(q)? {
            result.removed.push(q.clone());
        }
    }
    for q in after.difference(&before) {
        // A domain move must not assign previously absent types or memberships.
        if q.subject == subject
            && previous.domain != spec.domain
            && matches!(q.predicate.as_ref(), rdf::TYPE | skos::IN_SCHEME)
            && !result.removed.iter().any(|old| old.subject == q.subject && old.predicate == q.predicate && old.object == q.object)
        {
            continue;
        }
        if !store.contains(q)? {
            result.added.push(q.clone());
        }
    }
    if previous.domain != spec.domain {
        result.extend(crate::metrics::moved(store, iris, &spec.id, &spec.domain));
    }
    result.added.sort_by_cached_key(ToString::to_string);
    result.removed.sort_by_cached_key(ToString::to_string);
    Ok(result)
}

/// A proposal to create or edit a page. `by` is recorded as the proposer.
pub fn proposal(iris: &Iris, store: &Store, mut spec: PageSpec, by: &str) -> Result<Proposal> {
    if spec.status.is_empty() {
        spec.status = "published".into();
    }
    if spec.domain.trim().is_empty() {
        spec.domain = "shared".into();
    }
    spec.domain = slugify(&spec.domain);
    let creating = spec.id.is_empty();
    if creating {
        spec.id = new_id(store, iris, &spec.title);
    } else if !is_page(store, iris, &spec.id) {
        bail!("there is no published page at {}", spec.id);
    }
    validate(store, iris, &spec)?;
    let old = page_snapshot(store, iris, &spec.id);
    let expected = fingerprint(&old);
    if spec.expected.as_ref().is_some_and(|version| version != &expected) {
        bail!("the page changed while you were editing it; reload and edit again");
    }
    let cs = match get(store, iris, &spec.id) {
        Some(page) => page_edit(store, iris, &spec, page)?,
        None => changeset(iris, &spec),
    };
    if cs.is_empty() {
        bail!("nothing changed");
    }
    let held: Vec<String> = spec.held_in.iter().map(|h| asset_label(store, iris, h)).collect();
    let mut ev = vec![Evidence { label: "Definition".into(), detail: spec.definition.trim().to_string(), weight: 1.0 }];
    if !held.is_empty() {
        ev.push(Evidence { label: "Held in".into(), detail: held.join(", "), weight: 1.0 });
    }
    if let Some(v) = &spec.values {
        ev.push(Evidence { label: "Values".into(), detail: label_of(store, v), weight: 1.0 });
    }
    if !spec.sources.is_empty() {
        ev.push(Evidence { label: "Sources".into(), detail: spec.sources.iter().map(|s| label_of(store, s)).collect::<Vec<_>>().join(", "), weight: 1.0 });
    }
    let mut p = Proposal::new(
        ProposalKind::Knowledge,
        format!("page:{}:{}", spec.id, uuid::Uuid::now_v7()),
        &spec.domain,
        format!("{} page: {}", if creating { "Add" } else { "Edit" }, spec.title.trim()),
        spec.id.clone(),
        String::new(),
        1.0,
        ev,
        &cs,
    );
    p.proposed_by = by.to_string();
    p.payload = serde_json::json!({"page": spec, "expected": expected, "field_edit": true});
    Ok(p)
}

pub fn status_proposal(iris: &Iris, store: &Store, id: &str, status: &str, version: Option<&str>, by: &str) -> Result<Proposal> {
    if !matches!(status, "published" | "certified" | "deprecated") {
        bail!("status is published, certified or deprecated");
    }
    let page = get(store, iris, id).ok_or_else(|| anyhow!("there is no published page at {id}"))?;
    if version.is_some_and(|version| version != page.version) {
        bail!("the page changed; reload it before changing its status");
    }
    if page.status == status {
        bail!("the page is already {status}");
    }
    let graph = iris.graph(Layer::Concepts, &page.domain);
    let subject = node(id);
    let removed = store.quads_for_pattern(Some(subject.as_ref().into()), Some(inv::STATUS), None, Some(graph.as_ref().into())).collect::<Result<Vec<_>, _>>()?;
    let mut cs = Changeset { added: vec![], removed };
    cs.add(subject, inv::STATUS.into_owned(), lit(status), &graph);
    let mut p = Proposal::new(
        ProposalKind::Knowledge,
        format!("page-status:{id}:{}", uuid::Uuid::now_v7()),
        &page.domain,
        format!("Mark {} as {status}", page.title),
        id.to_string(),
        String::new(),
        1.0,
        vec![Evidence { label: "Status".into(), detail: format!("{} → {status}", page.status), weight: 1.0 }],
        &cs,
    );
    p.proposed_by = by.to_string();
    p.payload = serde_json::json!({"expected": page.version, "field_edit": true});
    Ok(p)
}

#[derive(schemars::JsonSchema, Clone, Debug, Default, Serialize, Deserialize)]
pub struct AssetSpec {
    pub asset: String,
    #[serde(default)]
    pub expected: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub markdown: String,
    #[serde(default)]
    pub domain: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AssetPage {
    pub asset: String,
    pub version: String,
    pub description: String,
    pub markdown: String,
    /// Concept pages held in this asset or one of its columns: (page, held-in label).
    pub concepts: Vec<(Ref, String)>,
}

/// The asset-page statements: description and body in a data graph.
pub fn asset_quads(store: &Store, iris: &Iris, asset: &str) -> Vec<Quad> {
    let Ok(n) = NamedNode::new(asset) else { return vec![] };
    store
        .about(asset)
        .into_iter()
        .filter(|q| matches!(graph_part(iris, &q.graph_name), Some((Layer::Data, _))) && (q.predicate.as_ref() == dct::DESCRIPTION || q.predicate.as_ref() == inv::MARKDOWN))
        // A view's own description is part of its definition, not of its asset page.
        .filter(|q| q.predicate.as_ref() == inv::MARKDOWN || !store.contains(QuadRef::new(&n, rdf::TYPE, rr::R2RML_VIEW, q.graph_name.as_ref())).unwrap_or(false))
        .collect()
}

fn asset_text(quads: &[Quad], predicate: NamedNodeRef) -> String {
    quads
        .iter()
        .filter(|q| q.predicate == predicate)
        .find_map(|q| match &q.object {
            Term::Literal(lit) if lit.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#string" => Some(lit.value().to_string()),
            _ => None,
        })
        .or_else(|| literal(quads, predicate))
        .unwrap_or_default()
}

pub fn asset_page(store: &Store, iris: &Iris, asset: &str) -> AssetPage {
    let q = asset_quads(store, iris, asset);
    // The asset and its columns.
    let mut members = vec![asset.to_string()];
    if NamedNode::new(asset).is_ok() {
        members.extend([dct::IS_PART_OF, dct::IS_PART_OF].into_iter().flat_map(|p| store.subjects(p, asset)));
    }
    // Pages that are held here, cite this, or name it as related; with how they refer to it.
    let mut concepts: BTreeSet<(String, String)> = BTreeSet::new();
    for m in &members {
        for c in store.iris(m, dct::SUBJECT) {
            concepts.insert((c, format!("held in {}", asset_label(store, iris, m))));
        }
    }
    if NamedNode::new(asset).is_ok() {
        for (p, how) in [(dct::SOURCE, "cites this"), (dct::RELATION, "related asset")] {
            concepts.extend(store.subjects(p, asset).into_iter().filter(|c| store.is_a(c, skos::CONCEPT)).map(|c| (c, how.to_string())));
        }
    }
    AssetPage {
        asset: asset.to_string(),
        version: fingerprint(&q),
        description: asset_text(&q, dct::DESCRIPTION),
        markdown: asset_text(&q, inv::MARKDOWN),
        concepts: concepts.into_iter().map(|(c, how)| (Ref { label: label_of(store, &c), iri: c }, how)).collect(),
    }
}

pub fn asset_proposal(iris: &Iris, store: &Store, mut spec: AssetSpec, by: &str) -> Result<Proposal> {
    let n = NamedNode::new(&spec.asset).map_err(|_| anyhow!("not an IRI"))?;
    if store.objects(n.as_str(), rdf::TYPE).next().is_none() {
        bail!("that table, view or document is not published yet");
    }
    if spec.markdown.len() > 1_000_000 || spec.description.len() > 4000 {
        bail!("the page is too large");
    }
    if spec.domain.trim().is_empty() {
        spec.domain = "shared".into();
    }
    spec.domain = slugify(&spec.domain);
    let old = asset_quads(store, iris, &spec.asset);
    let expected = fingerprint(&old);
    if spec.expected.as_ref().is_some_and(|version| version != &expected) {
        bail!("the asset page changed while you were editing it; reload and edit again");
    }
    let g = iris.graph(Layer::Data, &spec.domain);
    let mut cs = Changeset::default();
    for (predicate, value) in [(dct::DESCRIPTION, spec.description.trim()), (inv::MARKDOWN, &spec.markdown)] {
        if asset_text(&old, predicate) == value {
            continue;
        }
        cs.removed.extend(
            old.iter()
                .filter(|q| {
                    q.predicate == predicate
                        && q.graph_name.as_ref() == GraphNameRef::NamedNode(g.as_ref())
                        && matches!(&q.object, Term::Literal(lit) if lit.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#string")
                })
                .cloned(),
        );
        if !value.trim().is_empty() {
            cs.add(n.clone(), predicate.into_owned(), lit(value), &g);
        }
    }
    if !cs.added.is_empty() {
        cs.extend(reference::graph_description(iris, Layer::Data, &spec.domain, &spec.domain, &format!("{} data", crate::semantics::title_case(&spec.domain))));
    }
    let cs = cs.normalized();
    if cs.is_empty() {
        bail!("nothing changed");
    }
    let name = asset_label(store, iris, &spec.asset);
    let mut p = Proposal::new(
        ProposalKind::AssetPage,
        format!("asset:{}:{}", spec.asset, uuid::Uuid::now_v7()),
        &spec.domain,
        format!("Edit page of {name}"),
        spec.asset.clone(),
        String::new(),
        1.0,
        vec![Evidence { label: "Description".into(), detail: spec.description.trim().to_string(), weight: 1.0 }],
        &cs,
    );
    p.proposed_by = by.to_string();
    p.payload = serde_json::json!({"asset_page": spec, "expected": expected, "field_edit": true});
    Ok(p)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DocumentInfo {
    pub iri: String,
    pub id: String,
    pub title: String,
    pub media_type: String,
    pub bytes: u64,
    pub fingerprint: String,
    pub created: String,
    pub owner: String,
    pub domain: String,
}

pub fn document_changeset(iris: &Iris, d: &DocumentInfo) -> Changeset {
    let g = iris.graph(Layer::Data, &d.domain);
    let mut cs = reference::graph_description(iris, Layer::Data, &d.domain, &d.domain, &format!("{} data", crate::semantics::title_case(&d.domain)));
    let n = iris.document(&d.id);
    cs.add(n.clone(), rdf::TYPE.into_owned(), inv::DOCUMENT.into_owned(), &g);
    cs.add(n.clone(), rdf::TYPE.into_owned(), dcat::DATASET.into_owned(), &g);
    cs.add(n.clone(), rdfs::LABEL.into_owned(), lit(&d.title), &g);
    cs.add(n.clone(), dct::TITLE.into_owned(), lit(&d.title), &g);
    cs.add(n.clone(), dct::FORMAT.into_owned(), lit(&d.media_type), &g);
    cs.add(n.clone(), dcat::BYTE_SIZE.into_owned(), Literal::from(d.bytes as i64), &g);
    cs.add(n.clone(), inv::FINGERPRINT.into_owned(), lit(&d.fingerprint), &g);
    cs.add(n.clone(), dct::CREATED.into_owned(), Literal::new_typed_literal(&d.created, invariant_core::vocab::xsd_datetime()), &g);
    cs.add(n, inv::OWNER.into_owned(), lit(&d.owner), &g);
    cs
}

pub fn documents(store: &Store, iris: &Iris) -> Vec<DocumentInfo> {
    let prefix = iris.document("").as_str().to_string();
    let mut out = vec![];
    for q in store.pointing(rdf::TYPE, inv::DOCUMENT.as_str()) {
        let NamedOrBlankNode::NamedNode(s) = &q.subject else { continue };
        let all = store.about(s.as_str());
        out.push(DocumentInfo {
            iri: s.as_str().to_string(),
            id: s.as_str().strip_prefix(&prefix).map(invariant_core::vocab::dec).unwrap_or_default(),
            title: literal(&all, dct::TITLE).unwrap_or_default(),
            media_type: literal(&all, dct::FORMAT).unwrap_or_default(),
            bytes: literal(&all, dcat::BYTE_SIZE).and_then(|v| v.parse().ok()).unwrap_or(0),
            fingerprint: literal(&all, inv::FINGERPRINT).unwrap_or_default(),
            created: literal(&all, dct::CREATED).unwrap_or_default(),
            owner: literal(&all, inv::OWNER).unwrap_or_default(),
            domain: graph_part(iris, &q.graph_name).map(|x| x.1).unwrap_or_default(),
        });
    }
    out.sort_by_key(|a| a.title.to_lowercase());
    out.dedup_by(|a, b| a.iri == b.iri);
    out
}

/// Everything published about a document, including its page and mappings.
pub fn document_quads(store: &Store, iris: &Iris, id: &str) -> Vec<Quad> {
    let n = iris.document(id);
    let mut out = store.about(n.as_str());
    out.extend(store.pointing(dct::SOURCE, n.as_str()));
    out
}

/// A new entity set from the distinct values of a column. Spellings that differ only in case
/// or spacing become one entity with alternative labels.
pub fn entity_set_changeset(iris: &Iris, slug: &str, title: &str, values: &[(String, i64)], domain: &str) -> Changeset {
    let g = iris.graph(Layer::Entities, domain);
    let mut cs = reference::graph_description(iris, Layer::Entities, domain, domain, &format!("{} entities", crate::semantics::title_case(domain)));
    let scheme = iris.code_list(slug);
    cs.add(scheme.clone(), rdf::TYPE.into_owned(), skos::CONCEPT_SCHEME.into_owned(), &g);
    cs.add(scheme.clone(), dct::TITLE.into_owned(), en(title), &g);
    cs.add(scheme.clone(), rdfs::LABEL.into_owned(), en(title), &g);
    let mut by_key: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (v, _) in values {
        let key = crate::resolve::normalize(v);
        if !key.is_empty() {
            by_key.entry(key).or_default().push(v);
        }
    }
    for (key, variants) in by_key {
        let e = iris.entity(slug, &key);
        cs.add(e.clone(), rdf::TYPE.into_owned(), skos::CONCEPT.into_owned(), &g);
        cs.add(e.clone(), skos::IN_SCHEME.into_owned(), scheme.clone(), &g);
        cs.add(e.clone(), skos::PREF_LABEL.into_owned(), en(variants[0].trim()), &g);
        for v in &variants {
            cs.add(e.clone(), skos::NOTATION.into_owned(), lit(v), &g);
        }
    }
    cs
}
