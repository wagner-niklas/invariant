//! Where knowledge about things comes from that the organisation did not write down itself.
//!
//! Every provider answers the same question: which of your things is meant by each entry of a
//! list, and what do you know about it? The answer is a [`Found`], whatever it comes from: it is
//! shown first, a person chooses, and what they accept is published with its source, its licence
//! and the day it was read. [`crate::linking`] does that part, once for all of them.
//!
//! - [`Wikidata`]: the public knowledge graph. Names leave the server, after someone allowed it.
//! - [`Listed`]: a list that is in the graph already, such as an official code list or an imported SKOS or OWL
//!   vocabulary. Nothing leaves the server.
//! - [`Endpoint`]: a SPARQL endpoint that is connected as a source. Names leave for that host.

use crate::app::App;
use crate::discovery::alignment::{self, Is, Meaning};
use crate::linking::{Candidate, Fact, Found, Match, Plan, Row, State, named_in, useful, wikidata_id};
use crate::refresh::{settle, weigh};
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use invariant_core::graph::Lookup;
use invariant_core::vocab::{dct, rdf, rdfs, skos};
use invariant_query::sources::SourceConfig;
use invariant_query::sources::rdf_endpoint::RdfEndpointSource;
use invariant_semantic::model::SourceKind;
use invariant_semantic::oxigraph::model::{NamedNode, NamedOrBlankNode, Term};
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::resolve::normalize;
use invariant_semantic::rules::label_of;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

pub const WIKIDATA: &str = "wikidata";
const CC0: &str = "https://creativecommons.org/publicdomain/zero/1.0/";

