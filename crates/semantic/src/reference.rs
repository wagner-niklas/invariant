//! The vocabulary an organisation starts with, and how named graphs and links are described.
//!
//! Nothing outside is called on the lookup path. A link carries its evidence, licence and who
//! approved it, and only becomes part of the published graph after review.

use crate::store::Changeset;
use invariant_core::graph::lit;
use invariant_core::vocab::{self, Iris, Layer, dcat, dct, inv, nn, pav, prov, rdf, rdfs, schema, sd, skos};
use oxigraph::model::*;

const CC0: &str = "https://creativecommons.org/publicdomain/zero/1.0/";

const RETRIEVED: &str = "2026-12-01";

fn lang(s: &str, l: &str) -> Term {
    Literal::new_language_tagged_literal_unchecked(s, l).into()
}
fn date(s: &str) -> Term {
    Literal::new_typed_literal(s, nn(&format!("{}date", vocab::XSD))).into()
}

fn describe_graph(cs: &mut Changeset, g: &NamedNode, layer: Layer, domain: &str, title: &str, license: Option<&str>, source: Option<&str>) {
    cs.add(g.clone(), rdf::TYPE.into_owned(), sd::NAMED_GRAPH.into_owned(), g);
    cs.add(g.clone(), rdf::TYPE.into_owned(), dcat::DATASET.into_owned(), g);
    cs.add(g.clone(), inv::LAYER.into_owned(), lit(layer.slug()), g);
    cs.add(g.clone(), inv::DOMAIN.into_owned(), lit(domain), g);
    cs.add(g.clone(), dct::TITLE.into_owned(), lit(title), g);
    if let Some(l) = license {
        cs.add(g.clone(), dct::LICENSE.into_owned(), nn(l), g);
    }
    if let Some(s) = source {
        cs.add(g.clone(), prov::WAS_DERIVED_FROM.into_owned(), nn(s), g);
        cs.add(g.clone(), pav::RETRIEVED_ON.into_owned(), date(RETRIEVED), g);
    }
}

pub fn graph_description(iris: &Iris, layer: Layer, name: &str, domain: &str, title: &str) -> Changeset {
    let mut cs = Changeset::default();
    describe_graph(&mut cs, &iris.graph(layer, name), layer, domain, title, None, None);
    cs
}

/// The vocabulary an organisation starts with, as data. See the head of the file.
const STARTER: &str = include_str!("reference/starter.txt");

pub const VERSION_INFO: &str = "http://www.w3.org/2002/07/owl#versionInfo";
/// Older graphs are completed once when this changes.
pub const STARTER_VERSION: &str = "2";

/// The lists of [`STARTER`] as dictionaries whose entries are things, with their classes.
pub fn starter_vocabulary(iris: &Iris) -> Changeset {
    let (g, geo) = (iris.graph(Layer::Entities, "codelists"), iris.graph(Layer::Concepts, "geo"));
    let mut cs = Changeset::default();
    describe_graph(&mut cs, &g, Layer::Entities, "shared", "Official code lists", None, None);
    describe_graph(&mut cs, &geo, Layer::Concepts, "shared", "Geography ontology", None, None);
    let o = iris.ontology("geo");
    cs.add(o.clone(), rdf::TYPE.into_owned(), vocab::owl::ONTOLOGY.into_owned(), &geo);
    cs.add(o.clone(), nn(VERSION_INFO), lit(STARTER_VERSION), &geo);
    cs.add(o, rdfs::LABEL.into_owned(), lang("Geography", "en"), &geo);
    let names = |s: &str| s.split(';').filter_map(|n| n.trim().split_once(':').map(|(l, n)| lang(n, l))).collect::<Vec<_>>();
    // The list the lines are about: its IRI, its class, the kind of its entries, and what all have.
    let mut now: Option<(NamedNode, NamedNode, String, Option<(NamedNode, NamedNode)>)> = None;
    for line in STARTER.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('|').map(str::trim).collect();
        match (f[0], &mut now) {
            ("list", _) => {
                let (list, class) = (iris.code_list(f[1]), iris.ontology_term("geo", f[4]));
                cs.add(list.clone(), rdf::TYPE.into_owned(), skos::CONCEPT_SCHEME.into_owned(), &g);
                cs.add(list.clone(), dct::TITLE.into_owned(), lang(f[2], "en"), &g);
                cs.add(list.clone(), dct::SOURCE.into_owned(), nn(f[3]), &g);
                cs.add(list.clone(), inv::ENTITY_CLASS.into_owned(), class.clone(), &g);
                cs.add(class.clone(), rdf::TYPE.into_owned(), vocab::owl::CLASS.into_owned(), &geo);
                cs.add(class.clone(), rdfs::LABEL.into_owned(), lang(f[4], "en"), &geo);
                cs.add(class.clone(), rdfs::COMMENT.into_owned(), lang(f[5], "en"), &geo);
                now = Some((list, class, f[6].to_string(), None));
            }
            ("after", Some(now)) => {
                let p = iris.ontology_term("geo", f[1]);
                let (kind, id) = f[2].split_once('/').expect("a line of this file");
                let to = iris.entity(kind, id);
                cs.add(p.clone(), rdf::TYPE.into_owned(), vocab::owl::OBJECT_PROPERTY.into_owned(), &geo);
                cs.add(p.clone(), rdfs::LABEL.into_owned(), lang(&crate::things::words(f[1]).join(" "), "en"), &geo);
                cs.add(p.clone(), rdfs::DOMAIN.into_owned(), now.1.clone(), &geo);
                now.3 = Some((p, to));
            }
            ("entry", Some((list, class, kind, all))) => {
                let codes: Vec<&str> = f[1].split(' ').collect();
                let e = iris.entity(kind, codes[0]);
                cs.add(e.clone(), rdf::TYPE.into_owned(), skos::CONCEPT.into_owned(), &g);
                cs.add(e.clone(), rdf::TYPE.into_owned(), class.clone(), &g);
                cs.add(e.clone(), skos::IN_SCHEME.into_owned(), list.clone(), &g);
                codes.iter().for_each(|c| cs.add(e.clone(), skos::NOTATION.into_owned(), lit(c), &g));
                names(f[2]).into_iter().for_each(|n| cs.add(e.clone(), skos::PREF_LABEL.into_owned(), n, &g));
                f.get(3).into_iter().flat_map(|o| names(o)).for_each(|n| cs.add(e.clone(), skos::ALT_LABEL.into_owned(), n, &g));
                if let Some((p, to)) = all {
                    cs.add(e.clone(), skos::BROADER.into_owned(), to.clone(), &g);
                    cs.add(e, p.clone(), to.clone(), &g);
                }
            }
            _ => {}
        }
    }
    cs
}

