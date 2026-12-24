//! Concept discovery, code-list binding, selective extraction, value mapping, aliases and
//! external links. Every function here is deterministic and returns either published
//! observations (field values, which are facts about the source) or proposals for review.

use crate::model::*;
use crate::reference::{self, LinkCandidate};
use crate::resolve::{Resolution, ResolverIndex, normalize};
use crate::review::{Evidence, Proposal, ProposalKind};
use crate::store::Changeset;
use invariant_core::graph::{Lookup, en, lit};
use invariant_core::identity::says_nothing;
use invariant_core::vocab::{self, ColumnRef, Iris, Layer, TableRef, dct, inv, nn, owl, prov, rdf, rdfs, rr, skos};
use oxigraph::model::*;
use oxigraph::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub fn singular(s: &str) -> String {
    let s = s.to_ascii_lowercase();
    if let Some(b) = s.strip_suffix("ies") {
        return format!("{b}y");
    }
    if ["sses", "xes", "ches", "shes", "tuses"].iter().any(|e| s.ends_with(e)) {
        return s[..s.len() - 2].to_string();
    }
    if s.ends_with('s') && !s.ends_with("ss") {
        return s[..s.len() - 1].to_string();
    }
    s
}

/// What a table is about, by its own name: `dim_sales_orders` holds sales orders. Nothing if the
/// name is a short form; what those mean is asked elsewhere.
fn concept_for_table(name: &str) -> Option<String> {
    let mut w = crate::things::table_words(name);
    if w.len() > 1 && ["fact", "fct"].contains(&w[0].as_str()) {
        w.remove(0);
    }
    if w.is_empty() || w.iter().any(|w| crate::glossary::cryptic(w)) {
        return None;
    }
    let last = singular(&w.pop()?);
    w.push(last);
    Some(w.join(" "))
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let i = a.intersection(b).count() as f64;
    let u = a.union(b).count() as f64;
    if u == 0.0 { 0.0 } else { i / u }
}

/// Assigns a table to a business domain (configurable per source; defaults to the schema).
pub type DomainOf<'a> = &'a dyn Fn(&TableRef) -> String;

