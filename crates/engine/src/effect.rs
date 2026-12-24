//! What a change does, in words a person can decide on.
//!
//! A proposal is a list of statements. Nobody reads hundreds of them, and a title written by the
//! code that made the change says what that code meant to do. So this is worked out from the
//! statements themselves, for every kind of proposal alike: which entities come and go, whose
//! properties and relationships change, and which records are recognised or forgotten.

use crate::app::App;
use crate::discovery::findings::number;
use invariant_core::graph::Lookup;
use invariant_core::vocab::{inv, owl, rdf, rdfs, skos};
use invariant_semantic::oxigraph::model::{NamedNode, NamedOrBlankNode, Quad, Term};
use invariant_semantic::rules::label_of;
use invariant_semantic::semantics::column_ref_from_iri;
use invariant_semantic::store::Changeset;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The most lines and examples that are shown.
const LINES: usize = 24;
const EXAMPLES: usize = 3;
/// Losing this many, and half of what there is, is worth a warning.
const MANY: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Entities,
    Relationships,
    Properties,
    Names,
    Links,
    /// Which entity a value in a column means.
    Values,
    /// What a kind of thing, a property or a relationship is.
    Definitions,
}

/// One kind of change: how many are new, different and gone.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Line {
    pub what: What,
    pub title: String,
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    pub examples: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Effect {
    pub lines: Vec<Line>,
    /// Statements that only describe how the graph is kept.
    pub technical: usize,
    /// What would be lost to a large part.
    pub warnings: Vec<String>,
}

impl Effect {
    /// `364 new`, `12 new, 3 changed, 2 gone`
    pub fn sum(&self, what: What) -> String {
        let (a, c, r) = self.lines.iter().filter(|l| l.what == what).fold((0, 0, 0), |s, l| (s.0 + l.added, s.1 + l.changed, s.2 + l.removed));
        [(a, "new"), (c, "changed"), (r, "taken away")].into_iter().filter(|x| x.0 > 0).map(|(n, w)| format!("{} {w}", number(n))).collect::<Vec<_>>().join(", ")
    }
}

/// Whether anybody has to look at it: how a graph describes itself is no knowledge.
pub(crate) fn material(cs: &Changeset) -> bool {
    cs.added.iter().chain(&cs.removed).any(|q| q.subject.to_string() != q.graph_name.to_string())
}

/// What one subject says under one heading, before and after.
#[derive(Default)]
struct Pair {
    before: BTreeSet<String>,
    after: BTreeSet<String>,
}

/// A definition in plain words.
fn defined(p: &NamedNode, o: &Term, said: String) -> String {
    match (p.as_ref(), o) {
        (rdf::TYPE, Term::NamedNode(t)) => match t.as_ref() {
            owl::CLASS => "a kind of thing".into(),
            owl::OBJECT_PROPERTY => "a relationship".into(),
            owl::DATATYPE_PROPERTY => "a property".into(),
            skos::CONCEPT_SCHEME => "a list of entries".into(),
            _ => format!("a {said}"),
        },
        (rdfs::LABEL, _) => format!("called {said}"),
        (rdfs::DOMAIN, _) => format!("said about {said}"),
        (rdfs::RANGE, _) => format!("its values are {said}"),
        _ => format!("a narrower {said}"),
    }
}

