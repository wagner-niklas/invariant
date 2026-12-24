//! What a type and its properties are called in other vocabularies, and what these say about
//! them: names, datatypes and what a value has to look like.
//!
//! Suggestions come from the graph first, and asking it tells nobody anything: what the linked
//! things are elsewhere, which accepted facts say the same as a column, and the vocabularies
//! somebody imported. Another provider is asked only with the words a person sees and sends.
//! Nothing here knows any vocabulary. What is chosen is written as `rdfs:subClassOf` and
//! `rdfs:subPropertyOf`, so it is true for the things here without saying more about those there.

use super::EntityType;
use super::properties::{Defined, PropertyRole, defined, external_iri, says_same};
use super::types::{inside, one_of};
use crate::app::App;
use crate::linking::{DIRECT, Linking};
use crate::providers::{Can, WIKIDATA, last, provider_graph, short};
use crate::waiting::{Finding, told};
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::{Lookup, iri_of, text_of};
use invariant_core::vocab::{self, Iris, Layer, SH, XSD, nn, owl, rdf, rdfs};
use invariant_semantic::glossary::capital;
use invariant_semantic::ontology::RDF_PROPERTY;
use invariant_semantic::oxigraph::model::{BlankNode, GraphName, Literal, NamedNode, NamedNodeRef, NamedOrBlankNode, Quad, Term};
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::review::{Evidence, Proposal, Status};
use invariant_semantic::semantics::singular;
use invariant_semantic::store::Changeset;
use invariant_semantic::things::words;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the vocabulary of an endpoint is taken as it was read.
pub(crate) const FRESH: Duration = Duration::from_secs(600);
/// How well a name has to fit to be suggested without being asked for.
const FITS: f64 = 0.7;
/// Of the linked things this many have to agree, and at least so many of them.
const MOST: f64 = 0.8;
const LEAST: usize = 2;
const SHOWN: usize = 6;
/// So many linked things show whether a comparison of all of them is worth it.
const SAMPLE: usize = 200;
const WKT: &str = "http://www.opengis.net/ont/geosparql#wktLiteral";

#[derive(schemars::JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Is {
    Class,
    #[default]
    Property,
}

/// Something that is called what, by its address.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Named {
    pub iri: String,
    pub label: String,
}

/// What a vocabulary asks of the values of a property.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum Rule {
    /// Written like this, as a regular expression.
    Pattern {
        pattern: String,
    },
    /// A thing has one value at most.
    Once,
    /// Two things never share a value.
    Unique,
    Between {
        least: Option<f64>,
        most: Option<f64>,
    },
    OneOf {
        values: Vec<String>,
    },
    /// It is said about things of these classes, and names things of these.
    About {
        classes: Vec<Named>,
    },
    Names {
        classes: Vec<Named>,
    },
}

/// A class or property of another vocabulary, as that describes it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Meaning {
    /// Who says it, as in [`crate::providers`], or `graph` for a vocabulary in the graph.
    pub provider: String,
    pub iri: String,
    /// `P1082`, or the last part of the address.
    pub id: String,
    pub page: String,
    pub vocabulary: String,
    pub is: Is,
    pub label: String,
    pub description: String,
    pub datatype: Option<String>,
    /// Its values are things and no text.
    pub things: bool,
    pub rules: Vec<Rule>,
}

/// A meaning that may be the right one.
#[derive(Clone, Debug, Serialize)]
pub struct Suggested {
    #[serde(flatten)]
    pub meaning: Meaning,
    pub because: String,
    /// What does not fit the values here. Nothing is refused because of it.
    pub misfits: Vec<String>,
    #[serde(skip)]
    score: f64,
}

/// Somebody who can be asked for more, and what asking tells them.
#[derive(Clone, Debug, Serialize)]
pub struct Ask {
    pub provider: String,
    pub title: String,
    pub host: Option<String>,
    /// The words that are looked for leave the server.
    pub tells: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Alignment {
    /// The class of the type here, and what one of its things is called.
    pub of: String,
    pub one: String,
    pub class: Option<Named>,
    pub page: Option<String>,
    pub classes: Vec<Suggested>,
    /// By property, for those that have no meaning elsewhere yet.
    pub properties: BTreeMap<String, Vec<Suggested>>,
    pub ask: Vec<Ask>,
    /// The change that waits in Review.
    pub waiting: Option<String>,
}

/// What a person asks for: words, or an address.
#[derive(schemars::JsonSchema, Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Seek {
    pub provider: String,
    pub is: Is,
    pub words: String,
    pub iri: String,
    /// The property it is for, to compare it with its values.
    pub property: Option<String>,
}

/// What somebody chose. An empty address takes a meaning away.
#[derive(schemars::JsonSchema, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Same {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    pub properties: BTreeMap<String, String>,
}

/// The vocabulary of an endpoint.
pub(crate) struct Read {
    pub at: Instant,
    pub store: Arc<Store>,
}

pub(crate) const LABELS: [&str; 4] =
    ["http://www.w3.org/2000/01/rdf-schema#label", "http://www.w3.org/2004/02/skos/core#prefLabel", "http://www.w3.org/2004/02/skos/core#altLabel", "http://schema.org/name"];
const TEXTS: [&str; 4] =
    ["http://www.w3.org/2000/01/rdf-schema#comment", "http://www.w3.org/2004/02/skos/core#definition", "http://purl.org/dc/terms/description", "http://purl.org/dc/elements/1.1/description"];