/// Proposes a concept for what tables are named after, with evidence. There is no list of
/// concepts: the names are those of the tables, and the definition is what a table says about
/// itself. The best founded come first.
pub fn concept_proposals(iris: &Iris, store: &Store, sources: &[SourceMeta], domain_of: DomainOf) -> Vec<Proposal> {
    let mut groups: BTreeMap<String, Vec<&TableMeta>> = BTreeMap::new();
    let all: Vec<&TableMeta> = sources.iter().flat_map(|s| s.tables.iter()).collect();
    for t in &all {
        if let Some(name) = concept_for_table(&t.table.table) {
            groups.entry(name).or_default().push(t);
        }
    }
    let mut out = vec![];
    for (name, tables) in groups {
        let (slug, label) = (crate::rules::slugify(&name), crate::glossary::capital(&name));
        let (slug, label) = (slug.as_str(), label.as_str());
        let names = tables.iter().map(|t| t.table.sql_name()).collect::<Vec<_>>().join(", ");
        let comment = tables.iter().find_map(|t| Some((t, t.comment.as_deref().map(str::trim).filter(|c| !c.is_empty())?)));
        let definition = comment.map_or_else(|| format!("What {names} {} rows for.", if tables.len() > 1 { "have" } else { "has" }), |c| c.1.to_string());
        let definition = definition.as_str();
        let domain = domain_of(&tables[0].table);
        let mut evidence = vec![Evidence { label: "Name".into(), detail: format!("{names} {} named so", if tables.len() > 1 { "are" } else { "is" }), weight: 0.4 }];
        if let Some((t, c)) = comment {
            evidence.push(Evidence { label: "Description".into(), detail: format!("{} says: {c}", t.table.sql_name()), weight: 0.2 });
        }
        // Inbound foreign keys are strong evidence that a table is an entity table.
        for t in &tables {
            let inbound: Vec<String> =
                all.iter().flat_map(|o| o.foreign_keys.iter().filter(|fk| fk.references == t.table).map(move |fk| format!("{}.{}", o.table.sql_name(), fk.columns.join(",")))).collect();
            if !inbound.is_empty() {
                evidence.push(Evidence { label: "Referenced by".into(), detail: format!("{} ← {}", t.table.table, inbound.join("; ")), weight: 0.2 });
            }
            if !t.primary_key.is_empty() {
                evidence.push(Evidence { label: "Key".into(), detail: format!("{} has primary key ({})", t.table.table, t.primary_key.join(", ")), weight: 0.1 });
            }
        }
        let mut overlap = 0.0;
        if tables.len() > 1 {
            for i in 0..tables.len() {
                for j in (i + 1)..tables.len() {
                    let a: BTreeSet<String> = tables[i].columns.iter().map(|c| c.name.to_ascii_lowercase()).collect();
                    let b: BTreeSet<String> = tables[j].columns.iter().map(|c| c.name.to_ascii_lowercase()).collect();
                    let jac = jaccard(&a, &b);
                    overlap = f64::max(overlap, jac);
                    let shared: Vec<String> = a.intersection(&b).cloned().collect();
                    evidence.push(Evidence {
                        label: "Column overlap".into(),
                        detail: format!("{} ↔ {}: {:.0}% shared ({})", tables[i].table.sql_name(), tables[j].table.sql_name(), jac * 100.0, shared.join(", ")),
                        weight: 0.3,
                    });
                }
            }
        }
        let confidence = (0.55 + 0.1 * (evidence.len() as f64).min(3.0) + 0.2 * overlap).min(0.97);
        let title = if tables.len() > 1 { format!("{} tables describe the same concept: {}", tables.len(), label) } else { format!("{} describes {}", tables[0].table.sql_name(), label) };
        let Some(cs) = concept_changeset(iris, store, slug, label, definition, &domain, &tables.iter().map(|t| t.table.clone()).collect::<Vec<_>>()) else {
            continue;
        };
        let mut p = Proposal::new(
            ProposalKind::ConceptMatch,
            format!("concept:{slug}:{}", tables.iter().map(|t| t.table.sql_name()).collect::<Vec<_>>().join("+")),
            &domain,
            title,
            tables.iter().map(|t| t.table.sql_name()).collect::<Vec<_>>().join(", "),
            iris.concept(slug).into_string(),
            confidence,
            evidence,
            &cs,
        );
        p.payload = serde_json::json!({"concept": slug, "label": label, "tables": tables.iter().map(|t| t.table.sql_name()).collect::<Vec<_>>()});
        out.push(p);
    }
    out.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    out
}

pub fn concept_changeset(iris: &Iris, store: &Store, slug: &str, label: &str, definition: &str, domain: &str, tables: &[TableRef]) -> Option<Changeset> {
    let c = iris.concept(slug);
    let known = store.known(c.as_str());
    if known && !crate::pages::is_page(store, iris, c.as_str()) {
        return None;
    }
    let mut cs = Changeset::default();
    let mg = iris.graph(Layer::Mappings, domain);
    cs.extend(reference::graph_description(iris, Layer::Mappings, domain, domain, &format!("{} mappings", title_case(domain))));
    if !known {
        let cg = iris.graph(Layer::Concepts, domain);
        cs.extend(reference::graph_description(iris, Layer::Concepts, domain, domain, &format!("{} concepts", title_case(domain))));
        let scheme = iris.concept_scheme();
        cs.add(scheme.clone(), rdf::TYPE.into_owned(), skos::CONCEPT_SCHEME.into_owned(), &cg);
        cs.add(scheme.clone(), dct::TITLE.into_owned(), crate::edits::glossary_title(), &cg);
        cs.add(c.clone(), rdf::TYPE.into_owned(), skos::CONCEPT.into_owned(), &cg);
        cs.add(c.clone(), skos::IN_SCHEME.into_owned(), scheme, &cg);
        cs.add(c.clone(), skos::PREF_LABEL.into_owned(), en(label), &cg);
        cs.add(c.clone(), skos::DEFINITION.into_owned(), en(definition), &cg);
        cs.add(c.clone(), rdfs::LABEL.into_owned(), en(label), &cg);
        cs.add(c.clone(), rdfs::COMMENT.into_owned(), en(definition), &cg);
        cs.add(c.clone(), inv::STATUS.into_owned(), lit("published"), &cg);
    }
    for t in tables {
        cs.add(iris.table(t), dct::SUBJECT.into_owned(), c.clone(), &mg);
    }
    Some(cs)
}

