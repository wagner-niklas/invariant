//! Exports: any authorised revision, domain or subgraph, in RDF and non-RDF formats.
//!
//! Every export goes through the same three steps:
//! 1. **plan** — resolve the scope and its dependencies (previewable, nothing written);
//! 2. **serialize** — write the chosen format;
//! 3. **validate** — parse the output back and compare it with the plan, run SHACL, and
//!    report anything the format cannot carry (losses).

use crate::mapping;
use crate::shacl::{self, ValidationReport};
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::{Index, columns_of, sorted};
use invariant_core::graph::{Lookup, iri_of};
use invariant_core::vocab::{self, Iris, Layer, csvw, dct, inv, rdf, rdfs, rr, skos};
use oxigraph::io::{JsonLdProfileSet, RdfFormat, RdfParser, RdfSerializer};
use oxigraph::model::*;
use oxigraph::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;

#[derive(schemars::JsonSchema, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    JsonLd,
    Trig,
    NQuads,
    TurtlePerGraph,
    YamlLd,
    Ossie,
    Okf,
    R2rml,
}

impl Format {
    pub fn is_rdf(self) -> bool {
        !matches!(self, Format::Ossie | Format::Okf | Format::R2rml)
    }
}

#[derive(schemars::JsonSchema, Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExportRequest {
    pub revision: Option<u64>,
    pub domain: Option<String>,
    #[serde(default)]
    pub graphs: Vec<String>,
    #[serde(default)]
    pub subjects: Vec<String>,
    #[serde(default = "yes")]
    pub include_dependencies: bool,
    #[serde(default)]
    pub format: Option<Format>,
}
fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize)]
pub struct GraphPart {
    pub graph: String,
    pub layer: Option<String>,
    pub domain: Option<String>,
    pub quads: usize,
    pub total_in_graph: usize,
    pub role: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ScopePlan {
    pub revision: u64,
    pub parts: Vec<GraphPart>,
    pub dangling: Vec<String>,
    pub excluded_domains: Vec<String>,
    pub quad_count: usize,
    #[serde(skip)]
    pub quads: Vec<Quad>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Loss {
    pub what: String,
    pub count: usize,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExportFile {
    pub name: String,
    pub media_type: String,
    #[serde(skip)]
    pub bytes: Vec<u8>,
    pub size: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Validation {
    pub ok: bool,
    pub expected_quads: usize,
    pub parsed_quads: Option<usize>,
    pub missing: usize,
    pub unexpected: usize,
    pub shacl: Option<ValidationReport>,
    pub format_checks: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExportResult {
    pub format: Format,
    pub plan: ScopePlan,
    pub files: Vec<ExportFile>,
    pub validation: Validation,
    pub losses: Vec<Loss>,
}

struct GraphMeta {
    layer: Option<String>,
    domain: Option<String>,
}

fn graph_meta(store: &Store, g: &NamedNode) -> GraphMeta {
    let one = |p: NamedNodeRef| {
        store
            .quads_for_pattern(Some(g.as_ref().into()), Some(p), None, Some(g.as_ref().into()))
            .flatten()
            .find_map(|q| if let Term::Literal(l) = q.object { Some(l.value().to_string()) } else { None })
    };
    let mut layer = one(inv::LAYER);
    if layer.is_none() {
        // Fall back to the IRI scheme graph/<layer>/<name>
        layer = g.as_str().split("/graph/").nth(1).and_then(|r| r.split('/').next()).filter(|l| Layer::from_slug(l).is_some()).map(str::to_string);
    }
    GraphMeta { layer, domain: one(inv::DOMAIN) }
}

fn graph_iri(q: &Quad) -> String {
    match &q.graph_name {
        GraphName::NamedNode(g) => g.as_str().to_string(),
        _ => String::new(),
    }
}

fn is_system(iris: &Iris, g: &GraphName) -> bool {
    match g {
        GraphName::NamedNode(n) => n.as_str().starts_with(&format!("{}graph/system/", iris.base)),
        _ => false,
    }
}

/// Resolves the scope of an export.
pub fn plan(store: &Store, iris: &Iris, req: &ExportRequest, revision: u64) -> Result<ScopePlan> {
    let graphs: Vec<NamedNode> = store
        .named_graphs()
        .filter_map(|g| match g.ok()? {
            NamedOrBlankNode::NamedNode(n) => Some(n),
            _ => None,
        })
        .filter(|g| !is_system(iris, &GraphName::NamedNode(g.clone())))
        .collect();
    let metas: BTreeMap<String, GraphMeta> = graphs.iter().map(|g| (g.as_str().to_string(), graph_meta(store, g))).collect();
    let mut included: BTreeMap<String, BTreeSet<String>> = BTreeMap::new(); // graph -> quad keys
    let mut quads: Vec<Quad> = vec![];
    let mut seen: HashSet<String> = HashSet::new();
    let mut roles: BTreeMap<String, String> = BTreeMap::new();
    let mut push = |q: Quad, role: &str, included: &mut BTreeMap<String, BTreeSet<String>>, roles: &mut BTreeMap<String, String>, quads: &mut Vec<Quad>| {
        let k = q.to_string();
        if seen.insert(k.clone()) {
            let g = graph_iri(&q);
            included.entry(g.clone()).or_default().insert(k);
            roles.entry(g).or_insert_with(|| role.to_string());
            quads.push(q);
        }
    };

    if req.domain.is_none() && req.graphs.is_empty() && req.subjects.is_empty() {
        // Whole dataset, with what an import left in the default graph.
        for q in store.quads_for_pattern(None, None, None, Some(GraphNameRef::DefaultGraph)).flatten() {
            push(q, "selected", &mut included, &mut roles, &mut quads);
        }
        for g in &graphs {
            for q in store.quads_for_pattern(None, None, None, Some(g.as_ref().into())).flatten() {
                push(q, "selected", &mut included, &mut roles, &mut quads);
            }
        }
    }
    // A domain brings its subdomains.
    let wanted: BTreeSet<String> = req
        .domain
        .iter()
        .cloned()
        .chain(req.domain.iter().flat_map(|d| {
            let prefix = format!("{}domain/", iris.base);
            store.subjects(dct::IS_PART_OF, iris.domain(d).as_str()).into_iter().filter_map(|c| c.strip_prefix(&prefix).map(str::to_string)).collect::<Vec<_>>()
        }))
        .collect();
    if let Some(d) = &req.domain {
        let own: Vec<&NamedNode> = graphs.iter().filter(|g| metas[g.as_str()].domain.as_ref().is_some_and(|m| wanted.contains(m))).collect();
        if own.is_empty() {
            // Even a domain that only includes things says so in a graph of its own.
            bail!("no graphs belong to domain \"{d}\"");
        }
        for g in own {
            for q in store.quads_for_pattern(None, None, None, Some(g.as_ref().into())).flatten() {
                push(q, "domain", &mut included, &mut roles, &mut quads);
            }
        }
        // What it includes from other domains comes whole: a concept with its metric and the
        // columns that hold it, a view with its columns, a rule with its check.
        let included_items: BTreeSet<String> = wanted.iter().flat_map(|d| store.iris(iris.domain(d).as_str(), dct::HAS_PART)).collect();
        for item in &included_items {
            let parts = store
                .subjects(inv::CALCULATES, item)
                .into_iter()
                .chain(store.subjects(dct::IS_PART_OF, item))
                .chain(store.iris(item, NamedNodeRef::new_unchecked("http://www.w3.org/ns/shacl#sparql")));
            let about: Vec<Quad> = std::iter::once(item.clone()).chain(parts).flat_map(|s| store.about(&s)).chain(store.pointing(dct::SUBJECT, item)).collect();
            for q in about.into_iter().filter(|q| !is_system(iris, &q.graph_name)) {
                push(q, "domain", &mut included, &mut roles, &mut quads);
            }
        }
    }
    for g in &req.graphs {
        let n = NamedNode::new(g.clone()).map_err(|e| anyhow!("bad graph IRI {g}: {e}"))?;
        for q in store.quads_for_pattern(None, None, None, Some(n.as_ref().into())).flatten() {
            push(q, "selected", &mut included, &mut roles, &mut quads);
        }
    }
    // A concept brings the metric that calculates it.
    let metrics: Vec<String> = req.subjects.iter().filter(|s| NamedNode::new(s.as_str()).is_ok()).flat_map(|s| store.subjects(inv::CALCULATES, s)).collect();
    for s in req.subjects.iter().chain(&metrics) {
        let n = NamedNode::new(s.clone()).map_err(|e| anyhow!("bad subject IRI {s}: {e}"))?;
        for q in store.quads_for_pattern(Some(n.as_ref().into()), None, None, None).flatten() {
            if !is_system(iris, &q.graph_name) {
                push(q, "subgraph", &mut included, &mut roles, &mut quads);
            }
        }
    }

    // Physical metadata for referenced tables and columns (only those, never whole sources).
    let src_prefix = format!("{}source/", iris.base);
    let mut physical: BTreeSet<String> = BTreeSet::new();
    for q in &quads {
        for t in [q.subject.to_string(), q.object.to_string()] {
            let t = mapping::owner(t.trim_start_matches('<').trim_end_matches('>'));
            if t.starts_with(&src_prefix) && !t.contains("/value/") {
                physical.insert(t.to_string());
            }
        }
    }
    // Tables bring their columns; everything brings its ancestors.
    let mut work: Vec<String> = physical.iter().cloned().collect();
    let mut phys_done: BTreeSet<String> = BTreeSet::new();
    while let Some(x) = work.pop() {
        if !phys_done.insert(x.clone()) {
            continue;
        }
        if store.is_a(&x, csvw::TABLE) {
            work.extend(store.subjects(dct::IS_PART_OF, &x));
        }
        for q in store.about(&x) {
            if is_system(iris, &q.graph_name) {
                continue;
            }
            if let Term::NamedNode(o) = &q.object
                && o.as_str().starts_with(&src_prefix)
            {
                if q.predicate == dct::IS_PART_OF {
                    work.push(o.as_str().to_string());
                } else if !phys_done.contains(o.as_str()) && !physical.contains(o.as_str()) {
                    // e.g. dcat:dataset to tables outside the scope, or FKs to them
                    continue;
                }
            }
            push(q, "source", &mut included, &mut roles, &mut quads);
        }
        for q in mapping::statements_of(store, &x) {
            if !is_system(iris, &q.graph_name) {
                push(q, "source", &mut included, &mut roles, &mut quads);
            }
        }
    }
    // Drop links from included physical resources to physical resources outside the scope.
    quads.retain(|q| match &q.object {
        Term::NamedNode(o) if o.as_str().starts_with(&src_prefix) && !o.as_str().contains("/value/") => phys_done.contains(mapping::owner(o.as_str())),
        _ => true,
    });

    let mut dangling = BTreeSet::new();
    if req.include_dependencies {
        let mut frontier: Vec<String> = quads.iter().filter_map(|q| if let Term::NamedNode(n) = &q.object { Some(n.as_str().to_string()) } else { None }).collect();
        // Reading a column needs its whole dictionary: with some entries left out, a value that
        // two entries share would seem to have one meaning.
        let dictionaries: BTreeSet<String> = quads.iter().filter(|q| q.predicate == inv::USES_CODE_LIST || q.predicate == inv::VALUES_FROM).filter_map(|q| iri_of(q.object.clone())).collect();
        frontier.extend(dictionaries.iter().flat_map(|d| store.subjects(skos::IN_SCHEME, d)));
        let mut expanded: HashSet<String> = HashSet::new();
        for depth in 0..4 {
            let mut next = vec![];
            for x in frontier.drain(..) {
                if x.starts_with(&src_prefix) || !expanded.insert(x.clone()) {
                    continue;
                }
                let n = NamedNode::new_unchecked(x.clone());
                let mut found = false;
                for q in store.quads_for_pattern(Some(n.as_ref().into()), None, None, None).flatten() {
                    if is_system(iris, &q.graph_name) {
                        continue;
                    }
                    let g = graph_iri(&q);
                    let layer = metas.get(&g).and_then(|m| m.layer.clone());
                    if layer.as_deref() == Some("sources") || layer.as_deref() == Some("mappings") {
                        continue;
                    }
                    // A domain export never pulls statements out of another business domain,
                    // except the entities its own mappings point at: a set is kept in the graph
                    // of the domain that created it and can be used by several.
                    if let (Some(_), Some(gd)) = (&req.domain, metas.get(&g).and_then(|m| m.domain.as_deref()))
                        && !wanted.contains(gd)
                        && gd != "shared"
                        && layer.as_deref() != Some("entities")
                    {
                        continue;
                    }
                    found = true;
                    if depth < 3
                        && let Term::NamedNode(o) = &q.object
                    {
                        next.push(o.as_str().to_string());
                    }
                    push(q, "dependency", &mut included, &mut roles, &mut quads);
                }
                // Reified assertions about this resource (link provenance).
                for q in store.quads_for_pattern(None, Some(rdf::SUBJECT), Some(n.as_ref().into()), None).flatten() {
                    let g = graph_iri(&q);
                    if g != iris.graph(Layer::Entities, "links").as_str() {
                        continue;
                    }
                    if let NamedOrBlankNode::NamedNode(a) = &q.subject {
                        for aq in store.quads_for_pattern(Some(a.as_ref().into()), None, None, Some(q.graph_name.as_ref())).flatten() {
                            if let Term::NamedNode(o) = &aq.object {
                                next.push(o.as_str().to_string());
                            }
                            push(aq, "dependency", &mut included, &mut roles, &mut quads);
                        }
                    }
                }
                if !found && iris.is_local(&x) && !x.contains("/ontology/shapes#") {
                    dangling.insert(x);
                }
            }
            frontier = next;
        }
        // Describe every graph that contributes quads.
        for g in included.keys().cloned().collect::<Vec<_>>() {
            if g.is_empty() {
                continue;
            }
            let n = NamedNode::new_unchecked(g.clone());
            for q in store.quads_for_pattern(Some(n.as_ref().into()), None, None, Some(n.as_ref().into())).flatten() {
                push(q, "dependency", &mut included, &mut roles, &mut quads);
            }
        }
    } else {
        let described: HashSet<String> = quads.iter().map(|q| q.subject.to_string()).collect();
        for q in &quads {
            if let Term::NamedNode(o) = &q.object
                && iris.is_local(o.as_str())
                && !described.contains(&format!("<{}>", o.as_str()))
                && !o.as_str().contains("/graph/")
            {
                dangling.insert(o.as_str().to_string());
            }
        }
    }

    let included_after: BTreeMap<String, usize> = quads.iter().fold(BTreeMap::new(), |mut m, q| {
        let g = graph_iri(q);
        *m.entry(g).or_insert(0) += 1;
        m
    });
    let mut parts = vec![];
    for (g, n) in &included_after {
        let named = NamedNode::new_unchecked(g.clone());
        let total = store.quads_for_pattern(None, None, None, Some(if g.is_empty() { GraphNameRef::DefaultGraph } else { named.as_ref().into() })).count();
        let m = metas.get(g);
        parts.push(GraphPart {
            graph: g.clone(),
            layer: m.and_then(|m| m.layer.clone()),
            domain: m.and_then(|m| m.domain.clone()),
            quads: *n,
            total_in_graph: total,
            role: roles.get(g).cloned().unwrap_or_default(),
        });
    }
    let all_domains: BTreeSet<String> = metas.values().filter_map(|m| m.domain.clone()).filter(|d| d != "shared").collect();
    let used_domains: BTreeSet<String> = parts.iter().filter_map(|p| p.domain.clone()).collect();
    Ok(ScopePlan { revision, quad_count: quads.len(), excluded_domains: all_domains.difference(&used_domains).cloned().collect(), parts, dangling: dangling.into_iter().collect(), quads })
}

pub fn context(iris: &Iris) -> Value {
    let mut m = Map::new();
    m.insert("@version".into(), json!(1.1));
    for (p, ns) in vocab::PREFIXES {
        m.insert(p.to_string(), json!(ns));
    }
    for (p, path) in [("ent", "entity/"), ("src", "source/"), ("graph", "graph/"), ("concept", "concept/"), ("onto", "ontology/"), ("codelist", "codelist/"), ("kg", "")] {
        m.insert(p.into(), json!(format!("{}{}", iris.base, path)));
    }
    Value::Object(m)
}

fn prefix_table(iris: &Iris) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vocab::PREFIXES.iter().map(|(p, n)| (p.to_string(), n.to_string())).collect();
    for (p, path) in [("ent", "entity/"), ("src", "source/"), ("graph", "graph/"), ("concept", "concept/"), ("onto", "ontology/"), ("codelist", "codelist/"), ("kg", "")] {
        v.push((p.to_string(), format!("{}{}", iris.base, path)));
    }
    v.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
    v
}

fn compact(iri: &str, prefixes: &[(String, String)]) -> String {
    for (p, ns) in prefixes {
        if let Some(rest) = iri.strip_prefix(ns.as_str())
            && !rest.is_empty()
            && !rest.starts_with("//")
            && !rest.contains(['"', ' '])
        {
            return format!("{p}:{rest}");
        }
    }
    iri.to_string()
}

pub fn to_jsonld(quads: &[Quad], iris: &Iris) -> Value {
    let prefixes = prefix_table(iris);
    let mut graphs: BTreeMap<String, BTreeMap<String, Map<String, Value>>> = BTreeMap::new();
    for q in quads {
        let g = graph_iri(q);
        let s = match &q.subject {
            NamedOrBlankNode::NamedNode(n) => compact(n.as_str(), &prefixes),
            NamedOrBlankNode::BlankNode(b) => format!("_:{}", b.as_str()),
        };
        let node = graphs.entry(g).or_default().entry(s.clone()).or_insert_with(|| {
            let mut m = Map::new();
            m.insert("@id".into(), json!(s));
            m
        });
        if q.predicate.as_str() == rdf::TYPE.as_str()
            && let Term::NamedNode(t) = &q.object
        {
            let arr = node.entry("@type").or_insert_with(|| json!([]));
            arr.as_array_mut().unwrap().push(json!(compact(t.as_str(), &prefixes)));
            continue;
        }
        let v = match &q.object {
            Term::NamedNode(n) => json!({"@id": compact(n.as_str(), &prefixes)}),
            Term::BlankNode(b) => json!({"@id": format!("_:{}", b.as_str())}),
            Term::Literal(l) => {
                if let Some(lang) = l.language() {
                    let mut v = json!({"@value": l.value(), "@language": lang});
                    if let Some(d) = l.direction() {
                        v["@direction"] = json!(d.to_string());
                    }
                    v
                } else if l.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#string" {
                    json!(l.value())
                } else {
                    json!({"@value": l.value(), "@type": compact(l.datatype().as_str(), &prefixes)})
                }
            }
            // JSON-LD 1.1 has no place for them; the export reports it.
            Term::Triple(_) => continue,
        };
        let key = compact(q.predicate.as_str(), &prefixes);
        let arr = node.entry(key).or_insert_with(|| json!([]));
        arr.as_array_mut().unwrap().push(v);
    }
    let mut top = vec![];
    for (g, nodes) in graphs {
        let nodes: Vec<Value> = nodes.into_values().map(Value::Object).collect();
        if g.is_empty() {
            top.extend(nodes);
        } else {
            top.push(json!({"@id": compact(&g, &prefixes), "@graph": nodes}));
        }
    }
    json!({"@context": context(iris), "@graph": top})
}

pub fn parse_rdf(bytes: &[u8], format: RdfFormat) -> Result<Vec<Quad>> {
    RdfParser::from_format(format).for_reader(bytes).collect::<Result<Vec<_>, _>>().map_err(|e| anyhow!("{e}"))
}

pub fn jsonld_format() -> RdfFormat {
    RdfFormat::JsonLd { profile: JsonLdProfileSet::empty() }
}

fn serialize(quads: &[Quad], format: RdfFormat, iris: &Iris) -> Result<Vec<u8>> {
    let mut ser = RdfSerializer::from_format(format);
    if matches!(format, RdfFormat::TriG | RdfFormat::Turtle) {
        for (p, ns) in prefix_table(iris) {
            ser = ser.with_prefix(p, ns)?;
        }
    }
    let mut w = ser.for_writer(Vec::new());
    for q in quads {
        if format == RdfFormat::Turtle {
            w.serialize_quad(QuadRef::new(&q.subject, &q.predicate, &q.object, GraphNameRef::DefaultGraph))?;
        } else {
            w.serialize_quad(q)?;
        }
    }
    Ok(w.finish()?)
}

fn graph_file_name(iris: &Iris, g: &str) -> String {
    if g.is_empty() {
        return "default-graph.ttl".into();
    }
    let rest = g.strip_prefix(&format!("{}graph/", iris.base)).unwrap_or(g);
    let s: String = rest.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    format!("graphs/{s}.ttl")
}

/// Package in-memory files with paths relative to the archive root.
pub fn zip(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (n, b) in files {
            z.start_file(n.as_str(), opts)?;
            z.write_all(b)?;
        }
        z.finish()?;
    }
    Ok(buf.into_inner())
}

/// The files of a zip archive, by name.
pub fn unzip(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let mut out = vec![];
    for i in 0..z.len() {
        let mut f = z.by_index(i)?;
        let mut b = vec![];
        std::io::Read::read_to_end(&mut f, &mut b)?;
        let name = f.name().map(|c| c.to_string()).map_err(|e| anyhow!("{e}"))?;
        out.push((name, b));
    }
    Ok(out)
}

/// The same statement with blank nodes of its own file.
fn apart(q: Quad, own: &mut HashMap<String, BlankNode>) -> Quad {
    fn node(b: BlankNode, own: &mut HashMap<String, BlankNode>) -> BlankNode {
        own.entry(b.into_string()).or_default().clone()
    }
    fn subject(s: NamedOrBlankNode, own: &mut HashMap<String, BlankNode>) -> NamedOrBlankNode {
        if let NamedOrBlankNode::BlankNode(b) = s { node(b, own).into() } else { s }
    }
    fn object(t: Term, own: &mut HashMap<String, BlankNode>) -> Term {
        match t {
            Term::BlankNode(b) => node(b, own).into(),
            Term::Triple(t) => Triple::new(subject(t.subject, own), t.predicate, object(t.object, own)).into(),
            other => other,
        }
    }
    let graph = if let GraphName::BlankNode(b) = q.graph_name { node(b, own).into() } else { q.graph_name };
    Quad::new(subject(q.subject, own), q.predicate, object(q.object, own), graph)
}

/// Reads several files: with a manifest what [`export`] made of the graphs, else any RDF.
fn read_bundle(bytes: &[u8]) -> Result<Vec<Quad>> {
    const RDF: [&str; 11] = [".ttl", ".nt", ".nq", ".trig", ".jsonld", ".json", ".yamlld", ".rdf", ".owl", ".xml", ".yaml"];
    let files = unzip(bytes)?;
    let Some(manifest) = files.iter().find(|f| f.0 == "manifest.json") else {
        let mut out = vec![];
        // A Mac puts files about the files next to them.
        for (name, b) in files.iter().filter(|(n, _)| RDF.iter().any(|e| n.to_ascii_lowercase().ends_with(e)) && !n.rsplit('/').next().unwrap_or(n).starts_with('.') && !n.starts_with("__MACOSX")) {
            // `_:b0` of one file is not that of another.
            let mut own: HashMap<String, BlankNode> = HashMap::new();
            out.extend(read_any(b, name).map_err(|e| anyhow!("{name}: {e}"))?.into_iter().map(|q| apart(q, &mut own)));
        }
        if out.is_empty() {
            bail!("the zip has no RDF file in it");
        }
        return Ok(out);
    };
    let m: Value = serde_json::from_slice(&manifest.1)?;
    if crate::archive::is_archive(&m) {
        bail!("this is an archive of everything, with its history and sources. Restore it into an empty data folder: invariant restore FILE --data DIR");
    }
    let mut out = vec![];
    for e in m["graphs"].as_array().ok_or_else(|| anyhow!("manifest has no graphs"))? {
        let file = e["file"].as_str().unwrap_or_default();
        let g = match e["graph"].as_str().unwrap_or_default() {
            "" => GraphName::DefaultGraph,
            g => NamedNode::new(g)?.into(),
        };
        let b = &files.iter().find(|f| f.0 == file).ok_or_else(|| anyhow!("missing {file}"))?.1;
        for q in parse_rdf(b, RdfFormat::Turtle)? {
            out.push(Quad::new(q.subject, q.predicate, q.object, g.clone()));
        }
    }
    Ok(out)
}

/// One YAML-LD document as the JSON-LD it stands for (YAML-LD 1.0, stream processing). What
/// JSON cannot say is an error and is not changed into something else.
pub fn yaml_ld(bytes: &[u8]) -> Result<Value> {
    fn json_of(v: serde_yaml::Value) -> Result<Value> {
        use serde_yaml::Value as Y;
        Ok(match v {
            Y::Null => Value::Null,
            Y::Bool(b) => b.into(),
            Y::String(s) => s.into(),
            Y::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64().and_then(serde_json::Number::from_f64)) {
                (Some(i), ..) => i.into(),
                (_, Some(u), _) => u.into(),
                (.., Some(f)) => f.into(),
                _ => bail!("YAML-LD: {n} has no equal in JSON"),
            },
            Y::Sequence(all) => all.into_iter().map(json_of).collect::<Result<Vec<_>>>()?.into(),
            Y::Mapping(m) => m
                .into_iter()
                .map(|(k, v)| match k {
                    Y::String(k) => Ok((k, json_of(v)?)),
                    k => bail!("YAML-LD: the key {k:?} is not a string"),
                })
                .collect::<Result<Map<_, _>>>()?
                .into(),
            Y::Tagged(t) => bail!("YAML-LD: the tag {} is outside the core schema", t.tag),
        })
    }
    let text = std::str::from_utf8(bytes).map_err(|_| anyhow!("YAML-LD: the file is not UTF-8"))?;
    let mut documents = serde_yaml::Deserializer::from_str(text).map(serde_yaml::Value::deserialize);
    let first = documents.next().transpose()?.unwrap_or_default();
    if documents.next().is_some() {
        bail!("YAML-LD: the file holds more than one document");
    }
    json_of(first)
}

/// Reads RDF in any of its forms. The name or the media type says which, and where it does not,
/// as for `.owl`, the text itself.
pub fn read_any(bytes: &[u8], name_or_type: &str) -> Result<Vec<Quad>> {
    let n = name_or_type.to_ascii_lowercase();
    if n.contains("zip") {
        return read_bundle(bytes);
    }
    if [".yamlld", ".yml"].iter().any(|e| n.ends_with(e)) || n.contains("yaml") {
        return parse_rdf(&serde_json::to_vec(&yaml_ld(bytes)?)?, jsonld_format());
    }
    parse_rdf(bytes, format_of(bytes, &n))
}

fn format_of(bytes: &[u8], name_or_type: &str) -> RdfFormat {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(1000)]);
    let start = start.trim_start_matches('\u{feff}').trim_start();
    let is = |ends: &[&str], has: &str| ends.iter().any(|e| name_or_type.ends_with(e)) || name_or_type.contains(has);
    // Turtle can begin with `<` too, but only with an IRI.
    if ["<?xml", "<!--", "<!DOCTYPE", "<rdf:RDF"].iter().any(|x| start.starts_with(x)) {
        RdfFormat::RdfXml
    } else if is(&[".trig"], "trig") {
        RdfFormat::TriG
    } else if is(&[".nq"], "quads") {
        RdfFormat::NQuads
    } else if is(&[".ttl", ".nt"], "turtle") || name_or_type.contains("n-triples") {
        // N-Triples are Turtle as well.
        RdfFormat::Turtle
    } else if start.starts_with(['{', '[']) || is(&[".json", ".jsonld"], "json") {
        jsonld_format()
    } else {
        RdfFormat::Turtle
    }
}

