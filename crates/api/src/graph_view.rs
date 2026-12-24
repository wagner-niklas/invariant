//! Node/edge projection of the published dataset for the GPU stacked and network views.
//!
//! Four planes, bottom to top: Sources, Data, Entities, Concepts. Tables, views, columns and
//! documents are Data; other nodes sit on the plane of the named graph that types them. Mappings are not nodes: a field value ("DE" in
//! ship_to_country) becomes part of a labelled link from the column to the entity it denotes.
//! External references (Wikidata, GeoNames, DBpedia) travel with their entity as `links`.
//! Rules are an overlay: each rule lists the nodes it applies to.
//!
//! The projection is read from the store once per revision. What is drawn stays small whatever
//! it holds: columns fold into their table and entries into their dictionary, then everything
//! into one node per domain and plane, until it fits. Each folded node can be opened.

use invariant_core::vocab::{Iris, Layer, csvw, dct, inv, prov, rdf, rdfs, rr, sh, skos};
use invariant_engine::app::App;
use invariant_semantic::mapping;
use invariant_semantic::ontology::{Role, role_of_type};
use invariant_semantic::oxigraph::model::*;
use invariant_semantic::oxigraph::store::Store;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Up to this many nodes everything is drawn; up to `FOLDED` with columns and entries folded.
const EVERYTHING: usize = 400;
const FOLDED: usize = 600;
/// The most that is drawn when somebody asks for more detail than fits.
const CHOSEN: usize = 2000;
/// The neighbourhood of one node.
const AROUND: usize = 250;
/// How much comes out of a node that is opened. Opened again, it gives the next ones.
const OPENED: usize = 40;
/// A node with more links than this is not looked through: nearly everything is near it.
const HUB: usize = 60;

#[derive(schemars::JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Detail {
    Everything,
    Tables,
    Domains,
}

impl Detail {
    fn slug(self) -> &'static str {
        match self {
            Detail::Everything => "everything",
            Detail::Tables => "tables",
            Detail::Domains => "domains",
        }
    }
}

struct Node {
    layer: usize,
    kind: String,
    roles: BTreeSet<Role>,
    label: Option<(u8, String)>,
    domain: Option<String>,
    graph: String,
    links: Vec<(String, String)>,
}

fn local(iri: &str) -> String {
    let t = iri.trim_end_matches('/');
    let seg = t.rsplit(['/', '#']).next().unwrap_or(t);
    invariant_core::vocab::dec(seg)
}

pub fn graph_layer(iris: &Iris, g: &str) -> Option<(Layer, String)> {
    let rest = g.strip_prefix(&format!("{}graph/", iris.base))?;
    let mut it = rest.splitn(2, '/');
    let l = Layer::from_slug(it.next()?)?;
    Some((l, it.next().unwrap_or("").to_string()))
}

const SKIP_TYPES: &[&str] = &[
    "https://w3id.org/invariant/ns#MappingAssertion",
    "https://w3id.org/invariant/ns#LinkAssertion",
    "https://w3id.org/invariant/ns#NamedGraph",
    "https://w3id.org/invariant/ns#FieldValue",
    "https://w3id.org/invariant/ns#Rule",
    "https://w3id.org/invariant/ns#Domain",
    "http://www.w3.org/ns/shacl#NodeShape",
    "http://www.w3.org/ns/shacl#PropertyShape",
    "http://www.w3.org/ns/prov#Agent",
    "http://www.w3.org/2002/07/owl#Ontology",
    "http://www.w3.org/ns/r2rml#TriplesMap",
];

const ASSETS: [NamedNodeRef; 5] = [csvw::TABLE, csvw::COLUMN, rr::R2RML_VIEW, inv::VIEW_COLUMN, inv::DOCUMENT];

const EXT_PREDS: [(&str, &str); 3] =
    [("http://www.w3.org/2004/02/skos/core#exactMatch", "exactMatch"), ("http://www.w3.org/2004/02/skos/core#closeMatch", "closeMatch"), ("http://www.w3.org/2002/07/owl#sameAs", "sameAs")];

fn lit_of(store: &Store, s: &str, p: NamedNodeRef) -> Option<String> {
    let n = NamedNode::new_unchecked(s);
    let mut best: Option<(u8, String)> = None;
    for q in store.quads_for_pattern(Some(n.as_ref().into()), Some(p), None, None).flatten() {
        if let Term::Literal(l) = q.object {
            let r = match l.language() {
                Some("en") | None => 0,
                _ => 1,
            };
            if best.as_ref().map(|(b, _)| r < *b).unwrap_or(true) {
                best = Some((r, l.value().to_string()));
            }
        }
    }
    best.map(|b| b.1)
}

/// One node as it is drawn.
struct Drawn {
    id: String,
    label: String,
    layer: usize,
    kind: String,
    roles: BTreeSet<Role>,
    domain: Option<String>,
    /// Other domains that include it, or the table of a column.
    also: Vec<String>,
    graph: String,
    links: Vec<Value>,
    /// The table of a column or the dictionary of an entry.
    parent: Option<usize>,
    /// How many columns or entries fold into it.
    holds: usize,
}

/// The links between the nodes of one level.
struct Links {
    edges: Vec<(usize, usize, String)>,
    near: Vec<Vec<usize>>,
}

impl Links {
    fn new(n: usize, edges: Vec<(usize, usize, String)>) -> Links {
        let mut near = vec![vec![]; n];
        for (a, b, _) in &edges {
            near[*a].push(*b);
            near[*b].push(*a);
        }
        for list in &mut near {
            list.sort_unstable();
            list.dedup();
        }
        Links { edges, near }
    }
}

struct Rule {
    iri: String,
    title: String,
    severity: String,
    targets: Vec<usize>,
}

/// The whole published graph as nodes and links.
pub struct Projection {
    revision: u64,
    nodes: Vec<Drawn>,
    index: HashMap<String, usize>,
    /// Entities that nothing uses are counted, not drawn.
    shown: Vec<bool>,
    all: Links,
    folded: Links,
    rules: Vec<Rule>,
    unused: usize,
}

