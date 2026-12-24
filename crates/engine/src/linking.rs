//! Links the entries of a list to the same things elsewhere, with Wikidata as the first of the
//! [`crate::providers`].
//!
//! A list is understood as a whole: what kind of thing its names have in common, and which of
//! several places called Portland is meant, because the table it is used in names the country
//! too. Only names (or known identifiers) leave the server, only after someone allowed it, and
//! only to one host. What comes back is shown first and published as one revision.
//!
//! The service speaks the Reconciliation Service API of the W3C community group, so another
//! one can take its place. Nothing here is on the lookup path.

use crate::app::App;
use crate::refresh::{Own, weigh};
use anyhow::{Context, Result, anyhow, bail};
use futures::{Future, StreamExt, TryStreamExt};
use invariant_core::graph::Lookup;
use invariant_core::identity::{Ignore, compared};
use invariant_core::vocab::{self, ColumnRef, Layer, inv, pav, rdf, rdfs, skos};
use invariant_semantic::oxigraph::model::{Literal, NamedNode, Quad, Term};
use invariant_semantic::reference::{self, LinkCandidate};
use invariant_semantic::resolve::normalize;
use invariant_semantic::review::{Evidence, Proposal, ProposalKind};
use invariant_semantic::semantics;
use invariant_semantic::store::Changeset;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

mod accepting;
mod matching;
mod searching;
mod service;
use matching::capital;
use matching::common_kind;
use matching::decide;
pub(crate) use matching::name;
pub(crate) use matching::named_in;
pub(crate) use matching::same_number;
use matching::spread;
use matching::telling;
pub(crate) use matching::useful;
pub(crate) use matching::wanted_too;
use service::candidate;
pub(crate) use service::together;

const WIKIDATA: &str = "https://wikidata-reconciliation.wmcloud.org/en/api";
/// Where Wikidata describes its own classes and properties.
const API: &str = "https://www.wikidata.org/w/api.php";
pub(crate) const DIRECT: &str = "http://www.wikidata.org/prop/direct/";
/// "instance of" and "subclass of".
const KIND: &str = "P31";
const BROADER: &str = "P279";
/// Properties that say something about the page there and nothing about the thing.
const NO_FACT: [&str; 9] = ["category", "image", "commons", "banner", "gallery", "pronunciation", "instance of", "username", "topic's main"];
/// Quantities that mean nothing without their unit, which the service does not return.
const WITH_UNIT: [&str; 21] = [
    "area",
    "elevation",
    "height",
    "length",
    "width",
    "depth",
    "diameter",
    "radius",
    "mass",
    "weight",
    "volume",
    "speed",
    "duration",
    "revenue",
    "profit",
    "income",
    "assets",
    "equity",
    "liabilities",
    "capitalization",
    "gdp",
];
/// Kinds that say nothing about a list: entity, object, physical and artificial object, work,
/// creative and intellectual work, concept, product, goods, disambiguation page.
const TOO_BROAD: [&str; 11] = ["Q35120", "Q488383", "Q223557", "Q16686448", "Q386724", "Q17537576", "Q15621286", "Q151885", "Q2424752", "Q28877", "Q4167410"];
const SAMPLE: usize = 10;
const PARALLEL: usize = 6;
/// A property that takes longer than this for a few things is a list, not a fact.
const PATIENCE: Duration = Duration::from_secs(9);

/// One value of a property, as the service returns it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fact {
    Item {
        id: String,
        label: String,
    },
    Number(f64),
    /// A day, or only a year.
    Date(String),
    /// Latitude and longitude.
    Point(f64, f64),
    Text(String),
}

