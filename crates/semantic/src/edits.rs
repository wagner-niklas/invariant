//! Changing things that have no form of their own: the glossary, value dictionaries and their
//! entries, classes, relations, attributes and entities.
//!
//! An edit replaces only the statements the editor shows. A name that is written with several
//! properties, or in several graphs, changes in all of them; everything else stays as it is.

use crate::ontology::{existing_class, existing_datatype};
use crate::pages::{Ref, defines_page, fingerprint, graph_part};
use crate::review::{Evidence, Proposal, ProposalKind};
use crate::rules::label_of;
use crate::store::Changeset;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{Iris, Layer, dct, inv, owl, rdf, rdfs, rr, skos};
use oxigraph::model::*;
use oxigraph::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

const NAMES: [NamedNodeRef<'static>; 3] = [skos::PREF_LABEL, dct::TITLE, rdfs::LABEL];
const DESCRIPTIONS: [NamedNodeRef<'static>; 3] = [skos::DEFINITION, dct::DESCRIPTION, rdfs::COMMENT];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The scheme that holds every concept page.
    Glossary,
    Dictionary,
    Entry,
    Class,
    ObjectProperty,
    DatatypeProperty,
    Entity,
    /// A term, rule or view in a change that still waits. Published ones have their own forms.
    Concept,
    Rule,
    View,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Kind::Glossary => "glossary",
            Kind::Dictionary => "value dictionary",
            Kind::Entry => "dictionary entry",
            Kind::Class => "class",
            Kind::ObjectProperty => "relation",
            Kind::DatatypeProperty => "attribute",
            Kind::Entity => "entity",
            Kind::Concept => "concept",
            Kind::Rule => "rule",
            Kind::View => "view",
        }
    }

    /// The links the editor shows, with the property behind each.
    fn links(self) -> &'static [(&'static str, NamedNodeRef<'static>)] {
        match self {
            Kind::Class => &[("parent", rdfs::SUBCLASSOF)],
            Kind::Entity => &[("class", rdf::TYPE)],
            Kind::ObjectProperty => &[("domain_class", rdfs::DOMAIN), ("range_class", rdfs::RANGE)],
            Kind::DatatypeProperty => &[("domain_class", rdfs::DOMAIN), ("datatype", rdfs::RANGE)],
            _ => &[],
        }
    }
}

/// What the editor shows.
#[derive(Clone, Debug, Serialize)]
pub struct Details {
    pub iri: String,
    pub kind: Kind,
    /// Changes whenever the statements do; an edit names the version it is based on.
    pub version: String,
    pub name: String,
    pub description: String,
    pub synonyms: Vec<String>,
    /// The codes of a dictionary entry.
    pub codes: Vec<String>,
    pub links: BTreeMap<&'static str, Vec<Ref>>,
    /// Why it cannot be deleted now.
    pub in_use: Option<String>,
}

#[derive(schemars::JsonSchema, Clone, Debug, Deserialize)]
pub struct EditSpec {
    pub iri: String,
    #[serde(default)]
    pub expected: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub synonyms: Vec<String>,
    #[serde(default)]
    pub codes: Vec<String>,
    /// Links that are left out stay as they are.
    #[serde(default)]
    pub links: BTreeMap<String, Vec<String>>,
}

fn node(iri: &str) -> Result<NamedNode> {
    NamedNode::new(iri).map_err(|_| anyhow!("{iri} is not an IRI"))
}

fn text(q: &Quad) -> Option<&Literal> {
    if let Term::Literal(l) = &q.object { Some(l) } else { None }
}

/// The best text for a property: English, then without a language, then any other.
fn best(quads: &[Quad], properties: &[NamedNodeRef]) -> Option<String> {
    properties.iter().find_map(|p| {
        quads
            .iter()
            .filter(|q| q.predicate.as_ref() == *p)
            .filter_map(text)
            .min_by_key(|l| {
                (
                    match l.language() {
                        Some("en") => 0,
                        None => 1,
                        _ => 2,
                    },
                    l.value().to_string(),
                )
            })
            .map(|l| l.value().to_string())
    })
}

fn texts(quads: &[Quad], property: NamedNodeRef) -> Vec<String> {
    let all: BTreeSet<String> = quads.iter().filter(|q| q.predicate.as_ref() == property).filter_map(text).map(|l| l.value().to_string()).collect();
    all.into_iter().collect()
}

/// The statements people wrote about this: not those about its source or its mappings, and not
/// what was copied from somebody else's data.
fn written(store: &Store, iris: &Iris, iri: &str) -> Vec<Quad> {
    store
        .about(iri)
        .into_iter()
        .filter(|q| match graph_part(iris, &q.graph_name) {
            Some((Layer::Concepts, _)) => true,
            Some((Layer::Entities, _)) => iris.is_local(iri),
            _ => false,
        })
        .collect()
}

