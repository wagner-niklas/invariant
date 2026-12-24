//! SHACL Core validation of the published RDF graph and the explicitly activated shapes.

#![cfg_attr(not(feature = "validation"), allow(dead_code, unused_imports))]

use crate::store::Changeset;
use anyhow::{Context, Result, bail};
use invariant_core::vocab::{self, Iris, Layer, csvw, inv, nn, rdf, rdfs, rr, sh};
use oxigraph::io::{RdfFormat, RdfParser, RdfSerializer};
use oxigraph::model::*;
use oxigraph::store::Store;
#[cfg(feature = "validation")]
use rudof_rdf::rdf_core::BuildRDF;
#[cfg(feature = "validation")]
use rudof_rdf::rdf_impl::OxigraphInMemory;
use serde::Serialize;
#[cfg(feature = "validation")]
use shacl::rdf::ShaclParser;
#[cfg(feature = "validation")]
use shacl::validator::processor::{GraphValidation, ShaclProcessor};
#[cfg(feature = "validation")]
use shacl::validator::report::ValidationReport as EngineReport;
#[cfg(feature = "validation")]
use shacl::validator::store::Graph;
#[cfg(feature = "validation")]
use shacl::validator::{RecursionSemantics, ShaclConfig, ShaclValidationMode};
use std::collections::{HashMap, HashSet};

const SH: &str = vocab::SH;
const BUILTIN: &str = include_str!("../../../vocab/shapes.ttl");

#[derive(Clone, Debug, Serialize)]
pub struct Violation {
    pub focus: String,
    pub path: String,
    pub shape: String,
    pub constraint: String,
    pub message: String,
    pub severity: String,
    pub value: Option<String>,
}

impl Violation {
    pub fn blocks(&self) -> bool {
        !matches!(self.severity.as_str(), "Info" | "Warning")
    }

    fn key(&self) -> (&str, &str, &str, &str, &str, Option<&str>) {
        (&self.focus, &self.path, &self.shape, &self.constraint, &self.severity, self.value.as_deref())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ValidationReport {
    pub conforms: bool,
    pub focus_nodes: usize,
    pub violations: Vec<Violation>,
    /// Standards-based RDF result graph. The JSON fields above are a UI summary.
    pub rdf_turtle: String,
}

#[derive(Debug)]
pub struct ValidationFailure(pub ValidationReport);

impl std::fmt::Display for ValidationFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "SHACL validation failed")?;
        for violation in self.0.violations.iter().filter(|v| v.blocks()).take(3) {
            write!(formatter, ". {} {} {}", violation.focus, violation.constraint, violation.message)?;
        }
        Ok(())
    }
}

impl std::error::Error for ValidationFailure {}

pub fn active_shapes_graph(iris: &Iris) -> NamedNode {
    nn(&format!("{}graph/validation/shapes", iris.base))
}