impl Fact {
    fn read(v: &Value) -> Option<Fact> {
        if let Some(id) = v["id"].as_str() {
            return is_id(id).then(|| Fact::Item { id: id.into(), label: v["name"].as_str().unwrap_or(id).into() });
        }
        if let Some(n) = v["float"].as_f64().or_else(|| v["int"].as_f64()) {
            return Some(Fact::Number(n));
        }
        if let Some(d) = v["date"].as_str() {
            let day = d.get(..10)?;
            return chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok().map(|_| {
                // What is known to the year comes as its first day.
                Fact::Date(day.strip_suffix("-01-01").unwrap_or(day).into())
            });
        }
        let s = v["str"].as_str()?.trim();
        if let Some((a, b)) = s.split_once(',')
            && let (Ok(a), Ok(b)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>())
            && a.abs() <= 90.0
            && b.abs() <= 180.0
        {
            return Some(Fact::Point(a, b));
        }
        (!s.is_empty() && s.len() <= 200).then(|| Fact::Text(s.into()))
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Fact::Item { .. } => "item",
            Fact::Number(_) => "number",
            Fact::Date(_) => "date",
            Fact::Point(..) => "place",
            Fact::Text(_) => "code",
        }
    }

    pub fn show(&self) -> String {
        match self {
            Fact::Item { label, .. } => label.clone(),
            Fact::Number(n) => n.to_string(),
            Fact::Date(d) | Fact::Text(d) => d.clone(),
            Fact::Point(a, b) => format!("{a:.3}, {b:.3}"),
        }
    }

    /// The same value as it was published.
    pub(crate) fn published(t: &Term, store: &invariant_semantic::oxigraph::store::Store) -> Option<Fact> {
        match t {
            Term::NamedNode(n) => {
                let id = n.as_str().strip_prefix(vocab::WD).unwrap_or(n.as_str());
                Some(Fact::Item { id: id.into(), label: english(store, n).unwrap_or_else(|| crate::providers::last(id)) })
            }
            Term::Literal(l) => Some(match l.datatype().as_str().rsplit(['#']).next()? {
                "decimal" => Fact::Number(l.value().parse().ok()?),
                "date" | "gYear" => Fact::Date(l.value().into()),
                "wktLiteral" => {
                    let (long, lat) = l.value().strip_prefix("Point(")?.strip_suffix(')')?.split_once(' ')?;
                    Fact::Point(lat.parse().ok()?, long.parse().ok()?)
                }
                _ => Fact::Text(l.value().into()),
            }),
            _ => None,
        }
    }

    fn term(&self) -> Term {
        let typed = |v: String, t: String| Term::from(Literal::new_typed_literal(v, NamedNode::new_unchecked(t)));
        match self {
            Fact::Item { id, .. } => NamedNode::new_unchecked(item(id)).into(),
            Fact::Number(n) => typed(n.to_string(), format!("{}decimal", vocab::XSD)),
            Fact::Date(d) => typed(d.clone(), format!("{}{}", vocab::XSD, if d.len() == 4 { "gYear" } else { "date" })),
            // Longitude first, as in Wikidata and GeoSPARQL.
            Fact::Point(a, b) => typed(format!("Point({b} {a})"), "http://www.opengis.net/ont/geosparql#wktLiteral".into()),
            Fact::Text(s) => Literal::new_simple_literal(s).into(),
        }
    }
}

/// The English name of an item, or the one it has everywhere.
fn english(store: &invariant_semantic::oxigraph::store::Store, item: &NamedNode) -> Option<String> {
    let names: Vec<Literal> = store
        .quads_for_pattern(Some(item.as_ref().into()), Some(rdfs::LABEL), None, None)
        .flatten()
        .filter_map(|q| match q.object {
            Term::Literal(l) => Some(l),
            _ => None,
        })
        .collect();
    ["en", "mul"].iter().find_map(|l| names.iter().find(|n| n.language() == Some(l))).or(names.first()).map(|n| n.value().to_string())
}

/// The address of a thing or a property. Wikidata's are known by their numbers.
pub(crate) fn item(id: &str) -> String {
    if id.contains("://") { id.to_string() } else { format!("{}{id}", vocab::WD) }
}
pub(crate) fn property(id: &str) -> String {
    if id.contains("://") { id.to_string() } else { format!("{DIRECT}{id}") }
}

