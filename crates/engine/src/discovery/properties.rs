//! What is known about the things of a type, and which columns say it.
//!
//! A municipality has a key, a name and a population. The key is in `customers.ags` and in
//! `locations.gemeindeschluessel`, the population in `statistics.population`. A person says so
//! once, and from then on every one of these columns is about the same municipalities.
//!
//! Nothing here is a format of its own. A property is an RDF property of the class: an identifier
//! is a sub-property of `dct:identifier`, a name one of `rdfs:label`, and a property of Wikidata
//! or another vocabulary that means the same or more is one more `rdfs:subPropertyOf`. A column
//! says it with one more `rr:predicate` of its R2RML map. That a column of another table names the things follows from the
//! values, and is published as the relationship between two columns it is, so SQL, SPARQL and the
//! graph read it like every other one.
//!
//! Definitions, columns and values wait in Review. What somebody agreed to is in the graph, so a
//! later search starts from it and never undoes it.

use super::entity::Differs;
use super::relationships::GRAPH as RELATIONSHIPS;
use super::resolution::{class_of, ignored, local_name};
use super::types::{an, inside, one_of};
use super::{EntityType, Listed, Roles, findings::number};
use crate::app::App;
use crate::ask::table_sql;
use crate::names::Documentation;
use crate::names::Sees;
use crate::providers::last;
use crate::waiting::{Finding, told};
use anyhow::{Context, Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::identity::{How, Ignore, Trait, compared};
use invariant_core::vocab::{ColumnRef, Iris, Layer, TableRef, XSD, dct, inv, org, owl, prov, rdf, rdfs, rr, skos};
pub use invariant_query::labels::external_iri;
use invariant_query::labels::{dictionary, read_as};
use invariant_semantic::glossary::capital;
use invariant_semantic::mapping;
use invariant_semantic::model::{ColumnMeta, TableMeta};
use invariant_semantic::ontology::existing_datatype;
use invariant_semantic::oxigraph::model::{Literal, NamedNode, NamedNodeRef, NamedOrBlankNode, Quad, Term};
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::reference::graph_description;
use invariant_semantic::resolve::normalize;
use invariant_semantic::review::{Evidence, Proposal, ProposalKind, Status};
use invariant_semantic::rules::label_of;
use invariant_semantic::semantics::{column_ref_from_iri, singular, table_ref_from_iri};
use invariant_semantic::store::Changeset;
use invariant_semantic::things;
use invariant_semantic::things::{code_type, words};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

mod declaring;
mod reading;
mod reporting;
mod suggesting;
use declaring::as_wanted;
use reading::own_values;
use reading::relations_of;
use suggesting::alike;
use suggesting::decline_key;
use suggesting::plainly;

/// Suggested without a doubt worth mentioning, and worth showing at all.
const LIKELY: f64 = 0.8;
const MAYBE: f64 = 0.6;
const DIRECT: &str = "http://www.wikidata.org/prop/direct/";
/// The property of a type that is compared, among those of [`super::Strategy`].
pub(super) const TRAIT: &str = "property:";

// The order is the one they are shown in.
#[derive(schemars::JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyRole {
    /// The same value is the same thing.
    Identifier,
    /// What it is called.
    Label,
    #[default]
    Attribute,
    /// It names another thing.
    Relationship,
}

/// What a person says about a property.
#[derive(schemars::JsonSchema, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spec {
    /// The property that is changed. A new one has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iri: Option<String>,
    pub title: String,
    pub description: String,
    pub role: PropertyRole,
    /// A datatype of XML Schema, by its name or its address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datatype: Option<String>,
    /// The list that the others are in, for a relationship.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The property of Wikidata or another vocabulary that says this too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external: Option<String>,
    /// The columns that say it, by their IRIs.
    pub columns: Vec<String>,
    /// What does not matter when identifiers are compared. Left out, it stays as it is; a new one
    /// is compared exactly as it is written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore: Option<Vec<Ignore>>,
    /// The column that counts where several say something different.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred: Option<String>,
    /// Which identifier of its table a column belongs to, where the table has several: the
    /// billing city says something about the billing municipality.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub about: BTreeMap<String, String>,
}