fn builtin_quads(iris: &Iris) -> Result<Vec<Quad>> {
    RdfParser::from_format(RdfFormat::Turtle)
        .with_base_iri(&iris.base)?
        .with_default_graph(iris.graph(Layer::Rules, "shapes"))
        .for_reader(BUILTIN.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .context("reading packaged SHACL shapes")
}

/// Whether a graph store has all of these statements, whatever their blank nodes are called.
pub fn has_all(store: &Store, quads: &[Quad]) -> bool {
    type Said = HashMap<(GraphName, NamedOrBlankNode), Vec<(NamedNode, Term)>>;
    /// A statement's object, with what is said about a blank node in place of its name.
    fn text(said: &Said, g: &GraphName, t: &Term, within: &mut Vec<BlankNode>) -> String {
        let Term::BlankNode(b) = t else { return t.to_string() };
        if within.contains(b) {
            return "[again]".into();
        }
        within.push(b.clone());
        let mut all: Vec<String> = said.get(&(g.clone(), b.clone().into())).into_iter().flatten().map(|(p, o)| format!("{p} {}", text(said, g, o, within))).collect();
        within.pop();
        all.sort();
        format!("[{}]", all.join("; "))
    }
    let read = |quads: &mut dyn Iterator<Item = Quad>| -> HashSet<String> {
        let mut said = Said::new();
        for q in quads {
            said.entry((q.graph_name, q.subject)).or_default().push((q.predicate, q.object));
        }
        let inner: HashSet<&Term> = said.values().flatten().map(|(_, o)| o).collect();
        // What is said about a blank node is part of the statement that leads to it.
        said.iter()
            .filter(|((_, s), _)| !matches!(s, NamedOrBlankNode::BlankNode(b) if inner.contains(&Term::from(b.clone()))))
            .flat_map(|((g, s), all)| {
                let s = if let NamedOrBlankNode::NamedNode(n) = s { n.to_string() } else { "[]".into() };
                let said = &said;
                all.iter().map(move |(p, o)| format!("{g} {s} {p} {}", text(said, g, o, &mut vec![])))
            })
            .collect()
    };
    let graphs: HashSet<&GraphName> = quads.iter().map(|q| &q.graph_name).collect();
    let here = read(&mut graphs.into_iter().flat_map(|g| store.quads_for_pattern(None, None, None, Some(g.as_ref())).flatten()));
    read(&mut quads.iter().cloned()).is_subset(&here)
}

pub fn builtin_shapes(iris: &Iris) -> Result<Changeset> {
    let g = iris.graph(Layer::Rules, "shapes");
    let mut cs = crate::reference::graph_description(iris, Layer::Rules, "shapes", "shared", "Invariant SHACL shapes");
    cs.added.extend(builtin_quads(iris)?);
    let shape = |local: &str| nn(&format!("{}ontology/shapes#{local}", iris.base));
    let rule_of = |cs: &mut Changeset, shape_local: &str, title: &str, definition: &str, applies: NamedNodeRef| {
        let r = iris.rule(&format!("builtin-{}", shape_local.trim_end_matches("Shape").to_ascii_lowercase()));
        cs.add(r.clone(), rdf::TYPE.into_owned(), inv::RULE.into_owned(), &g);
        cs.add(r.clone(), vocab::dct::TITLE.into_owned(), Literal::new_language_tagged_literal_unchecked(title, "en"), &g);
        cs.add(r.clone(), vocab::skos::DEFINITION.into_owned(), Literal::new_language_tagged_literal_unchecked(definition, "en"), &g);
        cs.add(r.clone(), inv::APPLIES_TO.into_owned(), applies.into_owned(), &g);
        cs.add(r.clone(), sh::SEVERITY.into_owned(), vocab::sh::VIOLATION.into_owned(), &g);
        cs.add(r.clone(), inv::CHECK_LANGUAGE.into_owned(), Literal::new_simple_literal("shacl"), &g);
        cs.add(r.clone(), inv::CHECK.into_owned(), shape(shape_local), &g);
        cs.add(r, inv::OWNER.into_owned(), Literal::new_simple_literal("Invariant"), &g);
    };
    rule_of(
        &mut cs,
        "FieldValueShape",
        "A field value names its column once and maps to at most one entity",
        "Every extracted value belongs to exactly one column, keeps its raw text, and denotes at most one entity.",
        inv::FIELD_VALUE,
    );
    rule_of(
        &mut cs,
        "MappingAssertionShape",
        "Every mapping records what it links and how",
        "A mapping assertion has one subject, one object, the method that produced it and at most one confidence.",
        inv::MAPPING_ASSERTION,
    );
    rule_of(
        &mut cs,
        "LinkAssertionShape",
        "External links carry a link type and a licence",
        "A link to Wikidata, GeoNames or another reference states whether it is an exact match, a close match or identity, and the licence of the target.",
        inv::LINK_ASSERTION,
    );
    rule_of(&mut cs, "ColumnShape", "Columns belong to one table and have a type", "Every discovered column sits in exactly one table and records its native data type.", csvw::COLUMN);
    rule_of(
        &mut cs,
        "ConceptShape",
        "Concepts and entities have one label per language and a scheme",
        "Every concept or code value has a preferred label, at most one per language, and belongs to a scheme.",
        vocab::skos::CONCEPT,
    );
    rule_of(
        &mut cs,
        "ViewShape",
        "Views have a SQL name, one definition and a title",
        "A governed view is queryable as views.<name>, where the name is lower-case letters, digits and underscores, and it has exactly one SQL definition.",
        rr::R2RML_VIEW,
    );
    rule_of(&mut cs, "RuleShape", "Rules are documented and attached", "A rule has a title, a definition, a severity (block, warn or info) and applies to at least one resource.", inv::RULE);
    rule_of(
        &mut cs,
        "MetricShape",
        "A term is calculated in one way",
        "A metric has a SQL name and one SQL definition over one table or view, and calculates one concept. A concept has at most one metric.",
        inv::METRIC,
    );
    Ok(cs)
}

/// The activation endpoint accepts SHACL Core only. Application SPARQL rules go
/// through their own reviewed workflow. Shape graphs never trigger remote imports.
pub fn check_shape_vocabulary(quads: &[Quad]) -> Result<()> {
    for q in quads {
        let predicate = q.predicate.as_str();
        if predicate == vocab::owl::IMPORTS.as_str() {
            bail!("shape activation does not load owl:imports; include the imported Core shapes explicitly");
        }
        if let Some(local) = predicate.strip_prefix(SH)
            && !matches!(
                local,
                "targetNode"
                    | "targetClass"
                    | "targetSubjectsOf"
                    | "targetObjectsOf"
                    | "property"
                    | "path"
                    | "inversePath"
                    | "alternativePath"
                    | "zeroOrMorePath"
                    | "oneOrMorePath"
                    | "zeroOrOnePath"
                    | "severity"
                    | "message"
                    | "name"
                    | "description"
                    | "group"
                    | "order"
                    | "deactivated"
                    | "class"
                    | "datatype"
                    | "nodeKind"
                    | "minCount"
                    | "maxCount"
                    | "minExclusive"
                    | "minInclusive"
                    | "maxExclusive"
                    | "maxInclusive"
                    | "minLength"
                    | "maxLength"
                    | "pattern"
                    | "flags"
                    | "languageIn"
                    | "uniqueLang"
                    | "equals"
                    | "disjoint"
                    | "lessThan"
                    | "lessThanOrEquals"
                    | "not"
                    | "and"
                    | "or"
                    | "xone"
                    | "node"
                    | "qualifiedValueShape"
                    | "qualifiedMinCount"
                    | "qualifiedMaxCount"
                    | "qualifiedValueShapesDisjoint"
                    | "closed"
                    | "ignoredProperties"
                    | "hasValue"
                    | "in"
            )
        {
            bail!("unsupported SHACL Core activation predicate {predicate}");
        }
        if q.predicate == rdf::TYPE
            && matches!(&q.object, Term::NamedNode(iri) if iri.as_str().starts_with(SH) &&
                !matches!(iri.as_str().strip_prefix(SH), Some("Shape" | "NodeShape" | "PropertyShape" | "PropertyGroup")))
        {
            bail!("unsupported SHACL Core activation type {}", q.object);
        }
    }
    Ok(())
}

pub fn is_validation_data(iris: &Iris, graph: &GraphName) -> bool {
    match graph {
        GraphName::NamedNode(g) => {
            g.as_ref() != active_shapes_graph(iris).as_ref() && g.as_ref() != iris.graph(Layer::Rules, "shapes").as_ref() && !g.as_str().starts_with(&format!("{}graph/system/", iris.base))
        }
        _ => true,
    }
}

#[cfg(feature = "validation")]
struct ValidationGraphs {
    data: OxigraphInMemory,
    shapes: OxigraphInMemory,
}

/// What a change can affect: only these resources are validated again.
struct Part {
    focus: HashSet<NamedOrBlankNode>,
    data: Vec<Quad>,
}

/// What a shape looks at beyond the statements of the resource it is about.
#[derive(Default)]
struct Reach {
    /// Paths whose values must have a class.
    typed: HashSet<NamedNode>,
    /// Paths that are followed backwards.
    inverse: HashSet<NamedNode>,
    /// Classes that shapes are about or ask for.
    classes: HashSet<NamedNode>,
}

/// How far the shapes look, or `None` when one of them looks further than a direct neighbour.
fn reach(shapes: &[Quad]) -> Option<Reach> {
    let mut out = Reach::default();
    let mut paths: HashMap<&NamedOrBlankNode, &Term> = HashMap::new();
    let mut inverse: HashMap<Term, &NamedNode> = HashMap::new();
    for q in shapes {
        match q.predicate.as_str().strip_prefix(SH) {
            Some("path") => drop(paths.insert(&q.subject, &q.object)),
            Some("inversePath") => {
                let Term::NamedNode(p) = &q.object else { return None };
                inverse.insert(q.subject.clone().into(), p);
            }
            // About whatever a property points at: that is seen from there.
            Some("targetObjectsOf") => {
                let Term::NamedNode(p) = &q.object else { return None };
                out.inverse.insert(p.clone());
            }
            Some("targetClass" | "class") => {
                let Term::NamedNode(c) = &q.object else { return None };
                out.classes.insert(c.clone());
            }
            Some("node" | "qualifiedValueShape" | "targetNode" | "alternativePath" | "zeroOrMorePath" | "oneOrMorePath" | "zeroOrOnePath") => return None,
            // A shape that is a class too is about its instances.
            None if q.predicate == rdf::TYPE && [vocab::owl::CLASS, rdfs::CLASS].iter().any(|c| q.object == Term::NamedNode(c.into_owned())) => return None,
            _ => {}
        }
    }
    for q in shapes {
        let Some(path) = paths.get(&q.subject) else { continue };
        match q.predicate.as_str().strip_prefix(SH) {
            Some("path") => match path {
                Term::NamedNode(_) => {}
                other => drop(out.inverse.insert((*inverse.get(*other)?).clone())),
            },
            Some("class") => match path {
                Term::NamedNode(p) => drop(out.typed.insert(p.clone())),
                _ => return None,
            },
            // These are about the values of the path, which are not looked into here.
            Some("property" | "not" | "and" | "or" | "xone") => return None,
            _ => {}
        }
    }
    Some(out)
}

/// The statements of the dataset after a change.
pub(crate) struct After<'a> {
    pub store: &'a Store,
    pub removed: HashSet<&'a Quad>,
    pub added: HashMap<&'a NamedOrBlankNode, Vec<&'a Quad>>,
}