/// Identifiers become part of addresses, so only what Wikidata itself uses is accepted.
fn is_id(id: &str) -> bool {
    id.len() < 20 && id.strip_prefix(['Q', 'P']).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A thing in Wikidata that an entry may mean.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Candidate {
    pub id: String,
    pub iri: String,
    pub label: String,
    pub description: String,
    pub score: f64,
    /// Place among the things of this name, the best known first.
    #[serde(skip)]
    pub(crate) rank: usize,
    /// Of the kind the list is about, or as good as: a town in a list of cities.
    #[serde(skip)]
    pub(crate) exact: bool,
    /// Of a kind that has much in common with it: a district, a municipality.
    #[serde(skip)]
    pub(crate) alike: bool,
    /// Whether it lies where the data says; nothing if the data does not say.
    pub agrees: Option<bool>,
    /// Wikidata finds it first and the data agrees: a good guess, but not certain.
    pub likely: bool,
    pub why: Vec<String>,
    pub names: BTreeMap<String, String>,
    pub facts: BTreeMap<String, Vec<Fact>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Linked before; only facts and names are new.
    Linked,
    Sure,
    Choose,
    None,
}

#[derive(Clone, Debug, Serialize)]
pub struct Match {
    pub entry: String,
    pub label: String,
    pub state: State,
    pub options: Vec<Candidate>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FactInfo {
    pub id: String,
    pub label: String,
    pub kind: &'static str,
    /// Entries that have it, of those with an item.
    pub filled: usize,
    pub of: usize,
    pub suggested: bool,
    /// Read again: how many are different there now, and how many are no longer said there.
    pub changed: usize,
    pub gone: usize,
}

/// A fact that is published and that is said differently there by now.
#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub entry: String,
    pub label: String,
    pub fact: String,
    pub before: Vec<Fact>,
    pub after: Vec<Fact>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Found {
    /// What the names have in common, such as "city", and for what part of a sample.
    pub kind: Option<(String, String)>,
    pub matches: Vec<Match>,
    pub facts: Vec<FactInfo>,
    /// What could not be collected, and why.
    pub notes: Vec<String>,
    /// When it was read.
    pub at: String,
    /// Published facts were read again, and this is what is different.
    pub again: bool,
    pub changes: Vec<Change>,
}

impl Found {
    pub(crate) fn new(kind: Option<(String, String)>, matches: Vec<Match>, facts: Vec<FactInfo>, notes: Vec<String>) -> Found {
        Found { kind, matches, facts, notes, at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true), again: false, changes: vec![] }
    }
}

/// Another column of a table that says where an entry belongs.
#[derive(Clone, Debug, Serialize)]
pub struct Beside {
    pub column: String,
    pub beside: String,
    #[serde(skip)]
    refs: (ColumnRef, ColumnRef),
    #[serde(skip)]
    list: String,
}

/// A property that both sides say the same with, such as an official key: the entries' values are
/// sent only if somebody agreed to that too.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Identifier {
    pub title: String,
    /// Its number or address there.
    pub id: String,
    /// The values of each entry that is looked for.
    pub values: BTreeMap<String, Vec<String>>,
    /// What does not matter when they are compared, as the property says.
    pub ignore: Vec<Ignore>,
}

impl Identifier {
    pub(crate) fn longest(&self) -> usize {
        self.values.values().flatten().map(String::len).max().unwrap_or(0)
    }
    /// How a value may be written there. Exactly as here, unless somebody said that zeros in
    /// front do not matter: a table that keeps numbers has lost them.
    pub(crate) fn written(&self, value: &str, longest: usize) -> Vec<String> {
        let mut all = vec![value.to_string()];
        if self.ignore.contains(&Ignore::LeadingZeros) && !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
            let short = value.trim_start_matches('0');
            all.extend([format!("{value:0>longest$}"), format!("0{value}"), if short.is_empty() { "0" } else { short }.to_string()]);
        }
        let mut seen = HashSet::new();
        all.retain(|v| seen.insert(v.clone()));
        all
    }
}

