//! Short forms of the graph lookups used everywhere. All of them search every named graph.

use crate::vocab::rdf;
use crate::vocab::{dct, inv};
use oxigraph::model::*;
use oxigraph::store::Store;
use std::collections::{BTreeSet, HashMap};

pub fn lit(s: &str) -> Term {
    Literal::new_simple_literal(s).into()
}
pub fn en(s: &str) -> Term {
    Literal::new_language_tagged_literal_unchecked(s, "en").into()
}
pub fn text_of(t: Term) -> Option<String> {
    if let Term::Literal(l) = t { Some(l.value().to_string()) } else { None }
}
pub fn iri_of(t: Term) -> Option<String> {
    if let Term::NamedNode(n) = t { Some(n.into_string()) } else { None }
}
/// The IRI of a statement's subject.
pub fn subject_of(q: Quad) -> Option<String> {
    if let NamedOrBlankNode::NamedNode(n) = q.subject { Some(n.into_string()) } else { None }
}

pub trait Lookup {
    /// Every statement with this subject.
    fn about(&self, s: &str) -> Vec<Quad>;
    fn objects(&self, s: &str, p: NamedNodeRef) -> impl Iterator<Item = Term>;
    /// Statements that point at `o` through `p`.
    fn pointing(&self, p: NamedNodeRef, o: &str) -> impl Iterator<Item = Quad>;

    fn text(&self, s: &str, p: NamedNodeRef) -> Option<String> {
        self.objects(s, p).find_map(text_of)
    }
    fn iri(&self, s: &str, p: NamedNodeRef) -> Option<String> {
        self.objects(s, p).find_map(iri_of)
    }
    fn iris(&self, s: &str, p: NamedNodeRef) -> Vec<String> {
        self.objects(s, p).filter_map(iri_of).collect()
    }
    fn subjects(&self, p: NamedNodeRef, o: &str) -> Vec<String> {
        self.pointing(p, o).filter_map(subject_of).collect()
    }
    /// What a person wrote about it, or else what its source says.
    fn description(&self, s: &str) -> Option<String> {
        let all: Vec<Quad> = self.about(s).into_iter().filter(|q| q.predicate.as_ref() == crate::vocab::dct::DESCRIPTION).collect();
        let own = all.iter().find(|q| matches!(&q.graph_name, GraphName::NamedNode(g) if !g.as_str().contains("/graph/sources/")));
        own.or(all.first()).and_then(|q| text_of(q.object.clone()))
    }
    /// Whether anything is published about this IRI.
    fn known(&self, s: &str) -> bool;
    fn is_a(&self, s: &str, class: NamedNodeRef) -> bool {
        self.objects(s, rdf::TYPE).any(|t| matches!(t, Term::NamedNode(n) if n.as_ref() == class))
    }
}

impl Lookup for Store {
    fn about(&self, s: &str) -> Vec<Quad> {
        self.quads_for_pattern(Some(NamedNodeRef::new_unchecked(s).into()), None, None, None).flatten().collect()
    }
    fn known(&self, s: &str) -> bool {
        self.quads_for_pattern(Some(NamedNodeRef::new_unchecked(s).into()), None, None, None).next().is_some()
    }
    fn objects(&self, s: &str, p: NamedNodeRef) -> impl Iterator<Item = Term> {
        self.quads_for_pattern(Some(NamedNodeRef::new_unchecked(s).into()), Some(p), None, None).flatten().map(|q| q.object)
    }
    fn pointing(&self, p: NamedNodeRef, o: &str) -> impl Iterator<Item = Quad> {
        self.quads_for_pattern(None, Some(p), Some(NamedNodeRef::new_unchecked(o).into()), None).flatten()
    }
}

/// The planned statements by subject and by object, keeping the plan's order: where a resource
/// has several descriptions or labels, the writers take the first.
pub struct Index<'a> {
    by_subject: HashMap<String, Vec<&'a Quad>>,
    by_object: HashMap<String, Vec<&'a Quad>>,
}

impl<'a> Index<'a> {
    pub fn new(quads: &'a [Quad]) -> Self {
        let mut ix = Index { by_subject: HashMap::new(), by_object: HashMap::new() };
        for q in quads {
            if let NamedOrBlankNode::NamedNode(s) = &q.subject {
                ix.by_subject.entry(s.as_str().to_string()).or_default().push(q);
            }
            if let Term::NamedNode(o) = &q.object {
                ix.by_object.entry(o.as_str().to_string()).or_default().push(q);
            }
        }
        ix
    }
}

impl Lookup for Index<'_> {
    fn about(&self, s: &str) -> Vec<Quad> {
        self.by_subject.get(s).into_iter().flatten().map(|q| (*q).clone()).collect()
    }
    fn known(&self, s: &str) -> bool {
        self.by_subject.contains_key(s)
    }
    fn objects(&self, s: &str, p: NamedNodeRef) -> impl Iterator<Item = Term> {
        self.by_subject.get(s).into_iter().flatten().filter(move |q| q.predicate.as_ref() == p).map(|q| q.object.clone())
    }
    fn pointing(&self, p: NamedNodeRef, o: &str) -> impl Iterator<Item = Quad> {
        self.by_object.get(o).into_iter().flatten().filter(move |q| q.predicate.as_ref() == p).map(|q| (*q).clone())
    }
}

pub fn sorted(v: impl IntoIterator<Item = String>) -> Vec<String> {
    v.into_iter().collect::<BTreeSet<_>>().into_iter().collect()
}

/// A table's or view's columns in their source order.
pub fn columns_of(g: &Index, t: &str) -> Vec<String> {
    let mut cols: Vec<(i64, String)> = g.subjects(dct::IS_PART_OF, t).into_iter().map(|c| (g.text(&c, inv::ORDINAL).and_then(|o| o.parse().ok()).unwrap_or(0), c)).collect();
    cols.sort();
    cols.into_iter().map(|c| c.1).collect()
}