const ABOUT: [&str; 3] = ["http://www.w3.org/2000/01/rdf-schema#domain", "http://schema.org/domainIncludes", "https://schema.org/domainIncludes"];
const NAMES: [&str; 3] = ["http://www.w3.org/2000/01/rdf-schema#range", "http://schema.org/rangeIncludes", "https://schema.org/rangeIncludes"];
const CLASSES: [NamedNodeRef<'static>; 2] = [owl::CLASS, rdfs::CLASS];
const PROPERTIES: [NamedNodeRef<'static>; 4] = [owl::DATATYPE_PROPERTY, owl::OBJECT_PROPERTY, RDF_PROPERTY, owl::ANNOTATION_PROPERTY];
const FUNCTIONAL: &str = "http://www.w3.org/2002/07/owl#FunctionalProperty";
const INVERSE: &str = "http://www.w3.org/2002/07/owl#InverseFunctionalProperty";
/// How things are described is no meaning of theirs.
const FORMAL: [&str; 9] = [vocab::RDF, vocab::RDFS, vocab::OWL, vocab::SKOS, vocab::PROV, vocab::DCAT, vocab::SH, vocab::INV, "http://www.w3.org/ns/csvw#"];

/// Everything an endpoint declares, with nothing in it about what somebody looks for.
pub(crate) fn vocabulary_query() -> String {
    let some = |all: &[&str]| all.iter().map(|i| format!("<{i}>")).collect::<Vec<_>>().join(" ");
    let kinds: Vec<&str> = CLASSES.iter().chain(&PROPERTIES).map(|k| k.as_str()).collect();
    let said: Vec<&str> = [rdf::TYPE.as_str()].into_iter().chain(LABELS).chain(TEXTS).chain(ABOUT).chain(NAMES).collect();
    format!("SELECT DISTINCT ?s ?p ?o WHERE {{ VALUES ?k {{ {} }} ?s a ?k . VALUES ?p {{ {} }} ?s ?p ?o . FILTER(isIRI(?s)) }}", some(&kinds), some(&said))
}

pub(crate) const SHAPES: &str = "SELECT ?s ?p ?o WHERE { ?s <http://www.w3.org/ns/shacl#path> ?t ; ?p ?o . FILTER(isIRI(?t)) }";

/// The rows of such a query as a small graph, which is read like the own one.
pub(crate) fn as_store(rows: &[Value]) -> Result<Store> {
    let term = |v: &Value| -> Option<Term> {
        let s = v["value"].as_str()?;
        Some(match v["type"].as_str()? {
            "uri" => NamedNode::new(s).ok()?.into(),
            "bnode" => BlankNode::new(s.replace(|c: char| !c.is_ascii_alphanumeric(), "x")).ok()?.into(),
            _ => match (v["xml:lang"].as_str(), v["datatype"].as_str()) {
                (Some(l), _) => Literal::new_language_tagged_literal(s, l).ok()?.into(),
                (_, Some(d)) => Literal::new_typed_literal(s, NamedNode::new(d).ok()?).into(),
                _ => Literal::new_simple_literal(s).into(),
            },
        })
    };
    let store = Store::new()?;
    store.extend(rows.iter().filter_map(|r| {
        let s: NamedOrBlankNode = match term(&r["s"])? {
            Term::NamedNode(n) => n.into(),
            Term::BlankNode(b) => b.into(),
            _ => return None,
        };
        let Term::NamedNode(p) = term(&r["p"])? else { return None };
        Some(Quad::new(s, p, term(&r["o"])?, GraphName::DefaultGraph))
    }))?;
    Ok(store)
}

/// The English text of these, or any.
pub(crate) fn text(store: &Store, iri: &str, of: &[&str]) -> Option<String> {
    of.iter().find_map(|p| {
        let all: Vec<Literal> = store.objects(iri, nn(p).as_ref()).filter_map(|t| if let Term::Literal(l) = t { Some(l) } else { None }).collect();
        all.iter().find(|l| l.language().is_some_and(|l| l.starts_with("en"))).or(all.iter().find(|l| l.language().is_none())).or(all.first()).map(|l| l.value().to_string())
    })
}

fn is_a(store: &Store, iri: &str, is: Is) -> bool {
    let kinds = store.iris(iri, rdf::TYPE);
    let any = |of: &[NamedNodeRef]| kinds.iter().any(|k| of.iter().any(|x| x.as_str() == k));
    match is {
        Is::Class => any(&CLASSES),
        Is::Property => any(&PROPERTIES) || kinds.iter().any(|k| k == FUNCTIONAL || k == INVERSE),
    }
}

/// A class or property as a graph describes it.
pub(crate) fn described_in(store: &Store, is: Is, iri: &str) -> Option<Meaning> {
    if !is_a(store, iri, is) {
        return None;
    }
    let at = super::properties::shown(iri);
    let mut m = Meaning {
        provider: "graph".into(),
        iri: iri.into(),
        id: at.id,
        page: at.page,
        vocabulary: at.vocabulary,
        is,
        label: text(store, iri, &LABELS).unwrap_or_else(|| last(iri)),
        description: text(store, iri, &TEXTS).unwrap_or_default(),
        datatype: None,
        things: false,
        rules: vec![],
    };
    if is == Is::Class {
        return Some(m);
    }
    let named = |all: Vec<String>| -> Vec<Named> { all.into_iter().map(|i| Named { label: text(store, &i, &LABELS).unwrap_or_else(|| last(&i)), iri: i }).collect() };
    let all = |of: &[&str]| of.iter().flat_map(|p| store.iris(iri, nn(p).as_ref())).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
    let kinds = store.iris(iri, rdf::TYPE);
    let (literal, classes): (Vec<String>, Vec<String>) = all(&NAMES).into_iter().partition(|r| r.starts_with(XSD) || r == WKT || schema_type(r).is_some() || r == rdfs::LITERAL.as_str());
    m.datatype = literal.iter().find_map(|r| schema_type(r).map(|t| format!("{XSD}{t}")).or_else(|| (r.starts_with(XSD) || r == WKT).then(|| r.clone())));
    m.things = kinds.iter().any(|k| k == owl::OBJECT_PROPERTY.as_str()) || literal.is_empty() && !classes.is_empty();
    let about = named(all(&ABOUT));
    if !about.is_empty() {
        m.rules.push(Rule::About { classes: about });
    }
    if m.things && !classes.is_empty() {
        m.rules.push(Rule::Names { classes: named(classes) });
    }
    let mut once = kinds.iter().any(|k| k == FUNCTIONAL);
    if kinds.iter().any(|k| k == INVERSE) {
        m.rules.push(Rule::Unique);
    }
    let sh = |p: &str| nn(&format!("{SH}{p}"));
    for shape in store.quads_for_pattern(None, Some(sh("path").as_ref()), Some(nn(iri).as_ref().into()), None).flatten().map(|q| q.subject) {
        let said = |p: &str| store.quads_for_pattern(Some(shape.as_ref()), Some(sh(p).as_ref()), None, None).flatten().map(|q| q.object).next();
        let number = |t: Option<Term>| t.and_then(text_of).and_then(|t| t.parse::<f64>().ok());
        if m.datatype.is_none() {
            m.datatype = said("datatype").and_then(iri_of);
        }
        if let Some(pattern) = said("pattern").and_then(text_of) {
            m.rules.push(Rule::Pattern { pattern });
        }
        let (least, most) = (number(said("minInclusive")), number(said("maxInclusive")));
        if least.is_some() || most.is_some() {
            m.rules.push(Rule::Between { least, most });
        }
        once |= number(said("maxCount")) == Some(1.0);
        let values = list(store, said("in"));
        if !values.is_empty() {
            m.rules.push(Rule::OneOf { values });
        }
    }
    if once {
        m.rules.push(Rule::Once);
    }
    m.rules.dedup();
    Some(m)
}

/// The datatypes that schema.org has under its own names.
fn schema_type(iri: &str) -> Option<&'static str> {
    let name = iri.strip_prefix("http://schema.org/").or_else(|| iri.strip_prefix("https://schema.org/"))?;
    Some(match name {
        "Text" => "string",
        "Number" | "Float" => "decimal",
        "Integer" => "integer",
        "Boolean" => "boolean",
        "Date" => "date",
        "DateTime" => "dateTime",
        "URL" => "anyURI",
        _ => return None,
    })
}

fn list(store: &Store, head: Option<Term>) -> Vec<String> {
    let (mut out, mut at) = (vec![], head);
    while let Some(node) = at.take() {
        let subject: NamedOrBlankNode = match node {
            Term::BlankNode(b) => b.into(),
            Term::NamedNode(n) if n.as_ref() != rdf::NIL => n.into(),
            _ => break,
        };
        let next = |p: NamedNodeRef| store.quads_for_pattern(Some(subject.as_ref()), Some(p), None, None).flatten().map(|q| q.object).next();
        match next(rdf::FIRST) {
            Some(Term::Literal(l)) => out.push(l.value().to_string()),
            Some(Term::NamedNode(n)) => out.push(last(n.as_str())),
            _ => {}
        }
        if out.len() >= 200 {
            break;
        }
        at = next(rdf::REST);
    }
    out
}

/// The words of a name in the singular. `Zip code` and `zipCode` are the same.
fn plain(name: &str) -> BTreeSet<String> {
    words(name).iter().map(|w| singular(w)).collect()
}

/// How much two names have in common: 1 if they are the same, 0 if neither says all of the other.
fn close(a: &str, b: &str) -> f64 {
    let (x, y) = (plain(a), plain(b));
    if x.is_empty() || y.is_empty() {
        return 0.0;
    }
    let joined = |s: &str| words(s).concat();
    if x == y || joined(a) == joined(b) {
        return 1.0;
    }
    let (small, large) = if x.len() < y.len() { (&x, &y) } else { (&y, &x) };
    if small.is_subset(large) { 0.6 + 0.3 * small.len() as f64 / large.len() as f64 } else { 0.0 }
}

/// Everything of a vocabulary that has a name like this, the best first.
pub(crate) fn called(store: &Store, is: Is, name: &str, of: &dyn Fn(&str) -> bool) -> Vec<(Meaning, f64)> {
    let kinds: Vec<NamedNodeRef> = match is {
        Is::Class => CLASSES.to_vec(),
        Is::Property => PROPERTIES.to_vec(),
    };
    let all: BTreeSet<String> = kinds.iter().flat_map(|k| store.subjects(rdf::TYPE, k.as_str())).filter(|i| !FORMAL.iter().any(|f| i.starts_with(f)) && of(i)).collect();
    let mut out: Vec<(f64, String)> = all
        .into_iter()
        .filter_map(|i| {
            let names = LABELS.iter().flat_map(|p| store.objects(&i, nn(p).as_ref()).filter_map(text_of).collect::<Vec<_>>()).chain([last(&i)]);
            let best = names.map(|n| close(name, &n)).fold(0.0, f64::max);
            (best > 0.0).then_some((best, i))
        })
        .collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    out.truncate(12);
    out.into_iter().filter_map(|(s, i)| Some((described_in(store, is, &i)?, s))).collect()
}

impl Linking {
    async fn ask(&self, args: &[(&str, &str)]) -> Result<Value> {
        let url = self.api.read().clone().ok_or_else(|| anyhow!("Wikidata's classes and properties cannot be asked for on this server. Set INVARIANT_WIKIDATA_API_URL"))?;
        let v = self.send(|| self.http.get(&url).query(&[("format", "json")]).query(args)).await?;
        if let Some(e) = v["error"]["info"].as_str() {
            bail!("Wikidata says: {e}")
        }
        Ok(v)
    }

    /// The host that describes classes and properties. It is not the one that matches names.
    pub(crate) fn describes(&self) -> Option<String> {
        reqwest::Url::parse(self.api.read().as_ref()?).ok()?.host_str().map(str::to_string)
    }

    pub(crate) async fn meanings_called(&self, is: Is, words: &str, languages: &[String]) -> Result<Vec<Meaning>> {
        let kind = match is {
            Is::Class => "item",
            Is::Property => "property",
        };
        // The words may be in any language that names are wanted in.
        let languages: Vec<&str> = ["en"].into_iter().chain(languages.iter().map(String::as_str).filter(|l| *l != "en")).take(4).collect();
        let answers = crate::linking::together(languages.iter().map(|l| self.ask_for(words, kind, l))).await?;
        let mut ids: Vec<String> = vec![];
        // The first of each language before the second of any.
        for i in 0..10 {
            for id in answers.iter().filter_map(|a| a["search"][i]["id"].as_str()) {
                if !ids.iter().any(|x| x == id) {
                    ids.push(id.into());
                }
            }
        }
        ids.truncate(20);
        let mut out = self.described(is, &ids).await?;
        out.truncate(8);
        Ok(out)
    }

    async fn ask_for(&self, words: &str, kind: &str, language: &str) -> Result<Value> {
        self.ask(&[("action", "wbsearchentities"), ("search", words), ("type", kind), ("language", language), ("uselang", "en"), ("limit", "10")]).await
    }

    /// Classes and properties by their numbers. What is no class is left out.
    pub(crate) async fn described(&self, is: Is, ids: &[String]) -> Result<Vec<Meaning>> {
        let ids: Vec<&String> =
            ids.iter().filter(|i| i.len() < 14 && i.starts_with(if is == Is::Class { 'Q' } else { 'P' }) && i[1..].bytes().all(|b| b.is_ascii_digit()) && i.len() > 1).take(50).collect();
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let joined = ids.iter().map(|i| i.as_str()).collect::<Vec<_>>().join("|");
        let v = self.ask(&[("action", "wbgetentities"), ("ids", &joined), ("props", "labels|descriptions|datatype|claims"), ("languages", "en|mul|de")]).await?;
        let mut out: Vec<Meaning> = ids.iter().filter_map(|id| wikidata_meaning(is, id, &v["entities"][id.as_str()])).collect();
        // The rules name classes by their numbers.
        let mut classes: Vec<&mut Named> = out
            .iter_mut()
            .flat_map(|m| &mut m.rules)
            .flat_map(|r| match r {
                Rule::About { classes } | Rule::Names { classes } => classes.iter_mut().collect(),
                _ => vec![],
            })
            .collect();
        let named: Vec<String> = classes.iter().map(|n| short(&n.iri)).collect::<BTreeSet<_>>().into_iter().collect();
        for some in named.chunks(50) {
            let v = self.ask(&[("action", "wbgetentities"), ("ids", &some.join("|")), ("props", "labels"), ("languages", "en|mul")]).await?;
            for n in &mut classes {
                if let Some(l) = label(&v["entities"][short(&n.iri).as_str()], "labels") {
                    n.label = l;
                }
            }
        }
        Ok(out)
    }
}

fn label(v: &Value, of: &str) -> Option<String> {
    ["en", "mul", "de"].iter().find_map(|l| v[of][*l]["value"].as_str()).map(String::from)
}

/// What Wikidata says about a class or property. Its rules are statements like any other.
fn wikidata_meaning(is: Is, id: &str, v: &Value) -> Option<Meaning> {
    let label = label(v, "labels")?;
    if is == Is::Class && v["claims"]["P279"].as_array().is_none_or(Vec::is_empty) {
        return None;
    }
    let (iri, page) =
        if is == Is::Class { (format!("{}{id}", vocab::WD), format!("https://www.wikidata.org/wiki/{id}")) } else { (format!("{DIRECT}{id}"), format!("https://www.wikidata.org/wiki/Property:{id}")) };
    let kind = v["datatype"].as_str().unwrap_or_default();
    let datatype = match kind {
        "" | "wikibase-item" | "wikibase-property" | "wikibase-lexeme" => None,
        "quantity" => Some(format!("{XSD}decimal")),
        "time" => Some(format!("{XSD}date")),
        "url" => Some(format!("{XSD}anyURI")),
        "globe-coordinate" => Some(WKT.into()),
        _ => Some(format!("{XSD}string")),
    };
    let mut rules = vec![];
    for c in v["claims"]["P2302"].as_array().into_iter().flatten().filter(|c| c["rank"] != "deprecated" && is == Is::Property) {
        let values = |p: &str| c["qualifiers"][p].as_array().into_iter().flatten().map(|q| q["datavalue"]["value"].clone()).filter(|v| !v.is_null()).collect::<Vec<_>>();
        let number = |p: &str| values(p).first().and_then(|v| v["amount"].as_str()?.parse::<f64>().ok());
        let classes = |p: &str| values(p).iter().filter_map(|v| v["id"].as_str()).map(|i| Named { iri: format!("{}{i}", vocab::WD), label: i.into() }).collect::<Vec<_>>();
        match c["mainsnak"]["datavalue"]["value"]["id"].as_str().unwrap_or_default() {
            "Q21502404" => {
                if let Some(p) = values("P1793").first().and_then(|v| v.as_str()) {
                    rules.push(Rule::Pattern { pattern: p.into() })
                }
            }
            // One for each year or method is more than one.
            "Q19474404" if values("P4155").is_empty() => rules.push(Rule::Once),
            "Q21502410" => rules.push(Rule::Unique),
            "Q21510860" => {
                let (least, most) = (number("P2313"), number("P2312"));
                if least.is_some() || most.is_some() {
                    rules.push(Rule::Between { least, most })
                }
            }
            "Q21503250" => rules.push(Rule::About { classes: classes("P2308") }),
            "Q21510865" => rules.push(Rule::Names { classes: classes("P2308") }),
            _ => {}
        }
    }
    rules.dedup();
    Some(Meaning {
        provider: WIKIDATA.into(),
        iri,
        id: id.into(),
        page,
        vocabulary: "Wikidata".into(),
        is,
        label: capital(&label),
        description: self::label(v, "descriptions").unwrap_or_default(),
        datatype,
        things: kind == "wikibase-item",
        rules,
    })
}

/// What kind of value a datatype is, as far as it matters for whether two fit.
fn kind_of(datatype: &str) -> &'static str {
    match datatype.strip_prefix(XSD).unwrap_or_default() {
        "integer" | "decimal" | "double" | "float" | "int" | "long" | "nonNegativeInteger" | "positiveInteger" => "a number",
        "date" | "dateTime" | "gYear" => "a date",
        "boolean" => "yes or no",
        "anyURI" => "an address",
        _ if datatype == WKT => "a place",
        _ => "text",
    }
}