/// The last change of the given resources, for formats that say who wrote and approved what.
pub type History<'a> = &'a dyn Fn(&ScopePlan, &BTreeSet<String>) -> Result<crate::okf::Changes>;

pub fn export(store: &Store, iris: &Iris, req: &ExportRequest, revision: u64, history: History) -> Result<ExportResult> {
    let format = req.format.unwrap_or(Format::JsonLd);
    let plan = plan(store, iris, req, revision)?;
    let stem = req.domain.clone().unwrap_or_else(|| if req.subjects.is_empty() && req.graphs.is_empty() { "dataset".into() } else { "subgraph".into() });
    let stem = format!("invariant-{stem}-r{revision}");
    let mut losses = vec![];
    let mut format_checks = vec![];
    let mut errors = vec![];
    let files: Vec<ExportFile> = match format {
        Format::JsonLd => {
            let v = to_jsonld(&plan.quads, iris);
            vec![file(&format!("{stem}.jsonld"), "application/ld+json", serde_json::to_vec_pretty(&v)?)]
        }
        Format::YamlLd => {
            let v = to_jsonld(&plan.quads, iris);
            let mut y = b"# YAML-LD 1.0. Edit and re-import to propose changes.\n".to_vec();
            y.extend(serde_yaml::to_string(&v)?.into_bytes());
            vec![file(&format!("{stem}.yamlld"), "application/ld+yaml", y)]
        }
        Format::Trig => vec![file(&format!("{stem}.trig"), "application/trig", serialize(&plan.quads, RdfFormat::TriG, iris)?)],
        Format::NQuads => vec![file(&format!("{stem}.nq"), "application/n-quads", serialize(&plan.quads, RdfFormat::NQuads, iris)?)],
        Format::TurtlePerGraph => {
            let mut by_graph: BTreeMap<String, Vec<Quad>> = BTreeMap::new();
            for q in &plan.quads {
                let g = graph_iri(q);
                by_graph.entry(g).or_default().push(q.clone());
            }
            let mut entries = vec![];
            let mut zfiles = vec![];
            for (g, qs) in &by_graph {
                let name = graph_file_name(iris, g);
                zfiles.push((name.clone(), serialize(qs, RdfFormat::Turtle, iris)?));
                entries.push(json!({"graph": g, "file": name, "quads": qs.len()}));
            }
            zfiles.push(("manifest.json".into(), serde_json::to_vec_pretty(&json!({"revision": revision, "graphs": entries}))?));
            vec![file(&format!("{stem}-turtle.zip"), "application/zip", zip(&zfiles)?)]
        }
        Format::Ossie => {
            let (yaml, represented, metrics, checks) = ossie(iris, &plan, req.domain.as_deref().unwrap_or("export"))?;
            format_checks.extend(checks.0);
            errors.extend(checks.1);
            // Ossie describes tables. Say by name what has no place in it.
            for (kind, count) in crate::okf::contents(iris, &plan) {
                let count = if kind == "Metric views" { count - metrics } else { count };
                let detail = match kind {
                    "Tables" => continue,
                    "Metric views" if count == 0 => continue,
                    "Metric views" => "Left out because they are calculated from a view, and Ossie describes tables here.",
                    "Concepts" => "Left out as pages. Names and synonyms are kept where a table or a metric describes the concept.",
                    "Value dictionaries" => "Left out with their entries. A column still names its dictionary, by address, under nonportable_extensions.",
                    "Views" => "Left out. Their SQL runs in Invariant.",
                    _ => "Left out.",
                };
                losses.push(Loss { what: kind.into(), count, detail: detail.into() });
            }
            losses.push(Loss {
                what: "Statements left out in total".into(),
                count: plan.quad_count.saturating_sub(represented),
                detail: "This includes the values found in columns and what they mean, links to outside datasets, provenance, and names in languages other than English. Use an RDF format or OKF to carry the full knowledge.".into(),
            });
            vec![file(&format!("{stem}.ossie.yaml"), "application/yaml", yaml.into_bytes())]
        }
        Format::R2rml => {
            let m = crate::r2rml::write(iris, &plan.quads)?;
            for (what, count, detail) in [
                ("Values with a dictionary", m.dictionaries, "These columns give the values as the table has them. What each value means is in the RDF formats, as inv:value and inv:denotes."),
                ("Relationships between databases", m.elsewhere, "An R2RML file is for one database, so its columns give the value and not the row in the other database."),
                ("Relationships without leading zeros", m.padded, "R2RML joins only equal values."),
            ] {
                if count > 0 {
                    losses.push(Loss { what: what.into(), count, detail: detail.into() })
                }
            }
            losses.push(Loss {
                what: "Only the mappings".into(),
                count: m.tables,
                detail: "This says how tables become RDF. Concepts, metrics, rules and dictionaries are in the RDF formats.".into(),
            });
            if m.files.is_empty() {
                errors.push("there are no tables in this part".into())
            }
            for f in &m.files {
                let n = parse_rdf(&f.turtle, RdfFormat::Turtle)?.len();
                format_checks.push(format!("{}: {n} statements read back", f.source));
            }
            m.files.into_iter().map(|f| file(&format!("{stem}-{}.{}.ttl", f.source, if f.csv { "rml" } else { "r2rml" }), "text/turtle", f.turtle)).collect()
        }
        Format::Okf => {
            let bundle = crate::okf::write(iris, &plan, chrono::Utc::now(), req.domain.as_deref(), &|wanted| history(&plan, wanted))?;
            format_checks.extend(bundle.checks);
            errors.extend(bundle.errors);
            losses.push(Loss {
                what: "Written as text".into(),
                count: plan.quad_count,
                detail: format!("{} statements are written as {} linked Markdown files for people and agents. Each file says who last changed and approved it; the history before that, SHACL shapes, the copies of external reference data and the contents of uploaded files are left out. Use an RDF format to load the knowledge elsewhere without loss.", plan.quad_count, bundle.documents),
            });
            if bundle.open_values > 0 {
                losses.push(Loss {
                    what: "Values without a meaning".into(),
                    count: bundle.open_values,
                    detail: "Found in columns with a value dictionary, but neither the dictionary nor an exception explains them. The tables' files list them as open.".into(),
                });
            }
            let files = bundle.files;
            vec![file(&format!("{stem}-okf.zip"), "application/zip", zip(&files)?)]
        }
    };
    let triple_terms = plan.quads.iter().filter(|q| matches!(q.object, Term::Triple(_))).count();
    let carried = |q: &&Quad| !matches!(format, Format::JsonLd | Format::YamlLd) || !matches!(q.object, Term::Triple(_));
    if triple_terms > 0 && matches!(format, Format::JsonLd | Format::YamlLd) {
        losses.push(Loss { what: "Triple terms".into(), count: triple_terms, detail: "Statements about statements (RDF 1.2) have no place in JSON-LD 1.1. Use TriG or N-Quads to keep them.".into() });
    }
    if !plan.dangling.is_empty() {
        losses.push(Loss {
            what: "Dangling references".into(),
            count: plan.dangling.len(),
            detail: format!("Local IRIs referenced but not described in this export: {}", plan.dangling.iter().take(5).cloned().collect::<Vec<_>>().join(", ")),
        });
    }
    // Validate by reading the export back.
    let mut validation = Validation { ok: true, expected_quads: plan.quad_count, parsed_quads: None, missing: 0, unexpected: 0, shacl: None, format_checks, errors };
    if format.is_rdf() {
        let f = &files[0];
        match read_any(&f.bytes, &f.name) {
            Ok(parsed) => {
                let a: HashSet<String> = plan.quads.iter().filter(carried).map(|q| q.to_string()).collect();
                let b: HashSet<String> = parsed.iter().map(|q| q.to_string()).collect();
                validation.parsed_quads = Some(b.len());
                validation.missing = a.difference(&b).count();
                validation.unexpected = b.difference(&a).count();
                validation.format_checks.push(format!("Round trip: {} of {} quads read back", a.intersection(&b).count(), a.len()));
                let scratch = load(parsed)?;
                let report = shacl::validate_published(&scratch, iris)?;
                validation.format_checks.push(format!("SHACL: {} results on {} focus nodes", report.violations.len(), report.focus_nodes));
                validation.shacl = Some(report);
            }
            Err(e) => validation.errors.push(format!("could not read the export back: {e}")),
        }
    }
    validation.ok = validation.errors.is_empty() && validation.missing == 0 && validation.unexpected == 0 && validation.shacl.as_ref().map(|r| r.conforms).unwrap_or(true);
    Ok(ExportResult { format, plan, files, validation, losses })
}

