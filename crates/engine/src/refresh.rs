//! Facts from elsewhere are copies. This says when each of them was read and whether that is long
//! ago, reads chosen ones again, and shows what is different before anything is changed.
//!
//! One reading is one `prov:Activity`: it names its time and the properties it read, and each
//! thing says in which readings its facts were obtained. So a fact that was read again today does
//! not make the others next to it look new.

use crate::app::App;
use crate::linking::{Candidate, Change, Fact, FactInfo, Found, Match, Plan, State, name, property, same_number, single};
use crate::providers::KnowledgeProvider;
use anyhow::{Result, bail};
use invariant_core::graph::{Lookup, text_of};
use invariant_core::identity::Ignore;
use invariant_core::vocab::{XSD, inv, nn, pav, prov, rdf, rdfs, short_hash};
use invariant_semantic::oxigraph::model::{GraphName, Literal, NamedNode, Quad};
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::resolve::normalize;
use invariant_semantic::store::Changeset;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::OnceLock;

/// The languages of names, until somebody chooses others.
const LANGUAGES: [&str; 5] = ["en", "de", "fr", "es", "it"];
const STATE: &str = "linking.json";
/// After so many days a fact may be wrong by now. Most figures are published once a year.
const OLD_AFTER: i64 = 365;

/// A property of the entries whose values are compared with what is said elsewhere, here.
#[derive(Clone, Debug)]
pub(crate) struct Own {
    pub title: String,
    pub id: String,
    pub identifies: bool,
    pub ignore: Vec<Ignore>,
    pub values: BTreeMap<String, Vec<String>>,
}

/// Whether both say the same. Nothing if that cannot be told: a town grows, and its state is
/// written in another language there.
pub(crate) fn agree(own: &Own, ours: &[String], theirs: &[Fact]) -> Option<bool> {
    if own.identifies {
        return Some(ours.iter().any(|o| theirs.iter().any(|t| same_number(o, t, &own.ignore))));
    }
    let one = |o: &String, t: &Fact| match t {
        Fact::Number(there) => {
            let here: f64 = o.parse().ok()?;
            let (small, large) = (here.abs().min(there.abs()), here.abs().max(there.abs()));
            if large == 0.0 || here * there > 0.0 && small >= 0.95 * large {
                Some(true)
            } else if here * there <= 0.0 || large > 2.0 * small {
                Some(false)
            } else {
                None
            }
        }
        Fact::Date(d) => {
            let n = o.len().min(d.len());
            (n >= 4).then(|| o.get(..n) == d.get(..n))
        }
        Fact::Text(t) | Fact::Item { label: t, .. } => (normalize(o) == normalize(t)).then_some(true),
        Fact::Point(..) => None,
    };
    let all: Vec<bool> = ours.iter().flat_map(|o| theirs.iter().filter_map(move |t| one(o, t))).collect();
    if all.is_empty() { None } else { Some(all.contains(&true)) }
}

/// Lets what the organisation knows about an entry decide between things of one name.
pub(crate) fn weigh<'a>(own: &[Own], entry: &str, c: &mut Candidate, said: &dyn Fn(&str) -> &'a [Fact]) {
    if c.agrees.is_some() {
        return;
    }
    let (mut yes, mut no) = (vec![], vec![]);
    for o in own {
        let (Some(ours), theirs) = (o.values.get(entry), said(&o.id)) else { continue };
        let Some(first) = theirs.first() else { continue };
        match agree(o, ours, theirs) {
            Some(true) => yes.push(format!("{} is {} there, as in your data", o.title, first.show())),
            Some(false) => no.push(format!("{} is {}, your data says {}", o.title, first.show(), ours[0])),
            None => {}
        }
    }
    // Where one speaks for it and another against it, a person has to look.
    c.agrees = match (yes.is_empty(), no.is_empty()) {
        (false, true) => Some(true),
        (true, false) => Some(false),
        _ => None,
    };
    c.why.extend(yes.into_iter().chain(no));
}