/// What in the values does not fit a meaning. `values` are things with what they say.
pub(crate) fn misfits(m: &Meaning, role: PropertyRole, datatype: Option<&str>, values: &[(String, String)]) -> Vec<String> {
    let mut out = vec![];
    let ours = if role == PropertyRole::Relationship { "a thing" } else { kind_of(datatype.unwrap_or_default()) };
    let theirs = if m.things { "a thing" } else { m.datatype.as_deref().map_or("", kind_of) };
    // Text can hold anything, and an identifier is text even if it looks like a number.
    if !theirs.is_empty() && ours != theirs && (m.things || !(ours == "text" || theirs == "text")) {
        out.push(format!("Its values are {theirs} there, and {ours} here"));
    }
    let of = values.len();
    let several = |n: usize, what: &str| (n > 0).then(|| format!("{n} of {of} values {what}"));
    // How many keys have more than one value.
    let shared = |pairs: &mut dyn Iterator<Item = (&String, &String)>| {
        let mut seen: HashMap<String, HashSet<String>> = HashMap::new();
        for (k, v) in pairs {
            seen.entry(k.clone()).or_default().insert(v.clone());
        }
        seen.values().filter(|s| s.len() > 1).count()
    };
    out.extend(m.rules.iter().filter_map(|r| match r {
        // Not every notation there is one that can be checked here.
        Rule::Pattern { pattern } => {
            let p = regex::RegexBuilder::new(&format!("^(?:{pattern})$")).size_limit(1 << 20).build().ok()?;
            several(values.iter().filter(|v| !p.is_match(&v.1)).count(), "are written in another way than it asks for")
        }
        Rule::Between { least, most } => {
            several(values.iter().filter_map(|v| v.1.parse::<f64>().ok()).filter(|n| least.is_some_and(|l| *n < l) || most.is_some_and(|m| *n > m)).count(), "are outside the range it allows")
        }
        Rule::OneOf { values: allowed } => several(values.iter().filter(|v| !allowed.contains(&v.1)).count(), "are not in its list of values"),
        Rule::Once => Some(shared(&mut values.iter().map(|v| (&v.0, &v.1)))).filter(|n| *n > 0).map(|n| format!("{n} have several values, and it allows one")),
        Rule::Unique => Some(shared(&mut values.iter().map(|v| (&v.1, &v.0)))).filter(|n| *n > 0).map(|n| format!("{n} values belong to several, and it allows one")),
        Rule::About { .. } | Rule::Names { .. } => None,
    }));
    out
}

