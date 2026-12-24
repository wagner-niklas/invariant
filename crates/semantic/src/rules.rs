//! Documented rules, stored as SHACL shapes. A rule is readable text with an owner and a
//! severity, attached to concepts, columns, entity sets or any other resource. With a check
//! it is also a `sh:NodeShape` with `sh:targetNode` and a SHACL-SPARQL constraint: a SELECT
//! over the graph that binds `$this` to each target, where every result row is a violation.
//! `block` rules (sh:Violation) stop a publish; `warn` and `info` rules only report.
//!
//! Rules are proposed, reviewed and published like every other change.

use crate::reference;
use crate::review::{Evidence, Proposal, ProposalKind};
use crate::store::{Changeset, bind_params};
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{Iris, Layer, dct, inv, rdf, rdfs, sh, skos, sparql_prologue};
use oxigraph::model::*;
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::{Store, Transaction};
use serde::{Deserialize, Serialize};

const SH: &str = "http://www.w3.org/ns/shacl#";
fn sh(n: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("{SH}{n}"))
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize)]
pub struct RuleSpec {
    /// Stable identifier; derived from the title when empty.
    #[serde(default)]
    pub slug: String,
    pub title: String,
    pub definition: String,
    #[serde(default = "shared")]
    pub domain: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default = "warn")]
    pub severity: String,
    pub applies_to: Vec<String>,
    /// SHACL-SPARQL SELECT using `$this`; rows are violations. Empty: documented only.
    #[serde(default)]
    pub select: Option<String>,
}

fn shared() -> String {
    "shared".into()
}
fn warn() -> String {
    "warn".into()
}

#[derive(Clone, Debug, Serialize)]
pub struct Target {
    pub iri: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct RuleInfo {
    pub iri: String,
    pub slug: String,
    pub title: String,
    pub definition: String,
    pub domain: String,
    pub owner: String,
    pub severity: String,
    pub applies_to: Vec<Target>,
    /// The SHACL-SPARQL query, without the standard prefixes.
    pub select: Option<String>,
    pub builtin: bool,
}

/// SHACL's name for how serious a broken rule is.
pub fn severity_term(name: &str) -> NamedNodeRef<'static> {
    match name {
        "block" => sh::VIOLATION,
        "warn" => sh::WARNING,
        _ => sh::INFO,
    }
}

/// The word people read for a SHACL severity.
pub fn severity_name(iri: Option<&str>) -> &'static str {
    match iri {
        Some(i) if i == sh::VIOLATION.as_str() => "block",
        Some(i) if i == sh::WARNING.as_str() => "warn",
        _ => "info",
    }
}

pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').chars().take(60).collect::<String>();
    if out.is_empty() { "rule".into() } else { out }
}

/// The best human label of a resource.
pub fn label_of(store: &Store, iri: &str) -> String {
    let n = NamedNode::new_unchecked(iri);
    for p in [skos::PREF_LABEL, rdfs::LABEL, dct::TITLE] {
        let mut best: Option<(u8, String)> = None;
        for q in store.quads_for_pattern(Some(n.as_ref().into()), Some(p), None, None).flatten() {
            if let Term::Literal(l) = q.object {
                let r = if matches!(l.language(), None | Some("en")) { 0 } else { 1 };
                if best.as_ref().map(|b| r < b.0).unwrap_or(true) {
                    best = Some((r, l.value().to_string()));
                }
            }
        }
        if let Some(b) = best {
            return b.1;
        }
    }
    let t = iri.trim_end_matches('/');
    invariant_core::vocab::dec(t.rsplit(['/', '#']).next().unwrap_or(t))
}

/// Full query text as stored and executed: the standard prefixes plus the author's SELECT.
fn full_query(iris: &Iris, q: &str) -> String {
    if q.to_ascii_uppercase().contains("PREFIX INV:") { q.to_string() } else { format!("{}{q}", sparql_prologue(iris)) }
}

fn strip_prologue(q: &str) -> String {
    q.lines().filter(|l| !l.trim_start().to_ascii_uppercase().starts_with("PREFIX ")).collect::<Vec<_>>().join("\n").trim().to_string()
}