/// `domains` places tables, which are described with their source rather than their domain.
pub fn project(store: &Store, iris: &Iris, domains: &HashMap<String, String>, revision: u64) -> Projection {
    let mut included: HashMap<String, Vec<String>> = HashMap::new();
    let domain_prefix = format!("{}domain/", iris.base);
    for q in store.quads_for_pattern(None, Some(dct::HAS_PART), None, None).flatten() {
        if let (NamedOrBlankNode::NamedNode(d), Term::NamedNode(item)) = (&q.subject, &q.object)
            && let Some(slug) = d.as_str().strip_prefix(&domain_prefix)
        {
            included.entry(item.as_str().to_string()).or_default().push(invariant_core::vocab::dec(slug));
        }
    }
    // Graph metadata: business domain of each named graph.
    let mut gdomain: HashMap<String, String> = HashMap::new();
    for q in store.quads_for_pattern(None, Some(inv::DOMAIN), None, None).flatten() {
        if let (NamedOrBlankNode::NamedNode(s), Term::Literal(l)) = (&q.subject, &q.object) {
            gdomain.insert(s.as_str().to_string(), l.value().to_string());
        }
    }
    let mut nodes: HashMap<String, Node> = HashMap::new();
    let mut skip: HashSet<String> = HashSet::new();
    for q in store.quads_for_pattern(None, Some(rdf::TYPE), None, None).flatten() {
        let GraphName::NamedNode(g) = &q.graph_name else { continue };
        let Some((layer, _)) = graph_layer(iris, g.as_str()) else { continue };
        let NamedOrBlankNode::NamedNode(s) = &q.subject else { continue };
        let Term::NamedNode(t) = &q.object else { continue };
        if SKIP_TYPES.contains(&t.as_str()) {
            skip.insert(s.as_str().to_string());
            continue;
        }
        // Only local resources on the four planes; external references ride on their entity.
        let asset = ASSETS.iter().any(|c| c.as_str() == t.as_str());
        if !(layer.is_plane() || asset) || !iris.is_local(s.as_str()) {
            continue;
        }
        let layer = if asset { Layer::Data } else { layer };
        let e = nodes.entry(s.as_str().to_string()).or_insert_with(|| Node {
            layer: layer.index(),
            kind: local(t.as_str()),
            roles: BTreeSet::new(),
            label: None,
            domain: gdomain.get(g.as_str()).cloned(),
            graph: g.as_str().to_string(),
            links: vec![],
        });
        if let Some(role) = role_of_type(t.as_ref()) {
            e.roles.insert(role);
        }
        // A table is also a dcat:Dataset; it is shown as the table, whichever type is read first.
        if asset {
            e.layer = Layer::Data.index();
            e.kind = local(t.as_str());
            continue;
        }
        if ASSETS.iter().any(|c| local(c.as_str()) == e.kind) {
            continue;
        }
        // Typed on several planes: the lowest wins, except entities, which stay with their
        // code list even when a concept graph also mentions them.
        if layer.index() < e.layer && e.layer != Layer::Entities.index() {
            e.layer = layer.index();
            e.kind = local(t.as_str());
        }
    }
    for s in &skip {
        nodes.remove(s);
    }
    // Every concept page is in the glossary: a link from each says nothing.
    nodes.remove(iris.concept_scheme().as_str());
    // Labels, by preference.
    let prefs: [(NamedNodeRef, u8); 4] = [(skos::PREF_LABEL, 0), (rdfs::LABEL, 1), (dct::TITLE, 2), (skos::NOTATION, 3)];
    for (p, rank) in prefs {
        for q in store.quads_for_pattern(None, Some(p), None, None).flatten() {
            let (NamedOrBlankNode::NamedNode(s), Term::Literal(l)) = (&q.subject, &q.object) else { continue };
            if let Some(n) = nodes.get_mut(s.as_str()) {
                let lang_rank = match l.language() {
                    None | Some("en") => 0,
                    _ => 1,
                };
                let r = rank * 2 + lang_rank;
                if n.label.as_ref().map(|(x, _)| r < *x).unwrap_or(true) {
                    n.label = Some((r, l.value().to_string()));
                }
            }
        }
    }
    // Mappings fold into links: column --"DE", "Germany"--> entity.
    let mut fv_field: HashMap<String, String> = HashMap::new();
    let mut fv_value: HashMap<String, String> = HashMap::new();
    for q in store.quads_for_pattern(None, Some(inv::FIELD), None, None).flatten() {
        if let (NamedOrBlankNode::NamedNode(s), Term::NamedNode(o)) = (&q.subject, &q.object) {
            fv_field.insert(s.as_str().to_string(), o.as_str().to_string());
        }
    }
    for q in store.quads_for_pattern(None, Some(inv::VALUE), None, None).flatten() {
        if let (NamedOrBlankNode::NamedNode(s), Term::Literal(l)) = (&q.subject, &q.object) {
            fv_value.insert(s.as_str().to_string(), l.value().to_string());
        }
    }
    let mut mapped: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for q in store.quads_for_pattern(None, Some(inv::DENOTES), None, None).flatten() {
        let (NamedOrBlankNode::NamedNode(s), Term::NamedNode(e)) = (&q.subject, &q.object) else { continue };
        if let (Some(f), Some(v)) = (fv_field.get(s.as_str()), fv_value.get(s.as_str())) {
            mapped.entry((f.clone(), e.as_str().to_string())).or_default().insert(v.clone());
        }
    }
    // Edges between nodes; external targets become links on their entity.
    let mut edges: Vec<(String, String, String)> = vec![];
    for q in store.quads_for_pattern(None, None, None, None).flatten() {
        let (NamedOrBlankNode::NamedNode(s), Term::NamedNode(o)) = (&q.subject, &q.object) else { continue };
        if !nodes.contains_key(s.as_str()) || s == o {
            continue;
        }
        let p = q.predicate.as_str();
        if p == rdf::TYPE.as_str() && !nodes.contains_key(o.as_str()) {
            continue;
        }
        if p == dct::LICENSE.as_str() || p == "http://www.w3.org/ns/prov#wasDerivedFrom" || p == prov::WAS_ATTRIBUTED_TO.as_str() {
            continue;
        }
        if let Some((_, rel)) = EXT_PREDS.iter().find(|(x, _)| *x == p)
            && !iris.is_local(o.as_str())
        {
            if let Some(n) = nodes.get_mut(s.as_str())
                && !n.links.iter().any(|(t, _)| t == o.as_str())
            {
                n.links.push((o.as_str().to_string(), rel.to_string()));
            }
            continue;
        }
        if !nodes.contains_key(o.as_str()) {
            continue;
        }
        edges.push((s.as_str().to_string(), o.as_str().to_string(), local(p)));
    }
    // Relationships and properties are held as R2RML; drawn as one link each.
    for e in mapping::edges(store) {
        edges.push((e.from, e.to, "references".to_string()));
    }
    for j in invariant_semantic::joins::list(store, iris, None) {
        edges.push((iris.table(&j.from).into_string(), iris.table(&j.to).into_string(), "references".to_string()));
    }
    for q in store.quads_for_pattern(None, Some(rr::PREDICATE), None, None).flatten().filter(mapping::assigns) {
        if let (NamedOrBlankNode::NamedNode(map), Term::NamedNode(p)) = (&q.subject, &q.object)
            && let Some(column) = mapping::column_of(map.as_str())
        {
            edges.push((column.to_string(), p.as_str().to_string(), "mapsTo".to_string()));
        }
    }
    for ((f, e), vals) in &mapped {
        if nodes.contains_key(f) && nodes.contains_key(e) {
            let mut v: Vec<String> = vals.iter().take(6).map(|x| format!("\u{201c}{x}\u{201d}")).collect();
            if vals.len() > 6 {
                v.push(format!("+{}", vals.len() - 6));
            }
            edges.push((f.clone(), e.clone(), format!("means: {}", v.join(", "))));
        }
    }
    edges.retain(|(s, o, _)| nodes.contains_key(s) && nodes.contains_key(o));

    let mut ids: Vec<&String> = nodes.keys().collect();
    ids.sort_by(|a, b| nodes[*a].layer.cmp(&nodes[*b].layer).then(a.cmp(b)));
    let index: HashMap<String, usize> = ids.iter().enumerate().map(|(i, k)| (k.to_string(), i)).collect();
    let mut seen = HashSet::new();
    let edges: Vec<(usize, usize, String)> = edges.into_iter().map(|(s, o, p)| (index[&s], index[&o], p)).filter(|e| seen.insert(e.clone())).collect();
    let mut drawn: Vec<Drawn> = ids
        .iter()
        .map(|k| {
            let n = &nodes[*k];
            Drawn {
                id: k.to_string(),
                label: n.label.as_ref().map(|(_, l)| l.clone()).unwrap_or_else(|| local(k)),
                layer: n.layer,
                kind: n.kind.clone(),
                roles: n.roles.clone(),
                domain: domains.get(*k).cloned().or_else(|| n.domain.clone()),
                also: included.get(*k).cloned().unwrap_or_default(),
                graph: n.graph.clone(),
                links: n.links.iter().map(|(t, rel)| json!({"target": t, "relation": rel, "label": lit_of(store, t, rdfs::LABEL).or_else(|| lit_of(store, t, skos::PREF_LABEL))})).collect(),
                parent: None,
                holds: 0,
            }
        })
        .collect();
    let within = [dct::IS_PART_OF, skos::IN_SCHEME].map(|p| local(p.as_str()));
    for (a, b, p) in &edges {
        // A list of business terms is not folded: concepts are what people look for.
        if within.contains(p) && drawn[*a].parent.is_none() && drawn[*a].layer == drawn[*b].layer && drawn[*a].layer != Layer::Concepts.index() {
            drawn[*a].parent = Some(*b);
            drawn[*b].holds += 1;
            if let Some(d) = domains.get(&drawn[*b].id) {
                drawn[*a].domain = Some(d.clone());
            }
            drawn[*a].also = drawn[*b].also.clone();
        }
    }
    let top = |i: usize| drawn[i].parent.unwrap_or(i);
    let mut seen = HashSet::new();
    let mut folded: Vec<(usize, usize, String)> = edges
        .iter()
        // Which value means which entry is said by the entry; the table reads the dictionary.
        .filter(|(_, _, p)| !p.starts_with("means: "))
        .map(|(a, b, p)| (top(*a), top(*b), p.clone()))
        .filter(|(a, b, _)| a != b)
        .filter(|e| seen.insert(e.clone()))
        .collect();
    // A list of entities is not a dictionary that its table reads: only its entries say where they
    // come from. Folded, the table holds the list.
    let mut linked: HashSet<(usize, usize)> = folded.iter().map(|(a, b, _)| (*a, *b)).collect();
    for (a, b, _) in edges.iter().filter(|(_, b, p)| p.starts_with("means: ") && drawn[*b].parent.is_some()) {
        let ends = (top(*a), top(*b));
        if linked.insert(ends) {
            folded.push((ends.0, ends.1, "holds".to_string()));
        }
    }
    let all = Links::new(drawn.len(), edges);
    let folded = Links::new(drawn.len(), folded);
    // Entities only when something on another plane uses them. A relation only when it relates: it
    // names a concept or class, or several tables carry it. A property also when one column holds it.
    let shown: Vec<bool> = drawn
        .iter()
        .enumerate()
        .map(|(i, n)| {
            if n.layer == Layer::Entities.index() {
                n.roles.contains(&Role::Entity) || [&all, &folded].iter().any(|l| l.near[i].iter().any(|x| drawn[*x].layer != n.layer))
            } else {
                let (relation, property) = (n.roles.contains(&Role::ObjectProperty), n.roles.contains(&Role::DatatypeProperty));
                !relation && !property
                    || all.near[i].iter().any(|x| drawn[*x].layer != Layer::Data.index() || property && drawn[*x].parent.is_some())
                    || folded.near[i].iter().collect::<HashSet<_>>().len() > 1
            }
        })
        .collect();
    let unused = shown.iter().filter(|s| !**s).count();

    let mut rules = vec![];
    for q in store.quads_for_pattern(None, Some(rdf::TYPE), Some(inv::RULE.into()), None).flatten() {
        let NamedOrBlankNode::NamedNode(r) = &q.subject else { continue };
        rules.push(Rule {
            iri: r.as_str().to_string(),
            title: lit_of(store, r.as_str(), dct::TITLE).unwrap_or_else(|| local(r.as_str())),
            severity: invariant_semantic::rules::severity_name(invariant_core::graph::Lookup::iri(store, r.as_str(), sh::SEVERITY).as_deref()).into(),
            targets: store
                .quads_for_pattern(Some(r.as_ref().into()), Some(inv::APPLIES_TO), None, None)
                .flatten()
                .filter_map(|t| if let Term::NamedNode(o) = &t.object { index.get(o.as_str()).copied() } else { None })
                .collect(),
        });
    }
    Projection { revision, nodes: drawn, index, shown, all, folded, rules, unused }
}