impl App {
    pub fn effect(&self, cs: &Changeset) -> Effect {
        let cs = cs.normalized();
        let v = self.ks.read();
        let iris = &self.ks.iris;
        let own = |i: &str| i.starts_with(iris.base.as_str());
        let subject = |q: &Quad| if let NamedOrBlankNode::NamedNode(n) = &q.subject { n.as_str().to_string() } else { String::new() };
        // What is new has its name in the change itself.
        let mut names: HashMap<String, String> = HashMap::new();
        for q in cs.added.iter().chain(&cs.removed).filter(|q| q.predicate == skos::PREF_LABEL || q.predicate == rdfs::LABEL || q.predicate == invariant_core::vocab::dct::TITLE) {
            if let Term::Literal(l) = &q.object {
                names.entry(subject(q)).or_insert_with(|| l.value().to_string());
            }
        }
        let called = |i: &str| names.get(i).cloned().unwrap_or_else(|| label_of(v.store, i));
        let said = |t: &Term| match t {
            Term::NamedNode(n) => called(n.as_str()),
            Term::Literal(l) => l.value().to_string(),
            other => other.to_string(),
        };

        // Entities that come or go take what is said about them along.
        let entry = |q: &&Quad| q.predicate == skos::IN_SCHEME;
        let lists = |quads: &[Quad]| -> BTreeMap<String, String> {
            quads.iter().filter(entry).filter_map(|q| if let Term::NamedNode(l) = &q.object { Some((subject(q), l.as_str().to_string())) } else { None }).collect()
        };
        let (mut come, mut go) = (lists(&cs.added), lists(&cs.removed));
        let moved: HashSet<String> = come.keys().filter(|e| go.contains_key(*e) || v.store.iri(e, skos::IN_SCHEME).is_some()).cloned().collect();
        go.retain(|e, l| !moved.contains(e) && v.store.iris(e, skos::IN_SCHEME).iter().all(|x| x == l));
        come.retain(|e, _| !moved.contains(e));

        // A record of who decided a statement tells nothing that the statement does not.
        let records: HashSet<String> = cs.added.iter().chain(&cs.removed).filter(|q| q.predicate == rdf::SUBJECT).map(subject).collect();
        // Which column a value is of, also where only a part of it is said.
        let column_of = |s: &str| s.split_once("/value/").map(|x| x.0).filter(|c| column_ref_from_iri(iris, c).is_some()).map(String::from);
        let mut found: BTreeMap<(What, String), BTreeMap<String, Pair>> = BTreeMap::new();
        let mut technical = 0;
        for (q, after) in cs.removed.iter().map(|q| (q, false)).chain(cs.added.iter().map(|q| (q, true))) {
            let (s, p) = (subject(q), q.predicate.as_str());
            let mut put = |what: What, title: String, of: String, value: String| {
                let pair = found.entry((what, title)).or_default().entry(of).or_default();
                if after {
                    pair.after.insert(value)
                } else {
                    pair.before.insert(value)
                };
            };
            if let Some(c) = column_of(&s) {
                if q.predicate == inv::DENOTES || q.predicate == inv::MATCHED_IN {
                    put(What::Values, c, s, said(&q.object))
                } else if q.predicate == inv::EXCLUDED_FROM {
                    put(What::Values, c, s, "no meaning".into())
                } else {
                    technical += 1
                }
                continue;
            }
            if records.contains(&s) {
                technical += 1;
                continue;
            }
            let entity = own(&s) && s[iris.base.len()..].starts_with("entity/");
            if q.predicate == skos::IN_SCHEME || q.predicate == rdf::TYPE && entity {
                technical += usize::from(!come.contains_key(&s) && !go.contains_key(&s));
            } else if [skos::EXACT_MATCH, skos::CLOSE_MATCH, owl::SAME_AS].contains(&q.predicate.as_ref()) {
                put(What::Links, "Links to the same thing elsewhere".into(), s, said(&q.object));
            } else if [rdf::TYPE, rdfs::DOMAIN, rdfs::RANGE, rdfs::LABEL, rdfs::SUBPROPERTYOF, rdfs::SUBCLASSOF].contains(&q.predicate.as_ref())
                && !entity
                && s != q.graph_name.to_string().trim_matches(['<', '>'])
            {
                put(
                    What::Definitions,
                    if own(&s) { "What a kind, a property or a relationship is".into() } else { "Names and kinds of things from elsewhere".into() },
                    s,
                    defined(&q.predicate, &q.object, said(&q.object)),
                );
            } else if [skos::PREF_LABEL, skos::ALT_LABEL, skos::SCOPE_NOTE, skos::DEFINITION].contains(&q.predicate.as_ref()) {
                if come.contains_key(&s) || go.contains_key(&s) {
                    continue;
                }
                let title = if q.predicate == skos::PREF_LABEL {
                    "What they are called"
                } else if q.predicate == skos::ALT_LABEL {
                    "Other names"
                } else if q.predicate == skos::SCOPE_NOTE {
                    "Notes that tell them apart"
                } else {
                    "Descriptions"
                };
                put(What::Names, title.into(), s, said(&q.object));
            } else if p.starts_with(iris.ontology("").as_str()) || own(p) || p.starts_with("http://www.wikidata.org/prop/") {
                put(if matches!(q.object, Term::NamedNode(_)) { What::Relationships } else { What::Properties }, p.to_string(), s, said(&q.object));
            } else {
                technical += 1;
            }
        }

        let mut out = Effect { technical, ..Default::default() };
        for l in come.values().chain(go.values()).collect::<BTreeSet<_>>() {
            let of = |m: &BTreeMap<String, String>| m.iter().filter(|x| x.1 == l).map(|x| called(x.0)).collect::<BTreeSet<_>>().into_iter().take(EXAMPLES).collect::<Vec<_>>();
            let count = |m: &BTreeMap<String, String>| m.values().filter(|x| *x == l).count();
            let (new, gone) = (of(&come), of(&go));
            let title = called(l);
            let there = v.store.subjects(skos::IN_SCHEME, l).into_iter().collect::<HashSet<_>>().len();
            if count(&go) >= MANY && count(&go) * 2 >= there {
                out.warnings.push(format!("Takes away {} of {} {title}", number(count(&go)), number(there)));
            }
            out.lines.push(Line { what: What::Entities, title, added: count(&come), changed: 0, removed: count(&go), examples: if new.is_empty() { gone } else { new } });
        }
        for ((what, key), by) in found {
            let title = match what {
                What::Values => column_ref_from_iri(iris, &key).map_or(key.clone(), |c| format!("{}.{}", c.table.table, c.column)),
                What::Relationships | What::Properties => called(&key),
                _ => key.clone(),
            };
            let all = |s: &BTreeSet<String>| {
                let mut t = s.iter().take(EXAMPLES).cloned().collect::<Vec<_>>().join(", ");
                if s.len() > EXAMPLES {
                    t += &format!(" and {} more", s.len() - EXAMPLES);
                }
                t
            };
            let (mut added, mut changed, mut removed, mut examples) = (0, 0, 0, vec![]);
            for (s, p) in &by {
                match (p.before.is_empty(), p.after.is_empty()) {
                    (true, _) => added += 1,
                    (_, true) => removed += 1,
                    _ => changed += 1,
                }
                if examples.len() < EXAMPLES {
                    let one = if what == What::Values { invariant_core::vocab::dec(s.rsplit('/').next().unwrap_or(s)) } else { called(s) };
                    examples.push(match (p.before.is_empty(), p.after.is_empty()) {
                        (false, false) => format!("{one}: {} instead of {}", all(&p.after), all(&p.before)),
                        (true, _) => format!("{one}: {}", all(&p.after)),
                        _ => format!("{one}: {}", all(&p.before)),
                    });
                }
            }
            if removed >= MANY && matches!(what, What::Values | What::Relationships | What::Properties) {
                let there = if what == What::Values {
                    v.store.subjects(inv::FIELD, &key).len()
                } else {
                    v.store.quads_for_pattern(None, Some(NamedNode::new_unchecked(&key).as_ref()), None, None).flatten().map(|q| q.subject).collect::<HashSet<_>>().len()
                };
                if there > 0 && removed * 2 >= there {
                    out.warnings.push(if what == What::Values {
                        format!("{} of {} values of {title} no longer name an entity", number(removed), number(there))
                    } else {
                        format!("Takes away {title} of {} of {} entities", number(removed), number(there))
                    });
                }
            }
            out.lines.push(Line { what, title, added, changed, removed, examples });
        }
        out.lines.sort_by(|a, b| a.what.cmp(&b.what).then((b.added + b.changed + b.removed).cmp(&(a.added + a.changed + a.removed))).then(a.title.cmp(&b.title)));
        out.lines.truncate(LINES);
        out
    }
}
