//! What people write about tables and columns: a readable name, a description, and how
//! sensitive the values are.
//!
//! It is kept in the graph of the domain and never at the source. Discovery replaces what the
//! source says about itself; what people wrote stays, and comes first wherever both exist
//! ([`Lookup::description`]).

use crate::model::{ColumnMeta, Sensitivity};
use crate::pages::graph_part;
use crate::semantics::{column_ref_from_iri, table_ref_from_iri};
use crate::store::Changeset;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{Iris, Layer, dct, inv};
use oxigraph::model::*;
use oxigraph::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

/// What is published about one table or column by people.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Own {
    pub title: String,
    pub description: String,
    pub sensitivity: Option<Sensitivity>,
}

/// What is left out stays as it is; an empty text removes it.
#[derive(schemars::JsonSchema, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub iri: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub sensitivity: Option<String>,
}

/// What people can write.
pub const PROPERTIES: [NamedNodeRef<'static>; 3] = [dct::TITLE, dct::DESCRIPTION, inv::SENSITIVITY];

pub fn is_physical(iris: &Iris, iri: &str) -> bool {
    column_ref_from_iri(iris, iri).is_some() || table_ref_from_iri(iris, iri).is_some()
}

/// Everything people wrote about tables and columns, by their IRIs.
pub fn all(store: &Store, iris: &Iris) -> HashMap<String, Own> {
    let mut out: HashMap<String, Own> = HashMap::new();
    for g in store.named_graphs().flatten() {
        let NamedOrBlankNode::NamedNode(n) = &g else { continue };
        if !n.as_str().contains("/graph/data/") {
            continue;
        }
        for p in PROPERTIES {
            for q in store.quads_for_pattern(None, Some(p), None, Some(n.as_ref().into())).flatten() {
                let (NamedOrBlankNode::NamedNode(s), Term::Literal(l)) = (q.subject, q.object) else { continue };
                if !is_physical(iris, s.as_str()) {
                    continue;
                }
                let own = out.entry(s.into_string()).or_default();
                let value = l.value().to_string();
                if p == dct::TITLE {
                    own.title = value
                } else if p == dct::DESCRIPTION {
                    own.description = value
                } else {
                    own.sensitivity = Sensitivity::parse(&value)
                }
            }
        }
    }
    out
}

/// The statements people wrote about one table or column.
pub fn quads(store: &Store, iris: &Iris, iri: &str) -> Vec<Quad> {
    store.about(iri).into_iter().filter(|q| PROPERTIES.contains(&q.predicate.as_ref()) && matches!(graph_part(iris, &q.graph_name), Some((Layer::Data, _)))).collect()
}

/// `domain` says where a table or column belongs. The last change of a thing counts.
pub fn changeset(store: &Store, iris: &Iris, domain: impl Fn(&str) -> Option<String>, changes: &[Change]) -> Result<Changeset> {
    let mut cs = Changeset::default();
    let last: HashMap<&str, &Change> = changes.iter().map(|c| (c.iri.as_str(), c)).collect();
    let mut domains = BTreeSet::new();
    for c in changes.iter().filter(|c| std::ptr::eq(*c, last[c.iri.as_str()])) {
        let slug = domain(&c.iri).ok_or_else(|| anyhow!("{} is not a table or column in use", c.iri))?;
        let (subject, g) = (NamedNode::new(&c.iri)?, iris.graph(Layer::Data, &slug));
        let old = quads(store, iris, &c.iri);
        for (p, value, longest) in [(dct::TITLE, &c.title, 200), (dct::DESCRIPTION, &c.description, 4000), (inv::SENSITIVITY, &c.sensitivity, 20)] {
            let Some(value) = value.as_deref().map(str::trim) else { continue };
            if value.chars().count() > longest {
                bail!("a text is too long: at most {longest} characters");
            }
            if p == inv::SENSITIVITY && !value.is_empty() && Sensitivity::parse(value).is_none() {
                bail!("{value} is none of public, internal, secret");
            }
            let before: Vec<&Quad> = old.iter().filter(|q| q.predicate.as_ref() == p).collect();
            if before.len() <= 1 && before.first().map_or("", |q| if let Term::Literal(l) = &q.object { l.value() } else { "" }) == value {
                continue;
            }
            cs.removed.extend(before.into_iter().cloned());
            if !value.is_empty() {
                cs.add(subject.clone(), p.into_owned(), Literal::new_simple_literal(value), &g);
                domains.insert(slug.clone());
            }
        }
    }
    for d in domains {
        cs.extend(crate::reference::graph_description(iris, Layer::Data, &d, &d, &format!("{} data", crate::semantics::title_case(&d))));
    }
    Ok(cs.normalized())
}

const DECIDED: &str = "sensitivity:";

impl Sensitivity {
    pub fn parse(s: &str) -> Option<Sensitivity> {
        [Sensitivity::Public, Sensitivity::Internal, Sensitivity::Secret].into_iter().find(|x| x.slug() == s)
    }
    pub fn slug(&self) -> &'static str {
        match self {
            Sensitivity::Public => "public",
            Sensitivity::Internal => "internal",
            Sensitivity::Secret => "secret",
        }
    }
    /// Neither copied into the graph nor shown to everybody.
    pub fn protected(&self) -> bool {
        matches!(self, Sensitivity::Secret)
    }
}

