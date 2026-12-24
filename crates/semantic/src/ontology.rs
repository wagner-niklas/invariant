//! Explicit definitions for classes, individuals and properties.

use crate::reference::graph_description;
use crate::review::{Evidence, Proposal, ProposalKind};
use crate::rules::{label_of, slugify};
use crate::semantics::title_case;
use crate::store::Changeset;
use anyhow::{Result, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{Iris, Layer, XSD, inv, owl, rdf, rdfs, skos};
use oxigraph::model::*;
use oxigraph::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const RDF_PROPERTY: NamedNodeRef<'static> = NamedNodeRef::new_unchecked("http://www.w3.org/1999/02/22-rdf-syntax-ns#Property");

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Concept,
    Class,
    Entity,
    ObjectProperty,
    DatatypeProperty,
    AnnotationProperty,
    Property,
}

pub fn role_of_type(kind: NamedNodeRef<'_>) -> Option<Role> {
    match kind {
        skos::CONCEPT => Some(Role::Concept),
        owl::CLASS | rdfs::CLASS => Some(Role::Class),
        owl::NAMED_INDIVIDUAL => Some(Role::Entity),
        owl::OBJECT_PROPERTY => Some(Role::ObjectProperty),
        owl::DATATYPE_PROPERTY => Some(Role::DatatypeProperty),
        owl::ANNOTATION_PROPERTY => Some(Role::AnnotationProperty),
        RDF_PROPERTY => Some(Role::Property),
        _ => None,
    }
}

#[derive(schemars::JsonSchema, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Definition {
    Class { parent: Option<String>, concept: Option<String> },
    Entity { class: Option<String> },
    ObjectProperty { domain_class: Option<String>, range_class: Option<String>, concept: Option<String> },
    DatatypeProperty { domain_class: Option<String>, datatype: Option<String>, concept: Option<String> },
}

#[derive(schemars::JsonSchema, Deserialize)]
pub struct ResourceSpec {
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub domain: String,
    #[serde(flatten)]
    pub definition: Definition,
}

#[derive(Serialize)]
pub struct Resource {
    pub iri: String,
    pub label: String,
    pub roles: BTreeSet<Role>,
    pub types: BTreeSet<String>,
}

/// Catalog declared terms and individuals, including resources imported in other graphs.
/// A legacy resource may appear under several roles and retains all its types.
pub fn list(store: &Store, iris: &Iris) -> Vec<Resource> {
    let system = format!("{}graph/system/", iris.base);
    let mut typed = BTreeMap::<NamedNode, BTreeSet<NamedNode>>::new();
    for q in store.quads_for_pattern(None, Some(rdf::TYPE), None, None).flatten() {
        if matches!(&q.graph_name, GraphName::NamedNode(g) if g.as_str().starts_with(&system)) {
            continue;
        }
        if let (NamedOrBlankNode::NamedNode(subject), Term::NamedNode(kind)) = (q.subject, q.object) {
            typed.entry(subject).or_default().insert(kind);
        }
    }
    let classes: BTreeSet<_> = typed.iter().filter(|(_, types)| types.iter().any(|t| role_of_type(t.as_ref()) == Some(Role::Class))).map(|(node, _)| node).collect();
    let mut result = Vec::new();
    for (node, types) in &typed {
        let mut roles: BTreeSet<_> = types.iter().filter_map(|t| role_of_type(t.as_ref())).collect();
        if types.iter().any(|t| classes.contains(t)) {
            roles.insert(Role::Entity);
        }
        if roles.is_empty() || roles == BTreeSet::from([Role::Concept]) {
            continue;
        }
        result.push(Resource { iri: node.as_str().to_string(), label: label_of(store, node.as_str()), roles, types: types.iter().map(|t| t.as_str().to_string()).collect() });
    }
    result.sort_by_cached_key(|r| (r.label.to_lowercase(), r.iri.clone()));
    result
}

pub(crate) fn existing_class(store: &Store, iri: &str) -> Result<NamedNode> {
    let iri = NamedNode::new(iri)?;
    if !(store.is_a(iri.as_str(), owl::CLASS) || store.is_a(iri.as_str(), rdfs::CLASS)) {
        bail!("{} is not a published class", iri.as_str());
    }
    Ok(iri)
}

pub fn existing_datatype(store: &Store, iri: &str) -> Result<NamedNode> {
    let iri = NamedNode::new(iri)?;
    let builtin =
        iri.as_str().strip_prefix(XSD).is_some_and(|local| matches!(local, "string" | "boolean" | "integer" | "decimal" | "float" | "double" | "date" | "dateTime" | "time" | "duration" | "anyURI"));
    if !builtin && !store.is_a(iri.as_str(), rdfs::DATATYPE) {
        bail!("{} is not a supported or published datatype", iri.as_str());
    }
    Ok(iri)
}