impl<'a> After<'a> {
    pub fn new(store: &'a Store, changes: &'a Changeset) -> Self {
        let mut added: HashMap<_, Vec<_>> = HashMap::new();
        for q in &changes.added {
            added.entry(&q.subject).or_default().push(q);
        }
        After { store, removed: changes.removed.iter().collect(), added }
    }

    fn about(&self, s: &NamedOrBlankNode, p: Option<NamedNodeRef>) -> Vec<Quad> {
        self.store
            .quads_for_pattern(Some(s.as_ref()), p, None, None)
            .flatten()
            .filter(|q| !self.removed.contains(q))
            .chain(self.added.get(s).into_iter().flatten().filter(|q| p.is_none_or(|p| q.predicate == p)).map(|q| (*q).clone()))
            .collect()
    }

    /// Is `class` one of these, or below one of them, before or after the change?
    pub fn below(&self, class: &NamedNode, classes: &dyn Fn(&NamedNode) -> bool) -> bool {
        let mut seen = HashSet::new();
        let mut next = vec![class.clone()];
        while let Some(c) = next.pop() {
            if classes(&c) {
                return true;
            }
            if seen.insert(c.clone()) {
                let s = NamedOrBlankNode::from(c);
                let above = self
                    .store
                    .quads_for_pattern(Some(s.as_ref()), Some(rdfs::SUBCLASSOF), None, None)
                    .flatten()
                    .chain(self.added.get(&s).into_iter().flatten().filter(|q| q.predicate == rdfs::SUBCLASSOF).map(|q| (*q).clone()));
                next.extend(above.filter_map(|q| if let Term::NamedNode(n) = q.object { Some(n) } else { None }));
            }
        }
        false
    }
}