pub fn title_case(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Code lists known to the published graph: scheme IRI -> (title, set of normalised
/// notations and labels, entity class).
pub struct SchemeProfile {
    pub scheme: String,
    pub title: String,
    pub terms: BTreeSet<String>,
    pub notations: BTreeSet<String>,
}

/// Every list of concepts, by IRI, with its title.
pub fn scheme_titles(store: &Store) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for q in store.quads_for_pattern(None, Some(rdf::TYPE), Some(skos::CONCEPT_SCHEME.into()), None).flatten() {
        let NamedOrBlankNode::NamedNode(s) = q.subject else { continue };
        let title = store
            .quads_for_pattern(Some(s.as_ref().into()), Some(dct::TITLE), None, None)
            .flatten()
            .find_map(|q| if let Term::Literal(l) = q.object { Some(l.value().to_string()) } else { None })
            .unwrap_or_else(|| s.as_str().to_string());
        out.insert(s.as_str().to_string(), title);
    }
    out
}

pub fn scheme_profiles(store: &Store) -> Vec<Arc<SchemeProfile>> {
    let mut out: BTreeMap<String, SchemeProfile> =
        scheme_titles(store).into_iter().map(|(scheme, title)| (scheme.clone(), SchemeProfile { scheme, title, terms: BTreeSet::new(), notations: BTreeSet::new() })).collect();
    for q in store.quads_for_pattern(None, Some(skos::IN_SCHEME), None, None).flatten() {
        let (NamedOrBlankNode::NamedNode(e), Term::NamedNode(sch)) = (&q.subject, &q.object) else { continue };
        let Some(p) = out.get_mut(sch.as_str()) else { continue };
        for (pred, is_notation) in [(skos::NOTATION, true), (skos::PREF_LABEL, false), (skos::ALT_LABEL, false)] {
            for l in store.quads_for_pattern(Some(e.as_ref().into()), Some(pred), None, None).flatten() {
                if let Term::Literal(l) = l.object {
                    p.terms.insert(normalize(l.value()));
                    if is_notation {
                        p.notations.insert(normalize(l.value()));
                    }
                }
            }
        }
    }
    out.into_values().map(Arc::new).collect()
}

/// Above this, values may be in a list by chance and something else has to say it too.
const CHANCE: f64 = 0.001;

/// Letters and digits of a value. Zeros in front only fill it up.
fn shape(v: &str) -> (i32, i32) {
    let v = if v.chars().all(|c| c.is_ascii_digit()) { v.trim_start_matches('0') } else { v };
    let digits = v.chars().filter(|c| c.is_ascii_digit()).count();
    ((v.chars().count() - digits) as i32, digits as i32)
}

/// How likely at least `matched` of the values are in the list although they mean something else.
/// Two letters nearly always are the code of some country: `KG` and `ST` are units as well.
fn by_chance(values: &[String], matched: usize, list: &SchemeProfile) -> f64 {
    let mut there: BTreeMap<(i32, i32), f64> = BTreeMap::new();
    for t in &list.terms {
        *there.entry(shape(t)).or_default() += 1.0;
    }
    // Codes are no random letters: a few letters, and small numbers, are used far more than others.
    let mut at_least = vec![0.0; matched + 1];
    at_least[0] = 1.0;
    for v in values {
        let s = shape(v);
        let p = odds(s, there.get(&s).copied().unwrap_or(0.0));
        for i in (0..=matched).rev() {
            let one_less = if i > 0 { at_least[i - 1] * p } else { 0.0 };
            at_least[i] = if i == matched { at_least[i] + one_less } else { at_least[i] * (1.0 - p) + one_less };
        }
    }
    at_least[matched]
}

/// The chance that a value of this shape is in a list with `there` of them.
fn odds(s: (i32, i32), there: f64) -> f64 {
    (there / (12f64.powi(s.0) * 4f64.powi(s.1))).min(1.0)
}

/// The entries of a list, each with the chance that a value is it without meaning it. Where many
/// values fit whose chances are high, such as two letters, that says nothing.
pub fn term_odds(list: &SchemeProfile) -> Vec<(&str, f64)> {
    let mut there: BTreeMap<(i32, i32), f64> = BTreeMap::new();
    list.terms.iter().for_each(|t| *there.entry(shape(t)).or_default() += 1.0);
    list.terms.iter().map(|t| (t.as_str(), odds(shape(t), there[&shape(t)]))).collect()
}

/// The name of the column says the name of the list. A word that any code has says nothing.
pub fn named_like(column: &str, title: &str) -> bool {
    const ANY: [&str; 22] =
        ["code", "codes", "name", "names", "type", "types", "typ", "art", "status", "state", "key", "number", "num", "value", "values", "list", "iso", "the", "text", "flag", "kind", "class"];
    let of: BTreeSet<String> = crate::things::words(title).iter().map(|w| singular(w)).collect();
    // Unless it is all that both say: `state_cd` and `States of the USA`.
    let plain = |name: &str| -> Vec<String> { crate::things::words(name).iter().map(|w| singular(w)).filter(|w| !["cd", "code", "id", "key"].contains(&w.as_str())).collect() };
    let (whole, head) = (plain(column), plain(title.split(" of ").next().unwrap_or(title)));
    if !whole.is_empty() && whole == head {
        return true;
    }
    // `LAND1` is a country for who knows the word.
    let explained = crate::glossary::explained(column);
    crate::things::words(column).into_iter().chain(crate::things::words(&explained)).any(|w| w.chars().count() >= 3 && !ANY.contains(&w.as_str()) && of.contains(&singular(&w)))
}

/// Proposes which code list a field draws its values from. The sample used for
/// evidence is bounded and is never written to the graph. `said` tells whether something other
/// than the values and the name of a column, such as a relationship, leads to a list.
pub fn binding_proposals(iris: &Iris, schemes: &[Arc<SchemeProfile>], profiles: &[ValueSample], domain_of: DomainOf, said: &dyn Fn(&ColumnRef, &str) -> bool) -> Vec<Proposal> {
    let mut out = vec![];
    for s in profiles {
        if s.values.is_empty() {
            continue;
        }
        let vals: Vec<String> = s.values.iter().map(|(v, _)| normalize(v)).collect();
        let mut scored: Vec<(f64, f64, &SchemeProfile, Vec<String>)> = vec![];
        for sch in schemes {
            let matched: Vec<String> = vals.iter().filter(|v| sch.terms.contains(*v)).cloned().collect();
            let ratio = matched.len() as f64 / vals.len() as f64;
            if ratio < 0.4 {
                continue;
            }
            let named = named_like(&s.column.column, &sch.title);
            let name_hint = if named { 0.25 } else { 0.0 };
            if !named && by_chance(&vals, matched.len(), sch) > CHANCE && !said(&s.column, &sch.scheme) {
                continue;
            }
            scored.push((ratio + name_hint, ratio, sch, matched));
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        let Some((score, ratio, best, matched)) = scored.first() else { continue };
        let domain = domain_of(&s.column.table);
        let unmatched: Vec<String> = s.values.iter().filter(|(v, _)| !best.terms.contains(&normalize(v))).map(|(v, _)| v.clone()).collect();
        let mut evidence = vec![Evidence {
            label: "Value overlap".into(),
            detail: format!("{} of {} sampled distinct values are in {} ({})", matched.len(), vals.len(), best.title, s.values.iter().take(8).map(|(v, _)| v.as_str()).collect::<Vec<_>>().join(", ")),
            weight: 0.6,
        }];
        if !unmatched.is_empty() {
            evidence.push(Evidence { label: "Unmatched".into(), detail: unmatched.join(", "), weight: 0.0 });
        }
        evidence.push(Evidence { label: "Field name".into(), detail: format!("\"{}\"", s.column.column), weight: 0.2 });
        let mut flags = vec![];
        if let Some((_, r2, other, _)) = scored.get(1) {
            evidence.push(Evidence { label: "Competing dictionary".into(), detail: format!("{:.0}% of values are also valid in {}", r2 * 100.0, other.title), weight: -0.1 });
            if (score - scored[1].0).abs() < 0.15 {
                flags.push("ambiguous".to_string());
            }
        }
        if s.truncated {
            flags.push("sample truncated".into());
        }
        let cs = binding_changeset(iris, &s.column, &best.scheme, &domain);
        let mut p = Proposal::new(
            ProposalKind::CodeListBinding,
            format!("binding:{}", s.column.display()),
            &domain,
            format!("{} uses {}", s.column.display(), best.title),
            s.column.display(),
            best.scheme.clone(),
            (0.5 + ratio * 0.45 + if flags.is_empty() { 0.04 } else { -0.1 }).min(0.99),
            evidence,
            &cs,
        );
        p.flags = flags;
        p.payload = serde_json::json!({"column": iris.column(&s.column).as_str(), "scheme": best.scheme});
        out.push(p);
    }
    out
}

pub fn binding_changeset(iris: &Iris, col: &ColumnRef, scheme: &str, domain: &str) -> Changeset {
    let mut cs = reference::graph_description(iris, Layer::Mappings, domain, domain, &format!("{} mappings", title_case(domain)));
    let mg = iris.graph(Layer::Mappings, domain);
    cs.add(iris.column(col), inv::USES_CODE_LIST.into_owned(), nn(scheme), &mg);
    cs
}

/// The values observed in an approved field, each with its count, never rows.
pub fn extraction_changeset(iris: &Iris, s: &ValueSample, domain: &str) -> Changeset {
    let mut cs = Changeset::default();
    let mg = iris.graph(Layer::Mappings, domain);
    let ci = iris.column(&s.column);
    for (v, n) in &s.values {
        let fv = iris.field_value(&s.column, v);
        cs.add(fv.clone(), rdf::TYPE.into_owned(), inv::FIELD_VALUE.into_owned(), &mg);
        cs.add(fv.clone(), inv::FIELD.into_owned(), ci.clone(), &mg);
        cs.add(fv.clone(), inv::VALUE.into_owned(), lit(v), &mg);
        cs.add(fv, inv::OCCURRENCES.into_owned(), Literal::from(*n), &mg);
    }
    cs
}

pub fn value_fingerprint(s: &ValueSample) -> String {
    let mut v: Vec<&str> = s.values.iter().map(|(v, _)| v.as_str()).collect();
    v.sort();
    vocab::short_hash(&v.join("\u{1f}"))
}

/// A recorded decision about one value of a column, whatever the column's dictionary says: it
/// denotes an entity, or is excluded from a dictionary.
#[allow(clippy::too_many_arguments)]
pub fn decision_changeset(iris: &Iris, col: &ColumnRef, value: &str, predicate: NamedNodeRef<'static>, object: &str, method: &str, confidence: f64, domain: &str, reviewer: Option<&str>) -> Changeset {
    let mut cs = Changeset::default();
    let mg = iris.graph(Layer::Mappings, domain);
    let fv = iris.field_value(col, value);
    cs.add(fv.clone(), predicate.into_owned(), nn(object), &mg);
    let m = iris.mapping(fv.as_str(), object);
    cs.add(m.clone(), rdf::TYPE.into_owned(), inv::MAPPING_ASSERTION.into_owned(), &mg);
    cs.add(m.clone(), rdf::SUBJECT.into_owned(), fv, &mg);
    cs.add(m.clone(), rdf::PREDICATE.into_owned(), predicate.into_owned(), &mg);
    cs.add(m.clone(), rdf::OBJECT.into_owned(), nn(object), &mg);
    cs.add(m.clone(), inv::METHOD.into_owned(), lit(method), &mg);
    cs.add(m.clone(), inv::CONFIDENCE.into_owned(), Literal::from(confidence), &mg);
    if let Some(r) = reviewer {
        cs.add(m.clone(), prov::WAS_ATTRIBUTED_TO.into_owned(), iris.agent(r), &mg);
        reference::describe_agent(&mut cs, iris, r, &mg);
    }
    cs.add(m, prov::GENERATED_AT.into_owned(), Literal::new_typed_literal(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true), invariant_core::vocab::xsd_datetime()), &mg);
    cs
}

/// What a value means in one column, when the dictionary alone does not say it.
#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueMeaning {
    /// This entry of the column's dictionary.
    Entry(String),
    /// Nothing: the value is not read with the dictionary.
    Nothing,
    /// Whatever the dictionary says: takes an earlier exception back.
    Dictionary,
}