pub fn validate(store: &Store, iris: &Iris, spec: &RuleSpec) -> Result<()> {
    if spec.title.trim().is_empty() || spec.definition.trim().is_empty() {
        bail!("a rule needs a title and a definition");
    }
    if !["block", "warn", "info"].contains(&spec.severity.as_str()) {
        bail!("severity is block, warn or info");
    }
    if spec.applies_to.is_empty() {
        bail!("attach the rule to at least one concept, column or value dictionary");
    }
    for t in &spec.applies_to {
        let n = NamedNode::new(t).map_err(|_| anyhow!("{t} is not an IRI"))?;
        if !store.known(n.as_str()) {
            bail!("{t} is not in the published graph");
        }
    }
    match spec.select.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        None => {
            if spec.severity == "block" {
                bail!("a blocking rule needs a SPARQL check");
            }
        }
        Some(q) => {
            if !q.contains("$this") && !q.contains("?this") {
                bail!("a SHACL-SPARQL check refers to each target as $this");
            }
            let full = full_query(iris, q);
            let _ = SparqlEvaluator::new().parse_query(&full).map_err(|e| anyhow!("SPARQL check: {e}"))?;
            if !strip_prologue(&full).to_ascii_uppercase().starts_with("SELECT") {
                bail!("a SHACL-SPARQL check is a SELECT whose rows are violations");
            }
        }
    }
    Ok(())
}

pub fn existing_quads(store: &Store, iris: &Iris, slug: &str) -> Vec<Quad> {
    [iris.rule(slug), iris.rule_constraint(slug)].iter().flat_map(|s| store.about(s.as_str())).collect()
}

fn sh_severity(s: &str) -> &'static str {
    match s {
        "block" => "Violation",
        "warn" => "Warning",
        _ => "Info",
    }
}

pub fn changeset(iris: &Iris, spec: &RuleSpec) -> Changeset {
    let g = iris.graph(Layer::Rules, &spec.domain);
    let mut cs = reference::graph_description(iris, Layer::Rules, &spec.domain, &spec.domain, &format!("{} rules", crate::semantics::title_case(&spec.domain)));
    let r = iris.rule(&spec.slug);
    let lit = |s: &str| -> Term { Literal::new_simple_literal(s).into() };
    let en = |s: &str| -> Term { Literal::new_language_tagged_literal_unchecked(s, "en").into() };
    cs.add(r.clone(), rdf::TYPE.into_owned(), inv::RULE.into_owned(), &g);
    cs.add(r.clone(), rdf::TYPE.into_owned(), sh("NodeShape"), &g);
    cs.add(r.clone(), dct::TITLE.into_owned(), en(spec.title.trim()), &g);
    cs.add(r.clone(), skos::DEFINITION.into_owned(), en(spec.definition.trim()), &g);
    cs.add(r.clone(), sh::SEVERITY.into_owned(), severity_term(&spec.severity).into_owned(), &g);
    cs.add(r.clone(), sh("severity"), sh(sh_severity(&spec.severity)), &g);
    if !spec.owner.trim().is_empty() {
        cs.add(r.clone(), inv::OWNER.into_owned(), lit(spec.owner.trim()), &g);
    }
    for t in &spec.applies_to {
        let t = NamedNode::new_unchecked(t);
        cs.add(r.clone(), inv::APPLIES_TO.into_owned(), t.clone(), &g);
        cs.add(r.clone(), sh("targetNode"), t, &g);
    }
    if let Some(q) = spec.select.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        let c = iris.rule_constraint(&spec.slug);
        cs.add(r, sh("sparql"), c.clone(), &g);
        cs.add(c.clone(), rdf::TYPE.into_owned(), sh("SPARQLConstraint"), &g);
        cs.add(c.clone(), sh("select"), lit(&full_query(iris, q)), &g);
        cs.add(c, sh("message"), en(spec.title.trim()), &g);
    }
    cs
}

