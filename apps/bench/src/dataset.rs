//! Deterministic synthetic knowledge graph shaped like Invariant's own layers: code-list
//! entities (with colliding notations across schemes, like "DE"), field-specific value
//! mappings, and physical metadata. Same seed, same quads, every run.

use oxigraph::model::*;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

pub const BASE: &str = "https://kg.example.com/";
pub const INV: &str = "https://w3id.org/invariant/ns#";
pub const SKOS: &str = "http://www.w3.org/2004/02/skos/core#";
pub const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
pub const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Spec {
    pub schemes: usize,
    pub per_scheme: usize,
    pub fields: usize,
    pub values_per_field: usize,
    pub columns: usize,
}

impl Spec {
    /// About `n` triples: 45% entities (9 each), 40% field values (5 each), 15% columns (5 each).
    pub fn for_triples(n: usize) -> Spec {
        let schemes = 20;
        let fields = 100;
        Spec {
            schemes,
            per_scheme: (n * 45 / 100 / 9 / schemes).max(10),
            fields,
            values_per_field: (n * 40 / 100 / 5 / fields).max(10),
            columns: (n * 15 / 100 / 5).max(10),
        }
    }
}

fn nn(s: String) -> NamedNode {
    NamedNode::new_unchecked(s)
}
fn p(ns: &str, local: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("{ns}{local}"))
}

pub fn graph(layer: &str) -> NamedNode {
    nn(format!("{BASE}graph/{layer}/bench"))
}
pub fn entity(s: usize, i: usize) -> NamedNode {
    nn(format!("{BASE}entity/s{s}/e{i}"))
}
pub fn scheme(s: usize) -> NamedNode {
    nn(format!("{BASE}codelist/s{s}"))
}
/// Field IRIs follow Invariant's source/{source}/{catalog}/{schema}/{table}/{column} layout.
pub fn field(f: usize) -> NamedNode {
    nn(format!("{BASE}source/erp/erp/sales/t{}/c{f}", f / 10))
}
pub fn field_scheme(spec: &Spec, f: usize) -> usize {
    f % spec.schemes
}
/// The entity and raw spelling that value `v` of field `f` maps to.
pub fn field_value(spec: &Spec, f: usize, v: usize) -> (usize, String) {
    let s = field_scheme(spec, f);
    let i = (f * 7919 + v * 104_729) % spec.per_scheme;
    let raw = match v % 4 {
        0 => format!("C{i:05}"),
        1 => format!("Name {s}-{i}"),
        2 => format!("name {s}-{i}"),
        _ => format!("S{s}C{i:05}"),
    };
    (i, raw)
}