fn kind_of(iris: &Iris, iri: &str, quads: &[Quad]) -> Option<Kind> {
    if iri == iris.concept_scheme().as_str() {
        return (!quads.is_empty()).then_some(Kind::Glossary);
    }
    let is = |class: NamedNodeRef| quads.iter().any(|q| q.predicate.as_ref() == rdf::TYPE && matches!(&q.object, Term::NamedNode(n) if n.as_ref() == class));
    [
        (skos::CONCEPT_SCHEME, Kind::Dictionary),
        (owl::CLASS, Kind::Class),
        (rdfs::CLASS, Kind::Class),
        (owl::OBJECT_PROPERTY, Kind::ObjectProperty),
        (owl::DATATYPE_PROPERTY, Kind::DatatypeProperty),
        (skos::CONCEPT, Kind::Entry),
        (owl::NAMED_INDIVIDUAL, Kind::Entity),
        (inv::RULE, Kind::Rule),
        (rr::R2RML_VIEW, Kind::View),
    ]
    .into_iter()
    .find(|(class, _)| is(*class))
    .map(|(_, kind)| kind)
}

fn linked(quads: &[Quad], property: NamedNodeRef) -> Vec<String> {
    let all: BTreeSet<String> = quads
        .iter()
        .filter(|q| q.predicate.as_ref() == property)
        .filter_map(|q| match &q.object {
            // Being an individual is what it is, not a class somebody chose.
            Term::NamedNode(n) if !(property == rdf::TYPE && n.as_ref() == owl::NAMED_INDIVIDUAL) => Some(n.as_str().to_string()),
            _ => None,
        })
        .collect();
    all.into_iter().collect()
}

fn read(iris: &Iris, iri: &str, quads: &[Quad], label: &dyn Fn(&str) -> String) -> Option<Details> {
    let kind = kind_of(iris, iri, quads)?;
    let name = best(quads, &NAMES).unwrap_or_else(|| label(iri));
    Some(Details {
        iri: iri.to_string(),
        kind,
        version: fingerprint(quads),
        description: best(quads, &DESCRIPTIONS).unwrap_or_default(),
        synonyms: texts(quads, skos::ALT_LABEL).into_iter().filter(|s| *s != name).collect(),
        codes: texts(quads, skos::NOTATION),
        links: kind.links().iter().map(|(key, p)| (*key, linked(quads, *p).into_iter().map(|iri| Ref { label: label(&iri), iri }).collect())).collect(),
        name,
        in_use: None,
    })
}

/// What can be edited about a published thing. Concept pages, tables, views, metrics, rules
/// and domains have forms of their own.
pub fn details(store: &Store, iris: &Iris, iri: &str) -> Option<Details> {
    let quads = written(store, iris, iri);
    if quads.iter().any(|q| defines_page(iris, q)) {
        return None;
    }
    let mut d = read(iris, iri, &quads, &|i| label_of(store, i))?;
    d.in_use = in_use(store, iris, &d);
    Some(d)
}

/// The version now of something an edit is based on.
pub fn version(store: &Store, iris: &Iris, iri: &str) -> String {
    fingerprint(&written(store, iris, iri))
}

fn in_use(store: &Store, iris: &Iris, d: &Details) -> Option<String> {
    let by = |what: &str, properties: &[NamedNodeRef]| {
        let users: BTreeSet<String> = properties.iter().flat_map(|p| store.subjects(*p, &d.iri)).filter(|s| *s != d.iri).collect();
        let named: Vec<String> = users.iter().take(3).map(|u| crate::pages::asset_label(store, iris, u)).collect();
        let more = users.len().saturating_sub(3);
        (!users.is_empty()).then(|| format!("{what} {}{}", named.join(", "), if more > 0 { format!(" and {more} more") } else { String::new() }))
    };
    match d.kind {
        Kind::Glossary => Some("It holds every concept page, so it can be renamed but not deleted.".into()),
        Kind::Dictionary => by("Switch it off first for", &[inv::USES_CODE_LIST]).or_else(|| by("Remove it first from", &[inv::VALUES_FROM])),
        Kind::Class => by("Change these first:", &[rdfs::SUBCLASSOF, rdf::TYPE, rdfs::DOMAIN, rdfs::RANGE]),
        _ => None,
    }
}

fn unique(list: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    list.iter().map(|s| s.trim()).filter(|s| !s.is_empty() && seen.insert(s.to_string())).map(str::to_string).collect()
}