/// The class of another vocabulary that a class here was said to be one of.
pub(crate) fn outside_class(store: &Store, iris: &Iris, class: &str) -> Option<String> {
    store.iris(class, rdfs::SUBCLASSOF).into_iter().filter(|c| outside(iris, c)).min()
}

fn outside(iris: &Iris, iri: &str) -> bool {
    !iris.is_local(iri) && !FORMAL.iter().any(|f| iri.starts_with(f))
}

/// The address of a class, however it was pasted: `Q515`, its page on Wikidata, or the IRI.
pub(crate) fn class_iri(s: &str) -> Result<String> {
    let s = s.trim().trim_matches(['<', '>']);
    let number = |id: &str| id.strip_prefix('Q').is_some_and(|n| !n.is_empty() && n.len() < 12 && n.bytes().all(|b| b.is_ascii_digit()));
    if number(s) {
        return Ok(format!("{}{s}", vocab::WD));
    }
    let url = reqwest::Url::parse(s)
        .ok()
        .filter(|u| ["http", "https", "urn"].contains(&u.scheme()))
        .ok_or_else(|| anyhow!("paste the address of a class, such as http://schema.org/City, or its number on Wikidata, such as Q515"))?;
    if url.host_str().is_some_and(|h| h == "wikidata.org" || h.ends_with(".wikidata.org")) {
        let id = url.path().rsplit(['/', ':']).next().unwrap_or_default();
        if !number(id) {
            bail!("{id} is no class on Wikidata. The number of a class starts with Q")
        }
        return Ok(format!("{}{id}", vocab::WD));
    }
    Ok(NamedNode::new(s).map_err(|_| anyhow!("{s} is not a complete address"))?.into_string())
}