/// What a search would send and use, worked out without asking anyone outside.
#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub list: String,
    pub title: String,
    /// Who is asked: `wikidata`, `list:…` or `source:…`.
    pub provider: String,
    pub provider_title: String,
    pub host: Option<String>,
    /// Names that leave the server.
    pub names: Vec<(String, String)>,
    /// Entries that are looked for by an identifier alone, with what they are called here. No name
    /// of theirs leaves: they have none, or nobody agreed to send it.
    pub numbered: Vec<(String, String)>,
    /// Their identifiers, which leave it too. A thing found by one is certain.
    pub identifiers: Vec<Identifier>,
    /// Properties of the entries that mean one of the provider: its title here, and its number
    /// there. What the provider says is always collected, to compare it and to fill gaps.
    pub mapped: Vec<(String, String)>,
    /// Entries that have a link already: only their public identifiers leave.
    pub known: Vec<(String, String, String)>,
    pub without_name: usize,
    /// Entries no column has a value for.
    pub not_in_data: usize,
    pub beside: Vec<Beside>,
    /// Properties of the entries that are compared here with what is said there, to tell apart
    /// things of one name. Their values stay on this server.
    pub compared: Vec<String>,
    #[serde(skip)]
    pub(crate) own: Vec<Own>,
    /// What somebody said the entries are, in the words of the provider.
    pub class: Option<(String, String)>,
    /// The languages that names are wanted in.
    pub languages: Vec<String>,
    /// Facts that are published and are read again. Nothing else is asked then.
    #[serde(skip)]
    pub(crate) again: Vec<String>,
    /// What the organisation lists itself. Who or what that is may be nobody's business, so
    /// nothing of it is chosen before a person does.
    pub own_things: Option<String>,
    pub refused: Option<String>,
    pub revision: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Job {
    pub provider: String,
    pub state: &'static str,
    pub step: String,
    pub done: usize,
    pub total: usize,
    pub by: String,
    pub error: Option<String>,
    pub found: Option<Found>,
}

/// What somebody agreed to.
#[derive(schemars::JsonSchema, Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Search {
    /// The entries whose names may leave the server.
    pub names: Vec<String>,
    /// Their identifiers may leave as well.
    pub identifiers: bool,
    /// The entries whose identifiers may leave, also where the name may not. Empty means those of
    /// `names`.
    pub numbers: Vec<String>,
    /// The languages of the names that come back. Empty means as the last time.
    pub languages: Vec<String>,
    /// Published facts to read again. Then nothing is searched, and no name is sent.
    pub facts: Vec<String>,
    /// The entries that this is about. Empty means all that are linked.
    pub entries: Vec<String>,
}

/// A fact that is published for entries of a list.
#[derive(Clone, Debug, Serialize)]
pub struct KnownFact {
    pub property: String,
    pub label: String,
    pub entries: usize,
    /// Who said it, as in [`crate::providers`].
    pub provider: String,
    /// The day the oldest of them was read, and how many are from so long ago that they may be
    /// wrong by now.
    pub read: Option<String>,
    pub old: usize,
}

/// What is published for entries of a list, and a query that uses it.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Known {
    pub linked: usize,
    pub facts: Vec<KnownFact>,
    /// For each entry, its facts by property.
    pub values: BTreeMap<String, BTreeMap<String, Fact>>,
    pub query: Option<String>,
}

#[derive(schemars::JsonSchema, Clone, Debug, Deserialize)]
pub struct Choice {
    pub entry: String,
    pub item: String,
}

#[derive(schemars::JsonSchema, Clone, Debug, Deserialize)]
pub struct Accept {
    pub list: String,
    pub links: Vec<Choice>,
    #[serde(default)]
    pub facts: Vec<String>,
    #[serde(default)]
    pub names: bool,
}