/// The statements that differ after the edit.
fn rewrite(old: &Details, quads: &[Quad], spec: &EditSpec) -> Result<Changeset> {
    let name = spec.name.trim();
    if name.is_empty() || name.chars().count() > 300 || spec.description.chars().count() > 4000 {
        bail!("enter a name of up to 300 characters and a description of up to 4000 characters");
    }
    let subject = node(&old.iri)?;
    // New statements go where the thing is defined.
    let home = quads.iter().find(|q| q.predicate.as_ref() == rdf::TYPE).map(|q| q.graph_name.clone()).ok_or_else(|| anyhow!("{} has no type", old.name))?;
    let mut cs = Changeset::default();
    let add = |cs: &mut Changeset, p: NamedNodeRef, o: Term, g: &GraphName| cs.added.push(Quad::new(subject.clone(), p.into_owned(), o, g.clone()));
    let en = |s: &str| Term::from(Literal::new_language_tagged_literal_unchecked(s, "en"));

    let replace = |cs: &mut Changeset, properties: &[NamedNodeRef], before: &str, after: &str, default: NamedNodeRef| {
        if before == after {
            return;
        }
        let mut hit = false;
        for q in quads.iter().filter(|q| properties.contains(&q.predicate.as_ref())) {
            let Some(l) = text(q).filter(|l| l.value() == before) else { continue };
            hit = true;
            cs.removed.push(q.clone());
            if !after.is_empty() {
                let new = match l.language() {
                    Some(lang) => Literal::new_language_tagged_literal_unchecked(after, lang),
                    None => Literal::new_typed_literal(after, l.datatype()),
                };
                cs.added.push(Quad::new(q.subject.clone(), q.predicate.clone(), new, q.graph_name.clone()));
            }
        }
        if !hit && !after.is_empty() {
            add(cs, default, en(after), &home);
        }
    };
    let scheme = matches!(old.kind, Kind::Glossary | Kind::Dictionary);
    replace(
        &mut cs,
        &NAMES,
        &old.name,
        name,
        if scheme {
            dct::TITLE
        } else if matches!(old.kind, Kind::Entry | Kind::Concept) {
            skos::PREF_LABEL
        } else {
            rdfs::LABEL
        },
    );
    replace(
        &mut cs,
        &DESCRIPTIONS,
        &old.description,
        spec.description.trim(),
        if scheme {
            dct::DESCRIPTION
        } else if matches!(old.kind, Kind::Entry | Kind::Concept) {
            skos::DEFINITION
        } else {
            rdfs::COMMENT
        },
    );

    let mut lists = vec![(skos::ALT_LABEL, &old.synonyms, unique(&spec.synonyms).into_iter().filter(|s| s != name).collect::<Vec<_>>())];
    if old.kind == Kind::Entry {
        lists.push((skos::NOTATION, &old.codes, unique(&spec.codes)));
    }
    for (p, before, after) in lists {
        for q in quads.iter().filter(|q| q.predicate.as_ref() == p) {
            // What is the name now cannot be another name too.
            if text(q).is_some_and(|l| !after.iter().any(|a| a == l.value()) && (l.value() == name || before.iter().any(|b| b == l.value()))) {
                cs.removed.push(q.clone());
            }
        }
        for new in after.iter().filter(|a| !before.contains(a)) {
            add(&mut cs, p, if p == skos::NOTATION { Literal::new_simple_literal(new).into() } else { en(new) }, &home);
        }
    }
    for (key, property) in old.kind.links() {
        let (Some(after), Some(before)) = (spec.links.get(*key), old.links.get(key)) else { continue };
        for q in quads.iter().filter(|q| q.predicate.as_ref() == *property) {
            if matches!(&q.object, Term::NamedNode(n) if before.iter().any(|b| b.iri == n.as_str()) && !after.iter().any(|a| a == n.as_str())) {
                cs.removed.push(q.clone());
            }
        }
        for new in unique(after).iter().filter(|a| !before.iter().any(|b| b.iri == **a)) {
            if *new == old.iri {
                bail!("{} cannot link to itself", old.name);
            }
            add(&mut cs, *property, node(new)?.into(), &home);
        }
    }
    Ok(cs)
}

/// What `changes` says about an edit.
const EDITED: [&str; 4] = ["Name", "Description", "Other names", "Codes"];

fn changes(old: &Details, spec: &EditSpec) -> Vec<Evidence> {
    let mut out = vec![];
    let mut note = |label: &str, before: String, after: String| {
        if before != after {
            let shown = |s: String| if s.is_empty() { "nothing".to_string() } else { s };
            out.push(Evidence { label: label.into(), detail: format!("{} → {}", shown(before), shown(after)), weight: 0.0 });
        }
    };
    let [name, description, synonyms, codes] = EDITED;
    note(name, old.name.clone(), spec.name.trim().into());
    note(description, old.description.clone(), spec.description.trim().into());
    let sorted = |list: &[String]| {
        let mut l = unique(list);
        l.sort();
        l.join(", ")
    };
    note(synonyms, old.synonyms.join(", "), sorted(&spec.synonyms));
    if old.kind == Kind::Entry {
        note(codes, old.codes.join(", "), sorted(&spec.codes));
    }
    out
}