fn file(name: &str, mt: &str, bytes: Vec<u8>) -> ExportFile {
    ExportFile { name: name.into(), media_type: mt.into(), size: bytes.len(), bytes }
}

/// A copy of the statements in a store of their own, for SHACL.
fn load(quads: Vec<Quad>) -> Result<Store> {
    let store = Store::new()?;
    let mut l = store.bulk_loader();
    l.load_quads(quads)?;
    l.commit()?;
    Ok(store)
}

/// Objects of either predicate, in the plan's order.
fn either<'a>(g: &'a Index, s: &str, a: NamedNodeRef<'a>, b: NamedNodeRef<'a>) -> impl Iterator<Item = Term> {
    g.about(s).into_iter().filter(move |q| q.predicate.as_ref() == a || q.predicate.as_ref() == b).map(|q| q.object)
}

pub fn ossie_datatype(t: &str) -> Option<&'static str> {
    let t = t.to_ascii_lowercase();
    Some(match t.as_str() {
        x if x.contains("timestamp") && (x.contains("with time zone") || x.contains("tz")) => "DateTimeTz",
        x if x.contains("timestamp") || x == "datetime" => "DateTime",
        "date" => "Date",
        x if x.starts_with("time") => "Time",
        x if x.contains("int") || x == "long" || x == "short" || x == "byte" => "Integer",
        x if x.contains("numeric") || x.contains("decimal") => "Decimal",
        x if x.contains("double") || x.contains("float") || x == "real" => "Float",
        x if x.contains("bool") => "Boolean",
        x if x.contains("char") || x.contains("text") || x.contains("string") || x == "uuid" => "String",
        _ => return None,
    })
}