/// The statements of earlier decisions about one observed value.
pub fn decision_quads(store: &Store, value: &str) -> Vec<Quad> {
    let mut out: Vec<Quad> = store.about(value).into_iter().filter(|q| [inv::DENOTES, inv::EXCLUDED_FROM].contains(&q.predicate.as_ref())).collect();
    for record in store.subjects(rdf::SUBJECT, value) {
        out.extend(store.about(&record));
    }
    out
}

/// Records, replaces or takes back a column's exception for one observed value.
pub fn exception_changeset(iris: &Iris, store: &Store, col: &ColumnRef, value: &str, scheme: &str, meaning: &ValueMeaning, domain: &str) -> Changeset {
    let mut cs = match meaning {
        ValueMeaning::Entry(e) => decision_changeset(iris, col, value, inv::DENOTES, e, "column exception", 1.0, domain, None),
        ValueMeaning::Nothing => decision_changeset(iris, col, value, inv::EXCLUDED_FROM, scheme, "column exception", 1.0, domain, None),
        ValueMeaning::Dictionary => Changeset::default(),
    };
    cs.removed = decision_quads(store, iris.field_value(col, value).as_str());
    cs
}

/// Observed values that neither the column's dictionary nor an exception explains.
pub fn open_value_proposals(iris: &Iris, idx: &ResolverIndex, col: &ColumnRef, values: &[(String, i64)], domain: &str) -> Vec<Proposal> {
    let field = iris.column(col).into_string();
    let mut out = vec![];
    // An empty text or `N/A` says nothing, like a missing one. Nobody has to explain it.
    for (v, n) in values.iter().filter(|(v, _)| !says_nothing(v)) {
        let rows = Evidence { label: "Occurrences".into(), detail: format!("{n} rows (aggregate count; rows stay at source)"), weight: 0.0 };
        let (title, object, confidence, mut evidence, flag, candidates) = match idx.resolve(v, Some(&field)) {
            Resolution::Resolved { .. } => continue,
            Resolution::Unknown { .. } if idx.is_excluded(v, &field) => continue,
            Resolution::Ambiguous { candidates, .. } => (
                format!("\"{v}\" in {}.{} is ambiguous", col.table.table, col.column),
                candidates.iter().map(|c| c.iri.clone()).collect::<Vec<_>>().join(" | "),
                0.5,
                candidates.iter().map(|c| Evidence { label: "Candidate".into(), detail: format!("{} ({})", c.label, c.iri), weight: 0.5 }).collect::<Vec<_>>(),
                "ambiguous",
                candidates,
            ),
            Resolution::Unknown { .. } => {
                let likely = idx.likely(v, &field);
                let evidence = vec![Evidence {
                    label: "Unmatched".into(),
                    detail: format!("The column's dictionary has no entry called \"{v}\". Add the name to an entry, or record what it means in this column."),
                    weight: 0.0,
                }];
                (format!("\"{v}\" in {}.{} matches no entry", col.table.table, col.column), String::new(), 0.0, evidence, "unmatched", likely.into_iter().cloned().collect())
            }
        };
        evidence.push(rows);
        let mut p =
            Proposal::new(ProposalKind::Ambiguity, format!("map:{}={}", col.display(), v), domain, title, format!("{} = \"{v}\"", col.display()), object, confidence, evidence, &Changeset::default());
        p.flags.push(flag.into());
        p.payload = serde_json::json!({"field": field, "place": format!("{}.{}", col.table.table, col.column), "value": v, "rows": n, "candidates": candidates.iter().map(|c| (&c.iri, &c.label)).collect::<Vec<_>>()});
        out.push(p);
    }
    out
}