/// The connection to the service, and the searches of this process.
pub struct Linking {
    url: RwLock<Option<String>>,
    pub(crate) api: RwLock<Option<String>>,
    /// When it answered last, or what went wrong.
    pub(crate) last: Mutex<Option<(String, Option<String>)>>,
    pub(crate) languages: RwLock<Vec<String>>,
    /// Outside classes and properties that were looked at, and the vocabularies of endpoints.
    pub(crate) meanings: Mutex<HashMap<String, crate::discovery::alignment::Meaning>>,
    pub(crate) vocabularies: Mutex<HashMap<String, crate::discovery::alignment::Read>>,
    pub(crate) http: reqwest::Client,
    jobs: RwLock<HashMap<String, Job>>,
    /// Kinds with the broader kinds they belong to. They hardly change and are asked for a lot.
    broader: Mutex<HashMap<String, Vec<String>>>,
    labels: Mutex<HashMap<String, String>>,
}

pub(crate) type Row = HashMap<String, Vec<Fact>>;

impl Linking {
    pub fn new() -> Result<Self> {
        let url = match std::env::var("INVARIANT_WIKIDATA_URL").ok().map(|u| u.trim().to_string()) {
            Some(u) if u.is_empty() || u == "off" => None,
            Some(u) => Some(u),
            None => Some(WIKIDATA.to_string()),
        };
        // Who chose another service did not choose to ask Wikidata itself.
        let api = std::env::var("INVARIANT_WIKIDATA_API_URL")
            .ok()
            .filter(|u| !u.trim().is_empty() && u.trim() != "off")
            .or_else(|| (url.as_deref() == Some(WIKIDATA)).then(|| API.to_string()))
            .filter(|_| url.is_some());
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(45))
            .connect_timeout(Duration::from_secs(10))
            // What was allowed for one host is not passed on to another.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("Invariant/", env!("CARGO_PKG_VERSION"), " (self-hosted knowledge graph)"))
            .build()?;
        Ok(Linking {
            url: RwLock::new(url),
            api: RwLock::new(api),
            last: Default::default(),
            languages: Default::default(),
            meanings: Default::default(),
            vocabularies: Default::default(),
            http,
            jobs: Default::default(),
            broader: Default::default(),
            labels: Default::default(),
        })
    }
}

/// Several numbers of the same rank, such as populations of different years, say nothing
/// without their year, which the service does not return.
pub(crate) fn single(values: &[Fact]) -> &[Fact] {
    if values.len() > 1 && matches!(values[0], Fact::Number(_)) { &[] } else { values }
}