/// What a person needs to know before they use it.
#[derive(Clone, Debug, Serialize)]
pub struct About {
    pub id: String,
    pub title: String,
    pub description: String,
    /// The host that would get names. Nothing leaves the server without one.
    pub host: Option<String>,
    /// How things are identified there.
    pub identifiers: String,
    pub licence: Option<String>,
    pub version: Option<String>,
    /// How many things it has, where that is known.
    pub entries: Option<usize>,
    /// Why it cannot be used now.
    pub refused: Option<String>,
    pub linked: usize,
    /// How many entries of dictionaries for values are: cities that a column only names.
    pub linked_values: usize,
    /// What it can be asked for.
    pub can: Vec<Can>,
    /// When it answered last, and what went wrong if it did not.
    pub last: Option<(String, Option<String>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Can {
    /// Things by their name, or by a number that both sides know.
    Names,
    Numbers,
    /// What is known about them, and their names in other languages.
    Facts,
    Languages,
    /// Its classes and properties, with what their values have to look like.
    Meanings,
}

#[async_trait]
pub trait KnowledgeProvider: Send + Sync {
    fn about(&self, app: &App) -> About;
    /// The identifier of a thing of this provider, by its address.
    fn id_of(&self, store: &Store, address: &str) -> Option<String>;
    /// Things with this name.
    async fn search(&self, app: &App, name: &str) -> Result<Vec<Candidate>>;
    /// What each entry of a list can mean, and which facts most of them have.
    async fn reconcile(&self, app: &App, plan: Plan) -> Result<Found>;
    /// What it says now about its things: these facts, and their names as `Len` or `Lde`.
    async fn read(&self, app: &App, ids: &[String], facts: &[String], languages: &[String]) -> Result<HashMap<String, Row>>;
    /// Its classes or properties with a name like this, the best first.
    async fn meanings(&self, _: &App, _: Is, _: &str) -> Result<Vec<Meaning>> {
        Ok(vec![])
    }
    /// One class or property of its vocabulary, by its address.
    async fn meaning(&self, _: &App, _: Is, _: &str) -> Result<Option<Meaning>> {
        Ok(None)
    }
    /// The graph its facts are kept in.
    fn graph(&self) -> String;
    fn licence(&self) -> Option<String>;
}

pub struct Wikidata;

#[async_trait]
impl KnowledgeProvider for Wikidata {
    fn about(&self, app: &App) -> About {
        let host = app.links.host();
        let (linked, linked_values) = app.linked_with(self);
        About {
            id: WIKIDATA.into(),
            title: "Wikidata".into(),
            description: "The public knowledge graph that everybody can edit".into(),
            refused: host.is_none().then(|| "It is switched off on this server.".into()),
            host,
            identifiers: "Q numbers".into(),
            licence: self.licence(),
            version: None,
            entries: None,
            linked,
            linked_values,
            can: vec![Can::Names, Can::Numbers, Can::Facts, Can::Languages, Can::Meanings],
            last: app.links.last.lock().clone(),
        }
    }
    fn id_of(&self, _: &Store, address: &str) -> Option<String> {
        wikidata_id(address)
    }
    async fn search(&self, app: &App, name: &str) -> Result<Vec<Candidate>> {
        app.links.search(name).await
    }
    async fn reconcile(&self, app: &App, plan: Plan) -> Result<Found> {
        app.search_links(plan).await
    }
    async fn read(&self, app: &App, ids: &[String], facts: &[String], languages: &[String]) -> Result<HashMap<String, Row>> {
        let mut rows = app.links.extend(ids, &facts.iter().cloned().chain(named_in(languages)).collect::<Vec<_>>()).await?;
        app.links.name_things(rows.values_mut().flat_map(|r| r.values_mut().flatten()).collect()).await?;
        Ok(rows)
    }
    async fn meanings(&self, app: &App, is: Is, words: &str) -> Result<Vec<Meaning>> {
        app.links.meanings_called(is, words, &app.languages()).await
    }
    async fn meaning(&self, app: &App, is: Is, iri: &str) -> Result<Option<Meaning>> {
        Ok(app.links.described(is, &[short(iri)]).await?.pop())
    }
    fn graph(&self) -> String {
        WIKIDATA.into()
    }
    fn licence(&self) -> Option<String> {
        Some(CC0.into())
    }
}

/// A list in the graph.
pub struct Listed {
    list: String,
}

impl Listed {
    /// Same names, whatever language or code they are written in. Two things of one name are a
    /// question for a person, and so are two that share no more than a code: the same short code
    /// means something else in the next list. The second says whether there is more.
    fn options(&self, app: &App, names: &[String]) -> (Vec<Candidate>, bool) {
        let index = app.resolver.get();
        let mut out: BTreeMap<String, Candidate> = BTreeMap::new();
        let mut named = false;
        for (n, name) in names.iter().enumerate() {
            let code = name.chars().count() < 4 || !name.chars().any(char::is_alphabetic);
            for e in index.named(&normalize(name)).filter(|e| e.schemes.contains(&self.list)) {
                named |= !code;
                out.entry(e.iri.clone()).or_insert_with(|| Candidate {
                    id: e.iri.clone(),
                    iri: e.iri.clone(),
                    label: e.label.clone(),
                    score: if n == 0 { 100.0 } else { 95.0 },
                    why: vec![if n == 0 { "Same name".to_string() } else { format!("Known as \"{name}\" too") }],
                    ..Default::default()
                });
            }
        }
        (out.into_values().collect(), named)
    }
}

#[async_trait]
impl KnowledgeProvider for Listed {
    fn about(&self, app: &App) -> About {
        let (linked, linked_values) = app.linked_with(self);
        let v = app.ks.read();
        let codes = v
            .store
            .pointing(skos::IN_SCHEME, &self.list)
            .next()
            .and_then(|q| match q.subject {
                NamedOrBlankNode::NamedNode(n) => v.store.text(n.as_str(), skos::NOTATION),
                _ => None,
            })
            .is_some();
        let text = |p: &str| {
            v.store.about(&self.list).into_iter().find(|q| q.predicate.as_str() == p).map(|q| match q.object {
                Term::NamedNode(n) => n.into_string(),
                Term::Literal(l) => l.value().to_string(),
                _ => String::new(),
            })
        };
        About {
            id: format!("list:{}", self.list),
            title: label_of(v.store, &self.list),
            description: "A vocabulary in your graph".into(),
            host: None,
            identifiers: if codes { "Codes".into() } else { "Addresses in your graph".into() },
            licence: text(dct::LICENSE.as_str()),
            version: ["http://www.w3.org/2002/07/owl#versionInfo", "http://purl.org/dc/terms/modified"].iter().find_map(|p| text(p)),
            entries: Some(v.store.pointing(skos::IN_SCHEME, &self.list).count()),
            refused: None,
            linked,
            linked_values,
            can: vec![Can::Names],
            last: None,
        }
    }
    fn id_of(&self, store: &Store, address: &str) -> Option<String> {
        store.iris(address, skos::IN_SCHEME).contains(&self.list).then(|| address.to_string())
    }
    async fn search(&self, app: &App, name: &str) -> Result<Vec<Candidate>> {
        Ok(self.options(app, &[name.to_string()]).0)
    }
    async fn reconcile(&self, app: &App, plan: Plan) -> Result<Found> {
        let index = app.resolver.get();
        let v = app.ks.read();
        let found: Vec<(String, String, Vec<Candidate>, bool)> = plan
            .names
            .iter()
            .chain(&plan.numbered)
            .map(|(entry, label)| {
                let mut names = vec![label.clone()];
                names.extend(index.entity(entry).into_iter().flat_map(|e| e.labels.iter().map(|l| l.0.clone())));
                names.extend(v.store.quads_for_pattern(Some(NamedNode::new_unchecked(entry).as_ref().into()), Some(skos::NOTATION), None, None).flatten().filter_map(|q| match q.object {
                    Term::Literal(l) => Some(l.value().to_string()),
                    _ => None,
                }));
                let (options, named) = self.options(app, &names);
                (entry.clone(), label.clone(), options, named)
            })
            .collect();
        // Some codes are the same in any two lists. Codes count where most of them are there.
        let codes = found.iter().filter(|f| !f.2.is_empty()).count() * 2 > found.len();
        let matches: Vec<Match> = found
            .into_iter()
            .map(|(entry, label, mut options, named)| {
                if !named && !codes {
                    options.clear()
                }
                for c in &mut options {
                    let said = c.iri.clone();
                    let facts: HashMap<&str, Vec<Fact>> =
                        plan.own.iter().map(|o| (o.id.as_str(), v.store.objects(&said, NamedNode::new_unchecked(&o.id).as_ref()).filter_map(|t| Fact::published(&t, v.store)).collect())).collect();
                    weigh(&plan.own, &entry, c, &|p| facts.get(p).map(Vec::as_slice).unwrap_or_default());
                }
                let state = match options.len() {
                    0 => State::None,
                    1 if named || options[0].label == label => State::Sure,
                    _ => State::Choose,
                };
                let (state, options) = settle(state, options);
                Match { entry, label, state, options }
            })
            .collect();
        Ok(Found::new(matches.iter().any(|m| !m.options.is_empty()).then(|| (self.list.clone(), label_of(v.store, &self.list))), matches, vec![], vec![]))
    }
    async fn read(&self, _: &App, _: &[String], _: &[String], _: &[String]) -> Result<HashMap<String, Row>> {
        bail!("it is a part of your graph, so there is nothing to read again")
    }
    fn graph(&self) -> String {
        "links".into()
    }
    fn licence(&self) -> Option<String> {
        None
    }
}

/// A SPARQL endpoint that somebody connected.
pub struct Endpoint {
    config: SourceConfig,
}

const NAMES: [&str; 5] = [
    "<http://www.w3.org/2000/01/rdf-schema#label>",
    "<http://www.w3.org/2004/02/skos/core#prefLabel>",
    "<http://www.w3.org/2004/02/skos/core#altLabel>",
    "<http://xmlns.com/foaf/0.1/name>",
    "<http://schema.org/name>",
];

impl Endpoint {
    fn url(&self) -> &str {
        self.config.settings.get("endpoint").map(String::as_str).unwrap_or_default()
    }

    /// The names are compared as they are written, which every store finds by its index.
    async fn named(&self, names: &[String], languages: &[String]) -> Result<HashMap<String, Vec<String>>> {
        let source = RdfEndpointSource::new(self.config.clone())?;
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for some in names.chunks(40) {
            let text = |n: &str| format!("\"{}\"", n.replace('\\', "\\\\").replace('"', "\\\"").replace(['\n', '\r'], " "));
            let values: String = some.iter().flat_map(|n| std::iter::once(text(n)).chain(languages.iter().map(|l| format!("{}@{l}", text(n)))).collect::<Vec<_>>()).collect::<Vec<_>>().join(" ");
            let (_, rows) = source
                .select(&format!("SELECT DISTINCT ?item (STR(?name) AS ?n) WHERE {{ VALUES ?name {{ {values} }} VALUES ?p {{ {} }} ?item ?p ?name . FILTER(isIRI(?item)) }}", NAMES.join(" ")))
                .await?;
            for r in rows {
                if let [Some(item), Some(name)] = &r[..] {
                    let all = out.entry(name.clone()).or_default();
                    if address(item) && all.len() < 8 && !all.contains(item) {
                        all.push(item.clone())
                    }
                }
            }
        }
        Ok(out)
    }

    /// The things that have one of these values for a property, by the value.
    async fn with_value(&self, property: &str, values: &[String]) -> Result<HashMap<String, Vec<String>>> {
        let source = RdfEndpointSource::new(self.config.clone())?;
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        if !address(property) {
            return Ok(out);
        }
        for some in values.chunks(80) {
            let list: String = some
                .iter()
                .flat_map(|v| {
                    let text = format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"").replace(['\n', '\r'], " "));
                    let number = (!v.is_empty() && v.len() < 19 && v.bytes().all(|b| b.is_ascii_digit())).then(|| format!("({text} {})", v.parse::<u64>().unwrap_or_default()));
                    std::iter::once(format!("({text} {text})")).chain(number)
                })
                .collect::<Vec<_>>()
                .join(" ");
            for b in source.bindings(&format!("SELECT DISTINCT ?item ?v WHERE {{ VALUES (?v ?x) {{ {list} }} ?item <{property}> ?x . FILTER(isIRI(?item)) }}")).await? {
                if let (Some(item), Some(v)) = (b["item"]["value"].as_str(), b["v"]["value"].as_str())
                    && address(item)
                {
                    let all = out.entry(v.into()).or_default();
                    if all.len() < 8 {
                        all.push(item.into());
                    }
                }
            }
        }
        Ok(out)
    }