impl App {
    /// What a type and its properties may be called elsewhere. Nobody is asked for this.
    pub fn alignment(&self, slug: &str) -> Result<Alignment> {
        let t = self.entity_type(slug)?;
        let class = self.class_iri(&t);
        let waiting = self.review.find_key(&format!("meaning:{slug}")).filter(|p| matches!(p.status, Status::Pending | Status::Approved));
        let v = self.ks.read();
        let now = outside_class(v.store, &self.ks.iris, &class);
        let all = defined(v.store, &self.ks.iris, &class);
        let mut out = Alignment {
            of: class.clone(),
            one: one_of(&t.title),
            class: now.as_ref().map(|c| self.outside_name(c)),
            page: now.as_ref().map(|c| page(c)),
            classes: vec![],
            properties: BTreeMap::new(),
            ask: self.may_ask(),
            waiting: waiting.map(|p| p.id),
        };
        let local = |iri: &str| outside(&self.ks.iris, iri);
        // The linked things, with what the graph says about them.
        let linked: Vec<(String, String)> = self
            .resolver
            .get()
            .entities()
            .iter()
            .filter(|e| e.schemes.contains(&t.list))
            .flat_map(|e| e.links.iter().filter(|l| l.relation.ends_with("exactMatch") || l.relation.ends_with("sameAs")).map(|l| (e.iri.clone(), l.target.clone())).collect::<Vec<_>>())
            .collect();
        if now.is_none() {
            let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
            for (_, item) in &linked {
                v.store.iris(item, rdf::TYPE).into_iter().filter(|k| local(k)).collect::<BTreeSet<_>>().into_iter().for_each(|k| *kinds.entry(k).or_default() += 1);
            }
            for (k, n) in kinds.into_iter().filter(|(_, n)| *n >= LEAST && *n as f64 >= MOST * linked.len() as f64) {
                out.classes.push(Suggested { meaning: self.known_meaning(Is::Class, &k), because: format!("{n} of {} linked ones are this there", linked.len()), misfits: vec![], score: 2.0 });
            }
            for (m, score) in called(v.store, Is::Class, &one_of(&t.title), &local).into_iter().filter(|m| m.1 >= FITS) {
                if !out.classes.iter().any(|c| c.meaning.iri == m.iri) {
                    out.classes.push(Suggested { because: named_alike(score), meaning: m, misfits: vec![], score });
                }
            }
            self.keep(&class, &mut out.classes);
        }
        let taken: HashSet<&String> = all.iter().filter_map(|p| p.external.as_ref()).collect();
        let some = &linked[..linked.len().min(SAMPLE)];
        let said: BTreeSet<String> = some
            .iter()
            .map(|l| l.1.as_str())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .flat_map(|i| v.store.about(i))
            .map(|q| q.predicate.into_string())
            .filter(|p| local(p) && !taken.contains(p))
            .collect();
        for p in all.iter().filter(|p| p.external.is_none()) {
            let mut found: Vec<Suggested> = vec![];
            let texts = |of: &str, p: &str| {
                v.store
                    .objects(of, nn(p).as_ref())
                    .filter_map(|t| match t {
                        Term::Literal(l) => Some(l.value().to_string()),
                        Term::NamedNode(n) => Some(invariant_semantic::rules::label_of(v.store, n.as_str())),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let ours: Vec<(&String, Vec<String>)> = some.iter().map(|(e, item)| (item, texts(e, &p.iri))).filter(|o| !o.1.is_empty()).collect();
            for x in &said {
                let both: Vec<bool> =
                    ours.iter().filter_map(|(item, a)| Some((a, texts(item, x))).filter(|t| !t.1.is_empty())).map(|(a, b)| a.iter().any(|a| b.iter().any(|b| says_same(p, a, b)))).collect();
                if 2 * both.iter().filter(|s| **s).count() < both.len().max(1) {
                    continue;
                }
                let Some(c) = self.compared(&t, p, x) else { continue };
                let both = c.same + c.different;
                if c.same < LEAST || (c.same as f64) < MOST * both as f64 {
                    continue;
                }
                found.push(Suggested {
                    meaning: self.known_meaning(Is::Property, x),
                    because: format!("Says the same for {} of {both} linked ones", c.same),
                    misfits: vec![],
                    score: 1.0 + c.same as f64 / both as f64,
                });
            }
            for (m, score) in called(v.store, Is::Property, &p.title, &local).into_iter().filter(|m| m.1 >= FITS && !taken.contains(&m.0.iri)) {
                if found.iter().any(|f| f.meaning.iri == m.iri) {
                    continue;
                }
                let here = now.as_ref().is_some_and(|c| m.rules.iter().any(|r| matches!(r, Rule::About { classes } if classes.iter().any(|x| x.iri == *c))));
                found.push(Suggested {
                    because: if here { "Same name, and said about the class you chose".into() } else { named_alike(score) },
                    score: score + if here { 0.5 } else { 0.0 },
                    meaning: m,
                    misfits: vec![],
                });
            }
            let values = self.values_said(p);
            for f in &mut found {
                f.misfits = misfits(&f.meaning, p.role, p.datatype.as_deref(), &values);
            }
            self.keep(&p.iri, &mut found);
            if !found.is_empty() {
                out.properties.insert(p.iri.clone(), found);
            }
        }
        Ok(out)
    }

    /// The best ones that nobody has refused.
    fn keep(&self, of: &str, all: &mut Vec<Suggested>) {
        all.retain(|s| !self.was_declined(of, &s.meaning.iri));
        all.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.meaning.iri.cmp(&b.meaning.iri)));
        all.truncate(SHOWN);
    }

    /// Who else can be asked for classes and properties.
    pub fn may_ask(&self) -> Vec<Ask> {
        self.providers()
            .into_iter()
            .filter(|p| p.refused.is_none() && p.can.contains(&Can::Meanings))
            .filter_map(|p| {
                let wikidata = p.id == WIKIDATA;
                let host = if wikidata { Some(self.links.describes()?) } else { p.host };
                Some(Ask { provider: p.id, title: p.title, host, tells: wikidata })
            })
            .collect()
    }

    fn outside_name(&self, iri: &str) -> Named {
        let v = self.ks.read();
        Named { iri: iri.into(), label: text(v.store, iri, &LABELS).unwrap_or_else(|| last(&short(iri))) }
    }

    /// What is known here about an outside class or property, looked up before or in the graph.
    fn known_meaning(&self, is: Is, iri: &str) -> Meaning {
        if let Some(m) = self.links.meanings.lock().get(iri).filter(|m| m.is == is) {
            return m.clone();
        }
        let v = self.ks.read();
        described_in(v.store, is, iri).unwrap_or_else(|| {
            let at = super::properties::shown(iri);
            let range = v.store.iri(iri, rdfs::RANGE);
            Meaning {
                provider: "graph".into(),
                iri: iri.into(),
                id: at.id,
                page: at.page,
                vocabulary: at.vocabulary,
                is,
                label: self.outside_name(iri).label,
                description: text(v.store, iri, &TEXTS).unwrap_or_default(),
                datatype: range,
                things: false,
                rules: vec![],
            }
        })
    }

    /// The published values of a property, with the thing that has them.
    fn values_said(&self, p: &Defined) -> Vec<(String, String)> {
        if p.role == PropertyRole::Relationship {
            return vec![];
        }
        let v = self.ks.read();
        v.store.quads_for_pattern(None, Some(nn(&p.iri).as_ref()), None, None).flatten().filter_map(|q| Some((invariant_core::graph::subject_of(q.clone())?, text_of(q.object)?))).collect()
    }

    /// Asks one provider for a class or property. What `Seek` says is all it gets to know.
    pub async fn find_meanings(&self, slug: &str, seek: &Seek, who: &str) -> Result<Vec<Suggested>> {
        let t = self.entity_type(slug)?;
        let words = seek.words.trim();
        let iri = match (seek.iri.trim(), seek.is) {
            ("", _) => None,
            (i, Is::Class) => Some(class_iri(i)?),
            (i, Is::Property) => external_iri(i)?,
        };
        if iri.is_none() && (words.is_empty() || words.chars().count() > 80) {
            bail!("say in a few words what to look for")
        }
        let property = seek.property.as_ref().and_then(|p| defined(self.ks.read().store, &self.ks.iris, &self.class_iri(&t)).into_iter().find(|d| d.iri == *p));
        let found: Vec<Meaning> = if seek.provider == "graph" {
            let v = self.ks.read();
            match &iri {
                Some(i) => described_in(v.store, seek.is, i).into_iter().collect(),
                None => called(v.store, seek.is, words, &|i| outside(&self.ks.iris, i)).into_iter().map(|m| m.0).collect(),
            }
        } else {
            let ask = self.may_ask().into_iter().find(|a| a.provider == seek.provider).ok_or_else(|| anyhow!("{} cannot be asked for classes and properties", seek.provider))?;
            let provider = self.provider(&seek.provider)?;
            if let (true, Some(host)) = (ask.tells, &ask.host) {
                self.log(
                    "disclosure",
                    format!("{who} sent \"{}\" to {host}, to find a {} for \"{}\"", iri.as_deref().map_or(words.to_string(), short), if seek.is == Is::Class { "class" } else { "property" }, t.title),
                );
            }
            match &iri {
                Some(i) => provider.meaning(self, seek.is, i).await?.into_iter().collect(),
                None => provider.meanings(self, seek.is, words).await?,
            }
        };
        {
            let mut kept = self.links.meanings.lock();
            if kept.len() > 5_000 {
                kept.clear();
            }
            for m in &found {
                kept.insert(m.iri.clone(), m.clone());
            }
        }
        let values = property.as_ref().map(|p| self.values_said(p)).unwrap_or_default();
        Ok(found
            .into_iter()
            .map(|m| Suggested { misfits: property.as_ref().map(|p| misfits(&m, p.role, p.datatype.as_deref(), &values)).unwrap_or_default(), because: String::new(), score: 0.0, meaning: m })
            .collect())
    }

    /// Statements that name and describe an outside class or property, if it was looked up.
    pub(crate) fn describing(&self, iri: &str) -> Changeset {
        let mut cs = Changeset::default();
        let Some(m) = self.links.meanings.lock().get(iri).cloned() else { return cs };
        let v = self.ks.read();
        if m.provider == "graph" || v.store.objects(iri, rdfs::LABEL).next().is_some() {
            return cs;
        }
        let (graph, about) = provider_graph(self, &m.provider);
        let (g, english) = (self.ks.iris.graph(Layer::Entities, &graph), |s: &str| Term::from(Literal::new_language_tagged_literal_unchecked(s, "en")));
        cs.extend(about);
        cs.add(nn(iri), rdfs::LABEL.into_owned(), english(&m.label), &g);
        if !m.description.is_empty() {
            cs.add(nn(iri), rdfs::COMMENT.into_owned(), english(&m.description), &g);
        }
        if let Some(d) = &m.datatype {
            cs.add(nn(iri), rdfs::RANGE.into_owned(), nn(d), &g);
        }
        cs.added.retain(|q| !v.store.contains(q).unwrap_or(false));
        cs
    }

    /// What Review says about a meaning that was looked up: the rules that values break.
    pub(crate) fn meaning_evidence(&self, p: &Defined, values: &[(String, String)]) -> Vec<Evidence> {
        let Some(m) = p.external.as_ref().and_then(|e| self.links.meanings.lock().get(e).cloned()) else { return vec![] };
        misfits(&m, p.role, p.datatype.as_deref(), values).into_iter().map(|x| told("Does not fit there", x)).collect()
    }

    /// Says what a type and its properties are elsewhere, as one change. No table is read.
    pub fn propose_meaning(&self, slug: &str, wanted: Same, who: &str) -> Result<Proposal> {
        let t = self.entity_type(slug)?;
        let (class, key) = (self.class_iri(&t), format!("meaning:{slug}"));
        // What waits already is still wanted, unless it is said anew.
        let mut same: Same = self.review.find_key(&key).filter(|p| p.status == Status::Pending).and_then(|p| serde_json::from_value(p.payload["same"].clone()).ok()).unwrap_or_default();
        if wanted.class.is_some() {
            same.class = wanted.class;
        }
        same.properties.extend(wanted.properties);
        let (cs, evidence) = self.meaning_changeset(&t, &class, &mut same)?;
        if cs.is_empty() {
            self.no_longer_waits(&key)?;
            bail!("nothing changed");
        }
        self.put_forward(
            Finding {
                key,
                domain: "shared".into(),
                title: format!("{}: what {} elsewhere", capital(&one_of(&t.title)), if same.properties.is_empty() { "it is" } else { "is said about it is called" }),
                subject: class,
                evidence,
                columns: vec![],
                asked: true,
                more: json!({"of": slug, "same": same}),
            },
            &cs,
            self.ks.head(),
            who,
        )
    }

    fn meaning_changeset(&self, t: &EntityType, class: &str, same: &mut Same) -> Result<(Changeset, Vec<Evidence>)> {
        let iris = &self.ks.iris;
        let mut cs = Changeset::default();
        let mut evidence = vec![];
        let tell = |title: String, iri: &str| {
            let at = super::properties::shown(iri);
            let name = self.links.meanings.lock().get(iri).map(|m| m.label.clone()).unwrap_or_else(|| self.outside_name(iri).label);
            told(&title, if normal(&name) == normal(&at.id) { format!("{} on {}", at.id, at.vocabulary) } else { format!("{name} ({} on {})", at.id, at.vocabulary) })
        };
        if let Some(c) = &mut same.class {
            let v = self.ks.read();
            let g = iris.graph(Layer::Concepts, "shared");
            let new = if c.trim().is_empty() { None } else { Some(class_iri(c)?) };
            if new.as_ref().is_some_and(|n| !outside(iris, n)) {
                bail!("choose a class of another vocabulary")
            }
            cs.removed.extend(
                v.store
                    .quads_for_pattern(Some(nn(class).as_ref().into()), Some(rdfs::SUBCLASSOF), None, None)
                    .flatten()
                    .filter(|q| matches!(&q.object, Term::NamedNode(n) if outside(iris, n.as_str()) && Some(n.as_str()) != new.as_deref())),
            );
            match &new {
                Some(n) => {
                    if !v.store.is_a(class, owl::CLASS) {
                        cs.add(nn(class), rdf::TYPE.into_owned(), owl::CLASS.into_owned(), &g);
                        cs.add(nn(class), rdfs::LABEL.into_owned(), Literal::new_language_tagged_literal_unchecked(capital(&one_of(&t.title)), "en"), &g);
                    }
                    if !v.store.iris(class, rdfs::SUBCLASSOF).contains(n) {
                        cs.add(nn(class), rdfs::SUBCLASSOF.into_owned(), nn(n), &g);
                    }
                    cs.extend(invariant_semantic::reference::graph_description(iris, Layer::Concepts, "shared", "shared", "Shared concepts"));
                    evidence.push(tell(format!("Each of the {} is", inside(&t.title)), n));
                }
                None => evidence.push(told("The class", "Is not said to be one elsewhere any more")),
            }
            *c = new.unwrap_or_default();
        }
        let all = {
            let v = self.ks.read();
            defined(v.store, iris, class)
        };
        for (p, to) in &mut same.properties {
            let now = all.iter().find(|d| d.iri == *p).ok_or_else(|| anyhow!("confirm the property first, then say what it is elsewhere"))?;
            if self.review.find_key(&format!("property:{p}")).is_some_and(|w| w.status == Status::Pending) {
                bail!("a change of \"{}\" waits in Review. Decide it first", now.title)
            }
            let external = external_iri(to)?;
            if external.as_ref().is_some_and(|e| !outside(iris, e)) {
                bail!("choose a property of another vocabulary")
            }
            let new = Defined { external: external.clone(), ..now.clone() };
            cs.extend(self.definition(t, &new));
            match &external {
                Some(e) => {
                    evidence.push(tell(now.title.clone(), e));
                    evidence.extend(self.meaning_evidence(&new, &self.values_said(now)));
                }
                None => evidence.push(told(&now.title, "Is not said to be one elsewhere any more")),
            }
            *to = external.unwrap_or_default();
        }
        for iri in same.class.iter().chain(same.properties.values()).filter(|i| !i.is_empty()) {
            cs.extend(self.describing(iri));
        }
        let v = self.ks.read();
        cs.added.retain(|q| !v.store.contains(q).unwrap_or(false));
        Ok((cs.normalized(), evidence))
    }

    /// The same choice against the graph of now.
    pub(crate) fn meaning_as_approved(&self, p: &Proposal) -> Result<Changeset> {
        let t = self.entity_type(p.payload["of"].as_str().unwrap_or_default())?;
        let mut same: Same = serde_json::from_value(p.payload["same"].clone())?;
        let mut cs = self.meaning_changeset(&t, &self.class_iri(&t), &mut same)?.0;
        // What was looked up then is still what it is called.
        let v = self.ks.read();
        let named: HashSet<&String> = same.class.iter().chain(same.properties.values()).collect();
        cs.added.extend(self.review.whole(p)?.changeset()?.added.into_iter().filter(|q| {
            matches!(&q.subject, NamedOrBlankNode::NamedNode(n) if named.iter().any(|i| *i == n.as_str()) || n.as_str().contains("/graph/entities/")) && !v.store.contains(q).unwrap_or(false)
        }));
        Ok(cs.normalized())
    }

    /// Facts of the linked things that were read so long ago that they may be wrong by now.
    pub(crate) fn outdated(&self, lists: &BTreeMap<String, String>) -> Vec<Outdated> {
        let providers: HashMap<String, String> = self.providers().into_iter().map(|p| (p.id, p.title)).collect();
        let mut out: BTreeMap<(String, String), Outdated> = BTreeMap::new();
        for (list, title) in lists {
            for f in self.linked_facts(list).facts.into_iter().filter(|f| f.old > 0) {
                let Some(from) = providers.get(&f.provider) else { continue };
                let o = out.entry((list.clone(), f.provider.clone())).or_insert_with(|| Outdated {
                    list: list.clone(),
                    title: title.clone(),
                    provider: f.provider.clone(),
                    provider_title: from.clone(),
                    facts: vec![],
                    since: f.read.clone().unwrap_or_default(),
                });
                o.facts.push(f.label);
                if let Some(day) = f.read.filter(|d| *d < o.since) {
                    o.since = day;
                }
            }
        }
        out.into_values().collect()
    }
}

/// Facts of one list that one provider said long ago.
pub(crate) struct Outdated {
    pub list: String,
    pub title: String,
    pub provider: String,
    pub provider_title: String,
    pub facts: Vec<String>,
    pub since: String,
}

fn named_alike(score: f64) -> String {
    if score >= 1.0 { "Same name".into() } else { "Similar name".into() }
}

fn normal(s: &str) -> String {
    invariant_semantic::resolve::normalize(s)
}

fn page(iri: &str) -> String {
    super::properties::shown(iri).page
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(turtle: &str) -> Store {
        let s = Store::new().unwrap();
        s.load_from_slice(
            invariant_semantic::oxigraph::io::RdfFormat::Turtle,
            format!(
                "@prefix v: <http://voc.example/> . @prefix rdfs: <{}> . @prefix owl: <{}> . @prefix sh: <{SH}> . @prefix xsd: <{XSD}> . @prefix schema: <http://schema.org/> .\n{turtle}",
                vocab::RDFS,
                vocab::OWL
            )
            .as_bytes(),
        )
        .unwrap();
        s
    }

    #[test]
    fn a_vocabulary_says_what_its_values_look_like() {
        let s = store(
            r#"
            v:Town a owl:Class ; rdfs:label "Town"@en, "Stadt"@de .
            v:zip a owl:DatatypeProperty, owl:FunctionalProperty ; rdfs:label "Postleitzahl"@de, "zip code"@en ; rdfs:comment "Where mail goes" ; rdfs:domain v:Town ; rdfs:range xsd:string .
            [] sh:path v:zip ; sh:pattern "[0-9]{5}" ; sh:in ( "12345" "54321" ) .
            v:height a owl:DatatypeProperty ; schema:rangeIncludes schema:Number . [] sh:path v:height ; sh:minInclusive 0 ; sh:maxInclusive 9000.5 .
            v:mayor a owl:ObjectProperty ; rdfs:range v:Person .
        "#,
        );
        let m = described_in(&s, Is::Property, "http://voc.example/zip").unwrap();
        assert_eq!((m.label.as_str(), m.description.as_str(), m.things), ("zip code", "Where mail goes", false));
        assert_eq!(m.datatype.as_deref(), Some("http://www.w3.org/2001/XMLSchema#string"));
        for r in [
            Rule::Pattern { pattern: "[0-9]{5}".into() },
            Rule::Once,
            Rule::OneOf { values: vec!["12345".into(), "54321".into()] },
            Rule::About { classes: vec![Named { iri: "http://voc.example/Town".into(), label: "Town".into() }] },
        ] {
            assert!(m.rules.contains(&r), "{r:?} {m:?}");
        }
        let said = |a: &str, b: &str| (a.to_string(), b.to_string());
        let wrong = misfits(&m, PropertyRole::Identifier, None, &[said("a", "12345"), said("a", "54321"), said("b", "1")]);
        assert!(
            wrong.contains(&"1 of 3 values are written in another way than it asks for".to_string())
                && wrong.contains(&"1 of 3 values are not in its list of values".to_string())
                && wrong.contains(&"1 have several values, and it allows one".to_string()),
            "{wrong:?}"
        );
        assert_eq!(wrong.len(), 3, "{wrong:?}");
        let h = described_in(&s, Is::Property, "http://voc.example/height").unwrap();
        assert!(h.datatype.as_deref() == Some("http://www.w3.org/2001/XMLSchema#decimal") && h.rules == [Rule::Between { least: Some(0.0), most: Some(9000.5) }], "{h:?}");
        let mayor = described_in(&s, Is::Property, "http://voc.example/mayor").unwrap();
        assert_eq!(misfits(&mayor, PropertyRole::Attribute, None, &[]), ["Its values are a thing there, and text here"]);
        assert!(misfits(&mayor, PropertyRole::Relationship, None, &[]).is_empty());

        assert_eq!(called(&s, Is::Property, "Zip codes", &|_| true)[0].0.id, m.id);
        assert_eq!(called(&s, Is::Class, "Städte und Stadt", &|_| true)[0].0.iri, "http://voc.example/Town");
        assert!(called(&s, Is::Class, "Mountain", &|_| true).is_empty());
    }

    #[test]
    fn names_are_close_when_one_says_all_of_the_other() {
        assert_eq!((close("Zip code", "zipCode"), close("Populations", "population")), (1.0, 1.0));
        assert!(close("Municipality key", "German municipality key") >= FITS);
        assert!(close("Name", "Name of the first owner of it") < FITS);
        assert_eq!(close("Name", "Colour"), 0.0);
    }

    #[test]
    fn a_class_is_pasted_in_several_ways() {
        for s in ["Q515", "https://www.wikidata.org/wiki/Q515", "http://www.wikidata.org/entity/Q515"] {
            assert_eq!(class_iri(s).unwrap(), "http://www.wikidata.org/entity/Q515");
        }
        assert_eq!(class_iri("<http://schema.org/City>").unwrap(), "http://schema.org/City");
        assert!(class_iri("P31").is_err() && class_iri("https://www.wikidata.org/wiki/Property:P31").is_err() && class_iri("a city").is_err());
    }
}