fn propose(iris: &Iris, title: String, d: &Details, quads: &[Quad], evidence: Vec<Evidence>, cs: &Changeset, by: &str) -> Proposal {
    let domain = quads.iter().find(|q| q.predicate.as_ref() == rdf::TYPE).and_then(|q| graph_part(iris, &q.graph_name)).map(|(_, d)| d).unwrap_or_else(|| "shared".into());
    let mut p = Proposal::new(ProposalKind::SemanticResource, format!("edit:{}:{}", d.iri, uuid::Uuid::now_v7()), &domain, title, d.iri.clone(), String::new(), 1.0, evidence, cs);
    p.proposed_by = by.to_string();
    p.payload = serde_json::json!({"expected": d.version, "field_edit": true});
    p
}

fn current(store: &Store, iris: &Iris, iri: &str, expected: Option<&str>) -> Result<Details> {
    let d = details(store, iris, iri).ok_or_else(|| anyhow!("{iri} cannot be edited here"))?;
    if expected.is_some_and(|v| v != d.version) {
        bail!("\"{}\" changed since you opened it; reload and edit again", d.name);
    }
    Ok(d)
}

pub fn proposal(store: &Store, iris: &Iris, spec: &EditSpec, by: &str) -> Result<Proposal> {
    let d = current(store, iris, &spec.iri, spec.expected.as_deref())?;
    for (key, list) in &spec.links {
        for iri in list.iter().filter(|i| d.links.get(key.as_str()).is_none_or(|old| !old.iter().any(|o| o.iri == **i))) {
            if key == "datatype" {
                existing_datatype(store, iri)?;
            } else {
                existing_class(store, iri)?;
            }
        }
    }
    let quads = written(store, iris, &d.iri);
    let cs = rewrite(&d, &quads, spec)?;
    if cs.is_empty() {
        bail!("nothing changed");
    }
    Ok(propose(iris, format!("Edit {} {}", d.kind.title(), d.name), &d, &quads, changes(&d, spec), &cs, by))
}

/// The published page as something to delete. It is edited with its own form.
fn page(store: &Store, iris: &Iris, iri: &str, expected: Option<&str>) -> Result<Option<Details>> {
    let Some(page) = crate::pages::get(store, iris, iri) else { return Ok(None) };
    if expected.is_some_and(|v| v != page.version) {
        bail!("\"{}\" changed since you opened it; reload and try again", page.title);
    }
    let quads = written(store, iris, iri);
    let mut d = read(iris, iri, &quads, &|i| label_of(store, i)).ok_or_else(|| anyhow!("{iri} cannot be deleted here"))?;
    // A term that is a class too is still needed where the class is used.
    if store.is_a(iri, owl::CLASS) {
        d.kind = Kind::Class;
        d.in_use = in_use(store, iris, &d);
    }
    d.kind = Kind::Concept;
    d.name = page.title;
    Ok(Some(d))
}