type Checks = (Vec<String>, Vec<String>);

const OSSIE: &str = "0.3.0.dev0";

/// The name, or the name with a number if it is taken. Upper and lower case do not matter.
fn unused(name: String, taken: &mut HashSet<String>) -> String {
    let free = (1..).map(|i| if i == 1 { name.clone() } else { format!("{name}_{i}") }).find(|n| !taken.contains(&n.to_lowercase())).unwrap_or(name.clone());
    taken.insert(free.to_lowercase());
    free
}

fn ossie(iris: &Iris, plan: &ScopePlan, name: &str) -> Result<(String, usize, usize, Checks)> {
    let g = Index::new(&plan.quads);
    let tables = sorted(g.subjects(rdf::TYPE, csvw::TABLE.as_str()));
    let mut represented = 0usize;
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    // Columns whose names differ only by upper and lower case need names of their own.
    let mut field_names: HashMap<String, String> = HashMap::new();
    let mut taken = HashSet::new();
    for t in &tables {
        let label = g.text(t, rdfs::LABEL).unwrap_or_default();
        let n = unused(if taken.contains(&label.to_lowercase()) { format!("{}_{label}", t.rsplit('/').nth(2).map(vocab::dec).unwrap_or_default()) } else { label }, &mut taken);
        names.insert(t.clone(), n);
        let mut taken = HashSet::new();
        for c in columns_of(&g, t) {
            let name = unused(g.text(&c, rdfs::LABEL).unwrap_or_default(), &mut taken);
            field_names.insert(c, name);
        }
    }
    let mut datasets = vec![];
    let mut relationships = vec![];
    let mut taken = HashSet::new();
    let mut metric_count = 0;
    for t in &tables {
        let tr = crate::semantics::table_ref_from_iri(iris, t);
        let concept = g.iri(t, dct::SUBJECT);
        let synonyms: Vec<String> = concept.iter().flat_map(|c| either(&g, c, skos::PREF_LABEL, skos::ALT_LABEL).filter_map(invariant_core::graph::text_of)).collect();
        let mut fields: Vec<Value> = vec![];
        let mut pk = vec![];
        for c in &columns_of(&g, t) {
            let cname = g.text(c, rdfs::LABEL).unwrap_or_default();
            let dt = g.text(c, inv::DATA_TYPE).unwrap_or_default();
            let mut f = Map::new();
            f.insert("name".into(), json!(field_names[c]));
            f.insert("expression".into(), json!({"sql": quote_ident(&cname)}));
            if let Some(d) = ossie_datatype(&dt) {
                f.insert("datatype".into(), json!(d));
            }
            // The specification has one text for both, and the name says the most.
            let about = [g.text(c, dct::TITLE), g.description(c)].into_iter().flatten().collect::<Vec<_>>();
            if !about.is_empty() {
                f.insert("description".into(), json!(about.join(". ")));
            }
            let code_list = g.iri(c, inv::USES_CODE_LIST);
            let prop = mapping::properties(&g, c).into_iter().next();
            if let Some(cl) = &code_list {
                let title = g.text(cl, dct::TITLE);
                f.insert(
                    "ai_context".into(),
                    json!({"instructions": format!("Values are codes or names from {}. Resolve them with Invariant before comparing across sources.", title.unwrap_or_else(|| cl.clone()))}),
                );
            }
            let mut data = Map::new();
            data.insert("iri".into(), json!(c));
            data.insert("native_type".into(), json!(dt));
            if let Some(cl) = code_list {
                data.insert("code_list".into(), json!(cl));
            }
            if let Some(p) = prop {
                data.insert("ontology_property".into(), json!(p));
            }
            f.insert("nonportable_extensions".into(), json!([{"vendor_name": "invariant", "data": data}]));
            if g.text(c, inv::PRIMARY_KEY).as_deref() == Some("true") {
                pk.push(field_names[c].clone());
            }
            represented += g.about(c).len();
            fields.push(Value::Object(f));
            // Relationships from foreign keys inside the scope.
            for target in mapping::targets(&g, c) {
                if let Some(tt) = g.iri(&target, dct::IS_PART_OF).filter(|tt| names.contains_key(tt)) {
                    relationships.push(json!({
                        "name": unused(format!("{}_{}_to_{}", names[t], cname, names[&tt]), &mut taken),
                        "from": names[t],
                        "to": names[&tt],
                        "from_columns": [field_names[c]],
                        "to_columns": [field_names.get(&target)],
                        "cardinality": "ManyToOne",
                    }));
                }
            }
        }
        // Keys of several columns, which only say something together.
        for key in mapping::joins_of(&g, t) {
            let Some(tt) = Some(&key.to_table).filter(|tt| names.contains_key(*tt)) else { continue };
            let (from, to): (Vec<&String>, Vec<&String>) = key.pairs.iter().map(|(a, b)| (a, b)).unzip();
            relationships.push(json!({
                "name": unused(format!("{}_to_{}", names[t], names[tt]), &mut taken),
                "from": names[t], "to": names[tt], "from_columns": from, "to_columns": to, "cardinality": "ManyToOne",
            }));
        }
        let mut d = Map::new();
        d.insert("name".into(), json!(names[t]));
        // Without a catalog or a schema of its own a table has a shorter name.
        let ident: Vec<String> = tr.map(|t| vec![t.catalog, t.schema, t.table]).unwrap_or_else(|| vec![names[t].clone()]).into_iter().filter(|p| !p.is_empty()).collect();
        d.insert("source".into(), json!({"kind": "table", "identifier": ident}));
        if !pk.is_empty() {
            d.insert("primary_key".into(), json!(pk));
        }
        if let Some(desc) = g.description(t) {
            d.insert("description".into(), json!(desc));
        }
        if !synonyms.is_empty() {
            d.insert("ai_context".into(), json!({"synonyms": synonyms}));
        }
        // Metrics are calculated from one table, so they belong to its dataset.
        let mut metrics = vec![];
        let mut declared: HashSet<String> = fields.iter().filter_map(|f| f["name"].as_str()).map(str::to_lowercase).collect();
        for m in sorted(g.subjects(dct::SOURCE, t)).into_iter().filter(|m| g.is_a(m, inv::METRIC)) {
            let Some(calc) = g.text(&m, rr::SQL_QUERY).and_then(|s| crate::metrics::Calculation::parse(&s).ok()) else { continue };
            let term = g.iri(&m, inv::CALCULATES).unwrap_or_default();
            let mut name = g.text(&m, dct::IDENTIFIER).unwrap_or_default();
            // Fields and metrics of a dataset share their names.
            if declared.contains(&name.to_lowercase()) {
                name.push_str("_metric");
            }
            let name = unused(name, &mut declared);
            let (sql, portable) = calc.expression();
            let mut x = Map::new();
            x.insert("name".into(), json!(name));
            x.insert("expression".into(), if portable { json!({"sql": sql}) } else { json!({"nonportable_dialects": [{"dialect": "DATAFUSION", "expression": sql}]}) });
            if let Some(l) = g.text(&term, skos::PREF_LABEL) {
                x.insert("display_name".into(), json!(l));
            }
            if let Some(d) = g.text(&term, skos::DEFINITION) {
                x.insert("description".into(), json!(d));
            }
            if let Some(dt) = g.text(&m, inv::DATA_TYPE).as_deref().and_then(ossie_datatype) {
                x.insert("datatype".into(), json!(dt));
            }
            let synonyms = sorted(g.objects(&term, skos::ALT_LABEL).filter_map(invariant_core::graph::text_of));
            if !synonyms.is_empty() {
                x.insert("ai_context".into(), json!({"synonyms": synonyms}));
            }
            let mut data = json!({"iri": m, "concept": term});
            if let Some(u) = g.text(&m, inv::UNIT) {
                data["unit"] = json!(u);
            }
            x.insert("nonportable_extensions".into(), json!([{"vendor_name": "invariant", "data": data}]));
            represented += g.about(&m).len();
            metric_count += 1;
            metrics.push(Value::Object(x));
        }
        d.insert("fields".into(), json!(fields));
        if !metrics.is_empty() {
            d.insert("metrics".into(), json!(metrics));
        }
        d.insert("nonportable_extensions".into(), json!([{"vendor_name": "invariant", "data": {"iri": t, "concept": concept}}]));
        represented += g.about(t).len();
        datasets.push(Value::Object(d));
    }
    let model = json!({
        "version": OSSIE,
        "name": name,
        "description": format!("{} semantic model exported by Invariant from revision {}", crate::semantics::title_case(name), plan.revision),
        "ai_context": {"instructions": "Field values bound to code lists are resolved by Invariant (SQL: SPARQL_TABLE, MCP: resolve). Do not compare raw codes across sources."},
        "datasets": datasets,
        "relationships": relationships,
    });
    let checks = validate_ossie(&model);
    let yaml = format!("# Apache Ossie semantic model (core spec {OSSIE}, draft) generated by Invariant\n{}", serde_yaml::to_string(&model)?);
    Ok((yaml, represented, metric_count, checks))
}