impl ColumnMeta {
    /// What a person decided counts more than its name.
    pub fn decide(&mut self, s: &Sensitivity) {
        self.tags.retain(|t| !t.starts_with(DECIDED));
        self.tags.push(format!("{DECIDED}{}", s.slug()));
    }
    pub fn decided(&self) -> Option<Sensitivity> {
        self.tags.iter().find_map(|t| Sensitivity::parse(t.strip_prefix(DECIDED)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use invariant_core::vocab::{ColumnRef, TableRef};

    #[test]
    fn what_people_write_comes_first_and_can_be_taken_back() {
        let (iris, store) = (Iris::new("https://example.test/"), Store::new().unwrap());
        let c = iris.column(&ColumnRef::new(TableRef::new("sap", "c", "s", "KNA1"), "KUNNR"));
        let source = iris.graph(Layer::Sources, "sap");
        store.insert(&Quad::new(c.clone(), dct::DESCRIPTION, Literal::new_simple_literal("Kundennummer 1"), source)).unwrap();
        let write = |title: Option<&str>, description: Option<&str>, sensitivity: Option<&str>| {
            let change = Change { iri: c.as_str().into(), title: title.map(Into::into), description: description.map(Into::into), sensitivity: sensitivity.map(Into::into) };
            let cs = changeset(&store, &iris, |_| Some("sales".into()), &[change])?;
            cs.removed.iter().for_each(|q| store.remove(q).unwrap());
            cs.added.iter().for_each(|q| store.insert(q).unwrap());
            anyhow::Ok(cs)
        };
        assert_eq!(store.description(c.as_str()).unwrap(), "Kundennummer 1");
        write(Some("Customer number"), Some("The number of a customer"), Some("secret")).unwrap();
        assert_eq!(store.description(c.as_str()).unwrap(), "The number of a customer");
        assert_eq!(all(&store, &iris)[c.as_str()], Own { title: "Customer number".into(), description: "The number of a customer".into(), sensitivity: Some(Sensitivity::Secret) });
        assert!(write(Some("Customer number"), None, None).unwrap().is_empty());
        assert!(write(None, None, Some("top secret")).is_err());
        write(None, Some(""), Some("")).unwrap();
        assert_eq!(all(&store, &iris)[c.as_str()], Own { title: "Customer number".into(), ..Default::default() });
        assert_eq!(store.description(c.as_str()).unwrap(), "Kundennummer 1");
    }
}