/// Another name for a dictionary entry. It counts in every column that uses the dictionary, so
/// the proposal names the observed values whose meaning changes.
#[allow(clippy::too_many_arguments)]
pub fn alias_proposal(iris: &Iris, store: &Store, idx: &ResolverIndex, entity: &str, alias: &str, lang: &str, domain: &str, proposed_by: &str) -> anyhow::Result<Proposal> {
    let info = idx.entity(entity).ok_or_else(|| anyhow::anyhow!("unknown entity {entity}"))?.clone();
    let key = normalize(alias);
    anyhow::ensure!(!key.is_empty(), "a name needs at least one letter or digit");
    let mut cs = Changeset::default();
    let g = iris.graph(Layer::Entities, "aliases");
    cs.extend(reference::graph_description(iris, Layer::Entities, "aliases", "shared", "Organisation-curated aliases"));
    let label: Term = if lang.is_empty() { lit(alias) } else { Literal::new_language_tagged_literal(alias, lang)?.into() };
    cs.add(nn(entity), skos::ALT_LABEL.into_owned(), label, &g);
    let after = crate::matching::derive(store, &cs)?;
    let named = |changes: &[Quad]| -> Vec<String> {
        let mut out: Vec<String> = changes
            .iter()
            .filter(|q| q.predicate == inv::DENOTES)
            .filter_map(|q| {
                let NamedOrBlankNode::NamedNode(fv) = &q.subject else { return None };
                let col = column_ref_from_iri(iris, &store.iri(fv.as_str(), inv::FIELD)?)?;
                Some(format!("{} = \"{}\"", col.display(), store.text(fv.as_str(), inv::VALUE)?))
            })
            .collect();
        out.sort();
        out.dedup();
        out
    };
    let (affected, lost) = (named(&after.added), named(&after.removed));
    let others: Vec<String> = idx.named(&key).filter(|e| e.iri != entity && e.schemes.iter().any(|s| info.schemes.contains(s))).map(|e| e.label.clone()).collect();
    let mut p = Proposal::new(
        ProposalKind::Alias,
        format!("alias:{entity}={key}@{lang}"),
        domain,
        format!("Add alias \"{alias}\"{} to {}", if lang.is_empty() { String::new() } else { format!("@{lang}") }, info.label),
        entity.to_string(),
        alias.to_string(),
        0.9,
        vec![
            Evidence { label: "Proposed by".into(), detail: proposed_by.to_string(), weight: 0.0 },
            Evidence { label: "Affected field values".into(), detail: if affected.is_empty() { "none yet".into() } else { affected.join("; ") }, weight: 0.0 },
        ],
        &cs,
    );
    if !others.is_empty() {
        let mut detail = format!("{} has this name too. With two entries of one name, a value written so has no single meaning.", others.join(", "));
        if !lost.is_empty() {
            detail.push_str(&format!(" These would lose the one they have: {}", lost.join("; ")));
        }
        p.evidence.push(Evidence { label: "Name already used".into(), detail, weight: -0.5 });
        p.confidence = 0.3;
        p.flags.push("ambiguous".into());
    }
    p.proposed_by = proposed_by.to_string();
    p.payload = serde_json::json!({"entity": entity, "alias": alias, "lang": lang, "affected": affected, "lost": lost});
    Ok(p)
}