/// Why these cannot go now: something published would be left without what it is about.
pub(crate) fn needed_by(store: &Store, iris: &Iris, gone: &[String]) -> Option<String> {
    let going = |iri: &String| gone.contains(iri);
    let users = |property: NamedNodeRef| -> BTreeSet<String> { gone.iter().flat_map(|g| store.subjects(property, g)).filter(|s| !going(s)).collect() };
    let named = |list: Vec<String>| {
        list.iter()
            .map(|u| {
                // A metric is known by its term.
                let shown = store.iri(u, inv::CALCULATES).unwrap_or_else(|| u.clone());
                format!("\"{}\"", crate::pages::asset_label(store, iris, &shown))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let readers: Vec<String> = users(dct::SOURCE).into_iter().collect();
    if !readers.is_empty() {
        return Some(format!("It is read by {}. Change or delete that first.", named(readers)));
    }
    let rules: Vec<String> = users(inv::APPLIES_TO).into_iter().filter(|r| store.iris(r, inv::APPLIES_TO).iter().all(going)).collect();
    (!rules.is_empty()).then(|| format!("A rule applies only to it: {}. Change or delete the rule first.", named(rules)))
}

/// Every statement about these and every link to them.
pub(crate) fn everything(store: &Store, iris: &Iris, gone: &[String]) -> Result<Vec<Quad>> {
    let system = format!("{}graph/system/", iris.base);
    let kept = |q: &Quad| matches!(&q.graph_name, GraphName::NamedNode(g) if g.as_str().starts_with(&system));
    let mut removed = HashSet::new();
    for one in gone {
        removed.extend(store.about(one));
        for q in store.quads_for_pattern(None, None, Some(node(one)?.as_ref().into()), None).flatten() {
            // An assertion about it says nothing without it.
            if let NamedOrBlankNode::NamedNode(s) = &q.subject
                && [inv::LINK_ASSERTION, inv::MAPPING_ASSERTION].iter().any(|t| store.is_a(s.as_str(), *t))
            {
                removed.extend(store.about(s.as_str()));
            }
            removed.insert(q);
        }
    }
    let mut out: Vec<Quad> = removed.into_iter().filter(|q| !kept(q)).collect();
    out.sort_by_cached_key(|q| q.to_string());
    Ok(out)
}

/// Deletes a thing with everything said about it. A dictionary takes its entries along, a
/// concept page its calculation.
pub fn removal(store: &Store, iris: &Iris, iri: &str, expected: Option<&str>, by: &str) -> Result<Proposal> {
    let d = match page(store, iris, iri, expected)? {
        Some(d) => d,
        None => current(store, iris, iri, expected)?,
    };
    let mut gone = vec![d.iri.clone()];
    let mut with = String::new();
    if d.kind == Kind::Dictionary {
        gone.extend(store.subjects(skos::IN_SCHEME, iri).into_iter().filter(|e| store.iris(e, skos::IN_SCHEME).iter().all(|s| s == iri)));
        with = format!("{} entries, ", gone.len() - 1);
    }
    if d.kind == Kind::Concept {
        let metrics = store.subjects(inv::CALCULATES, iri);
        if !metrics.is_empty() {
            with = "its calculation, ".into();
        }
        gone.extend(metrics);
    }
    if let Some(why) = d.in_use.clone().or_else(|| needed_by(store, iris, &gone)) {
        bail!("\"{}\" cannot be deleted now. {why}", d.name);
    }
    let cs = Changeset { added: vec![], removed: everything(store, iris, &gone)? };
    let detail = format!("{with}{} statements", cs.removed.len());
    let quads = written(store, iris, iri);
    Ok(propose(iris, format!("Delete {} {}", d.kind.title(), d.name), &d, &quads, vec![Evidence { label: "Removes".into(), detail, weight: 0.0 }], &cs, by))
}

/// The thing a waiting change is about, as it would be once published, if its name and
/// description can still be corrected.
pub fn waiting(store: &Store, iris: &Iris, p: &Proposal) -> Option<Details> {
    if !matches!(p.kind, ProposalKind::Knowledge | ProposalKind::ConceptMatch | ProposalKind::SemanticResource | ProposalKind::Rule | ProposalKind::View) {
        return None;
    }
    let iri = if p.kind == ProposalKind::ConceptMatch { &p.object } else { &p.subject };
    let cs = p.changeset().ok()?;
    let quads = changed(&published(store, iris, &cs, iri), &cs, iri);
    if about(&cs, iri).is_empty() {
        return None;
    }
    let mut d = read(iris, iri, &quads, &|i| i.rsplit(['/', '#']).next().unwrap_or(i).to_string())?;
    if quads.iter().any(|q| defines_page(iris, q)) {
        d.kind = Kind::Concept;
    }
    d.links.clear();
    Some(d)
}

fn about(cs: &Changeset, iri: &str) -> Vec<Quad> {
    cs.added.iter().filter(|q| matches!(&q.subject, NamedOrBlankNode::NamedNode(n) if n.as_str() == iri)).cloned().collect()
}

/// What is published now in the graphs that people or this change write to.
fn published(store: &Store, iris: &Iris, cs: &Changeset, iri: &str) -> Vec<Quad> {
    let graphs: HashSet<GraphName> = about(cs, iri).into_iter().map(|q| q.graph_name).collect();
    let mut out = written(store, iris, iri);
    let more: Vec<Quad> = store.about(iri).into_iter().filter(|q| graphs.contains(&q.graph_name) && !out.contains(q)).collect();
    out.extend(more);
    out
}

/// The same after the change.
fn changed(before: &[Quad], cs: &Changeset, iri: &str) -> Vec<Quad> {
    let mut out = about(cs, iri);
    let old: Vec<Quad> = before.iter().filter(|q| !cs.removed.contains(q) && !out.contains(q)).cloned().collect();
    out.extend(old);
    out
}

/// Corrects a change before it is approved. It keeps who proposed it and says who changed it.
pub fn correct(store: &Store, iris: &Iris, p: &mut Proposal, spec: &EditSpec, by: &str) -> Result<()> {
    let d = waiting(store, iris, p).ok_or_else(|| anyhow!("\"{}\" adds nothing that can be renamed here", p.title))?;
    if spec.expected.as_ref().is_some_and(|v| *v != d.version) {
        bail!("\"{}\" changed since you opened it; reload and edit again", d.name);
    }
    if matches!(d.kind, Kind::Concept | Kind::Rule) && spec.description.trim().is_empty() {
        bail!("a {} needs a definition", d.kind.title());
    }
    let mut change = p.changeset()?;
    let before = published(store, iris, &change, &d.iri);
    let edit = rewrite(&d, &changed(&before, &change, &d.iri), spec)?;
    if edit.is_empty() {
        bail!("nothing changed");
    }
    let gone: HashSet<Quad> = edit.removed.into_iter().collect();
    change.added.retain(|q| !gone.contains(q));
    change.added.extend(edit.added);
    change.removed.extend(before.iter().filter(|q| gone.contains(q)).cloned());
    let change = change.normalized();
    if change.removed.is_empty() && change.added.iter().all(|q| before.contains(q)) {
        bail!("this is what is published already; reject the change instead");
    }
    (p.added, p.removed) = change.to_nquads();
    if p.key.starts_with("edit:")
        && let Some(now) = details(store, iris, &d.iri)
    {
        p.evidence.retain(|e| !EDITED.contains(&e.label.as_str()));
        p.evidence.splice(0..0, changes(&now, spec));
    }
    p.evidence.retain(|e| e.label != "Corrected by" || e.detail != by);
    p.title = p.title.replace(&d.name, spec.name.trim());
    p.evidence.push(Evidence { label: "Corrected by".into(), detail: by.to_string(), weight: 0.0 });
    if let Some(page) = p.payload.get_mut("page").filter(|v| v.is_object()) {
        page["title"] = spec.name.trim().into();
        page["definition"] = spec.description.trim().into();
        page["synonyms"] = unique(&spec.synonyms).into();
    }
    if matches!(d.kind, Kind::Rule | Kind::View) {
        p.payload["title"] = spec.name.trim().into();
        p.payload[if d.kind == Kind::Rule { "definition" } else { "description" }] = spec.description.trim().into();
    }
    if let Some(label) = p.payload.get_mut("label") {
        *label = spec.name.trim().into();
    }
    Ok(())
}

/// Every write of a concept page repeats what the glossary is called. Once people have renamed
/// it, their name is repeated instead.
pub(crate) fn keep_glossary_name(store: &Store, iris: &Iris, cs: &mut Changeset) {
    let scheme = iris.concept_scheme();
    let is_title = |q: &Quad| q.predicate.as_ref() == dct::TITLE && matches!(&q.subject, NamedOrBlankNode::NamedNode(n) if *n == scheme);
    if cs.removed.iter().any(is_title) {
        return;
    }
    let default = Term::from(glossary_title());
    if !cs.added.iter().any(|q| is_title(q) && q.object == default) {
        return;
    }
    let titles: BTreeSet<String> = store.objects(scheme.as_str(), dct::TITLE).filter_map(invariant_core::graph::text_of).collect();
    let Some(name) = titles.iter().next().filter(|_| !titles.contains(GLOSSARY)) else { return };
    for q in cs.added.iter_mut().filter(|q| is_title(q) && q.object == default) {
        q.object = Literal::new_language_tagged_literal_unchecked(name, "en").into();
    }
}

const GLOSSARY: &str = "Business glossary";

/// What the glossary is called until somebody renames it.
pub fn glossary_title() -> Literal {
    Literal::new_language_tagged_literal_unchecked(GLOSSARY, "en")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{KnowledgeStore, RevisionKind, parse_nquads};

    const SKOS: &str = "http://www.w3.org/2004/02/skos/core#";

    fn publish(ks: &KnowledgeStore, cs: Changeset) {
        ks.publish(cs, RevisionKind::Publish, "test", "test", vec![]).unwrap();
    }

    fn page(ks: &KnowledgeStore, title: &str, domain: &str) {
        let spec = serde_json::from_value(serde_json::json!({"title": title, "definition": "d", "domain": domain})).unwrap();
        let p = crate::pages::proposal(&ks.iris, ks.raw(), spec, "test").unwrap();
        publish(ks, p.changeset().unwrap());
    }

    fn store() -> KnowledgeStore {
        let ks = KnowledgeStore::in_memory("https://kg.test/").unwrap();
        let nq = format!(
            r#"
            <https://kg.test/codelist/country> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{SKOS}ConceptScheme> <https://kg.test/graph/entities/country> .
            <https://kg.test/codelist/country> <http://purl.org/dc/terms/title> "Country" <https://kg.test/graph/entities/country> .
            <https://kg.test/entity/country/DEU> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{SKOS}Concept> <https://kg.test/graph/entities/country> .
            <https://kg.test/entity/country/DEU> <{SKOS}inScheme> <https://kg.test/codelist/country> <https://kg.test/graph/entities/country> .
            <https://kg.test/entity/country/DEU> <{SKOS}prefLabel> "Germany"@en <https://kg.test/graph/entities/country> .
            <https://kg.test/entity/country/DEU> <http://www.w3.org/2000/01/rdf-schema#label> "Germany"@en <https://kg.test/graph/entities/country> .
            <https://kg.test/entity/country/DEU> <{SKOS}prefLabel> "Deutschland"@de <https://kg.test/graph/entities/country> .
            <https://kg.test/entity/country/DEU> <{SKOS}altLabel> "Allemagne"@fr <https://kg.test/graph/entities/aliases> .
            <https://kg.test/entity/country/DEU> <{SKOS}notation> "DE" <https://kg.test/graph/entities/country> .
            <https://kg.test/link/1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/invariant/ns#LinkAssertion> <https://kg.test/graph/entities/links> .
            <https://kg.test/link/1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#subject> <https://kg.test/entity/country/DEU> <https://kg.test/graph/entities/links> .
        "#
        );
        publish(&ks, Changeset { added: parse_nquads(&nq).unwrap(), removed: vec![] });
        ks
    }

    fn edit(ks: &KnowledgeStore, iri: &str, change: impl FnOnce(&mut EditSpec)) -> Result<Proposal> {
        let d = details(ks.raw(), &ks.iris, iri).unwrap();
        let mut spec = EditSpec { iri: d.iri, expected: Some(d.version), name: d.name, description: d.description, synonyms: d.synonyms, codes: d.codes, links: BTreeMap::new() };
        change(&mut spec);
        proposal(ks.raw(), &ks.iris, &spec, "test")
    }

    #[test]
    fn a_renamed_glossary_keeps_its_name() {
        let ks = store();
        page(&ks, "Revenue", "sales");
        page(&ks, "Invoice", "billing");
        let scheme = ks.iris.concept_scheme().into_string();
        let d = details(ks.raw(), &ks.iris, &scheme).unwrap();
        assert_eq!((d.kind, d.name.as_str()), (Kind::Glossary, "Business glossary"));
        let p = edit(&ks, &scheme, |s| {
            s.name = "Our words".into();
            s.description = "What we mean".into();
        })
        .unwrap();
        publish(&ks, p.changeset().unwrap());
        // A page in a domain that had none writes the glossary there for the first time.
        page(&ks, "Employee", "hr");
        let titles: BTreeSet<String> = ks.raw().objects(&scheme, dct::TITLE).filter_map(invariant_core::graph::text_of).collect();
        assert_eq!(titles, BTreeSet::from(["Our words".to_string()]));
        assert!(removal(ks.raw(), &ks.iris, &scheme, None, "test").is_err());
        // The first name can be given again.
        let p = edit(&ks, &scheme, |s| s.name = GLOSSARY.into()).unwrap();
        publish(&ks, p.changeset().unwrap());
        assert_eq!(details(ks.raw(), &ks.iris, &scheme).unwrap().name, GLOSSARY);
        assert_eq!(details(ks.raw(), &ks.iris, &scheme).unwrap().description, "What we mean");
    }

    #[test]
    fn an_entry_changes_only_where_it_was_edited() {
        let ks = store();
        let iri = "https://kg.test/entity/country/DEU";
        let p = edit(&ks, iri, |s| {
            s.name = "Federal Republic of Germany".into();
            s.synonyms.push("Germany".into());
            s.codes = vec!["DE".into(), "DEU".into()];
        })
        .unwrap();
        publish(&ks, p.changeset().unwrap());
        let d = details(ks.raw(), &ks.iris, iri).unwrap();
        assert_eq!(d.name, "Federal Republic of Germany");
        assert_eq!(d.synonyms, ["Allemagne", "Germany"]);
        assert_eq!(d.codes, ["DE", "DEU"]);
        let about: Vec<String> = ks.raw().about(iri).iter().map(|q| q.object.to_string()).collect();
        assert!(about.contains(&"\"Deutschland\"@de".to_string()) && about.contains(&"\"Allemagne\"@fr".to_string()));
        assert!(!about.contains(&"\"Germany\"@en".to_string()) || ks.raw().objects(iri, skos::PREF_LABEL).all(|t| t.to_string() != "\"Germany\"@en"));
        // An edit based on an older version is refused.
        let old = EditSpec { iri: iri.into(), expected: Some("old".into()), name: "x".into(), description: String::new(), synonyms: vec![], codes: vec![], links: BTreeMap::new() };
        assert!(proposal(ks.raw(), &ks.iris, &old, "test").is_err());
    }

    #[test]
    fn a_dictionary_is_deleted_with_its_entries_unless_a_column_uses_it() {
        let ks = store();
        let list = "https://kg.test/codelist/country";
        let column =
            parse_nquads("<https://kg.test/source/a/b/c/d/e> <https://w3id.org/invariant/ns#usesCodeList> <https://kg.test/codelist/country> <https://kg.test/graph/mappings/sales> .").unwrap();
        publish(&ks, Changeset { added: column.clone(), removed: vec![] });
        assert!(removal(ks.raw(), &ks.iris, list, None, "test").unwrap_err().to_string().contains("Switch it off first"));
        publish(&ks, Changeset { added: vec![], removed: column });
        let p = removal(ks.raw(), &ks.iris, list, None, "test").unwrap();
        publish(&ks, p.changeset().unwrap());
        for gone in [list, "https://kg.test/entity/country/DEU", "https://kg.test/link/1"] {
            assert!(!ks.raw().known(gone), "{gone}");
        }
    }

    #[test]
    fn a_class_moves_and_is_kept_while_others_need_it() {
        let ks = store();
        let new = |label: &str, parent: Option<&str>| {
            let spec = serde_json::from_value(serde_json::json!({"kind": "class", "label": label, "domain": "sales", "parent": parent})).unwrap();
            let p = crate::ontology::proposal(&ks.iris, ks.raw(), spec, "test").unwrap();
            publish(&ks, p.changeset().unwrap());
            p.subject
        };
        let (party, thing) = (new("Party", None), new("Thing", None));
        let customer = new("Customer", Some(&party));
        assert!(removal(ks.raw(), &ks.iris, &party, None, "test").unwrap_err().to_string().contains("Customer"));
        let p = edit(&ks, &customer, |s| {
            s.links.insert("parent".into(), vec![thing.clone()]);
        })
        .unwrap();
        publish(&ks, p.changeset().unwrap());
        assert_eq!(details(ks.raw(), &ks.iris, &customer).unwrap().links["parent"][0].iri, thing);
        assert!(removal(ks.raw(), &ks.iris, &party, None, "test").is_ok());
        assert!(
            edit(&ks, &customer, |s| {
                s.links.insert("parent".into(), vec!["https://kg.test/none".into()]);
            })
            .is_err()
        );
    }

    #[test]
    fn a_waiting_change_can_be_corrected() {
        let ks = store();
        let spec = serde_json::from_value(serde_json::json!({"title": "Revenu", "definition": "Money", "domain": "sales"})).unwrap();
        let mut p = crate::pages::proposal(&ks.iris, ks.raw(), spec, "llm:test").unwrap();
        let d = waiting(ks.raw(), &ks.iris, &p).unwrap();
        assert_eq!((d.kind, d.name.as_str()), (Kind::Concept, "Revenu"));
        let spec = EditSpec {
            iri: d.iri.clone(),
            expected: Some(d.version),
            name: "Revenue".into(),
            description: "Money we earn".into(),
            synonyms: vec!["Turnover".into()],
            codes: vec![],
            links: BTreeMap::new(),
        };
        correct(ks.raw(), &ks.iris, &mut p, &spec, "human:me").unwrap();
        assert!(p.title.contains("Revenue") && p.proposed_by == "llm:test");
        publish(&ks, p.changeset().unwrap());
        let page = crate::pages::get(ks.raw(), &ks.iris, &d.iri).unwrap();
        assert_eq!((page.title.as_str(), page.definition.as_str(), page.synonyms), ("Revenue", "Money we earn", vec!["Turnover".to_string()]));
    }

    #[test]
    fn a_waiting_edit_shows_what_it_leaves_alone() {
        let ks = store();
        let list = "https://kg.test/codelist/country";
        let p = edit(&ks, list, |s| {
            s.name = "Countries".into();
            s.description = "Where we sell".into();
        })
        .unwrap();
        publish(&ks, p.changeset().unwrap());
        let mut p = edit(&ks, list, |s| s.name = "Contries".into()).unwrap();
        let d = waiting(ks.raw(), &ks.iris, &p).unwrap();
        assert_eq!((d.name.as_str(), d.description.as_str()), ("Contries", "Where we sell"));
        let spec =
            |name: &str, description: &str| EditSpec { iri: list.into(), expected: None, name: name.into(), description: description.into(), synonyms: vec![], codes: vec![], links: BTreeMap::new() };
        assert!(correct(ks.raw(), &ks.iris, &mut p.clone(), &spec("Countries", "Where we sell"), "me").is_err());
        correct(ks.raw(), &ks.iris, &mut p, &spec("Country list", "Where we ship"), "me").unwrap();
        assert_eq!(p.evidence[0].detail, "Countries → Country list");
        publish(&ks, p.changeset().unwrap());
        let now = details(ks.raw(), &ks.iris, list).unwrap();
        assert_eq!((now.name.as_str(), now.description.as_str()), ("Country list", "Where we ship"));
        assert_eq!(ks.raw().objects(list, dct::TITLE).count() + ks.raw().objects(list, dct::DESCRIPTION).count(), 2);
    }
}