fn resource(t: &Term) -> Option<NamedOrBlankNode> {
    match t {
        Term::NamedNode(n) => Some(n.clone().into()),
        Term::BlankNode(b) => Some(b.clone().into()),
        _ => None,
    }
}

/// The resources whose result a change can alter, with every statement that decides it. `None`
/// when that cannot be told from their direct neighbours: then everything is validated.
fn part(iris: &Iris, store: &Store, changes: &Changeset, basis: &Changeset, shapes: &[Quad]) -> Option<Part> {
    let reach = reach(shapes)?;
    let known = After::new(store, changes);
    let after = After::new(store, basis);
    let mut focus: HashSet<NamedOrBlankNode> = HashSet::new();
    let mut retyped: HashSet<Term> = HashSet::new();
    for q in changes.added.iter().chain(&changes.removed).filter(|q| is_validation_data(iris, &q.graph_name)) {
        focus.insert(q.subject.clone());
        if reach.inverse.contains(&q.predicate) {
            focus.extend(resource(&q.object));
        }
        if q.predicate == rdf::TYPE {
            retyped.insert(q.subject.clone().into());
        }
        if q.predicate == rdfs::SUBCLASSOF && matches!(&q.object, Term::NamedNode(c) if known.below(c, &|c| reach.classes.contains(c))) {
            return None;
        }
    }
    // What points at something of another type now.
    for p in &reach.typed {
        for x in &retyped {
            focus.extend(store.quads_for_pattern(None, Some(p.as_ref()), Some(x.as_ref()), None).flatten().map(|q| q.subject));
        }
        focus.extend(changes.added.iter().filter(|q| q.predicate == *p && retyped.contains(&q.object)).map(|q| q.subject.clone()));
    }
    let mut data = vec![];
    let mut values: HashSet<NamedOrBlankNode> = HashSet::new();
    for f in &focus {
        let about = after.about(f, None);
        values.extend(about.iter().filter(|q| reach.typed.contains(&q.predicate)).filter_map(|q| resource(&q.object)));
        data.extend(about);
    }
    for v in values.difference(&focus) {
        data.extend(after.about(v, Some(rdf::TYPE)));
    }
    for p in &reach.inverse {
        for f in &focus {
            data.extend(store.quads_for_pattern(None, Some(p.as_ref()), Some(f.as_ref().into()), None).flatten().filter(|q| !after.removed.contains(q)));
        }
        data.extend(basis.added.iter().filter(|q| q.predicate == *p).cloned());
    }
    data.extend(store.quads_for_pattern(None, Some(rdfs::SUBCLASSOF), None, None).flatten().filter(|q| !after.removed.contains(q)));
    data.extend(basis.added.iter().filter(|q| q.predicate == rdfs::SUBCLASSOF).cloned());
    data.retain(|q| is_validation_data(iris, &q.graph_name));
    Some(Part { focus, data })
}