    /// What it says about these things: their names, their kinds and everything else.
    async fn said(&self, items: &[String], languages: &[String]) -> Result<HashMap<String, Said>> {
        let source = RdfEndpointSource::new(self.config.clone())?;
        let mut out: HashMap<String, Said> = HashMap::new();
        // A tag such as `de-AT` is German too.
        let wanted = languages
            .iter()
            .map(String::as_str)
            .chain(["en"])
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|l| format!("LANGMATCHES(LANG(?o), \"{l}\")"))
            .collect::<Vec<_>>()
            .join(" || ");
        for some in items.chunks(40) {
            let values = some.iter().map(|i| format!("<{i}>")).collect::<Vec<_>>().join(" ");
            for b in source.bindings(&format!("SELECT ?s ?p ?o WHERE {{ VALUES ?s {{ {values} }} ?s ?p ?o . FILTER(isIRI(?o) || LANG(?o) = \"\" || {wanted}) }}")).await? {
                if let (Some(s), Some(p), Some(f)) = (b["s"]["value"].as_str(), b["p"]["value"].as_str(), read(&b["o"])) {
                    let said = out.entry(s.into()).or_default();
                    // The same text in several languages is one name in each, and no fact.
                    if let (Some(l), Fact::Text(n)) = (b["o"]["xml:lang"].as_str(), &f)
                        && NAMES.iter().any(|x| x.trim_matches(['<', '>']) == p)
                    {
                        said.names.entry(l.to_lowercase()).or_insert_with(|| n.clone());
                    }
                    if address(p) {
                        said.facts.push((p.into(), f))
                    }
                }
            }
        }
        Ok(out)
    }

    /// Its classes and properties. All of them are read, so it never gets to know which one
    /// somebody looks for, and comparing happens here.
    async fn vocabulary(&self, app: &App) -> Result<Arc<Store>> {
        let key = format!("{} {}", self.config.id, self.url());
        if let Some(r) = app.links.vocabularies.lock().get(&key).filter(|r| r.at.elapsed() < alignment::FRESH) {
            return Ok(r.store.clone());
        }
        let source = RdfEndpointSource::new(self.config.clone())?;
        let mut rows = source.bindings(&alignment::vocabulary_query()).await?;
        if rows.is_empty() {
            // It uses classes and properties without declaring any.
            for (query, kind) in [("SELECT DISTINCT ?s WHERE { ?x a ?s }", rdfs::CLASS), ("SELECT DISTINCT ?s WHERE { ?x ?s ?y }", invariant_semantic::ontology::RDF_PROPERTY)] {
                rows.extend(
                    source
                        .bindings(query)
                        .await?
                        .into_iter()
                        .map(|r| serde_json::json!({"s": r["s"], "p": {"type": "uri", "value": rdf::TYPE.as_str()}, "o": {"type": "uri", "value": kind.as_str()}})),
                );
            }
            let used: HashSet<String> = rows.iter().filter_map(|r| r["s"]["value"].as_str().filter(|s| address(s)).map(String::from)).collect();
            rows.extend(
                self.labels(&used)
                    .await?
                    .into_iter()
                    .map(|(s, l)| serde_json::json!({"s": {"type": "uri", "value": s}, "p": {"type": "uri", "value": rdfs::LABEL.as_str()}, "o": {"type": "literal", "value": l}})),
            );
        }
        // Not every endpoint has shapes, and some refuse a query they do not know.
        rows.extend(source.bindings(alignment::SHAPES).await.unwrap_or_default());
        let store = Arc::new(alignment::as_store(&rows)?);
        app.links.vocabularies.lock().insert(key, alignment::Read { at: std::time::Instant::now(), store: store.clone() });
        Ok(store)
    }

    async fn labels(&self, of: &HashSet<String>) -> Result<HashMap<String, String>> {
        let source = RdfEndpointSource::new(self.config.clone())?;
        let mut out: HashMap<String, (bool, String)> = HashMap::new();
        for some in of.iter().cloned().collect::<Vec<_>>().chunks(80) {
            let values = some.iter().map(|i| format!("<{i}>")).collect::<Vec<_>>().join(" ");
            for b in source.bindings(&format!("SELECT ?s ?n WHERE {{ VALUES ?s {{ {values} }} VALUES ?p {{ {} }} ?s ?p ?n }}", NAMES[..2].join(" "))).await? {
                let (Some(s), Some(n)) = (b["s"]["value"].as_str(), b["n"]["value"].as_str()) else { continue };
                let english = b["n"]["xml:lang"].as_str().is_none_or(|l| l == "en");
                if out.get(s).is_none_or(|(was, _)| english && !was) {
                    out.insert(s.into(), (english, n.into()));
                }
            }
        }
        Ok(out.into_iter().map(|(k, v)| (k, v.1)).collect())
    }
}