fn quote_ident(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !s.starts_with(|c: char| c.is_ascii_digit()) { s.to_string() } else { format!("\"{}\"", s.replace('"', "\"\"")) }
}

/// The official schema of the specification, and what it asks for in words: names are unique
/// without regard to upper and lower case, and references lead to something declared.
pub fn validate_ossie(m: &Value) -> Checks {
    let schema: Value = serde_json::from_str(include_str!("ossie-schema.json")).expect("the schema is JSON");
    let broken = crate::json_schema::validate(&schema, m);
    let mut ok = vec![format!("Apache Ossie {OSSIE} schema: {} errors", broken.len())];
    let mut err: Vec<String> = broken.into_iter().map(|e| format!("Ossie schema: {e}")).collect();
    let before = err.len();
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let name = |v: &Value| v["name"].as_str().unwrap_or_default().to_string();
    let mut repeated = |what: &str, all: Vec<String>| {
        let mut seen = HashSet::new();
        err.extend(all.iter().filter(|n| !seen.insert(n.to_lowercase())).map(|n| format!("two {what} are called {n}")));
    };
    let (datasets, relationships) = (list(&m["datasets"]), list(&m["relationships"]));
    repeated("datasets", datasets.iter().map(name).collect());
    repeated("relationships", relationships.iter().map(name).collect());
    let mut fields: BTreeMap<String, HashSet<String>> = BTreeMap::new();
    for d in &datasets {
        repeated(&format!("fields or metrics of {}", name(d)), list(&d["fields"]).iter().chain(&list(&d["metrics"])).map(name).collect());
        fields.insert(name(d), list(&d["fields"]).iter().map(name).collect());
    }
    let mut declared = |place: &str, dataset: &str, columns: &Value| {
        err.extend(
            list(columns).iter().filter_map(Value::as_str).filter(|c| !fields.get(dataset).is_some_and(|f| f.contains(*c))).map(|c| format!("{place} names {dataset}.{c}, which is not declared")),
        );
    };
    for d in &datasets {
        declared("a primary key", &name(d), &d["primary_key"]);
    }
    for r in &relationships {
        declared("a relationship", r["from"].as_str().unwrap_or_default(), &r["from_columns"]);
        declared("a relationship", r["to"].as_str().unwrap_or_default(), &r["to_columns"]);
    }
    err.extend(relationships.iter().filter(|r| list(&r["from_columns"]).len() != list(&r["to_columns"]).len()).map(|r| format!("relationship {} has unequal column lists", name(r))));
    ok.push(format!("Names and references: {} datasets, {} relationships, {} errors", datasets.len(), relationships.len(), err.len() - before));
    (ok, err)
}