/// The projection of the current revision, shared by everybody who looks at it.
#[derive(Default)]
pub struct Cache(Mutex<Option<(BTreeMap<String, String>, Arc<Projection>)>>);

impl Cache {
    pub fn get(&self, app: &App) -> Arc<Projection> {
        let domains: BTreeMap<String, String> = app.table_domains().into_iter().map(|t| (t.iri, t.domain)).chain(app.views().into_iter().map(|v| (v.iri, v.domain))).collect();
        // Held while reading, so that several requests after a publish read it once.
        let mut last = self.0.lock();
        let v = app.ks.read();
        if let Some((known, p)) = last.as_ref()
            && p.revision == v.head
            && *known == domains
        {
            return p.clone();
        }
        let p = Arc::new(project(v.store, &app.ks.iris, &domains.iter().map(|(k, d)| (k.clone(), d.clone())).collect(), v.head));
        *last = Some((domains, p.clone()));
        p
    }
}

fn domain_of(n: &Drawn) -> &str {
    n.domain.as_deref().unwrap_or("shared")
}

fn in_domain(n: &Drawn, d: &str) -> bool {
    domain_of(n) == d || n.also.iter().any(|a| a == d)
}

impl Projection {
    fn links(&self, detail: Detail) -> &Links {
        if detail == Detail::Everything { &self.all } else { &self.folded }
    }