/// A property as the graph has it, or as it will be.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Defined {
    pub iri: String,
    pub title: String,
    pub description: String,
    pub role: PropertyRole,
    pub datatype: Option<String>,
    /// The class of the others, for a relationship.
    pub range: Option<String>,
    pub external: Option<String>,
    pub columns: Vec<String>,
    pub ignore: Vec<Ignore>,
    pub preferred: Option<String>,
    /// A column, and the identifier next to it that it belongs to.
    pub about: BTreeSet<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct External {
    pub iri: String,
    /// `P439`, or the last part of the address.
    pub id: String,
    /// A page a person can open.
    pub page: String,
    pub vocabulary: String,
}

/// A column that says a property.
#[derive(Clone, Debug, Serialize)]
pub struct Assigned {
    pub column: String,
    pub name: String,
    pub source_title: String,
    /// The table lists the things. Another one names them in a column of its own.
    pub lists: bool,
    /// Reading it asks a source that is paid by use.
    pub paid: bool,
    /// The identifiers of its table that it can belong to, if there are several.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ways: Vec<Way>,
}

/// An identifier in a table that says which thing a row is about.
#[derive(Clone, Debug, Serialize)]
pub struct Way {
    pub column: String,
    pub name: String,
    /// The one that was chosen, or that the names suggest.
    pub on: bool,
}

/// A column that seems to say a property too, and why.
#[derive(Clone, Debug, Serialize)]
pub struct Fit {
    pub column: String,
    pub name: String,
    pub source_title: String,
    pub because: String,
    pub score: f64,
    pub likely: bool,
    pub paid: bool,
    /// It is written with other zeros in front, so it only fits where these do not matter.
    pub zeros: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ways: Vec<Way>,
}

/// What one column says about a thing.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Observed {
    pub value: String,
    pub column: String,
    pub name: String,
    pub source_title: String,
    /// It is the value of the thing. The others are only kept.
    pub counts: bool,
}

/// A thing whose sources do not agree.
#[derive(Clone, Debug, Serialize)]
pub struct Differing {
    pub iri: String,
    pub name: String,
    pub said: Vec<Observed>,
}

/// What the other vocabulary says about the same things, as far as it is in the graph.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Compared {
    pub same: usize,
    pub different: usize,
    /// Only the other one knows it.
    pub only_there: usize,
    /// The thing, what is said here, and what is said there.
    pub examples: Vec<(String, String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Live,
    /// It waits in Review, new or changed.
    Waiting,
    /// The tables say it, and nobody has confirmed it.
    Found,
}

#[derive(Clone, Debug, Serialize)]
pub struct Property {
    pub iri: String,
    pub title: String,
    pub description: String,
    pub role: PropertyRole,
    /// Why it was suggested.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub because: String,
    pub datatype: Option<String>,
    pub to: Option<super::entity::Kind>,
    pub external: Option<External>,
    pub columns: Vec<Assigned>,
    pub standing: Standing,
    /// The proposal that waits, and whether it takes the property away.
    pub proposal: Option<String>,
    pub leaves: bool,
    /// How many things have a value.
    pub values: usize,
    pub fits: Vec<Fit>,
    pub compared: Option<Compared>,
    pub ignore: Vec<Ignore>,
    pub preferred: Option<String>,
    /// How many things have different values in different columns, and some of them.
    pub differing: usize,
    pub differ: Vec<Differing>,
}

/// One property a column can say, for a list to choose from.
#[derive(Clone, Debug, Serialize)]
pub struct Choice {
    pub slug: String,
    pub type_title: String,
    pub iri: String,
    pub title: String,
    pub role: PropertyRole,
    /// The column has it: live, waiting, or not yet.
    pub assigned: bool,
    pub waiting: bool,
    /// Why it seems to fit.
    pub because: Option<String>,
    pub likely: bool,
    /// Changing its columns reads a source that is paid by use.
    pub paid: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ways: Vec<Way>,
}

/// The values of one identifier, compared as somebody said.
#[derive(Default)]
struct Numbers {
    ignore: Vec<Ignore>,
    exact: HashMap<String, Option<String>>,
    /// The same without what does not matter. Empty where everything does.
    loose: HashMap<String, Option<String>>,
}

impl Numbers {
    fn get(&self, value: &str) -> Option<&String> {
        match self.exact.get(value) {
            Some(e) => e.as_ref(),
            None => self.loose.get(&compared(value, &self.ignore))?.as_ref(),
        }
    }
}