/// Of several things of one name the only one that the data speaks for, and none for sure that
/// it speaks against.
pub(crate) fn settle(state: State, mut options: Vec<Candidate>) -> (State, Vec<Candidate>) {
    if options.iter().filter(|c| c.agrees == Some(true)).count() == 1 {
        options.retain(|c| c.agrees == Some(true));
        return (State::Sure, options);
    }
    (if state == State::Sure && options.iter().any(|c| c.agrees == Some(false)) { State::Choose } else { state }, options)
}

/// The day a fact of a thing was read.
pub(crate) fn read_on(store: &Store, item: &str, property: &str) -> Option<String> {
    let of = |a: &String| store.iris(a, inv::RETRIEVED_PROPERTY).iter().any(|p| p == property);
    let day = |t: String| t.get(..10).map(str::to_string);
    store
        .iris(item, inv::RETRIEVED_IN)
        .iter()
        .filter(|a| of(a))
        .filter_map(|a| store.text(a, prov::ENDED_AT))
        .max()
        .and_then(day)
        .or_else(|| store.objects(item, pav::RETRIEVED_ON).filter_map(text_of).min().and_then(day))
}

/// Whether a day is so long ago that what was read then may be wrong by now.
pub(crate) fn is_old(day: &str) -> bool {
    static AFTER: OnceLock<i64> = OnceLock::new();
    let after = *AFTER.get_or_init(|| std::env::var("INVARIANT_FACTS_OLD_AFTER_DAYS").ok().and_then(|d| d.trim().parse().ok()).unwrap_or(OLD_AFTER));
    after > 0 && chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok_and(|d| (chrono::Utc::now().date_naive() - d).num_days() > after)
}

/// Who said what is in a graph, by its address.
pub(crate) fn provider_of(graph: &str) -> String {
    let name = graph.trim_matches(['<', '>']).rsplit('/').next().unwrap_or_default();
    name.strip_prefix("external-").map_or_else(|| name.to_string(), |s| format!("source:{}", invariant_core::vocab::dec(s)))
}

/// The same value, however it is called.
fn key(f: &Fact) -> String {
    match f {
        Fact::Item { id, .. } => crate::linking::item(id),
        Fact::Point(a, b) => format!("{a:.4} {b:.4}"),
        f => f.show(),
    }
}

/// What is published about a thing in one graph, by property.
fn published(store: &Store, item: &str, property: &str, g: &NamedNode) -> Vec<Fact> {
    store.quads_for_pattern(Some(nn(item).as_ref().into()), Some(nn(property).as_ref()), None, Some(g.as_ref().into())).flatten().filter_map(|q| Fact::published(&q.object, store)).collect()
}

impl App {
    /// The languages names are fetched in: as somebody chose them last.
    pub fn languages(&self) -> Vec<String> {
        let mut now = self.links.languages.write();
        if now.is_empty() {
            let kept: Option<Vec<String>> = self.ks.state.read::<serde_json::Value>(STATE).ok().and_then(|v| serde_json::from_value(v["languages"].clone()).ok());
            *now = kept.filter(|k| !k.is_empty()).unwrap_or_else(|| LANGUAGES.map(String::from).to_vec());
        }
        now.clone()
    }

    pub(crate) fn use_languages(&self, wanted: &[String]) -> Result<Vec<String>> {
        let mut out: Vec<String> = vec![];
        for l in wanted.iter().map(|l| l.trim().to_lowercase()) {
            let mut parts = l.split('-');
            let good = parts.next().is_some_and(|p| (2..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_lowercase()))
                && parts.all(|p| (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()));
            if !good {
                bail!("\"{l}\" is no language tag. Use one such as en or pt-br")
            }
            if !out.contains(&l) {
                out.push(l);
            }
        }
        if out.len() > 20 {
            bail!("choose at most 20 languages")
        }
        if out != self.languages() {
            self.ks.state.write(STATE, &serde_json::json!({"languages": out}))?;
            *self.links.languages.write() = out.clone();
        }
        Ok(out)
    }

    /// The published facts that are asked for again, as the provider names them.
    pub(crate) fn to_read_again(&self, plan: &Plan, facts: &[String]) -> Result<Vec<String>> {
        let known: Vec<String> = self.linked_facts(&plan.list).facts.into_iter().filter(|f| f.provider == plan.provider).map(|f| f.property).collect();
        facts
            .iter()
            .map(|f| {
                if !known.contains(&property(f)) {
                    bail!("{f} is no fact of these that came from {}", plan.provider_title)
                }
                Ok(crate::providers::short(f))
            })
            .collect()
    }