pub fn column_ref_from_iri(iris: &Iris, iri: &str) -> Option<ColumnRef> {
    let rest = iri.strip_prefix(&iris.base)?.strip_prefix("source/")?;
    let p: Vec<String> = rest.split('/').map(vocab::dec).collect();
    if p.len() != 5 {
        return None;
    }
    Some(ColumnRef::new(TableRef::new(&p[0], &p[1], &p[2], &p[3]), &p[4]))
}

pub fn table_ref_from_iri(iris: &Iris, iri: &str) -> Option<TableRef> {
    let rest = iri.strip_prefix(&iris.base)?.strip_prefix("source/")?;
    let p: Vec<String> = rest.split('/').map(vocab::dec).collect();
    if p.len() != 4 {
        return None;
    }
    Some(TableRef::new(&p[0], &p[1], &p[2], &p[3]))
}

/// Rebuilds a link proposal's changeset with the reviewer and chosen link type.
pub fn finalize_link(iris: &Iris, p: &Proposal, reviewer: &str, link_type: Option<&str>) -> anyhow::Result<Changeset> {
    let mut c: LinkCandidate = serde_json::from_value(p.payload.clone()).map_err(|e| anyhow::anyhow!("bad link payload: {e}"))?;
    if let Some(t) = link_type {
        c.link_type = t.to_string();
    }
    Ok(reference::link_changeset(iris, &c, reviewer))
}