/// What an endpoint says about a thing.
#[derive(Default)]
struct Said {
    facts: Vec<(String, Fact)>,
    names: BTreeMap<String, String>,
}

/// The graph that holds what a provider said, with the statements that describe it.
pub(crate) fn provider_graph(app: &App, id: &str) -> (String, invariant_semantic::store::Changeset) {
    let iris = &app.ks.iris;
    match app.provider(id) {
        Ok(p) if id != WIKIDATA => {
            let (g, title) = (p.graph(), p.about(app).title);
            let about = invariant_semantic::reference::graph_description(iris, invariant_core::vocab::Layer::Entities, &g, "shared", &format!("Facts from {title}"));
            (g, about)
        }
        _ => (WIKIDATA.into(), invariant_semantic::reference::wikidata_graph(iris)),
    }
}

/// `P1082` for its address, and any other address as it is.
pub(crate) fn short(id: &str) -> String {
    [crate::linking::DIRECT, invariant_core::vocab::WD].iter().find_map(|p| id.strip_prefix(p)).unwrap_or(id).to_string()
}

/// What says how a thing is described rather than something about it.
fn structural(p: &str) -> bool {
    p == rdf::TYPE.as_str() || p == rdfs::LABEL.as_str() || p == rdfs::COMMENT.as_str() || p.contains("/skos/core#") || p.contains("owl#") || p.contains("foaf/0.1/") || p.ends_with("schema.org/name")
}