/// A proposal to add or change a rule (validated first).
pub fn proposal(iris: &Iris, store: &Store, mut spec: RuleSpec, by: &str) -> Result<Proposal> {
    if spec.slug.trim().is_empty() {
        spec.slug = slugify(&spec.title);
    }
    spec.slug = slugify(&spec.slug);
    if spec.slug.starts_with("builtin-") {
        bail!("built-in rules are part of Invariant and cannot be edited");
    }
    if spec.domain.trim().is_empty() {
        spec.domain = "shared".into();
    }
    validate(store, iris, &spec)?;
    let old = existing_quads(store, iris, &spec.slug);
    let changes = !old.is_empty();
    let mut cs = changeset(iris, &spec);
    cs.removed = old;
    let cs = cs.normalized();
    let targets: Vec<String> = spec.applies_to.iter().map(|t| label_of(store, t)).collect();
    let mut ev = vec![
        Evidence { label: "Definition".into(), detail: spec.definition.trim().to_string(), weight: 1.0 },
        Evidence { label: "Applies to".into(), detail: targets.join(", "), weight: 1.0 },
        Evidence { label: "Severity".into(), detail: spec.severity.clone(), weight: 1.0 },
    ];
    if let Some(c) = spec.select.as_deref().filter(|c| !c.trim().is_empty()) {
        ev.push(Evidence { label: "Check (SHACL-SPARQL)".into(), detail: c.trim().to_string(), weight: 1.0 });
    }
    let mut p = Proposal::new(
        ProposalKind::Rule,
        format!("rule:{}", spec.slug),
        &spec.domain,
        format!("{} rule: {}", if changes { "Change" } else { "Add" }, spec.title.trim()),
        iris.rule(&spec.slug).as_str().to_string(),
        targets.join(", "),
        1.0,
        ev,
        &cs,
    );
    p.proposed_by = by.to_string();
    p.payload = serde_json::to_value(&spec)?;
    Ok(p)
}

pub fn retire_proposal(iris: &Iris, store: &Store, slug: &str, by: &str) -> Result<Proposal> {
    if slug.starts_with("builtin-") {
        bail!("built-in rules are part of Invariant and cannot be retired");
    }
    let old = existing_quads(store, iris, slug);
    if old.is_empty() {
        bail!("there is no published rule {slug}");
    }
    let info = list(store, iris).into_iter().find(|r| r.slug == slug);
    let removed = old.into_iter().chain(store.pointing(dct::HAS_PART, iris.rule(slug).as_str())).collect();
    let mut p = Proposal::new(
        ProposalKind::Rule,
        format!("rule-retire:{slug}"),
        info.as_ref().map(|r| r.domain.as_str()).unwrap_or("shared"),
        format!("Retire rule: {}", info.as_ref().map(|r| r.title.as_str()).unwrap_or(slug)),
        iris.rule(slug).as_str().to_string(),
        String::new(),
        1.0,
        vec![Evidence { label: "Effect".into(), detail: "The rule and its check are removed from the next revision.".into(), weight: 1.0 }],
        &Changeset { added: vec![], removed },
    );
    p.proposed_by = by.to_string();
    Ok(p)
}

pub fn list(store: &Store, iris: &Iris) -> Vec<RuleInfo> {
    let mut out = vec![];
    let prefix = iris.rule("").as_str().to_string();
    for q in store.quads_for_pattern(None, Some(rdf::TYPE), Some(inv::RULE.into()), None).flatten() {
        let NamedOrBlankNode::NamedNode(r) = &q.subject else { continue };
        let slug = r.as_str().strip_prefix(&prefix).map(invariant_core::vocab::dec).unwrap_or_default();
        let domain = match &q.graph_name {
            GraphName::NamedNode(g) => g.as_str().rsplit('/').next().map(invariant_core::vocab::dec).unwrap_or_default(),
            _ => String::new(),
        };
        let r = r.as_str();
        let applies_to = store.iris(r, inv::APPLIES_TO).into_iter().map(|iri| Target { label: label_of(store, &iri), iri }).collect();
        let select = store.iris(r, sh("sparql").as_ref()).iter().find_map(|c| store.text(c, sh("select").as_ref())).map(|q| strip_prologue(&q));
        out.push(RuleInfo {
            iri: r.to_string(),
            builtin: slug.starts_with("builtin-"),
            title: store.text(r, dct::TITLE).unwrap_or_else(|| slug.clone()),
            definition: store.text(r, skos::DEFINITION).unwrap_or_default(),
            owner: store.text(r, inv::OWNER).unwrap_or_default(),
            severity: severity_name(store.iri(r, sh::SEVERITY).as_deref()).into(),
            select,
            applies_to,
            slug,
            domain: if domain == "shapes" { "shared".into() } else { domain },
        });
    }
    out.sort_by(|a, b| a.builtin.cmp(&b.builtin).then(a.title.cmp(&b.title)));
    out.dedup_by(|a, b| a.iri == b.iri);
    out
}