/// Describes the graph that holds what was copied from Wikidata. When each item was read is
/// said about the item.
pub fn wikidata_graph(iris: &Iris) -> Changeset {
    let (mut cs, g) = (Changeset::default(), iris.graph(Layer::Entities, "wikidata"));
    describe_graph(&mut cs, &g, Layer::Entities, "shared", "Wikidata reference copy", Some(CC0), None);
    cs.add(g.clone(), prov::WAS_DERIVED_FROM.into_owned(), nn("https://www.wikidata.org/"), &g);
    cs
}

/// Link candidates with evidence: (entity, target, link type, evidence, licence).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LinkCandidate {
    pub entity: String,
    pub entity_label: String,
    pub target: String,
    pub target_label: String,
    pub dataset: String,
    pub link_type: String,
    pub evidence: Vec<String>,
    pub license: String,
    pub confidence: f64,
}

/// The link triples for an approved candidate: the direct SKOS mapping plus a reified
/// assertion carrying provenance, licence, validity and the link type.
/// `owl:sameAs` is only emitted when the reviewer asserts true identity.
pub fn link_changeset(iris: &Iris, c: &LinkCandidate, reviewer: &str) -> Changeset {
    let g = iris.graph(Layer::Entities, "links");
    let mut cs = Changeset::default();
    describe_graph(&mut cs, &g, Layer::Entities, "shared", "Approved external links", None, None);
    let e = nn(&c.entity);
    let t = nn(&c.target);
    let pred = match c.link_type.as_str() {
        "identity" => vocab::owl::SAME_AS,
        "close_match" => skos::CLOSE_MATCH,
        _ => skos::EXACT_MATCH,
    };
    cs.add(e.clone(), pred.into_owned(), t.clone(), &g);
    let a = iris.link(&c.entity, &c.target);
    cs.add(a.clone(), rdf::TYPE.into_owned(), inv::LINK_ASSERTION.into_owned(), &g);
    cs.add(a.clone(), rdf::SUBJECT.into_owned(), e, &g);
    cs.add(a.clone(), rdf::OBJECT.into_owned(), t, &g);
    cs.add(a.clone(), rdf::PREDICATE.into_owned(), pred.into_owned(), &g);
    cs.add(a.clone(), inv::CONFIDENCE.into_owned(), Literal::from(c.confidence), &g);
    if !c.license.is_empty() {
        cs.add(a.clone(), dct::LICENSE.into_owned(), nn(&c.license), &g);
    }
    cs.add(a.clone(), prov::WAS_ATTRIBUTED_TO.into_owned(), iris.agent(reviewer), &g);
    describe_agent(&mut cs, iris, reviewer, &g);
    cs.add(a.clone(), schema::VALID_FROM.into_owned(), date(&chrono::Utc::now().format("%Y-%m-%d").to_string()), &g);
    cs.add(a.clone(), prov::WAS_DERIVED_FROM.into_owned(), iris.graph(Layer::Entities, &c.dataset), &g);
    for ev in &c.evidence {
        cs.add(a.clone(), inv::EVIDENCE.into_owned(), lang(ev, "en"), &g);
    }
    cs
}

/// Agents are described next to every attribution, so an exported graph never refers to a
/// reviewer it does not describe.
pub fn describe_agent(cs: &mut Changeset, iris: &Iris, who: &str, g: &NamedNode) {
    let a = iris.agent(who);
    cs.add(a.clone(), rdf::TYPE.into_owned(), prov::AGENT.into_owned(), g);
    cs.add(a, rdfs::LABEL.into_owned(), Literal::new_simple_literal(who), g);
}