fn address(s: &str) -> bool {
    s.starts_with("http") && s.len() < 500 && NamedNode::new(s).is_ok()
}

fn read(v: &Value) -> Option<Fact> {
    let s = v["value"].as_str()?.trim();
    if v["type"] == "uri" {
        return address(s).then(|| Fact::Item { id: s.into(), label: last(s) });
    }
    match v["datatype"].as_str().unwrap_or_default().rsplit('#').next()? {
        "integer" | "decimal" | "double" | "float" | "int" | "long" | "nonNegativeInteger" => s.parse().ok().map(Fact::Number),
        "date" | "dateTime" => s.get(..10).map(|d| Fact::Date(d.into())),
        "gYear" => Some(Fact::Date(s.into())),
        "wktLiteral" => {
            let (long, lat) = s.split_once('(')?.1.trim_end_matches(')').split_once(' ')?;
            Some(Fact::Point(lat.parse().ok()?, long.parse().ok()?))
        }
        _ => (!s.is_empty() && s.len() <= 200).then(|| Fact::Text(s.into())),
    }
}

/// `capital city` for `…/ontology#capitalCity`.
pub(crate) fn last(iri: &str) -> String {
    let l = iri.trim_end_matches(['/', '#']).rsplit(['/', '#']).next().unwrap_or(iri);
    let l = invariant_core::vocab::dec(l);
    let w = invariant_semantic::things::words(&l);
    if w.is_empty() { l } else { w.join(" ") }
}