#[cfg(feature = "validation")]
/// The violations in the dataset with `basis` applied, among what `changes` can affect.
fn violations(iris: &Iris, store: &Store, basis: &Changeset, changes: &Changeset) -> Result<(EngineReport, Vec<(usize, Violation)>)> {
    let active = GraphName::from(active_shapes_graph(iris));
    let all = |raw: EngineReport| {
        let list = raw.results().iter().map(violation).enumerate().collect();
        (raw, list)
    };
    // New shapes apply to everything.
    if changes.added.iter().chain(&changes.removed).any(|q| q.graph_name == active) {
        return Ok(all(validate_graphs(graphs(iris, store, basis)?)?));
    }
    let own: Vec<Quad> = store.quads_for_pattern(None, None, None, Some(active.as_ref())).collect::<Result<_, _>>()?;
    let mut shape_quads = builtin_quads(iris)?;
    shape_quads.extend(own.iter().cloned());
    let Some(part) = part(iris, store, changes, basis, &shape_quads) else {
        return Ok(all(validate_graphs(graphs(iris, store, basis)?)?));
    };
    check_shape_vocabulary(&own)?;
    let (mut data, mut shapes) = (OxigraphInMemory::new(), OxigraphInMemory::new());
    for q in part.data {
        data.add_triple(q.subject, q.predicate, q.object)?;
    }
    for q in shape_quads {
        shapes.add_triple(q.subject, q.predicate, q.object)?;
    }
    let raw = validate_graphs(ValidationGraphs { data, shapes })?;
    // The neighbours are there in part only: what is said about them does not count.
    let focus: HashSet<String> = part
        .focus
        .iter()
        .map(|f| match f {
            NamedOrBlankNode::NamedNode(n) => n.as_str().to_string(),
            NamedOrBlankNode::BlankNode(b) => b.to_string(),
        })
        .collect();
    let list = raw.results().iter().map(violation).enumerate().filter(|(_, v)| focus.contains(&v.focus)).collect();
    Ok((raw, list))
}