    /// Is this node drawn at this level of detail?
    fn drawn(&self, i: usize, detail: Detail) -> bool {
        self.shown[i] && (detail == Detail::Everything || self.nodes[i].parent.is_none())
    }

    /// A domain with what is linked directly to it, or everything.
    fn scope(&self, domain: Option<&str>, detail: Detail) -> Vec<usize> {
        let all = (0..self.nodes.len()).filter(|i| self.drawn(*i, detail));
        let Some(d) = domain else { return all.collect() };
        let seed: Vec<usize> = all.filter(|i| in_domain(&self.nodes[*i], d)).collect();
        let near = &self.links(detail).near;
        let out: BTreeSet<usize> = seed.iter().flat_map(|i| near[*i].iter()).chain(&seed).copied().filter(|i| self.drawn(*i, detail)).collect();
        out.into_iter().collect()
    }

    /// What is linked to a node, and what is linked to that, nearest first; and whether there is
    /// more than fits.
    fn around(&self, centre: usize, detail: Detail) -> (Vec<usize>, bool) {
        let near = &self.links(detail).near;
        let ranked = |i: usize| {
            let mut list: Vec<usize> = near[i].iter().copied().filter(|x| self.drawn(*x, detail)).collect();
            // The columns of a table and the entries of a list come after its other links.
            list.sort_by_key(|x| (self.nodes[*x].parent == Some(i), std::cmp::Reverse(near[*x].len()), *x));
            list
        };
        let first = ranked(centre);
        let mut seen: HashSet<usize> = HashSet::from([centre]);
        let mut out = vec![centre];
        let mut cut = false;
        let second = first.iter().filter(|i| near[**i].len() <= HUB).flat_map(|i| ranked(*i));
        for i in first.iter().copied().chain(second) {
            if seen.contains(&i) {
                continue;
            }
            if out.len() >= AROUND {
                cut = true;
                break;
            }
            seen.insert(i);
            out.push(i);
        }
        // Its own column with very many links says more folded: then the tables behind it are shown.
        // Hubs like a source or schema are near everything and say nothing about this node.
        cut |= first.iter().any(|i| self.nodes[*i].parent == Some(centre) && near[*i].len() > HUB);
        (out, cut)
    }

    /// What comes out of a node when it is opened: what it is linked to, then its columns or
    /// entries, the best connected first.
    fn behind(&self, i: usize, detail: Detail) -> Vec<usize> {
        let folded: &[usize] = if detail == Detail::Everything { &[] } else { &self.folded.near[i] };
        let found: BTreeSet<usize> = self.all.near[i].iter().copied().chain(folded.iter().copied().filter(|x| self.nodes[*x].parent.is_none())).filter(|x| *x != i && self.shown[*x]).collect();
        let mut list: Vec<usize> = found.into_iter().collect();
        list.sort_by_key(|x| (self.nodes[*x].parent == Some(i), std::cmp::Reverse(self.all.near[*x].len()), *x));
        list
    }

    /// Adds what is behind each opened node, in the order in which they were opened.
    fn open(&self, keep: &mut Vec<usize>, open: &[&str], detail: Detail) {
        let mut kept: HashSet<usize> = keep.iter().copied().collect();
        for i in open.iter().filter_map(|o| self.index.get(*o).copied()).filter(|i| self.shown[*i]) {
            let room = OPENED.min(CHOSEN.saturating_sub(kept.len()));
            let new: Vec<usize> = self.behind(i, detail).into_iter().filter(|x| !kept.contains(x)).take(room).collect();
            for x in std::iter::once(i).chain(new) {
                if kept.insert(x) {
                    keep.push(x);
                }
            }
        }
    }

    /// The links between what is drawn. Folded, a node that came out of another one adds its own
    /// links to those that were there; a column that is not drawn is meant by its table.
    fn between(&self, at: &HashMap<usize, usize>, detail: Detail) -> Vec<Value> {
        // A link of a schema folds into its catalog, which is folded itself: that one is not drawn.
        let whole = |i: &usize| detail == Detail::Everything || self.nodes[*i].parent.is_none();
        let mut edges: Vec<(usize, usize, String)> =
            self.links(detail).edges.iter().filter(|(a, b, _)| whole(a) && whole(b)).filter_map(|(a, b, p)| Some((*at.get(a)?, *at.get(b)?, p.clone()))).collect();
        if detail != Detail::Everything && at.keys().any(|i| self.nodes[*i].parent.is_some()) {
            let mut seen: HashSet<(usize, usize, String)> = edges.iter().cloned().collect();
            let inner = |i: usize| self.nodes[i].parent.is_some();
            let table = |i: usize, other: usize| {
                let n = &self.nodes[i];
                (n.layer == Layer::Data.index() && self.nodes[other].layer == n.layer && n.parent != self.nodes[other].parent).then_some(n.parent?)
            };
            for (a, b, p) in &self.all.edges {
                let ends = match (at.get(a), at.get(b)) {
                    (Some(x), Some(y)) if inner(*a) || inner(*b) => Some((*x, *y)),
                    (Some(x), None) if inner(*a) => table(*b, *a).and_then(|t| Some((*x, *at.get(&t)?))),
                    (None, Some(y)) if inner(*b) => table(*a, *b).and_then(|t| Some((*at.get(&t)?, *y))),
                    _ => None,
                };
                if let Some((x, y)) = ends.filter(|(x, y)| x != y)
                    && seen.insert((x, y, p.clone()))
                {
                    edges.push((x, y, p.clone()));
                }
            }
        }
        edges.into_iter().map(|e| json!(e)).collect()
    }