pub fn validate_references(store: &Store, changes: &Changeset, iri: &str) -> Result<()> {
    let subject = NamedOrBlankNode::NamedNode(NamedNode::new(iri)?);
    let has_datatype_range = changes.added.iter().any(|q| q.subject == subject && q.predicate == rdf::TYPE && q.object == Term::NamedNode(owl::DATATYPE_PROPERTY.into_owned()));
    for q in &changes.added {
        if q.predicate != inv::FORMALIZED_BY && q.subject != subject {
            continue;
        }
        let Term::NamedNode(target) = &q.object else {
            continue;
        };
        match q.predicate.as_ref() {
            inv::FORMALIZED_BY => {
                let NamedOrBlankNode::NamedNode(concept) = &q.subject else {
                    continue;
                };
                if !store.is_a(concept.as_str(), skos::CONCEPT) {
                    bail!("{} is no longer a published SKOS concept", concept.as_str());
                }
            }
            rdfs::RANGE if has_datatype_range => {
                existing_datatype(store, target.as_str())?;
            }
            rdfs::DOMAIN | rdfs::RANGE | rdfs::SUBCLASSOF => {
                existing_class(store, target.as_str())?;
            }
            rdf::TYPE if role_of_type(target.as_ref()).is_none() => {
                existing_class(store, target.as_str())?;
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn proposal(iris: &Iris, store: &Store, spec: ResourceSpec, by: &str) -> Result<Proposal> {
    let label = spec.label.trim();
    if label.is_empty() || label.chars().count() > 300 || spec.description.chars().count() > 4000 {
        bail!("enter a label of up to 300 characters and a description of up to 4000 characters");
    }
    let domain = if spec.domain.trim().is_empty() { "shared".into() } else { slugify(&spec.domain) };
    let language = spec.language.as_deref().unwrap_or("en").trim();
    let make_literal = |text| Literal::new_language_tagged_literal(text, language);
    let class = |id: Option<String>| id.map(|id| existing_class(store, &id)).transpose();
    let id = uuid::Uuid::now_v7();
    let (kind, kind_label, subject, statements, concept) = match spec.definition {
        Definition::Class { parent, concept } => (owl::CLASS, "class", iris.ontology_term(&domain, &format!("class-{id}")), vec![(rdfs::SUBCLASSOF, class(parent)?)], concept),
        Definition::Entity { class: instance_of } => (owl::NAMED_INDIVIDUAL, "entity", iris.entity("individual", &id.to_string()), vec![(rdf::TYPE, class(instance_of)?)], None),
        Definition::ObjectProperty { domain_class, range_class, concept } => {
            (owl::OBJECT_PROPERTY, "object property", iris.ontology_term(&domain, &format!("property-{id}")), vec![(rdfs::DOMAIN, class(domain_class)?), (rdfs::RANGE, class(range_class)?)], concept)
        }
        Definition::DatatypeProperty { domain_class, datatype, concept } => (
            owl::DATATYPE_PROPERTY,
            "datatype property",
            iris.ontology_term(&domain, &format!("property-{id}")),
            vec![(rdfs::DOMAIN, class(domain_class)?), (rdfs::RANGE, datatype.map(|iri| existing_datatype(store, &iri)).transpose()?)],
            concept,
        ),
    };
    let layer = if kind == owl::NAMED_INDIVIDUAL { Layer::Entities } else { Layer::Concepts };
    let graph = iris.graph(layer, &domain);
    let mut cs = graph_description(iris, layer, &domain, &domain, &format!("{} {}", title_case(&domain), layer.slug()));
    cs.add(subject.clone(), rdf::TYPE.into_owned(), kind.into_owned(), &graph);
    cs.add(subject.clone(), rdfs::LABEL.into_owned(), make_literal(label)?, &graph);
    if !spec.description.trim().is_empty() {
        cs.add(subject.clone(), rdfs::COMMENT.into_owned(), make_literal(spec.description.trim())?, &graph);
    }
    for (predicate, object) in statements {
        if let Some(object) = object {
            cs.add(subject.clone(), predicate.into_owned(), object, &graph);
        }
    }
    if let Some(concept) = concept {
        let concept = NamedNode::new(concept)?;
        if !store.is_a(concept.as_str(), skos::CONCEPT) {
            bail!("{} is not a published SKOS concept", concept.as_str());
        }
        cs.add(concept, inv::FORMALIZED_BY.into_owned(), subject.clone(), &graph);
    }
    let mut proposal = Proposal::new(
        ProposalKind::SemanticResource,
        format!("semantic-resource:{id}"),
        &domain,
        format!("Add {kind_label} {label}"),
        subject.into_string(),
        kind.as_str().to_string(),
        1.0,
        vec![Evidence { label: "Definition".into(), detail: spec.description, weight: 1.0 }],
        &cs,
    );
    proposal.proposed_by = by.to_string();
    Ok(proposal)
}