#[cfg(feature = "validation")]
fn graphs(iris: &Iris, store: &Store, changes: &Changeset) -> Result<ValidationGraphs> {
    let mut data = OxigraphInMemory::new();
    let mut shapes = OxigraphInMemory::new();
    let mut active_quads = Vec::new();
    let active = active_shapes_graph(iris);
    let builtin = iris.graph(Layer::Rules, "shapes");
    let system = format!("{}graph/system/", iris.base);
    let removed: HashSet<_> = changes.removed.iter().collect();
    for q in builtin_quads(iris)? {
        shapes.add_triple(q.subject, q.predicate, q.object)?;
    }
    for q in store.iter().chain(changes.added.iter().cloned().map(Ok)) {
        let q = q?;
        if removed.contains(&q) {
            continue;
        }
        if let GraphName::NamedNode(graph) = &q.graph_name {
            if graph == &active {
                active_quads.push(q);
                continue;
            }
            if graph == &builtin || graph.as_str().starts_with(&system) {
                continue;
            }
        }
        data.add_triple(q.subject, q.predicate, q.object)?;
    }
    check_shape_vocabulary(&active_quads)?;
    for q in active_quads {
        shapes.add_triple(q.subject, q.predicate, q.object)?;
    }
    Ok(ValidationGraphs { data, shapes })
}

#[cfg(feature = "validation")]
fn validate_graphs(graphs: ValidationGraphs) -> Result<EngineReport> {
    let ast = ShaclParser::new(graphs.shapes).parse().context("SHACL shapes could not be parsed")?;
    let schema = ast.try_into().context("SHACL shapes could not be compiled")?;
    let mut engine = GraphValidation::new(Graph::from(graphs.data));
    let config = ShaclConfig::default().with_recursion_semantics(RecursionSemantics::None);
    engine.validate(&schema, &ShaclValidationMode::Native, &config).context("SHACL Core validation could not complete")
}

#[cfg(feature = "validation")]
fn violation(result: &shacl::validator::report::ValidationResult) -> Violation {
    let component = result.constraint_component().to_string();
    let local = component.trim_matches(['<', '>']).strip_prefix(SH).unwrap_or(&component);
    let constraint = local
        .strip_suffix("ConstraintComponent")
        .map_or_else(|| local.to_string(), |name| format!("sh:{}{}", name.chars().next().unwrap_or_default().to_ascii_lowercase(), name.get(1..).unwrap_or_default()));
    let message = result.message().get(None).cloned().or_else(|| result.message().iter().map(|(_, text)| text).min().cloned()).unwrap_or_else(|| format!("{constraint} constraint failed"));
    Violation {
        focus: result.focus_node().to_string(),
        path: result.path().map(ToString::to_string).unwrap_or_default(),
        shape: result.source().map(ToString::to_string).unwrap_or_default(),
        constraint,
        message,
        severity: result.severity().to_string(),
        value: result.value().map(ToString::to_string),
    }
}

#[cfg(feature = "validation")]
fn report(raw: EngineReport) -> Result<ValidationReport> {
    let mut graph = OxigraphInMemory::new();
    raw.to_rdf(&mut graph)?;
    let mut serializer = RdfSerializer::from_format(RdfFormat::Turtle).with_prefix("sh", SH)?.for_writer(Vec::new());
    for quad in graph.quads() {
        serializer.serialize_triple(&Triple::from(quad))?;
    }
    let mut violations: Vec<_> = raw.results().iter().map(violation).collect();
    violations.sort_by(|a, b| a.key().cmp(&b.key()));
    let focus_nodes = violations.iter().map(|v| &v.focus).collect::<HashSet<_>>().len();
    Ok(ValidationReport { conforms: violations.is_empty() && raw.conforms(), focus_nodes, violations, rdf_turtle: String::from_utf8(serializer.finish()?)? })
}

#[cfg(feature = "validation")]
pub fn validate_published(store: &Store, iris: &Iris) -> Result<ValidationReport> {
    report(validate_graphs(graphs(iris, store, &Changeset::default())?)?)
}

#[cfg(feature = "validation")]
/// Every revision is validated as it would be. Results that are there already may be repaired
/// one by one, but a revision cannot introduce new blocking ones. Resources that a change
/// cannot affect keep the result they have, so they are not validated again.
pub fn check_changeset(store: &Store, iris: &Iris, changes: &Changeset) -> Result<()> {
    let (raw, candidate) = violations(iris, store, changes, changes)?;
    if !candidate.iter().any(|(_, v)| v.blocks()) {
        return Ok(());
    }
    let (_, baseline) = violations(iris, store, &Changeset::default(), changes)?;
    let known: HashSet<_> = baseline.iter().map(|(_, v)| v.key()).collect();
    let introduced: Vec<_> = candidate.iter().filter(|(_, v)| v.blocks() && !known.contains(&v.key())).map(|(i, _)| raw.results()[*i].clone()).collect();
    if !introduced.is_empty() {
        return Err(ValidationFailure(report(raw.with_results(introduced).with_conforms(false))?).into());
    }
    Ok(())
}