    /// `open`: nodes that somebody opened, each drawn with what is behind it.
    pub fn render(&self, domain: Option<&str>, focus: Option<&str>, wanted: Option<Detail>, open: &[&str]) -> Value {
        if let Some(f) = focus {
            let Some(&centre) = self.index.get(f) else { return self.draw(vec![], Detail::Everything, false, 0) };
            let whole = self.around(centre, Detail::Everything);
            // A crowded neighbourhood is folded, unless the middle itself would fold away.
            let fold = wanted == Some(Detail::Tables) || wanted.is_none() && whole.1;
            let (detail, (mut keep, cut)) = if fold && self.nodes[centre].parent.is_none() { (Detail::Tables, self.around(centre, Detail::Tables)) } else { (Detail::Everything, whole) };
            self.open(&mut keep, open, detail);
            return self.draw(keep, detail, cut, 0);
        }
        let full = self.scope(domain, Detail::Everything);
        let folded = self.scope(domain, Detail::Tables);
        let detail = wanted.unwrap_or(if full.len() <= EVERYTHING {
            Detail::Everything
        } else if folded.len() <= FOLDED || domain.is_some() {
            Detail::Tables
        } else {
            Detail::Domains
        });
        if detail == Detail::Domains {
            return self.groups(&folded);
        }
        let mut keep = if detail == Detail::Everything { full } else { folded };
        let total = keep.len();
        let most = if wanted.is_some() { CHOSEN } else { FOLDED };
        if total > most {
            let near = &self.links(detail).near;
            let other = |i: usize| domain.is_some_and(|d| !in_domain(&self.nodes[i], d));
            keep.sort_by_key(|i| (other(*i), std::cmp::Reverse(near[*i].len()), *i));
            keep.truncate(most);
        }
        self.open(&mut keep, open, detail);
        self.draw(keep, detail, total > most, total)
    }

    fn domains(&self) -> BTreeSet<&str> {
        self.nodes.iter().flat_map(|n| n.domain.iter().chain(&n.also)).map(String::as_str).filter(|d| !d.starts_with("source:") && *d != "shared").collect()
    }

    fn draw(&self, mut keep: Vec<usize>, detail: Detail, cut: bool, total: usize) -> Value {
        keep.sort_unstable();
        let at: HashMap<usize, usize> = keep.iter().enumerate().map(|(i, k)| (*k, i)).collect();
        let place = |i: usize| at.get(&i).or_else(|| if detail == Detail::Everything { None } else { at.get(&self.nodes[i].parent?) }).copied();
        let links = self.links(detail);
        let edges = self.between(&at, detail);
        let mut counts = [0usize; 4];
        let (rules, applying) = self.overlay(&place);
        let nodes: Vec<Value> = keep
            .iter()
            .enumerate()
            .map(|(i, k)| {
                let n = &self.nodes[*k];
                counts[n.layer.min(3)] += 1;
                json!({
                    "id": n.id, "label": n.label, "layer": n.layer, "kind": n.kind, "roles": n.roles, "domain": n.domain, "also": n.also, "graph": n.graph,
                    "degree": if n.parent.is_some() { self.all.near[*k].len() } else { links.near[*k].len() }, "links": n.links,
                    "more": self.behind(*k, detail).iter().filter(|x| !at.contains_key(x)).count(), "rules": applying.get(&i).copied().unwrap_or(0),
                    "holds": if detail == Detail::Everything { 0 } else { n.holds },
                })
            })
            .collect();
        self.reply(nodes, edges, counts, rules, detail, cut, total)
    }

    /// One node per domain and plane, with how much is in it.
    fn groups(&self, keep: &[usize]) -> Value {
        let mut members: BTreeMap<(usize, &str), usize> = BTreeMap::new();
        for i in keep {
            *members.entry((self.nodes[*i].layer, domain_of(&self.nodes[*i]))).or_default() += 1;
        }
        let at: HashMap<(usize, &str), usize> = members.keys().enumerate().map(|(i, k)| (*k, i)).collect();
        let kept: HashSet<usize> = keep.iter().copied().collect();
        let place = |i: usize| {
            let i = self.nodes[i].parent.unwrap_or(i);
            kept.contains(&i).then(|| at[&(self.nodes[i].layer, domain_of(&self.nodes[i]))])
        };
        let mut between: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        for (a, b, _) in &self.folded.edges {
            if let (Some(a), Some(b)) = (place(*a), place(*b))
                && a != b
            {
                *between.entry((a, b)).or_default() += 1;
            }
        }
        let mut degree = vec![0usize; at.len()];
        for (a, b) in between.keys() {
            degree[*a] += 1;
            degree[*b] += 1;
        }
        let edges = between.iter().map(|((a, b), n)| json!([a, b, if *n == 1 { "1 link".to_string() } else { format!("{n} links") }])).collect();
        let mut counts = [0usize; 4];
        let (rules, applying) = self.overlay(&place);
        let nodes = members
            .iter()
            .enumerate()
            .map(|(i, ((layer, domain), n))| {
                counts[(*layer).min(3)] += n;
                let label = domain.strip_prefix("source:").map(str::to_string).unwrap_or_else(|| invariant_semantic::semantics::title_case(&domain.replace('-', " ")));
                json!({
                    "id": format!("group:{layer}:{domain}"), "label": label, "layer": layer, "kind": "Group", "roles": [], "domain": domain, "graph": "",
                    "degree": degree[i], "links": [], "rules": applying.get(&i).copied().unwrap_or(0), "holds": n,
                })
            })
            .collect();
        self.reply(nodes, edges, counts, rules, Detail::Domains, false, keep.len())
    }

    fn overlay(&self, place: &dyn Fn(usize) -> Option<usize>) -> (Vec<Value>, HashMap<usize, usize>) {
        let mut applying: HashMap<usize, usize> = HashMap::new();
        let rules = self
            .rules
            .iter()
            .map(|r| {
                let targets: BTreeSet<usize> = r.targets.iter().filter_map(|t| place(*t)).collect();
                for t in &targets {
                    *applying.entry(*t).or_default() += 1;
                }
                json!({"iri": r.iri, "title": r.title, "severity": r.severity, "targets": targets})
            })
            .collect();
        (rules, applying)
    }

    fn reply(&self, nodes: Vec<Value>, edges: Vec<Value>, counts: [usize; 4], rules: Vec<Value>, detail: Detail, cut: bool, total: usize) -> Value {
        let layers: Vec<Value> = Layer::PLANES.iter().map(|l| json!({"slug": l.slug(), "title": l.title(), "description": l.description(), "nodes": counts[l.index()]})).collect();
        json!({"revision": self.revision, "nodes": nodes, "edges": edges, "layers": layers, "rules": rules, "detail": detail.slug(), "truncated": cut, "total": total, "unused": self.unused, "domains": self.domains()})
    }
}