#[async_trait]
impl KnowledgeProvider for Endpoint {
    fn about(&self, app: &App) -> About {
        let (linked, linked_values) = app.linked_with(self);
        About {
            id: format!("source:{}", self.config.id),
            title: self.config.title.clone(),
            description: "A SPARQL endpoint you connected".into(),
            host: reqwest::Url::parse(self.url()).ok().and_then(|u| u.host_str().map(String::from)),
            identifiers: "Addresses of the endpoint".into(),
            licence: self.licence(),
            version: None,
            entries: None,
            linked,
            linked_values,
            refused: app.engine.source(&self.config.id).is_none().then(|| "It is not connected.".into()),
            can: vec![Can::Names, Can::Numbers, Can::Facts, Can::Languages, Can::Meanings],
            last: None,
        }
    }
    fn id_of(&self, store: &Store, address: &str) -> Option<String> {
        // Its things can have any address. Those that were linked are described in its graph.
        let graph = format!("/graph/entities/{}>", self.graph());
        store.about(address).iter().any(|q| q.graph_name.to_string().ends_with(&graph)).then(|| address.to_string())
    }
    async fn search(&self, app: &App, name: &str) -> Result<Vec<Candidate>> {
        Ok(self
            .named(&[name.to_string()], &app.languages())
            .await?
            .into_values()
            .flatten()
            .map(|iri| Candidate { id: iri.clone(), label: name.into(), iri, score: 100.0, ..Default::default() })
            .collect())
    }
    async fn reconcile(&self, app: &App, plan: Plan) -> Result<Found> {
        let step = |text: &str, total: usize| {
            app.links.update(&plan.list, |j| {
                j.step = text.into();
                j.done = 0;
                j.total = total
            })
        };
        step("Looking for each name", plan.names.len());
        let texts: Vec<String> = plan.names.iter().map(|n| n.1.clone()).collect();
        let mut found = self.named(&texts, &plan.languages).await?;
        // A number that both sides know says which thing it is, whatever the names are.
        let mut numbered: HashMap<&str, (Vec<String>, String)> = HashMap::new();
        for i in &plan.identifiers {
            let longest = i.longest();
            let by_value = self.with_value(&i.id, &i.values.values().flatten().flat_map(|v| i.written(v, longest)).collect::<Vec<_>>()).await?;
            for (entry, values) in &i.values {
                let items: std::collections::BTreeSet<String> = values.iter().flat_map(|v| i.written(v, longest)).filter_map(|v| by_value.get(&v)).flatten().cloned().collect();
                if !items.is_empty() {
                    numbered.entry(entry).or_insert_with(|| (items.into_iter().collect(), format!("{} is {} there too", i.title, values.join(", "))));
                }
            }
        }
        let alone: HashSet<&str> = plan.numbered.iter().map(|n| n.0.as_str()).collect();
        for (entry, label) in plan.names.iter().chain(&plan.numbered) {
            if let Some((items, _)) = numbered.get(entry.as_str()) {
                let all = found.entry(label.clone()).or_default();
                items.iter().for_each(|i| {
                    if !all.contains(i) {
                        all.push(i.clone())
                    }
                });
            }
        }
        let items: Vec<String> = found.values().flatten().chain(plan.known.iter().map(|k| &k.2)).cloned().collect::<HashSet<_>>().into_iter().collect();
        step("Reading what is known about them", items.len());
        let said = self.said(&items, &plan.languages).await?;
        // The kind most names have in common: of two things of one name the one that is of it.
        let kind_of = |i: &String| {
            said.get(i)
                .into_iter()
                .flat_map(|s| &s.facts)
                .filter(|(p, _)| p == rdf::TYPE.as_str())
                .filter_map(|(_, f)| if let Fact::Item { id, .. } = f { Some(id.clone()) } else { None })
                .collect::<HashSet<String>>()
        };
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        let linked: Vec<Vec<String>> = plan.known.iter().map(|k| vec![k.2.clone()]).collect();
        for options in found.values().chain(&linked) {
            options
                .iter()
                .flat_map(kind_of)
                .collect::<HashSet<_>>()
                .into_iter()
                .filter(|k| !k.ends_with("#Thing") && !k.ends_with("#NamedIndividual") && !k.ends_with("#Concept"))
                .for_each(|k| *kinds.entry(k).or_default() += 1);
        }
        let kind =
            plan.class.as_ref().map(|c| c.0.clone()).or_else(|| kinds.into_iter().filter(|(_, n)| n * 2 >= found.len() + linked.len()).max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0))).map(|k| k.0));
        let about = |i: &str, label: &str, why: &str| {
            let mut c = Candidate { id: i.into(), iri: i.into(), label: label.into(), score: 100.0, why: vec![why.into()], ..Default::default() };
            if let Some(s) = said.get(i) {
                for (p, f) in s.facts.iter().filter(|(p, _)| !structural(p)) {
                    c.facts.entry(p.clone()).or_default().push(f.clone());
                }
                c.names = s.names.iter().filter(|(l, _)| plan.languages.iter().any(|w| *l == w || l.starts_with(&format!("{w}-")))).map(|(l, n)| (l.clone(), n.clone())).collect();
            }
            c
        };
        let mut matches: Vec<Match> = plan
            .names
            .iter()
            .chain(&plan.numbered)
            .map(|(entry, label)| {
                let mut options: Vec<Candidate> = found.get(label).into_iter().flatten().map(|i| about(i, label, "Same name")).collect();
                if let Some(k) = &kind
                    && options.iter().any(|c| kind_of(&c.id).contains(k))
                {
                    options.retain(|c| kind_of(&c.id).contains(k));
                }
                match numbered.get(entry.as_str()) {
                    Some((items, why)) => {
                        options.retain(|c| items.contains(&c.id));
                        options.iter_mut().for_each(|c| {
                            c.agrees = Some(true);
                            c.why = vec![why.clone()];
                        });
                    }
                    // Found by the name of another entry's number.
                    None => options.retain(|c| c.label == *label && !alone.contains(entry.as_str())),
                }
                for c in &mut options {
                    let said = c.facts.clone();
                    weigh(&plan.own, entry, c, &|p| said.get(p).map(Vec::as_slice).unwrap_or_default());
                }
                let state = match options.len() {
                    0 => State::None,
                    1 => State::Sure,
                    _ => State::Choose,
                };
                let (state, options) = settle(state, options);
                Match { entry: entry.clone(), label: label.clone(), state, options }
            })
            .collect();
        matches.extend(plan.known.iter().map(|(entry, label, i)| Match {
            entry: entry.clone(),
            label: label.clone(),
            state: State::Linked,
            options: vec![Candidate { why: vec![], ..about(i, label, "") }],
        }));
        step("Reading the names of what they have", 1);
        let mut unnamed: HashSet<String> = matches
            .iter()
            .flat_map(|m| &m.options)
            .flat_map(|c| c.facts.keys().cloned().chain(c.facts.values().flatten().filter_map(|f| if let Fact::Item { id, .. } = f { Some(id.clone()) } else { None })))
            .take(2_000)
            .collect();
        unnamed.extend(kind.clone());
        let names = self.labels(&unnamed).await?;
        let named = |i: &str| names.get(i).cloned().unwrap_or_else(|| last(i));
        let mut facts = useful(&matches, &named);
        let notes = crate::linking::wanted_too(&mut facts, &matches, &plan.mapped, &named);
        for c in matches.iter_mut().flat_map(|m| m.options.iter_mut()) {
            c.facts.retain(|p, _| facts.iter().any(|f| f.id == *p));
            for f in c.facts.values_mut().flatten() {
                if let Fact::Item { id, label } = f {
                    *label = named(id)
                }
            }
        }
        Ok(Found::new(
            kind.map(|k| {
                let l = named(&k);
                (k, l)
            }),
            matches,
            facts,
            notes,
        ))
    }
    async fn read(&self, _: &App, ids: &[String], facts: &[String], languages: &[String]) -> Result<HashMap<String, Row>> {
        let mut rows: HashMap<String, Row> = HashMap::new();
        for (item, said) in self.said(ids, languages).await? {
            let row = rows.entry(item).or_default();
            for (p, f) in said.facts.into_iter().filter(|(p, _)| facts.contains(p)) {
                row.entry(p).or_default().push(f);
            }
            for (l, n) in said.names {
                row.entry(format!("L{l}")).or_default().push(Fact::Text(n));
            }
        }
        let things: HashSet<String> = rows.values().flat_map(|r| r.values().flatten()).filter_map(|f| if let Fact::Item { id, .. } = f { Some(id.clone()) } else { None }).collect();
        let names = self.labels(&things).await?;
        for f in rows.values_mut().flat_map(|r| r.values_mut().flatten()) {
            if let Fact::Item { id, label } = f
                && let Some(n) = names.get(id)
            {
                *label = n.clone();
            }
        }
        Ok(rows)
    }
    async fn meanings(&self, app: &App, is: Is, words: &str) -> Result<Vec<Meaning>> {
        Ok(alignment::called(&*self.vocabulary(app).await?, is, words, &|_| true).into_iter().map(|m| Meaning { provider: format!("source:{}", self.config.id), ..m.0 }).collect())
    }
    async fn meaning(&self, app: &App, is: Is, iri: &str) -> Result<Option<Meaning>> {
        Ok(alignment::described_in(&*self.vocabulary(app).await?, is, iri).map(|m| Meaning { provider: format!("source:{}", self.config.id), ..m }))
    }
    fn graph(&self) -> String {
        format!("external-{}", self.config.id)
    }
    fn licence(&self) -> Option<String> {
        self.config.settings.get("licence").cloned()
    }
}