#[cfg(all(test, feature = "validation"))]
mod tests {
    use super::*;
    use invariant_core::vocab::{csvw, dct, rr, sh};

    /// Whatever changes, validating the affected part finds what validating everything finds.
    #[test]
    fn a_part_gives_the_same_result_as_the_whole() {
        let iris = Iris::new("https://kg.test/");
        assert!(reach(&builtin_quads(&iris).unwrap()).is_some(), "the packaged shapes are validated in parts");
        let mut seed = 7u64;
        let mut pick = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let ns = |l: &str| nn(&format!("https://w3id.org/invariant/ns#{l}"));
        let skos = |l: &str| nn(&format!("http://www.w3.org/2004/02/skos/core#{l}"));
        let graphs_of: Vec<GraphName> = ["sources/a", "mappings/a", "concepts/a"].iter().map(|g| nn(&format!("https://kg.test/graph/{g}")).into()).collect();
        let things: Vec<NamedNode> = (0..8).map(|i| nn(&format!("https://kg.test/x/{i}"))).collect();
        let sub = nn("https://kg.test/Sub");
        let types =
            [csvw::TABLE.into_owned(), csvw::COLUMN.into_owned(), ns("FieldValue"), ns("Metric"), rr::R2RML_VIEW.into_owned(), ns("Rule"), skos("Concept"), sub.clone(), nn("https://kg.test/Other")];
        let links = [dct::IS_PART_OF.into_owned(), ns("field"), ns("calculates"), ns("denotes"), ns("excludedFrom"), dct::SOURCE.into_owned(), ns("appliesTo"), skos("inScheme"), ns("usesCodeList")];
        let texts = [
            ns("value"),
            ns("dataType"),
            dct::IDENTIFIER.into_owned(),
            rr::SQL_QUERY.into_owned(),
            sh::SEVERITY.into_owned(),
            skos("prefLabel"),
            skos("definition"),
            nn("http://purl.org/dc/terms/title"),
        ];
        let mut violations_seen = 0;
        for _ in 0..12 {
            let store = Store::new().unwrap();
            let mut random = |types_only: bool| {
                let s: NamedOrBlankNode = if pick(6) == 0 { BlankNode::new_unchecked("b").into() } else { things[pick(8)].clone().into() };
                let g = graphs_of[pick(3)].clone();
                match if types_only { 0 } else { pick(5) } {
                    0 | 1 => Quad::new(s, rdf::TYPE.into_owned(), types[pick(types.len())].clone(), g),
                    2 | 3 => Quad::new(s, links[pick(links.len())].clone(), things[pick(8)].clone(), g),
                    _ if pick(12) == 0 => Quad::new(sub.clone(), rdfs::SUBCLASSOF.into_owned(), types[pick(types.len())].clone(), g),
                    _ => Quad::new(s, texts[pick(texts.len())].clone(), Literal::new_simple_literal(["block", "abc", "x y"][pick(3)]), g),
                }
            };
            for i in 0..30 {
                store.insert(&random(i % 4 == 0)).unwrap();
            }
            for _ in 0..6 {
                let mut cs = Changeset::default();
                for _ in 0..3 {
                    let q = random(false);
                    if !store.contains(&q).unwrap() && !cs.added.contains(&q) {
                        cs.added.push(q)
                    }
                }
                cs.removed = store.iter().flatten().step_by(11).take(2).collect();
                let whole =
                    |basis: &Changeset| -> HashSet<_> { validate_graphs(graphs(&iris, &store, basis).unwrap()).unwrap().results().iter().map(violation).map(|v| format!("{:?}", v.key())).collect() };
                let of = |basis: &Changeset| -> HashSet<_> { violations(&iris, &store, basis, &cs).unwrap().1.iter().map(|(_, v)| format!("{:?}", v.key())).collect() };
                let none = Changeset::default();
                let (after, before) = (whole(&cs), whole(&none));
                let (part_after, part_before) = (of(&cs), of(&none));
                assert!(part_after.is_subset(&after) && part_before.is_subset(&before));
                assert_eq!(after.difference(&before).collect::<HashSet<_>>(), part_after.difference(&part_before).collect::<HashSet<_>>(), "{cs:?}");
                assert_eq!(before.difference(&after).collect::<HashSet<_>>(), part_before.difference(&part_after).collect::<HashSet<_>>(), "{cs:?}");
                violations_seen += after.difference(&before).count();
                for q in &cs.added {
                    store.insert(q).unwrap();
                }
                for q in &cs.removed {
                    store.remove(q).unwrap();
                }
            }
        }
        assert!(violations_seen > 20, "{violations_seen}");
    }