/// A column that lists identifiers, each with what it means.
struct Listing {
    property: String,
    column: ColumnRef,
    /// It is the key of its table, which has its meanings in the graph already.
    key: bool,
    means: HashMap<String, String>,
}

/// Which thing is meant by an identifier.
#[derive(Default)]
struct Ids {
    of: BTreeMap<String, Numbers>,
    columns: Vec<Listing>,
    /// A table that numbers them was not read to its end.
    part: bool,
}

impl Ids {
    fn add(&mut self, property: &str, value: &str, entity: &str) {
        let put = |m: &mut HashMap<String, Option<String>>, k: String| {
            m.entry(k)
                .and_modify(|e| {
                    if e.as_deref() != Some(entity) {
                        *e = None
                    }
                })
                .or_insert_with(|| Some(entity.into()));
        };
        let n = self.of.entry(property.into()).or_default();
        if !n.ignore.is_empty() {
            put(&mut n.loose, compared(value, &n.ignore));
        }
        put(&mut n.exact, value.into());
    }
    /// The thing that a value names, by one identifier or by whichever knows it. Two things of one
    /// number are none.
    fn get(&self, property: Option<&str>, value: &str) -> Option<&String> {
        if let Some(n) = property.and_then(|p| self.of.get(p)).filter(|n| !n.exact.is_empty()) {
            return n.get(value);
        }
        let mut all = self.of.values().filter_map(|n| n.get(value));
        let first = all.next()?;
        all.all(|e| e == first).then_some(first)
    }
    /// Numbers that are one thing in one place and another in the next.
    fn contradicting(&self, property: &str) -> Vec<&String> {
        let mut out: Vec<&String> = self.of.get(property).into_iter().flat_map(|n| &n.exact).filter(|(v, e)| e.is_none() || self.get(Some(property), v).is_none()).map(|x| x.0).collect();
        out.sort();
        out
    }
    fn zeros(&self, property: Option<&str>) -> bool {
        self.of.iter().any(|(p, n)| property.is_none_or(|x| x == p) && n.ignore.contains(&Ignore::LeadingZeros))
    }
    /// How many of these values would name something if one more difference did not matter.
    fn nearly(&self, property: Option<&str>, values: &[&String]) -> Vec<(Ignore, usize)> {
        if values.is_empty() {
            return vec![];
        }
        let of: Vec<&Numbers> = self.of.iter().filter(|(p, _)| property.is_none_or(|x| x == *p)).map(|x| x.1).collect();
        Ignore::ALL
            .into_iter()
            .filter_map(|i| {
                let n = of
                    .iter()
                    .filter(|n| !n.ignore.contains(&i))
                    .map(|n| {
                        let more = [&n.ignore[..], &[i]].concat();
                        let known: HashSet<String> = n.exact.keys().map(|k| compared(k, &more)).collect();
                        values.iter().filter(|v| known.contains(&compared(v, &more))).count()
                    })
                    .max()?;
                Some((i, n)).filter(|x| x.1 > 0)
            })
            .collect()
    }
}

/// Of several identifiers in a table the one that a column belongs to by its name: the billing
/// city belongs to the billing number, not to the shipping number. Nothing where that is not clear.
pub(crate) fn belongs_to(column: &str, keys: &[String]) -> Option<String> {
    let own = plainly(column);
    let all: Vec<Vec<String>> = keys.iter().map(|k| plainly(k)).collect();
    let score = |w: &Vec<String>| w.iter().filter(|x| own.contains(x) && !all.iter().all(|o| o.contains(x))).count();
    let best = all.iter().map(score).max().filter(|n| *n > 0)?;
    let mut at = all.iter().enumerate().filter(|(_, w)| score(w) == best).map(|(i, _)| i);
    let one = at.next()?;
    at.next().is_none().then(|| keys[one].clone())
}

fn nn(s: &str) -> NamedNode {
    NamedNode::new_unchecked(s)
}