    /// Reads published facts again and says what is different. Nothing is changed.
    pub(crate) async fn read_again(&self, provider: &dyn KnowledgeProvider, plan: &Plan) -> Result<Found> {
        self.links.update(&plan.list, |j| {
            j.step = "Reading the facts again".into();
            j.total = 1
        });
        let ids: Vec<String> = plan.known.iter().map(|k| k.2.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        let mut rows = provider.read(self, &ids, &plan.again, &plan.languages).await?;
        rows.values_mut().for_each(|r| {
            r.iter_mut().filter(|(p, _)| plan.again.contains(p)).for_each(|(_, v)| {
                if single(v).is_empty() {
                    v.clear()
                }
            })
        });
        let v = self.ks.read();
        let g = self.ks.iris.graph(invariant_core::vocab::Layer::Entities, &provider.graph());
        let mut facts: Vec<FactInfo> = plan
            .again
            .iter()
            .map(|p| FactInfo {
                id: p.clone(),
                label: v.store.text(&property(p), rdfs::LABEL).unwrap_or_else(|| crate::providers::last(p)),
                kind: "",
                filled: 0,
                of: plan.known.len(),
                suggested: false,
                changed: 0,
                gone: 0,
            })
            .collect();
        let (mut matches, mut changes) = (vec![], vec![]);
        for (entry, label, id) in &plan.known {
            let iri = crate::linking::item(id);
            let mut c = Candidate { id: id.clone(), iri: iri.clone(), label: label.clone(), ..Default::default() };
            if let Some(row) = rows.get(id) {
                name(&mut c, row, &plan.languages);
                c.facts = plan.again.iter().filter_map(|p| Some((p.clone(), row.get(p).filter(|v| !v.is_empty())?.clone()))).collect();
            }
            for f in &mut facts {
                let (before, after) = (published(v.store, &iri, &property(&f.id), &g), c.facts.get(&f.id));
                if let Some(first) = after.and_then(|a| a.first()) {
                    (f.kind, f.filled) = (first.kind(), f.filled + 1);
                }
                let keys = |v: &[Fact]| v.iter().map(key).collect::<BTreeSet<_>>();
                let now = after.map(Vec::as_slice).unwrap_or_default();
                if keys(&before) == keys(now) {
                    continue;
                }
                if now.is_empty() {
                    f.gone += 1
                } else {
                    f.changed += 1
                }
                changes.push(Change { entry: entry.clone(), label: label.clone(), fact: f.id.clone(), before, after: now.to_vec() });
            }
            matches.push(Match { entry: entry.clone(), label: label.clone(), state: State::Linked, options: vec![c] });
        }
        facts.iter_mut().for_each(|f| f.suggested = f.filled > 0);
        let notes = facts.iter().filter(|f| f.gone > 0).map(|f| format!("{} of them have no single {} there any more. What you have stays, with its old date", f.gone, f.label)).collect();
        Ok(Found { again: true, changes, ..Found::new(None, matches, facts, notes) })
    }

    /// Says when these facts of a thing were read. What an older reading said about others stays.
    pub(crate) fn say_when(&self, cs: &mut Changeset, item: &str, facts: &BTreeSet<String>, at: &str, g: &NamedNode) {
        if facts.is_empty() {
            return;
        }
        let v = self.ks.read();
        let here = |q: &Quad| q.graph_name == GraphName::from(g.clone());
        let all = facts.iter().cloned().collect::<Vec<_>>().join(" ");
        let reading = self.ks.iris.activity(&format!("read-{}", short_hash(&format!("{at} {g} {all}"))));
        cs.add(reading.clone(), rdf::TYPE.into_owned(), prov::ACTIVITY.into_owned(), g);
        cs.add(reading.clone(), prov::ENDED_AT.into_owned(), Literal::new_typed_literal(at, nn(&format!("{XSD}dateTime"))), g);
        for f in facts {
            cs.add(reading.clone(), inv::RETRIEVED_PROPERTY.into_owned(), nn(f), g);
        }
        cs.add(nn(item), inv::RETRIEVED_IN.into_owned(), reading.clone(), g);
        for q in v.store.quads_for_pattern(Some(nn(item).as_ref().into()), Some(inv::RETRIEVED_IN), None, Some(g.as_ref().into())).flatten() {
            let invariant_semantic::oxigraph::model::Term::NamedNode(old) = &q.object else { continue };
            if v.store.iris(old.as_str(), inv::RETRIEVED_PROPERTY).iter().all(|p| facts.contains(p)) {
                cs.removed.push(q);
            }
        }
        // The day of the thing itself is that of its oldest fact.
        let was: Vec<Quad> = v.store.about(item).into_iter().filter(here).collect();
        let dated: HashSet<&Quad> = was.iter().filter(|q| q.predicate == pav::RETRIEVED_ON).collect();
        let others = was.iter().any(|q| ![rdf::TYPE, rdfs::LABEL, pav::RETRIEVED_ON, inv::RETRIEVED_IN].contains(&q.predicate.as_ref()) && !facts.contains(q.predicate.as_str()));
        if dated.is_empty() || !others {
            cs.removed.extend(dated.into_iter().cloned());
            cs.add(nn(item), pav::RETRIEVED_ON.into_owned(), Literal::new_typed_literal(at.get(..10).unwrap_or(at), nn(&format!("{XSD}date"))), g);
        }
    }

    /// Readings that nothing refers to once this is published.
    pub(crate) fn unused_readings(&self, cs: &mut Changeset) {
        let v = self.ks.read();
        let leaving: HashSet<Quad> = cs.removed.iter().filter(|q| q.predicate == inv::RETRIEVED_IN).cloned().collect();
        let of: BTreeSet<String> = leaving.iter().filter_map(|q| invariant_core::graph::iri_of(q.object.clone())).collect();
        for a in of {
            if v.store.pointing(inv::RETRIEVED_IN, &a).all(|q| leaving.contains(&q)) && !cs.added.iter().any(|q| q.predicate == inv::RETRIEVED_IN && q.object == nn(&a).into()) {
                cs.removed.extend(v.store.about(&a));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_values_speak_for_or_against_a_thing() {
        let own = |identifies, v: &str| Own { title: "X".into(), id: "x".into(), identifies, ignore: vec![Ignore::LeadingZeros], values: BTreeMap::from([("e".to_string(), vec![v.to_string()])]) };
        let says = |o: &Own, f: Fact| agree(o, &o.values["e"], &[f]);
        assert_eq!(says(&own(true, "05315000"), Fact::Number(5315000.0)), Some(true));
        assert_eq!(says(&own(true, "05315000"), Fact::Text("7".into())), Some(false));
        let people = own(false, "1000000");
        assert_eq!(says(&people, Fact::Number(1_030_000.0)), Some(true), "a town grows");
        assert_eq!(says(&people, Fact::Number(1_300_000.0)), None);
        assert_eq!(says(&people, Fact::Number(68_000.0)), Some(false));
        assert_eq!(says(&own(false, "1998-04-01"), Fact::Date("1998".into())), Some(true));
        assert_eq!(says(&own(false, "Bayern"), Fact::Item { id: "Q980".into(), label: "Bavaria".into() }), None, "another language is no contradiction");

        let c = |agrees| Candidate { agrees, ..Default::default() };
        assert_eq!(settle(State::Choose, vec![c(None), c(Some(true))]).0, State::Sure);
        assert_eq!(settle(State::Sure, vec![c(Some(false))]).0, State::Choose);
        assert_eq!(settle(State::Choose, vec![c(Some(true)), c(Some(true))]).0, State::Choose);
    }

    #[test]
    fn a_fact_is_old_after_a_year() {
        let ago = |days| (chrono::Utc::now().date_naive() - chrono::Duration::days(days)).to_string();
        assert!(is_old(&ago(400)) && !is_old(&ago(300)) && !is_old("no day"));
        assert_eq!(provider_of("<https://x.test/graph/entities/external-places>"), "source:places");
        assert_eq!(provider_of("https://x.test/graph/entities/wikidata"), "wikidata");
    }
}