#[derive(Clone, Debug, Serialize)]
pub struct CheckResult {
    pub violations: usize,
    pub columns: Vec<String>,
    pub sample: Vec<Vec<String>>,
}

type Rows = (Vec<String>, Vec<Vec<Option<Term>>>);

fn rows(res: QueryResults<'_>) -> Result<Rows> {
    let QueryResults::Solutions(sols) = res else { bail!("a check must be a SELECT") };
    let cols = sols.variables().iter().map(|v| v.as_str().to_string()).collect();
    let rows = sols.map(|s| s.map(|s| s.values().to_vec())).collect::<std::result::Result<Vec<_>, _>>()?;
    Ok((cols, rows))
}

/// Runs a rule's constraint for every target; `run` executes one bound query.
fn evaluate(iris: &Iris, rule: &RuleInfo, run: &dyn Fn(&str) -> Result<Rows>) -> Result<CheckResult> {
    let select = rule.select.as_deref().ok_or_else(|| anyhow!("rule has no check"))?;
    let full = full_query(iris, select);
    let mut columns: Vec<String> = vec![];
    let mut sample = vec![];
    let mut violations = 0;
    for t in &rule.applies_to {
        let bound = bind_params(&full, &[("this".to_string(), NamedNode::new(&t.iri)?.into())])?;
        let (cols, found) = run(&bound)?;
        if columns.is_empty() {
            columns = cols;
        }
        for row in found {
            if sample.len() < 20 {
                sample.push(row.iter().map(|t| t.as_ref().map(crate::store::term_plain).unwrap_or_default()).collect());
            }
            violations += 1;
        }
    }
    Ok(CheckResult { violations, columns, sample })
}

/// Runs one rule's check on the published graph.
pub fn check_store(store: &Store, iris: &Iris, rule: &RuleInfo) -> Result<CheckResult> {
    evaluate(iris, rule, &|q| rows(SparqlEvaluator::new().parse_query(q)?.on_store(store).execute()?))
}

fn check_transaction(t: &Transaction<'_>, iris: &Iris, rule: &RuleInfo) -> Result<CheckResult> {
    evaluate(iris, rule, &|q| rows(SparqlEvaluator::new().parse_query(q)?.on_transaction(t).execute()?))
}

/// Evaluates every rule with a check against the graph as it is in `t`, which is `store` after `cs`.
pub fn check_changeset(store: &Store, t: &Transaction<'_>, iris: &Iris, cs: &Changeset) -> Result<Vec<(RuleInfo, Result<CheckResult, String>)>> {
    crate::skos::check_changeset(store, t, iris, cs)?;
    // Rules as they will be after this publish (a new rule checks the revision that adds it).
    let after = Store::new()?;
    {
        let rules = format!("{}graph/{}/", iris.base, Layer::Rules.slug());
        for g in t.named_graphs().collect::<Result<Vec<_>, _>>()? {
            if matches!(&g, NamedOrBlankNode::NamedNode(n) if n.as_str().starts_with(&rules)) {
                for q in t.quads_for_pattern(None, None, None, Some(g.as_ref().into())) {
                    after.insert(&q?)?;
                }
            }
        }
    }
    // Labels for targets come from the graph after the change.
    for r in &cs.added {
        if [skos::PREF_LABEL, rdfs::LABEL, dct::TITLE].contains(&r.predicate.as_ref()) {
            after.insert(r)?;
        }
    }
    let mut out = vec![];
    for r in list(&after, iris) {
        if r.select.is_some() {
            let res = check_transaction(t, iris, &r).map_err(|e| format!("{e:#}"));
            out.push((r, res));
        }
    }
    Ok(out)
}