pub(crate) fn shown(iri: &str) -> External {
    if let Some(id) = iri.strip_prefix(DIRECT) {
        return External { iri: iri.into(), id: id.into(), page: format!("https://www.wikidata.org/wiki/Property:{id}"), vocabulary: "Wikidata".into() };
    }
    if let Some(id) = iri.strip_prefix(invariant_core::vocab::WD) {
        return External { iri: iri.into(), id: id.into(), page: format!("https://www.wikidata.org/wiki/{id}"), vocabulary: "Wikidata".into() };
    }
    let host = reqwest::Url::parse(iri).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string())).unwrap_or_default();
    External { iri: iri.into(), id: iri.trim_end_matches(['/', '#']).rsplit(['/', '#']).next().unwrap_or(iri).into(), page: iri.into(), vocabulary: host }
}

fn datatype_iri(store: &Store, s: &str) -> Result<String> {
    let s = s.trim();
    Ok(existing_datatype(store, &if s.contains(':') && !s.starts_with("xsd:") { s.into() } else { format!("{XSD}{}", s.trim_start_matches("xsd:")) })?.into_string())
}

/// What the values of a column are, by the type the source gives it.
fn datatype_for(c: &ColumnMeta) -> &'static str {
    let t = c.data_type.to_ascii_lowercase();
    let has = |any: &[&str]| any.iter().any(|k| t.contains(k));
    if has(&["interval", "point", "char", "text", "string"]) {
        "string"
    } else if has(&["bool"]) {
        "boolean"
    } else if has(&["timestamp", "datetime"]) {
        "dateTime"
    } else if has(&["date"]) {
        "date"
    } else if has(&["double", "real", "float"]) {
        "double"
    } else if has(&["int", "serial", "long"]) {
        "integer"
    } else if has(&["decimal", "numeric", "number"]) {
        "decimal"
    } else {
        "string"
    }
}

/// Different numbers of one thing are measured at different times or are a mistake. Different
/// words can all be right.
fn single(datatype: &str) -> bool {
    !["string", "anyURI"].iter().any(|t| datatype == format!("{XSD}{t}")) && datatype.starts_with(XSD)
}

/// A raw value as the datatype wants it. Nothing where it is none.
fn typed(value: &str, datatype: &str) -> Option<Literal> {
    let v = value.trim();
    let name = datatype.strip_prefix(XSD).unwrap_or_default();
    let plain_number = |v: &str| v.parse::<f64>().ok().filter(|n| n.is_finite());
    let text = match name {
        _ if v.is_empty() => return None,
        "string" => return Some(Literal::new_simple_literal(v)),
        "integer" => {
            let whole = v.split_once('.').map_or(v, |(w, rest)| if rest.bytes().all(|b| b == b'0') { w } else { "" });
            whole.parse::<i128>().ok()?.to_string()
        }
        "decimal" => {
            plain_number(v)?;
            if v.contains(['e', 'E']) { format!("{}", plain_number(v)?) } else { v.trim_start_matches('+').into() }
        }
        "double" | "float" => format!("{}", plain_number(v)?),
        "boolean" => match v.to_lowercase().as_str() {
            "true" | "t" | "1" | "yes" | "y" => "true".into(),
            "false" | "f" | "0" | "no" | "n" => "false".into(),
            _ => return None,
        },
        "date" => {
            let d = v.get(..10)?;
            chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()?;
            d.into()
        }
        "dateTime" => {
            let day = v.get(..10)?;
            chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
            let time = v.get(11..).filter(|t| !t.is_empty()).unwrap_or("00:00:00");
            chrono::NaiveTime::parse_from_str(time.get(..8)?, "%H:%M:%S").ok()?;
            format!("{day}T{}", time.replace(' ', ""))
        }
        _ => v.into(),
    };
    Some(Literal::new_typed_literal(text, nn(datatype)))
}

/// Not of the relationships that the app words itself.
fn authored(q: &Quad) -> bool {
    !q.graph_name.to_string().ends_with(&format!("/graph/entities/{RELATIONSHIPS}>"))
}