pub(crate) fn wikidata_id(target: &str) -> Option<String> {
    target.strip_prefix(vocab::WD).filter(|id| id.starts_with('Q') && is_id(id)).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(k: &[&str]) -> HashSet<String> {
        k.iter().map(|s| s.to_string()).collect()
    }
    fn option(id: &str, label: &str, score: f64, agrees: Option<bool>) -> Candidate {
        Candidate { id: id.into(), label: label.into(), score, agrees, exact: true, alike: true, ..Default::default() }
    }

    #[test]
    fn a_list_is_what_its_names_have_in_common() {
        let city = ["entity", "place", "city"];
        let sample = vec![
            vec![set(&city), set(&["entity", "ship"]), set(&["entity", "club"])],
            vec![set(&city), set(&["entity", "material"]), set(&["entity", "place", "county"])],
            vec![set(&city), set(&["entity", "family name"])],
            vec![set(&["entity", "place", "island"])],
        ];
        let depth = |k: &str| ["entity", "place", "city"].iter().position(|x| *x == k).unwrap_or(1);
        assert_eq!(common_kind(&sample, &depth, &|_| false).as_deref(), Some("city"));
        // What only lesser known things of these names are is no kind of the list.
        let word = |a: &str, b: &str| vec![set(&[a]), set(&[b]), set(&["film"])];
        assert_eq!(common_kind(&[word("law", "song"), word("river", "town"), word("firm", "ship")], &depth, &|_| false), None);
        // Made-up names have nothing in common.
        assert_eq!(common_kind(&[vec![set(&["law"])], vec![], vec![]], &depth, &|_| false), None);
    }

    #[test]
    fn the_data_decides_between_things_of_one_name() {
        let sure = |label: &str, o: Vec<Candidate>| {
            let (s, o) = decide(label, o, "city");
            (s, o.first().map(|c| c.id.clone()))
        };
        // Cowes in England and in Australia; the table says United Kingdom.
        assert_eq!(sure("Cowes", vec![option("Q2", "Cowes", 100.0, Some(false)), option("Q1", "Cowes", 100.0, Some(true))]), (State::Sure, Some("Q1".into())));
        // Without help from the data a person decides, and also between two in one country.
        // The best known comes first.
        let ranked = |a: Option<bool>| vec![Candidate { rank: 1, ..option("Q2", "Portland", 100.0, a) }, Candidate { rank: 0, ..option("Q1", "Portland", 100.0, a) }];
        assert_eq!(sure("Portland", ranked(None)), (State::Choose, Some("Q1".into())));
        assert_eq!(sure("Portland", ranked(Some(true))), (State::Choose, Some("Q1".into())));
        // The only one of this name is somewhere else than the data says.
        assert_eq!(sure("Cork", vec![option("Q1", "Cork", 100.0, Some(false))]).0, State::Choose);
        // One is called this, the other only among other names.
        let mut geneva = option("Q71", "Geneva", 100.0, Some(true));
        geneva.names.insert("fr".into(), "Genève".into());
        assert_eq!(sure("Genève", vec![option("Q3", "Genève-Cité", 100.0, Some(true)), geneva]), (State::Sure, Some("Q71".into())));
        // The district is close to a city, but the city itself is the best known and the only one.
        let near = |rank| Candidate { rank, exact: false, ..option("Q6308", "Leipzig", 100.0, Some(true)) };
        let city = |rank| Candidate { rank, ..option("Q2079", "Leipzig", 100.0, Some(true)) };
        assert_eq!(sure("Leipzig", vec![near(1), city(0)]), (State::Sure, Some("Q2079".into())));
        assert_eq!(sure("Leipzig", vec![near(0), city(1)]), (State::Choose, Some("Q2079".into())), "the city comes first");
        // Only what the data supports and Wikidata finds first may be taken in one go.
        let likely = |options: Vec<Candidate>| decide("Leipzig", options, "city").1[0].likely;
        let both = |agrees| (0..2).map(|i| Candidate { rank: i, agrees, ..option(&format!("Q{i}"), "Leipzig", 100.0, None) }).collect::<Vec<_>>();
        assert!(likely(both(Some(true))) && !likely(both(None)) && !likely(vec![near(0), city(1)]));
        // A constituency of the same name does not make the city unclear; alone it is only suggested.
        let other = Candidate { exact: false, alike: false, ..option("Q9", "Madrid", 100.0, Some(true)) };
        assert_eq!(sure("Madrid", vec![other.clone(), option("Q1", "Madrid", 100.0, Some(true))]), (State::Sure, Some("Q1".into())));
        assert_eq!(sure("Madrid", vec![other]).0, State::Choose);
        assert_eq!(sure("Nowhere", vec![]), (State::None, None));
    }

    #[test]
    fn values_are_read_as_what_they_are() {
        assert_eq!(Fact::read(&json!({"str": "46.2,6.15"})), Some(Fact::Point(46.2, 6.15)));
        assert_eq!(Fact::Point(46.2, 6.15).term().to_string(), "\"Point(6.15 46.2)\"^^<http://www.opengis.net/ont/geosparql#wktLiteral>");
        assert_eq!(Fact::Number(1505036.0).term().to_string(), "\"1505036\"^^<http://www.w3.org/2001/XMLSchema#decimal>");
        assert_eq!(Fact::read(&json!({"date": "1244-01-01T00:00:00+00:00"})), Some(Fact::Date("1244".into())), "known to the year");
        assert_eq!(Fact::read(&json!({"date": "1989-11-09T00:00:00+00:00"})), Some(Fact::Date("1989-11-09".into())));
        assert_eq!(Fact::read(&json!({"id": "Q1> <x", "name": "bad"})), None);
    }
}
