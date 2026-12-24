//! Repeated lookups: Invariant's resolver index against the equivalent uncached SPARQL, both
//! reading the same published revision of the same on-disk store, in the same process, on one
//! thread, with the same (absent) permission checks.

use crate::dataset::{self, Lookup, LookupKind, Spec, BASE};
use crate::stats::{summarize, Summary};
use anyhow::{Result, anyhow};
use invariant_semantic::resolve::{Resolution, ResolverIndex};
use invariant_semantic::store::KnowledgeStore;
use oxigraph::model::*;
use serde::Serialize;
use std::time::{Duration, Instant};

const PROLOGUE: &str = "PREFIX inv: <https://w3id.org/invariant/ns#>\nPREFIX skos: <http://www.w3.org/2004/02/skos/core#>\n";

/// Step 1, as the resolver does it: the approved mapping of this raw value in this field,
/// returned with the same payload (English label and external link).
pub const Q_FIELD: &str = r#"SELECT ?e ?label ?link WHERE {
  GRAPH ?g { ?fv inv:field ?field ; inv:value ?value ; inv:denotes ?e }
  OPTIONAL { GRAPH ?g2 { ?e skos:prefLabel ?label FILTER(LANG(?label) = "en") } }
  OPTIONAL { GRAPH ?g3 { ?e skos:exactMatch ?link } }
} LIMIT 4"#;

/// Step 2: a notation or label in the field's code list. SPARQL is handed the exact literal
/// forms that exist (plain, @en, @fr); it does no Unicode or case normalisation, which favours it.
pub const Q_ALIAS: &str = r#"SELECT DISTINCT ?e ?label ?link WHERE {
  GRAPH ?gm { ?field inv:usesCodeList ?scheme }
  { GRAPH ?g { ?e skos:notation|skos:prefLabel|skos:altLabel ?v0 } }
  UNION { GRAPH ?g { ?e skos:prefLabel|skos:altLabel ?v1 } }
  UNION { GRAPH ?g { ?e skos:prefLabel|skos:altLabel ?v2 } }
  GRAPH ?gs { ?e skos:inScheme ?scheme }
  OPTIONAL { GRAPH ?g2 { ?e skos:prefLabel ?label FILTER(LANG(?label) = "en") } }
  OPTIONAL { GRAPH ?g3 { ?e skos:exactMatch ?link } }
} LIMIT 4"#;

pub fn sparql_resolve(ks: &KnowledgeStore, l: &Lookup) -> Result<Option<String>> {
    let field: Term = dataset::field(l.field).into();
    let q1 = format!("{PROLOGUE}{Q_FIELD}");
    let t = ks.sparql(&q1, &[("field".into(), field.clone()), ("value".into(), Literal::new_simple_literal(&l.value).into())])?.table()?;
    if let Some(Some(Term::NamedNode(e))) = t.rows.first().map(|r| r[0].clone()) {
        return Ok(Some(e.as_str().to_string()));
    }
    let q2 = format!("{PROLOGUE}{Q_ALIAS}");
    let t = ks
        .sparql(
            &q2,
            &[
                ("field".into(), field),
                ("v0".into(), Literal::new_simple_literal(&l.value).into()),
                ("v1".into(), Literal::new_language_tagged_literal_unchecked(&l.value, "en").into()),
                ("v2".into(), Literal::new_language_tagged_literal_unchecked(&l.value, "fr").into()),
            ],
        )?
        .table()?;
    let mut ents: Vec<String> = t.rows.iter().filter_map(|r| match &r[0] { Some(Term::NamedNode(n)) => Some(n.as_str().to_string()), _ => None }).collect();
    ents.dedup();
    Ok(if ents.len() == 1 { ents.pop() } else { None })
}

pub fn resolver_resolve(ix: &ResolverIndex, l: &Lookup) -> Option<String> {
    let f = dataset::field(l.field);
    match ix.resolve(&l.value, Some(f.as_str())) {
        Resolution::Resolved { entity, .. } => Some(entity.iri),
        _ => None,
    }
}

#[derive(Serialize)]
pub struct LookupReport {
    pub lookups: usize,
    pub mix: serde_json::Value,
    pub sparql: Summary,
    pub resolver: Summary,
    pub speedup_p50: f64,
    pub speedup_p95: f64,
    pub speedup_mean: f64,
    pub disagreements: usize,
    pub wrong_vs_expected: usize,
    pub index: serde_json::Value,
}

pub fn run(ks: &KnowledgeStore, spec: &Spec, n: usize) -> Result<LookupReport> {
    let work = dataset::lookups(spec, n, 7);
    let warm = dataset::lookups(spec, 2000, 99);
    let t0 = Instant::now();
    let ix = ResolverIndex::build(ks.raw(), ks.head(), BASE);
    let build_ms = t0.elapsed().as_secs_f64() * 1000.0;
    for l in &warm {
        sparql_resolve(ks, l)?;
        resolver_resolve(&ix, l);
    }
    let mut ts = Vec::with_capacity(n);
    let mut sp_out = Vec::with_capacity(n);
    for l in &work {
        let t = Instant::now();
        let r = sparql_resolve(ks, l)?;
        ts.push(t.elapsed());
        sp_out.push(r);
    }
    let mut tr: Vec<Duration> = Vec::with_capacity(n);
    let mut rs_out = Vec::with_capacity(n);
    for l in &work {
        let t = Instant::now();
        let r = resolver_resolve(&ix, l);
        tr.push(t.elapsed());
        rs_out.push(std::hint::black_box(r));
    }
    let disagreements = sp_out.iter().zip(&rs_out).filter(|(a, b)| a != b).count();
    let wrong = work.iter().zip(&rs_out).filter(|(l, r)| l.expect.as_ref() != r.as_ref()).count();
    let (s, r) = (summarize(&ts), summarize(&tr));
    let count = |k: LookupKind| work.iter().filter(|l| l.kind == k).count();
    if disagreements > 0 {
        let (i, _) = sp_out.iter().zip(&rs_out).enumerate().find(|(_, (a, b))| a != b).map(|(i, x)| (i, x)).ok_or_else(|| anyhow!("?"))?;
        eprintln!("first disagreement: {:?} sparql={:?} resolver={:?}", work[i], sp_out[i], rs_out[i]);
    }
    Ok(LookupReport {
        lookups: n,
        mix: serde_json::json!({
            "field_mapping": count(LookupKind::FieldMapping),
            "code_list_alias": count(LookupKind::CodeListAlias),
            "unknown": count(LookupKind::Unknown),
        }),
        speedup_p50: s.p50_us / r.p50_us,
        speedup_p95: s.p95_us / r.p95_us,
        speedup_mean: s.mean_us / r.mean_us,
        sparql: s,
        resolver: r,
        disagreements,
        wrong_vs_expected: wrong,
        index: serde_json::json!({
            "build_ms": build_ms,
            "entities": ix.stats.entities,
            "aliases": ix.stats.aliases,
            "field_values": ix.stats.field_values,
        }),
    })
}