/// Reviewer-attributed version of a mapping proposal's changeset.
pub fn attribute(iris: &Iris, p: &Proposal, reviewer: &str) -> anyhow::Result<Changeset> {
    let mut cs = p.changeset()?;
    let agent = iris.agent(reviewer);
    let mut extra = vec![];
    let mut graphs = BTreeSet::new();
    for q in &cs.added {
        let semantic_resource = p.kind == ProposalKind::SemanticResource && matches!(&q.subject, NamedOrBlankNode::NamedNode(n) if n.as_str() == p.subject);
        if q.predicate == rdf::TYPE
            && (semantic_resource
                || matches!(&q.object, Term::NamedNode(n) if [inv::MAPPING_ASSERTION.as_str(), rr::R2RML_VIEW.as_str(), inv::METRIC.as_str(), inv::RULE.as_str(), owl::CLASS.as_str()].contains(&n.as_str())))
        {
            extra.push(Quad::new(q.subject.clone(), prov::WAS_ATTRIBUTED_TO.into_owned(), agent.clone(), q.graph_name.clone()));
            if let GraphName::NamedNode(g) = &q.graph_name {
                graphs.insert(g.as_str().to_string());
            }
        }
    }
    cs.added.extend(extra);
    for g in graphs {
        reference::describe_agent(&mut cs, iris, reviewer, &NamedNode::new_unchecked(g));
    }
    Ok(cs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(title: &str, terms: &[&str]) -> Arc<SchemeProfile> {
        Arc::new(SchemeProfile { scheme: format!("https://x.example/{title}"), title: title.into(), terms: terms.iter().map(|t| normalize(t)).collect(), notations: BTreeSet::new() })
    }

    fn uses(column: &str, values: &[&str], lists: &[Arc<SchemeProfile>], said: bool) -> Option<String> {
        let s = ValueSample { column: ColumnRef::new(TableRef::new("s", "c", "m", "T"), column), values: values.iter().map(|v| (v.to_string(), 5)).collect(), truncated: false, distinct_total: None };
        binding_proposals(&Iris::new("https://x.example/"), lists, &[s], &|_| "shared".into(), &|_, _| said).pop().map(|p| p.object.rsplit('/').next().unwrap().to_string())
    }

    #[test]
    fn a_word_that_any_code_has_names_a_list_only_when_it_is_all_there_is() {
        assert!(named_like("state_cd", "States of the USA") && named_like("STATUS", "Status codes") && named_like("country", "Countries and regions"));
        assert!(!named_like("order_state", "States of the USA") && !named_like("code", "Codes") && !named_like("state", "Order states"));
    }

    #[test]
    fn a_few_letters_are_in_a_list_by_chance() {
        let two: Vec<String> = ('a'..='z').flat_map(|a| ('a'..='z').map(move |b| format!("{a}{b}"))).step_by(3).chain(["kg", "st", "de", "fr", "it"].map(String::from)).collect();
        let mut terms: Vec<&str> = two.iter().map(String::as_str).collect();
        terms.extend(["germany", "france", "italy", "kyrgyzstan"]);
        let lists = [list("Countries", &terms), list("Bseg koart", &["A", "D", "K", "S"]), list("Order stage", &["open", "won", "lost"])];
        // Units are no countries, and a language is no kind of account.
        assert_eq!(uses("MEINS", &["KG", "ST", "L"], &lists, false), None);
        assert_eq!(uses("SPRAS", &["D", "E"], &lists, false), None);
        // The name, the values themselves, or something else that leads there.
        assert_eq!(uses("LAND1", &["DE", "FR"], &lists, false).as_deref(), Some("Countries"));
        assert_eq!(uses("X1", &["Germany", "France", "Italy"], &lists, false).as_deref(), Some("Countries"));
        assert_eq!(uses("X1", &["DE", "FR", "IT"], &lists, true).as_deref(), Some("Countries"));
        assert_eq!(uses("KOART", &["D", "K"], &lists, false).as_deref(), Some("Bseg koart"));
        assert_eq!(uses("phase", &["Open", "Won"], &lists, false).as_deref(), Some("Order stage"));
    }
}