/// Label search across entities, concepts, classes, tables and columns.
pub fn search(app: &App, q: &str, limit: usize) -> Vec<Value> {
    let needle = invariant_semantic::resolve::normalize(q);
    if needle.is_empty() {
        return vec![];
    }
    let v = app.ks.read();
    let mut hits: BTreeMap<(u8, String), Value> = BTreeMap::new();
    let preds = [skos::PREF_LABEL, skos::ALT_LABEL, rdfs::LABEL, skos::NOTATION, dct::TITLE];
    for p in preds {
        for qd in v.store.quads_for_pattern(None, Some(p), None, None).flatten() {
            let (NamedOrBlankNode::NamedNode(s), Term::Literal(l)) = (&qd.subject, &qd.object) else { continue };
            let GraphName::NamedNode(g) = &qd.graph_name else { continue };
            if g.as_str().contains("/graph/system/")
                || g.as_str().contains("/graph/entities/external-")
                || ["wikidata", "geonames", "dbpedia"].iter().any(|r| g.as_str().ends_with(&format!("/graph/entities/{r}")))
            {
                continue;
            }
            let lab = invariant_semantic::resolve::normalize(l.value());
            let rank = if lab == needle {
                0
            } else if lab.starts_with(&needle) {
                1
            } else if lab.contains(&needle) {
                2
            } else {
                continue;
            };
            let layer = graph_layer(&app.ks.iris, g.as_str()).map(|(l, _)| l.slug()).unwrap_or("");
            let key = (rank, s.as_str().to_string());
            hits.entry(key).or_insert_with(|| json!({"iri": s.as_str(), "label": l.value(), "lang": l.language(), "layer": layer, "graph": g.as_str()}));
            if hits.len() > limit * 8 {
                break;
            }
        }
    }
    let mut out: Vec<Value> = vec![];
    let mut seen = HashSet::new();
    for ((_, iri), v) in hits {
        if seen.insert(iri) {
            out.push(v);
        }
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// The connected systems. Their catalogs and schemas are on the same plane and are not counted.
fn systems(graph: &Projection) -> u64 {
    graph.nodes.iter().enumerate().filter(|(i, n)| graph.shown[*i] && n.layer == Layer::Sources.index() && n.kind == "Catalog").count() as u64
}

/// What each layer holds: connected systems, the graph's nodes on the other planes (tables without
/// their columns), and mapped values and rules. Entities are counted in one place for all pages.
pub fn items(app: &App, graph: &Projection, entities: usize) -> BTreeMap<&'static str, u64> {
    let on = |l: &Layer| graph.nodes.iter().enumerate().filter(|(i, n)| graph.shown[*i] && n.layer == l.index() && n.kind != "Column").count() as u64;
    let mut out: BTreeMap<&'static str, u64> = Layer::PLANES.iter().map(|l| (l.slug(), on(l))).collect();
    out.insert(Layer::Sources.slug(), systems(graph));
    out.insert(Layer::Entities.slug(), entities as u64);
    out.insert(Layer::Mappings.slug(), app.resolver.get().stats.field_values as u64);
    out.insert(Layer::Rules.slug(), graph.rules.len() as u64);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use invariant_semantic::store::parse_nquads;

    fn build(store: &Store, iris: &Iris) -> Value {
        project(store, iris, &HashMap::new(), 1).render(None, None, None, &[])
    }

    #[test]
    fn concepts_and_formal_definitions_keep_separate_nodes() {
        let iris = Iris::new("https://kg.example.test/");
        let concept = iris.concept("customer");
        let class = iris.ontology_term("sales", "Customer");
        let graph = iris.graph(Layer::Concepts, "sales");
        let quads = parse_nquads(&format!(
            "{concept} {rdf_type} {} {graph} .\n{class} {rdf_type} {} {graph} .\n{concept} {} {class} {graph} .",
            skos::CONCEPT,
            invariant_core::vocab::owl::CLASS,
            inv::FORMALIZED_BY,
            rdf_type = rdf::TYPE,
        ))
        .unwrap();
        let store = Store::new().unwrap();
        for quad in quads {
            store.insert(&quad).unwrap();
        }
        let graph = build(&store, &iris);
        let nodes = graph["nodes"].as_array().unwrap();
        let concept_index = nodes.iter().position(|node| node["id"] == concept.as_str()).unwrap();
        let class_index = nodes.iter().position(|node| node["id"] == class.as_str()).unwrap();
        assert_eq!(nodes[concept_index]["roles"], json!(["concept"]));
        assert_eq!(nodes[class_index]["roles"], json!(["class"]));
        assert!(graph["edges"].as_array().unwrap().contains(&json!([concept_index, class_index, "formalizedBy"])));
    }

    #[test]
    fn entities_nothing_uses_are_counted_not_shown() {
        let iris = Iris::new("https://kg.example.test/");
        let graph = iris.graph(Layer::Entities, "codelists");
        let quads = parse_nquads(&format!("<https://kg.example.test/entity/x/A> {} {} {graph} .", rdf::TYPE, skos::CONCEPT)).unwrap();
        let store = Store::new().unwrap();
        store.insert(&quads[0]).unwrap();
        let graph = build(&store, &iris);
        assert_eq!((&graph["layers"][2]["nodes"], &graph["unused"]), (&json!(0), &json!(1)));
    }

    #[test]
    fn the_catalogs_and_schemas_of_a_system_are_not_more_systems() {
        let iris = Iris::new("https://kg.example.test/");
        let graph = iris.graph(Layer::Sources, "demo");
        let (system, catalog, schema) = (iris.source("demo"), iris.catalog("demo", "erp"), iris.schema("demo", "erp", "sales"));
        let nq = format!(
            "{system} {t} {} {graph} .\n{catalog} {t} {group} {graph} .\n{schema} {t} {group} {graph} .\n",
            invariant_core::vocab::dcat::CATALOG,
            t = rdf::TYPE,
            group = invariant_core::vocab::csvw::TABLE_GROUP,
        );
        let store = Store::new().unwrap();
        for quad in parse_nquads(&nq).unwrap() {
            store.insert(&quad).unwrap();
        }
        assert_eq!(systems(&project(&store, &iris, &HashMap::new(), 1)), 1);
    }

    #[test]
    fn a_dictionary_is_drawn_with_the_tables_that_use_it() {
        let iris = Iris::new("https://kg.example.test/");
        let store = Store::new().unwrap();
        let (sources, entities, mappings, concepts) =
            (iris.graph(Layer::Sources, "demo"), iris.graph(Layer::Entities, "sales"), iris.graph(Layer::Mappings, "sales"), iris.graph(Layer::Concepts, "sales"));
        let table = |t: &str| format!("https://kg.example.test/source/demo/lake/s/{t}");
        let mut nq = String::new();
        for (t, columns) in [("customer", vec!["id", "name", "city", "contact"]), ("employee", vec!["city"])] {
            nq += &format!("<{}> {} {} {sources} .\n", table(t), rdf::TYPE, csvw::TABLE);
            for c in columns {
                nq += &format!("<{0}/{c}> {1} {2} {sources} .\n<{0}/{c}> {3} <{0}> {sources} .\n", table(t), rdf::TYPE, csvw::COLUMN, dct::IS_PART_OF);
            }
        }
        for (list, columns) in [("customer", vec!["customer/id", "customer/name"]), ("contact", vec!["customer/contact"]), ("city", vec!["customer/city", "employee/city"])] {
            let l = iris.code_list(list);
            nq += &format!("{l} {} {} {entities} .\n", rdf::TYPE, skos::CONCEPT_SCHEME);
            for e in ["a", "b"] {
                nq += &format!("{0} {1} {2} {entities} .\n{0} {3} {l} {entities} .\n", iris.entity(list, e), rdf::TYPE, skos::CONCEPT, skos::IN_SCHEME);
            }
            for c in columns {
                nq += &format!("<{}> {} {l} {mappings} .\n", table(c), inv::USES_CODE_LIST);
            }
        }
        let page = iris.concept("customer");
        nq += &format!("{page} {} {} {concepts} .\n{page} {} {} {concepts} .\n", rdf::TYPE, skos::CONCEPT, inv::VALUES_FROM, iris.code_list("customer"));
        // A relation that only one table carries relates nothing; a property is what a column holds.
        for (term, kind, from) in [("relatesTo", invariant_core::vocab::owl::OBJECT_PROPERTY, "customer/id"), ("livesIn", invariant_core::vocab::owl::DATATYPE_PROPERTY, "customer/city")] {
            let term = iris.ontology_term("sales", term);
            nq += &format!("{term} {} {kind} {concepts} .\n<{}#map> {} {term} {mappings} .\n", rdf::TYPE, table(from), rr::PREDICATE);
        }
        for q in parse_nquads(&nq).unwrap() {
            store.insert(&q).unwrap();
        }
        let p = project(&store, &iris, &HashMap::new(), 1);
        let ids = |v: &Value| v["nodes"].as_array().unwrap().iter().map(|n| n["id"].as_str().unwrap().to_string()).collect::<BTreeSet<_>>();
        // Every list that a column reads is drawn, also one that only one table uses: what somebody
        // switched on is seen.
        let tables = p.render(None, None, Some(Detail::Tables), &[]);
        let contact = iris.code_list("contact").into_string();
        assert_eq!(
            ids(&tables),
            BTreeSet::from([
                table("customer"),
                table("employee"),
                iris.code_list("customer").into_string(),
                iris.code_list("city").into_string(),
                contact.clone(),
                page.as_str().to_string(),
                iris.ontology_term("sales", "livesIn").into_string()
            ])
        );
        // Left out: that relation, and the six entries no value means.
        assert_eq!(tables["unused"], json!(7));
        assert!(ids(&p.render(None, None, None, &[])).contains(&contact));
        assert!(ids(&p.render(None, Some(&contact), None, &[])).is_superset(&BTreeSet::from([contact, table("customer/contact")])));
    }

    /// A list of 100 clients that a table reads, whose rows refer to another table.
    #[test]
    fn a_node_that_is_opened_shows_what_is_behind_it() {
        let iris = Iris::new("https://kg.example.test/");
        let store = Store::new().unwrap();
        let (sources, entities, mappings) = (iris.graph(Layer::Sources, "demo"), iris.graph(Layer::Entities, "sales"), iris.graph(Layer::Mappings, "sales"));
        let table = |t: &str| format!("https://kg.example.test/source/demo/lake/s/{t}");
        let mut nq = String::new();
        for t in ["clients", "products"] {
            nq += &format!("<{}> {} {} {sources} .\n", table(t), rdf::TYPE, csvw::TABLE);
            for c in ["id", "name", "product"] {
                nq += &format!("<{0}/{c}> {1} {2} {sources} .\n<{0}/{c}> {3} <{0}> {sources} .\n", table(t), rdf::TYPE, csvw::COLUMN, dct::IS_PART_OF);
            }
        }
        let list = |l: &str, n: usize| {
            let scheme = iris.code_list(l);
            let one = |i: usize| {
                format!(
                    "{0} {1} {2} {entities} .\n{0} {1} {3} {entities} .\n{0} {4} {scheme} {entities} .\n",
                    iris.entity(l, &i.to_string()),
                    rdf::TYPE,
                    skos::CONCEPT,
                    invariant_core::vocab::owl::NAMED_INDIVIDUAL,
                    skos::IN_SCHEME
                )
            };
            format!("{scheme} {} {} {entities} .\n", rdf::TYPE, skos::CONCEPT_SCHEME) + &(0..n).map(one).collect::<String>()
        };
        let (system, catalog, schema) = (iris.source("demo"), iris.catalog("demo", "lake"), iris.schema("demo", "lake", "s"));
        nq += &format!("{system} {} {} {sources} .\n", rdf::TYPE, invariant_core::vocab::dcat::CATALOG);
        for (part, of) in [(&catalog, &system), (&schema, &catalog)] {
            nq += &format!("{part} {} {} {sources} .\n{part} {} {of} {sources} .\n", rdf::TYPE, csvw::TABLE_GROUP, dct::IS_PART_OF);
        }
        nq += &format!("<{}> {} {schema} {sources} .\n", table("clients"), dct::IS_PART_OF);
        nq += &(list("client", 100) + &list("product", 3));
        nq += &format!("<{}> {} {} {mappings} .\n", table("clients/id"), inv::USES_CODE_LIST, iris.code_list("client"));
        nq += &format!("{} <https://kg.example.test/ontology/buys> {} {entities} .\n", iris.entity("client", "7"), iris.entity("product", "1"));
        // The products are entities of their table: a value of the column means one of them.
        nq += &format!("<https://kg.example.test/value/1> {} <{}> {mappings} .\n", inv::FIELD, table("products/id"));
        nq += &format!("<https://kg.example.test/value/1> {} \"1\" {mappings} .\n<https://kg.example.test/value/1> {} {} {mappings} .\n", inv::VALUE, inv::DENOTES, iris.entity("product", "1"));
        for q in parse_nquads(&nq).unwrap() {
            store.insert(&q).unwrap();
        }
        mapping::reference_quads(&table("clients/product"), &table("products/id"), false, &mappings).iter().for_each(|q| store.insert(q).unwrap());
        let p = project(&store, &iris, &HashMap::new(), 1);
        let draw = |open: &[&str]| p.render(None, None, Some(Detail::Tables), open);
        let ids = |v: &Value| v["nodes"].as_array().unwrap().iter().map(|n| n["id"].as_str().unwrap().to_string()).collect::<BTreeSet<_>>();
        let named = |v: &Value| {
            let at = |i: &Value| v["nodes"][i.as_u64().unwrap() as usize]["id"].as_str().unwrap().to_string();
            v["edges"].as_array().unwrap().iter().map(|e| (at(&e[0]), at(&e[1]))).collect::<BTreeSet<_>>()
        };
        let more = |v: &Value, id: &str| v["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).unwrap()["more"].as_u64().unwrap();
        let (clients, products) = (table("clients"), table("products"));
        let (people, seven, bought) = (iris.code_list("client").into_string(), iris.entity("client", "7").into_string(), iris.entity("product", "1").into_string());

        let closed = draw(&[]);
        assert_eq!((ids(&closed).len(), more(&closed, &clients), more(&closed, &people)), (5, 4, 101));
        assert!(named(&closed).contains(&(products.clone(), iris.code_list("product").into_string())), "a table holds the list of its entities");
        // The table: its columns come out. Everything that was there is still there and linked, and
        // a column leads to the table that it refers to.
        let one = draw(&[&clients]);
        assert_eq!((ids(&one).len(), more(&one, &clients)), (9, 0));
        assert!(ids(&one).is_superset(&ids(&closed)) && named(&one).is_superset(&named(&closed)));
        for link in [(table("clients/product"), products.clone()), (table("clients/id"), people.clone()), (table("clients/id"), clients.clone())] {
            assert!(named(&one).contains(&link), "{link:?}");
        }
        // The list: some of its clients, those with links first. Opened again, the next ones.
        let two = draw(&[&clients, &people]);
        assert_eq!((ids(&two).len(), more(&two, &people)), (9 + OPENED, (100 - OPENED) as u64));
        assert!(ids(&two).contains(&seven) && !ids(&two).contains(&bought));
        assert_eq!(more(&draw(&[&people, &people, &people]), &people), 0);
        // One client: what it is linked to.
        assert_eq!(more(&two, &seven), 1);
        assert!(named(&draw(&[&clients, &people, &seven])).contains(&(seven, bought)));
        // A schema stands between a table and its catalog.
        let (catalog, schema) = (iris.catalog("demo", "lake").into_string(), iris.schema("demo", "lake", "s").into_string());
        assert!(ids(&one).contains(&schema) && !ids(&one).contains(&catalog));
        assert!(ids(&draw(&[&clients, &schema])).contains(&catalog));
        // Something that is gone is left out.
        assert_eq!(ids(&draw(&["https://kg.example.test/gone"])), ids(&closed));
    }

    #[test]
    fn a_table_is_data_whichever_type_is_read_first() {
        let iris = Iris::new("https://kg.example.test/");
        let graph = iris.graph(Layer::Sources, "demo");
        let table = "<https://kg.example.test/source/demo/lake/sales/orders>";
        let quads = parse_nquads(&format!("{table} {rdf_type} {} {graph} .\n{table} {rdf_type} {} {graph} .", csvw::TABLE, invariant_core::vocab::dcat::DATASET, rdf_type = rdf::TYPE)).unwrap();
        for order in [[0, 1], [1, 0]] {
            let store = Store::new().unwrap();
            for i in order {
                store.insert(&quads[i]).unwrap();
            }
            let node = build(&store, &iris)["nodes"][0].clone();
            assert_eq!((&node["layer"], &node["kind"]), (&json!(Layer::Data.index()), &json!("Table")));
        }
    }
    /// Two domains of 400 tables with 3 columns each; the tables of one refer to one table.
    fn large() -> Projection {
        let iris = Iris::new("https://kg.example.test/");
        let store = Store::new().unwrap();
        let graph = iris.graph(Layer::Sources, "demo");
        let mut domains = HashMap::new();
        let mut nq = format!("{} {} {} {} .\n", iris.concept_scheme(), rdf::TYPE, skos::CONCEPT_SCHEME, iris.graph(Layer::Concepts, "sales"));
        for i in 0..800 {
            let table = format!("https://kg.example.test/source/demo/lake/s/t{i}");
            nq += &format!("<{table}> {} {} {graph} .\n", rdf::TYPE, csvw::TABLE);
            for c in ["a", "b", "c"] {
                nq += &format!("<{table}/{c}> {} {} {graph} .\n<{table}/{c}> {} <{table}> {graph} .\n", rdf::TYPE, csvw::COLUMN, dct::IS_PART_OF);
            }
            if (1..400).contains(&i) {
                mapping::reference_quads(&format!("{table}/a"), "https://kg.example.test/source/demo/lake/s/t0/a", false, &graph).iter().for_each(|q| store.insert(q).unwrap());
            }
            domains.insert(table, if i < 400 { "sales" } else { "hr" }.to_string());
        }
        for q in parse_nquads(&nq).unwrap() {
            store.insert(&q).unwrap();
        }
        project(&store, &iris, &domains, 1)
    }

    #[test]
    fn what_is_drawn_stays_small_and_everything_can_be_reached() {
        let p = large();
        let count = |v: &Value| v["nodes"].as_array().unwrap().len();
        // The whole graph: one node per domain, which says how much it holds.
        let all = p.render(None, None, None, &[]);
        assert_eq!((&all["detail"], count(&all)), (&json!("domains"), 2));
        assert_eq!(all["nodes"].as_array().unwrap().iter().map(|n| n["holds"].as_u64().unwrap()).sum::<u64>(), 800);
        // A domain: its tables, with their columns folded and the links of the columns kept.
        let sales = p.render(Some("sales"), None, None, &[]);
        assert_eq!((&sales["detail"], count(&sales), &sales["truncated"]), (&json!("tables"), 400, &json!(false)));
        assert_eq!((sales["edges"].as_array().unwrap().len(), &sales["nodes"][0]["holds"]), (399, &json!(3)));
        // A table that many others refer to: a part of them, and it says so.
        let hub = "https://kg.example.test/source/demo/lake/s/t0";
        let around = p.render(None, Some(hub), None, &[]);
        assert_eq!((count(&around), &around["truncated"]), (AROUND, &json!(true)));
        assert!(around["nodes"].as_array().unwrap().iter().any(|n| n["id"] == hub));
        // One of the others: its columns too, without everything behind the hub.
        let one = p.render(None, Some("https://kg.example.test/source/demo/lake/s/t7"), None, &[]);
        assert!(count(&one) < 20 && one["nodes"].as_array().unwrap().iter().any(|n| n["id"] == "https://kg.example.test/source/demo/lake/s/t7/b"), "{one}");
        assert_eq!(one["truncated"], json!(false));
        // Asking for everything never draws more than a screen can hold.
        let chosen = p.render(None, None, Some(Detail::Everything), &[]);
        assert_eq!((count(&chosen), &chosen["total"]), (CHOSEN, &json!(3200)));
        // The glossary itself is not a node.
        assert!(!p.index.contains_key("https://kg.example.test/concept/"));
    }
}