pub fn generate(spec: &Spec) -> Vec<Quad> {
    let mut out = Vec::with_capacity(spec.schemes * spec.per_scheme * 9 + spec.fields * spec.values_per_field * 5 + spec.columns * 5);
    let ge = graph("entities");
    let gm = graph("mapping");
    let gp = graph("physical");
    let ty = nn(RDF_TYPE.into());
    let concept = p(SKOS, "Concept");
    for s in 0..spec.schemes {
        let class = nn(format!("{BASE}ontology/bench#Class{s}"));
        let sch = scheme(s);
        out.push(Quad::new(sch.clone(), ty.clone(), p(SKOS, "ConceptScheme"), ge.clone()));
        for i in 0..spec.per_scheme {
            let e = entity(s, i);
            let mut add = |pred: NamedNode, o: Term| out.push(Quad::new(e.clone(), pred, o, ge.clone()));
            add(ty.clone(), concept.clone().into());
            add(ty.clone(), class.clone().into());
            add(p(SKOS, "inScheme"), sch.clone().into());
            add(p(SKOS, "prefLabel"), Literal::new_language_tagged_literal_unchecked(format!("Name {s}-{i}"), "en").into());
            add(p(SKOS, "prefLabel"), Literal::new_language_tagged_literal_unchecked(format!("Nom {s}-{i}"), "fr").into());
            add(p(SKOS, "altLabel"), Literal::new_language_tagged_literal_unchecked(format!("Alias {s}-{i}"), "en").into());
            // Collides across schemes on purpose (like "DE" for Germany and Delaware).
            add(p(SKOS, "notation"), Literal::new_simple_literal(format!("C{i:05}")).into());
            add(p(SKOS, "notation"), Literal::new_simple_literal(format!("S{s}C{i:05}")).into());
            add(p(SKOS, "exactMatch"), nn(format!("http://www.wikidata.org/entity/Q{}", 1_000_000 + s * spec.per_scheme + i)).into());
        }
    }
    let mut rng = StdRng::seed_from_u64(42);
    for f in 0..spec.fields {
        let fld = field(f);
        out.push(Quad::new(fld.clone(), p(INV, "usesCodeList"), scheme(field_scheme(spec, f)), gm.clone()));
        for v in 0..spec.values_per_field {
            let (i, raw) = field_value(spec, f, v);
            let fv = nn(format!("{}/value/v{v}", fld.as_str()));
            let mut add = |pred: NamedNode, o: Term| out.push(Quad::new(fv.clone(), pred, o, gm.clone()));
            add(ty.clone(), p(INV, "FieldValue").into());
            add(p(INV, "field"), fld.clone().into());
            add(p(INV, "value"), Literal::new_simple_literal(raw).into());
            add(p(INV, "denotes"), entity(field_scheme(spec, f), i).into());
            add(p(INV, "occurrences"), Literal::from(rng.random_range(1..5000_i64)).into());
        }
    }
    for c in 0..spec.columns {
        let col = nn(format!("{BASE}source/erp/erp/phys/t{}/x{c}", c / 20));
        let tbl = nn(format!("{BASE}source/erp/erp/phys/t{}", c / 20));
        let mut add = |pred: NamedNode, o: Term| out.push(Quad::new(col.clone(), pred, o, gp.clone()));
        add(ty.clone(), p("http://www.w3.org/ns/csvw#", "Column").into());
        add(p(RDFS, "label"), Literal::new_simple_literal(format!("x{c}")).into());
        add(p(INV, "dataType"), Literal::new_simple_literal("text").into());
        add(p("http://purl.org/dc/terms/", "isPartOf"), tbl.into());
        add(p(RDFS, "comment"), Literal::new_simple_literal(format!("Column {c} of a physical table")).into());
    }
    out
}

/// One lookup of the workload: a raw value seen in a field, and the entity it should resolve to.
#[derive(Clone, Debug)]
pub struct Lookup {
    pub field: usize,
    pub value: String,
    pub kind: LookupKind,
    pub expect: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub enum LookupKind {
    /// Raw value with an approved field-specific mapping.
    FieldMapping,
    /// No mapping for this field, but an alias in the field's code list.
    CodeListAlias,
    /// Nothing matches.
    Unknown,
}

/// 85% field mappings, 10% code-list aliases, 5% unknown values.
pub fn lookups(spec: &Spec, n: usize, seed: u64) -> Vec<Lookup> {
    let mut rng = StdRng::seed_from_u64(seed);
    (0..n)
        .map(|k| {
            let f = rng.random_range(0..spec.fields);
            let s = field_scheme(spec, f);
            let roll = rng.random_range(0..100);
            if roll < 85 {
                let v = rng.random_range(0..spec.values_per_field);
                let (i, raw) = field_value(spec, f, v);
                Lookup { field: f, value: raw, kind: LookupKind::FieldMapping, expect: Some(entity(s, i).as_str().to_string()) }
            } else if roll < 95 {
                let i = rng.random_range(0..spec.per_scheme);
                Lookup { field: f, value: format!("Alias {s}-{i}"), kind: LookupKind::CodeListAlias, expect: Some(entity(s, i).as_str().to_string()) }
            } else {
                Lookup { field: f, value: format!("zz-unknown-{k}"), kind: LookupKind::Unknown, expect: None }
            }
        })
        .collect()
}