impl App {
    /// The provider with this name. Without one, Wikidata is meant.
    pub fn provider(&self, id: &str) -> Result<Arc<dyn KnowledgeProvider>> {
        if id.is_empty() || id == WIKIDATA {
            return Ok(Arc::new(Wikidata));
        }
        if let Some(list) = id.strip_prefix("list:") {
            if !self.entity_sets().iter().any(|s| s.iri == list) {
                bail!("there is no such vocabulary");
            }
            return Ok(Arc::new(Listed { list: list.into() }));
        }
        let source = id.strip_prefix("source:").unwrap_or(id);
        let config = self.source_configs().into_iter().find(|c| c.id == source && c.kind == SourceKind::RdfEndpoint).ok_or_else(|| anyhow!("there is no provider \"{id}\""))?;
        Ok(Arc::new(Endpoint { config }))
    }

    /// Everything that can say more about the organisation's things: vocabularies that are in the
    /// graph and that no column uses, the endpoints that are connected, and Wikidata.
    pub fn providers(&self) -> Vec<About> {
        // Of its own things nobody else knows more: those that tables list, and values of a column.
        let own: HashSet<String> = self.entity_types().into_iter().map(|t| t.list).collect();
        let published = |list: &str| self.ks.read().store.iri(list, dct::SOURCE).is_some();
        let lists = self.entity_sets().into_iter().filter(|s| s.values > 0 && !own.contains(&s.iri) && (s.columns.is_empty() || published(&s.iri))).map(|s| s.iri);
        let mut out: Vec<Arc<dyn KnowledgeProvider>> = vec![Arc::new(Wikidata)];
        out.extend(lists.map(|list| Arc::new(Listed { list }) as Arc<dyn KnowledgeProvider>));
        out.extend(self.source_configs().into_iter().filter(|c| c.kind == SourceKind::RdfEndpoint).map(|config| Arc::new(Endpoint { config }) as Arc<dyn KnowledgeProvider>));
        out.iter().map(|p| p.about(self)).collect()
    }

    /// How many entries are linked to things of a provider.
    /// Entities, and entries of other dictionaries.
    pub(crate) fn linked_with(&self, p: &dyn KnowledgeProvider) -> (usize, usize) {
        let mut seen: HashSet<String> = HashSet::new();
        let v = self.ks.read();
        for q in v.store.quads_for_pattern(None, Some(skos::EXACT_MATCH), None, None).flatten() {
            let (NamedOrBlankNode::NamedNode(e), Term::NamedNode(t)) = (&q.subject, &q.object) else { continue };
            if p.id_of(v.store, t.as_str()).is_some() && v.store.iri(e.as_str(), skos::IN_SCHEME).is_some() {
                seen.insert(e.as_str().to_string());
            }
        }
        drop(v);
        let entities = self.are_entities(&seen);
        (entities, seen.len() - entities)
    }
}