    #[test]
    #[ignore = "set INVARIANT_W3C_SHACL_FIXTURE to the official minCount-001.ttl"]
    fn w3c_min_count_report() {
        let path = std::env::var("INVARIANT_W3C_SHACL_FIXTURE").unwrap();
        let fixture = std::fs::read(path).unwrap();
        let quads: Vec<_> = RdfParser::from_format(RdfFormat::Turtle).with_base_iri("https://example.test/minCount-001.ttl").unwrap().for_reader(fixture.as_slice()).collect::<Result<_, _>>().unwrap();
        let mut data = OxigraphInMemory::new();
        for q in &quads {
            data.add_triple(q.subject.clone(), q.predicate.clone(), q.object.clone()).unwrap();
        }
        let raw = validate_graphs(ValidationGraphs { shapes: data.clone(), data }).unwrap();
        assert!(!raw.conforms());
        let report_node = &quads.iter().find(|q| q.predicate == rdf::TYPE && q.object == Term::NamedNode(nn("http://www.w3.org/ns/shacl#ValidationReport"))).unwrap().subject;
        let mut results = HashSet::new();
        for q in &quads {
            if &q.subject == report_node
                && q.predicate.as_str() == "http://www.w3.org/ns/shacl#result"
                && let Term::BlankNode(node) = &q.object
            {
                results.insert(NamedOrBlankNode::BlankNode(node.clone()));
            }
        }
        let mut expected = OxigraphInMemory::new();
        for q in quads.iter().filter(|q| &q.subject == report_node || results.contains(&q.subject)) {
            expected.add_triple(q.subject.clone(), q.predicate.clone(), q.object.clone()).unwrap();
        }
        let mut raw_rdf = OxigraphInMemory::new();
        raw.to_rdf(&mut raw_rdf).unwrap();
        let mut actual = OxigraphInMemory::new();
        for q in raw_rdf.quads() {
            if !matches!(q.predicate.as_str(), "http://www.w3.org/ns/shacl#resultMessage" | "http://www.w3.org/ns/shacl#detail") {
                actual.add_triple(q.subject, q.predicate, q.object).unwrap();
            }
        }
        assert!(expected.is_isomorphic(&actual));
    }

    #[test]
    fn candidate_checks_references_when_only_the_class_assertion_changes() {
        let iris = Iris::new("https://example.test/");
        let store = Store::new().unwrap();
        let data = crate::store::parse_nquads(
            r#"
            <https://example.test/value> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/invariant/ns#FieldValue> .
            <https://example.test/value> <https://w3id.org/invariant/ns#value> "one" .
            <https://example.test/value> <https://w3id.org/invariant/ns#field> <https://example.test/column> .
            <https://example.test/column> <https://w3id.org/invariant/ns#dataType> "text" <https://example.test/graph/source> .
            <https://example.test/column> <http://purl.org/dc/terms/isPartOf> <https://example.test/table> <https://example.test/graph/source> .
            <https://example.test/table> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/csvw#Table> <https://example.test/graph/source> .
            <https://example.test/column> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/csvw#Column> <https://example.test/graph/source> .
        "#,
        )
        .unwrap();
        for q in &data {
            store.insert(q).unwrap();
        }
        assert!(validate_published(&store, &iris).unwrap().conforms);
        let candidate = Changeset { added: vec![], removed: vec![data.last().unwrap().clone()] };
        assert!(check_changeset(&store, &iris, &candidate).unwrap_err().downcast_ref::<ValidationFailure>().is_some());
        assert!(validate_published(&store, &iris).unwrap().conforms);
    }
}