const NAMES: [NamedNodeRef<'static>; 2] = [rdfs::LABEL, skos::PREF_LABEL];
const NUMBERS: [NamedNodeRef<'static>; 2] = [dct::IDENTIFIER, org::IDENTIFIER];

fn read_defined(store: &Store, iris: &Iris, p: &str) -> Option<Defined> {
    let about: Vec<Quad> = store.about(p).into_iter().filter(authored).collect();
    let nodes = |of: NamedNodeRef| about.iter().filter(|q| q.predicate == of).filter_map(|q| if let Term::NamedNode(n) = &q.object { Some(n.as_str().to_string()) } else { None }).collect::<Vec<_>>();
    let text = |of: NamedNodeRef| {
        let all: Vec<&Literal> = about.iter().filter(|q| q.predicate == of).filter_map(|q| if let Term::Literal(l) = &q.object { Some(l) } else { None }).collect();
        all.iter().find(|l| l.language() == Some("en")).or(all.first()).map(|l| l.value().to_string())
    };
    let kinds = nodes(rdf::TYPE);
    let object = kinds.iter().any(|k| k == owl::OBJECT_PROPERTY.as_str());
    if !object && !kinds.iter().any(|k| k == owl::DATATYPE_PROPERTY.as_str()) {
        return None;
    }
    let above = nodes(rdfs::SUBPROPERTYOF);
    let one_of = |any: &[NamedNodeRef]| above.iter().any(|a| any.iter().any(|x| x.as_str() == a));
    let role = if object {
        PropertyRole::Relationship
    } else if one_of(&NUMBERS) {
        PropertyRole::Identifier
    } else if one_of(&NAMES) {
        PropertyRole::Label
    } else {
        PropertyRole::Attribute
    };
    let mut outside: Vec<String> = above.into_iter().chain(nodes(owl::EQUIVALENT_PROPERTY)).filter(|a| !iris.is_local(a) && !NAMES.iter().chain(&NUMBERS).any(|x| x.as_str() == a)).collect();
    outside.sort();
    let mut columns = mapping::columns_saying(store, p);
    columns.sort();
    columns.dedup();
    let range = nodes(rdfs::RANGE).into_iter().next();
    let words: Vec<String> = about.iter().filter(|q| q.predicate == inv::COMPARED_WITHOUT).filter_map(|q| if let Term::Literal(l) = &q.object { Some(l.value().to_string()) } else { None }).collect();
    let ignore: Vec<Ignore> = Ignore::ALL.into_iter().filter(|i| words.iter().any(|w| w == i.word())).collect();
    let belongs = columns.iter().flat_map(|c| store.iris(c, inv::ABOUT_COLUMN).into_iter().map(move |to| (c.clone(), to))).collect();
    Some(Defined {
        ignore,
        preferred: nodes(inv::PREFERRED_COLUMN).into_iter().find(|c| columns.contains(c)),
        about: belongs,
        iri: p.into(),
        title: text(rdfs::LABEL).unwrap_or_else(|| last(p)),
        description: text(rdfs::COMMENT).unwrap_or_default(),
        role,
        datatype: range.clone().filter(|_| !object),
        range: range.filter(|_| object),
        external: outside.into_iter().next(),
        columns,
    })
}

/// Everything that is said about a class with a property of its own.
pub(crate) fn defined(store: &Store, iris: &Iris, class: &str) -> Vec<Defined> {
    let all: BTreeSet<String> =
        store.pointing(rdfs::DOMAIN, class).filter(authored).filter_map(|q| if let NamedOrBlankNode::NamedNode(n) = q.subject { Some(n.into_string()) } else { None }).collect();
    let mut out: Vec<Defined> = all.iter().filter_map(|p| read_defined(store, iris, p)).collect();
    out.sort_by(|a, b| a.role.cmp(&b.role).then_with(|| a.title.cmp(&b.title)));
    out
}

/// What reading the columns gave.
struct Said {
    cs: Changeset,
    evidence: Vec<Evidence>,
    head: u64,
}

/// The way from the rows of a table to the things they are about.
struct Rows {
    column: String,
    means: HashMap<String, String>,
    /// The identifier that the column says.
    property: Option<String>,
}

impl Rows {
    fn thing<'a>(&'a self, ids: &'a Ids, value: &str) -> Option<&'a String> {
        self.means.get(value).or_else(|| ids.get(self.property.as_deref(), value))
    }
}

/// What the rows of a table are about.
enum About {
    /// Each row is one of the things, by this key.
    Each(String),
    /// These columns name things, one or several.
    Named(Vec<String>),
}

impl App {
    /// The class of the things of a type: the published one, or what it will be.
    pub(crate) fn class_iri(&self, t: &EntityType) -> String {
        let published = self.ks.read().store.iri(&t.list, inv::ENTITY_CLASS);
        published.unwrap_or_else(|| class_of(self, t).into_string())
    }

    fn defined_for(&self, t: &EntityType) -> Vec<Defined> {
        let class = self.class_iri(t);
        defined(self.ks.read().store, &self.ks.iris, &class)
    }

    /// The type an entity list belongs to, and its class.
    fn type_of_list(&self, list: &str) -> Option<EntityType> {
        self.all_types().into_iter().find(|t| t.list == list || t.slug == list)
    }

    fn named_column(&self, iri: &str) -> String {
        column_ref_from_iri(&self.ks.iris, iri).map_or_else(|| last(iri), |c| format!("{}.{}", c.table.table, c.column))
    }

    /// What people said about the columns decides which tables list the things of a type, and
    /// which numbers tell them apart.
    pub(crate) fn with_properties(&self, types: &mut [EntityType]) {
        let v = self.ks.read();
        if !v.store.quads_for_pattern(None, Some(rr::PREDICATE), None, None).flatten().any(|q| mapping::assigns(&q)) {
            return;
        }
        let of_table = |c: &str| column_ref_from_iri(&self.ks.iris, c).map(|c| (self.ks.iris.table(&c.table).into_string(), c));
        let choices = self.choices();
        let mut listed: HashSet<String> = types.iter().filter(|t| !t.off).flat_map(|t| t.on().filter(|l| !l.roles.identifies).map(|l| l.table.clone())).collect();
        for t in types.iter_mut() {
            let class = v.store.iri(&t.list, inv::ENTITY_CLASS).unwrap_or_else(|| class_of(self, t).into_string());
            let all = defined(v.store, &self.ks.iris, &class);
            let columns = |role| all.iter().filter(move |p| p.role == role).flat_map(|p| p.columns.iter().map(move |c| (p, c)));
            // Where a column says by itself which things there are, every other column with the
            // same identifier does too.
            let identified: HashSet<String> = t.on().filter(|l| l.roles.identifies).filter_map(|l| self.key_and_name(l)).map(|k| k.0).collect();
            for (p, iri) in columns(PropertyRole::Identifier) {
                let Some((table, c)) = of_table(iri) else { continue };
                if p.columns.iter().any(|c| identified.contains(c)) {
                    // One that is off stays off where a person said so. One that was only kept from
                    // before is on again, as the property says.
                    let said_off = choices.types.get(&t.slug).is_some_and(|x| x.tables.iter().flatten().any(|l| !l.on && l.table == table && l.roles.key == c.column));
                    let there = said_off || t.tables.iter().any(|l| l.on && l.table == table && l.roles.key == c.column);
                    if !there && self.table_of(&c).is_some() {
                        t.tables.retain(|l| l.table != table || l.roles.key != c.column);
                        let name = columns(PropertyRole::Label).filter_map(|(_, n)| of_table(n)).find(|(x, _)| *x == table).map(|(_, n)| n.column).filter(|n| *n != c.column);
                        t.tables.push(Listed {
                            table,
                            on: true,
                            because: format!("Its column says {}", p.title),
                            roles: Roles { key: c.column, name: name.unwrap_or_default(), identifies: true, ..Default::default() },
                        });
                    }
                    continue;
                }
                if listed.contains(&table) {
                    continue;
                }
                // A table with one row for each, and a name, lists them as well.
                let Some((name, n)) = columns(PropertyRole::Label).find_map(|(p, n)| of_table(n).filter(|(t, _)| *t == table).map(|(_, n)| (n.column, p))) else { continue };
                let Some(meta) = self.table_by_iri(&table) else { continue };
                let one_each = self.one_each(&meta, &c.column);
                if one_each && name != c.column {
                    t.tables.retain(|l| l.table != table);
                    t.tables.push(Listed {
                        table: table.clone(),
                        on: true,
                        because: format!("Its columns say {} and {}", p.title, n.title),
                        roles: Roles { key: c.column, name, ..Default::default() },
                    });
                    listed.insert(table);
                }
            }
            // The same number in two of the tables is the same thing.
            for p in all.iter().filter(|p| p.role == PropertyRole::Identifier) {
                if t.on().filter_map(|l| self.key_and_name(l)).any(|k| p.columns.contains(&k.0)) {
                    t.strategy.ignore.extend(p.ignore.iter().filter(|i| !t.strategy.ignore.contains(i)).copied().collect::<Vec<_>>());
                }
                let here: HashMap<String, String> = p.columns.iter().filter_map(|c| of_table(c)).map(|(t, c)| (t, c.column)).collect();
                if t.on().filter(|l| !l.roles.identifies && here.contains_key(&l.table)).count() < 2 {
                    continue;
                }
                let id = format!("{TRAIT}{}", last(&p.iri).replace(' ', "_"));
                t.strategy.traits.insert(id.clone(), Trait { name: p.title.clone(), how: How::Identifier, ignore: Some(p.ignore.clone()) });
                for l in t.tables.iter_mut().filter(|l| !l.roles.identifies) {
                    if let Some(c) = here.get(&l.table) {
                        l.roles.traits.insert(id.clone(), c.clone());
                    }
                }
            }
        }
    }

    /// These follow from the graph and are not a choice.
    pub(crate) fn without_properties(chosen: &mut super::Chosen) {
        if let Some(s) = &mut chosen.strategy {
            s.traits.retain(|k, _| !k.starts_with(TRAIT));
            s.ignore.clear();
        }
        chosen.tables.iter_mut().flatten().for_each(|l| l.roles.traits.retain(|k, _| !k.starts_with(TRAIT)));
    }

    /// The sources of these columns that are paid by use.
    pub fn costly_columns(&self, columns: &[String]) -> Vec<String> {
        let sources: HashSet<String> = columns.iter().filter_map(|c| column_ref_from_iri(&self.ks.iris, c)).map(|c| c.table.source).collect();
        self.source_configs().into_iter().filter(|c| sources.contains(&c.id) && invariant_query::meter::paid(&c.kind)).map(|c| c.title).collect()
    }

    /// How many columns wait to be assigned to a property, by type.
    pub fn columns_to_assign(&self, types: &[EntityType]) -> BTreeMap<String, usize> {
        self.open_fits(&self.ground(), types).into_iter().map(|(slug, _, fits)| (slug, fits.len())).collect()
    }

    /// Whether reading these columns, or the tables that list the things, costs money.
    pub fn property_costs(&self, slug: &str, columns: &[String]) -> Result<bool> {
        Ok(self.entity_type(slug)?.paid || !self.costly_columns(columns).is_empty())
    }
}

/// `municipalities`, whether the type is called Municipality or Municipalities.
fn many(title: &str) -> String {
    let title = title.to_lowercase();
    let one = one_of(&title);
    if one == title && title.is_ascii() { crate::recover::plural(&title) } else { title }
}

/// `1 municipality`, `12 municipalities`.
fn things(n: usize, title: &str) -> String {
    format!("{} {}", number(n), if n == 1 { one_of(title).to_lowercase() } else { many(title) })
}

/// An identifier is the same or it is not. Numbers can be measured a little differently.
pub(super) fn says_same(p: &Defined, a: &str, b: &str) -> bool {
    if p.role == PropertyRole::Identifier { compared(a, &p.ignore) == compared(b, &p.ignore) } else { alike(a, b) }
}

struct Seen {
    iri: String,
    column: ColumnRef,
    words: Vec<String>,
    said: Vec<String>,
    datatype: &'static str,
}

/// A column whose values seem to be those of another one.
struct Points {
    from: String,
    to: String,
    score: f64,
    why: String,
}

/// What every type is looked at with. Lists are found by position, so that thousands of tables
/// are gone through once and not once for each type.
#[derive(Default)]
pub(crate) struct Ground {
    documentation: Arc<Documentation>,
    rows: HashMap<String, usize>,
    tables: HashMap<String, TableMeta>,
    /// The columns that may be suggested, where each is, those of a table, and the codes by what
    /// they are called.
    columns: Vec<Seen>,
    at: HashMap<String, usize>,
    in_table: HashMap<String, Vec<usize>>,
    called: HashMap<String, Vec<usize>>,
    /// The relationships between two columns that wait, the surest first, and those of a column.
    waiting: Vec<Points>,
    touching: HashMap<String, Vec<usize>>,
    pointing: HashSet<String>,
    /// The columns with the same values as one, and how many of them.
    same: HashMap<String, Vec<(String, f64)>>,
    /// Pairs of columns that are only the same without zeros in front.
    zeros: HashSet<(String, String)>,
    declined: BTreeSet<String>,
    paid: HashSet<String>,
    /// The columns whose values were read, and those of them that are different in each row.
    read: HashSet<String>,
    keys: HashSet<String>,
    /// What was seen when somebody agreed that one column points at another.
    agreed: HashMap<(String, String), String>,
}

struct Look<'g> {
    ground: &'g Ground,
    /// For each identifier the columns with the same values.
    near: BTreeMap<String, Vec<(String, f64, String)>>,
    /// More pairs like `Ground::zeros`: those connected by a third column.
    chained: HashSet<(String, String)>,
    taken: HashSet<String>,
    /// The tables with rows about the things, and the column that says which.
    about: HashMap<String, (String, String)>,
    /// The words for one of them.
    one: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_can_be_pasted_as_it_is_found() {
        let p439 = Some("http://www.wikidata.org/prop/direct/P439".to_string());
        for s in [
            "P439",
            " https://www.wikidata.org/wiki/Property:P439 ",
            "http://www.wikidata.org/entity/P439",
            "<http://www.wikidata.org/prop/direct/P439>",
            "https://m.wikidata.org/wiki/Property:P439#P31",
        ] {
            assert_eq!(external_iri(s).unwrap(), p439, "{s}");
        }
        assert_eq!(external_iri("https://schema.org/population").unwrap().as_deref(), Some("https://schema.org/population"));
        assert_eq!(external_iri("  ").unwrap(), None);
        assert!(external_iri("https://www.wikidata.org/wiki/Q365").unwrap_err().to_string().contains("no property"));
        assert!(external_iri("population").is_err() && external_iri("javascript:alert(1)").is_err());
    }

    #[test]
    fn a_number_is_the_same_however_a_table_writes_it() {
        let with = |ignore: Vec<Ignore>| {
            let mut ids = Ids::default();
            ids.of.insert("p".into(), Numbers { ignore, ..Default::default() });
            [("0815", "a"), ("815", "b"), ("042", "c"), ("x", "d")].iter().for_each(|(v, e)| ids.add("p", v, e));
            ["0815", "815", "00815", "42", "X"].map(|v| ids.get(Some("p"), v).cloned().unwrap_or_default()).join(" ")
        };
        assert_eq!(with(vec![]), "a b   ", "nobody said that the zeros do not matter");
        assert_eq!(with(vec![Ignore::LeadingZeros]), "a b  c ", "two things of one number are none");
        assert_eq!(with(vec![Ignore::Case]), "a b   d");
        let mut ids = Ids::default();
        ids.add("p", "042", "c");
        assert_eq!(ids.nearly(Some("p"), &[&"42".to_string(), &"7".to_string()]), [(Ignore::LeadingZeros, 1)], "but a person is told");
    }

    #[test]
    fn a_column_belongs_to_the_identifier_that_is_called_like_it() {
        let of = |c: &str, keys: &[&str]| belongs_to(c, &keys.iter().map(|k| k.to_string()).collect::<Vec<_>>());
        assert_eq!(of("billing_city", &["billing_ags", "shipping_ags"]).as_deref(), Some("billing_ags"));
        assert_eq!(of("shippingCity", &["billing_ags", "shipping_ags"]).as_deref(), Some("shipping_ags"));
        assert_eq!((of("city", &["billing_ags", "shipping_ags"]), of("ags_name", &["billing_ags", "shipping_ags"])), (None, None), "nobody guesses");
    }

    #[test]
    fn values_have_the_datatype_that_was_chosen() {
        let as_ = |v: &str, t: &str| typed(v, &format!("{XSD}{t}")).map(|l| l.value().to_string());
        assert_eq!(as_("1085664.0", "integer").as_deref(), Some("1085664"));
        assert_eq!((as_("1.5", "integer"), as_("many", "decimal"), as_("NaN", "double"), as_("", "string")), (None, None, None, None));
        assert_eq!(as_("2024-02-30", "date"), None);
        assert_eq!(as_("2024-02-29 10:30:00", "dateTime").as_deref(), Some("2024-02-29T10:30:00"));
        assert_eq!((as_("f", "boolean").as_deref(), as_("maybe", "boolean")), (Some("false"), None));
        assert!(single(&format!("{XSD}integer")) && !single(&format!("{XSD}string")));
    }
}
