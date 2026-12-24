//! Columns that a dictionary fits, and what others know about its entries.
//!
//! When most values of a column are in a dictionary that is published already, whatever it is
//! about, the column can be read with it. So a thing is one thing wherever it is written.
//!
//! What a provider could add is worked out here without asking it. Nothing is sent.

use super::EntityType;
use crate::app::App;
use crate::providers::{About, WIKIDATA};
use crate::waiting::{Finding, told};
use anyhow::Result;
use invariant_core::graph::Lookup;
use invariant_core::identity::{How, tokens};
use invariant_core::vocab::{ColumnRef, dct, enc, inv, prov};
use invariant_query::meter::paid;
use invariant_semantic::mapping;
use invariant_semantic::model::ValueSample;
use invariant_semantic::resolve::{EntityInfo, normalize};
use invariant_semantic::review::{Proposal, Status};
use invariant_semantic::semantics::{self, column_ref_from_iri};
use invariant_semantic::store::Changeset;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// The part of the values that has to be in the dictionary.
const FITS: f64 = 0.9;
/// Fewer different values than this fit by accident.
const LEAST: u64 = 5;

/// Columns whose values are in a published dictionary, and that are not read with it yet.
#[derive(Clone, Debug, Serialize)]
pub struct Fitting {
    pub list: String,
    pub title: String,
    /// Each with the part of its values that is there.
    pub columns: Vec<(String, f64)>,
    /// Some are in a source that is paid by use. They are only read when a person says so.
    pub paid: Vec<(String, f64)>,
}

/// What a dictionary says about the values of a column.
struct ReadAs {
    /// How many are names of its entries.
    named: usize,
    /// Those that only have other punctuation or accents than a name.
    alike: Vec<(String, EntityInfo)>,
}

/// What somebody else could add to a list.
#[derive(Clone, Debug, Serialize)]
pub struct Opportunity {
    pub list: String,
    pub title: String,
    pub entries: usize,
    /// Entries that are not linked to this provider yet.
    pub open: usize,
    pub provider: String,
    pub provider_title: String,
    /// Names would leave the server for this host, after somebody allowed it.
    pub host: Option<String>,
    /// What is usually known about such things.
    pub gives: Vec<String>,
    /// Entries that have the same name there, where that can be told without asking.
    pub same: Option<usize>,
}

impl App {
    /// Columns whose values are in a dictionary, as the last search saw them, or because they are
    /// the same as in a column that is read with it.
    pub fn fitting_columns(&self) -> Vec<Fitting> {
        let costly: HashSet<String> = self.source_configs().into_iter().filter(|c| paid(&c.kind)).map(|c| c.id).collect();
        let types = self.entity_types();
        // What lists or numbers the things of a type is read with that type.
        let roles: HashMap<String, String> =
            types.iter().filter(|t| !t.off).flat_map(|t| t.on().filter_map(|l| self.key_and_name(l)).flat_map(|(k, n)| [(k, t.list.clone()), (n, t.list.clone())])).collect();
        let published: HashSet<&String> = types.iter().filter(|t| t.entries > 0).map(|t| &t.list).collect();
        // A table that lists the things has them in its key. Its other numbers are of the same thing,
        // and point at no other one. A parent is found as a relationship.
        let lists: HashSet<(&str, &str)> = types.iter().filter(|t| !t.off).flat_map(|t| t.on().filter(|l| !l.roles.identifies).map(|l| (l.table.as_str(), t.list.as_str()))).collect();
        // A table that somebody took out of a type does not come back because its names are there.
        let left: HashSet<(String, String)> = types
            .iter()
            .filter(|t| t.chosen)
            .flat_map(|t| t.tables.iter().filter(|l| !l.on).filter_map(|l| self.key_and_name(l)).flat_map(|(k, n)| [(k, t.list.clone()), (n, t.list.clone())]))
            .collect();
        // A column with another number of the things than their key: `airport_id` holds the ICAO code.
        let mut numbers: HashMap<String, String> = HashMap::new();
        for t in types.iter().filter(|t| !t.off && t.entries > 0) {
            for (id, _) in t.strategy.traits.iter().filter(|(_, x)| x.how == How::Identifier) {
                numbers.extend(t.on().filter_map(|l| Some((format!("{}/{}", l.table, enc(l.roles.traits.get(id)?)), t.list.clone()))));
            }
        }
        // A dictionary that becomes part of a type waits for it.
        let becomes: HashSet<String> = types.iter().filter(|t| !t.off && t.entries == 0).filter_map(|t| self.list_called(&t.title)).collect();
        let facts = self.facts();
        let v = self.ks.read();
        let is_things = |l: &str| v.store.iri(l, inv::ENTITY_CLASS).is_some();
        let read_with = |c: &str| v.store.iri(c, inv::USES_CODE_LIST).or_else(|| roles.get(c).filter(|l| published.contains(l)).cloned());
        let mut found: BTreeMap<String, Vec<(String, f64)>> = BTreeMap::new();
        for m in self.metas() {
            let Some(known) = facts.get(&m.id) else { continue };
            // A table that has the key of a thing says nothing new with another number of it.
            let keyed = |iri: &str, list: &String| {
                let table = iri.rsplit_once('/').map_or(iri, |(t, _)| t);
                v.store.subjects(dct::IS_PART_OF, table).iter().any(|c| c != iri && mapping::targets(v.store, c).iter().any(|k| roles.get(k) == Some(list)))
            };
            for iri in m.tables.iter().filter(|t| !t.is_metric_view()).flat_map(|t| t.columns.iter().map(|c| self.ks.iris.column(&t.column_ref(&c.name)).into_string())) {
                let Some(f) = known.get(&iri).filter(|_| !roles.contains_key(&iri) && !numbers.contains_key(&iri)) else { continue };
                if v.store.iri(&iri, inv::USES_CODE_LIST).is_some() {
                    continue;
                }
                let to = mapping::targets(v.store, &iri);
                if !to.is_empty() {
                    if let Some(list) = to.iter().find_map(|k| numbers.get(k)).filter(|l| !to.iter().any(|k| roles.contains_key(k)) && !keyed(&iri, l)) {
                        found.entry(list.clone()).or_default().push((iri, 1.0));
                    }
                    continue;
                }
                // What is different in each row numbers the rows, unless it is the name of something known.
                if f.key && !f.list.as_ref().is_some_and(|l| is_things(&l.0)) {
                    continue;
                }
                let fits = f
                    .list
                    .clone()
                    .filter(|l| v.store.known(&l.0) && !becomes.contains(&l.0))
                    .or_else(|| f.twins.iter().filter(|(_, share)| f.values >= LEAST && *share >= FITS).find_map(|(c, share)| Some((read_with(c)?, *share))));
                if let Some((list, share)) = fits.filter(|(l, _)| !left.contains(&(iri.clone(), l.clone()))) {
                    found.entry(list).or_default().push((iri, share));
                }
            }
        }
        drop(v);
        for (list, columns) in &mut found {
            columns.retain(|(c, _)| !c.rsplit_once('/').is_some_and(|(table, _)| lists.contains(&(table, list.as_str()))));
        }
        // A person switched it off, or may not show it.
        let declined = self.declined_columns();
        let hidden = self.protected(&found.values().flatten().map(|c| c.0.clone()).collect());
        found
            .into_iter()
            .filter_map(|(list, mut all)| {
                all.retain(|(c, _)| !hidden.contains(c) && !declined.contains(c));
                all.sort_by(|a, b| a.0.cmp(&b.0));
                let (paid, columns): (Vec<_>, Vec<_>) = all.into_iter().partition(|(c, _)| column_ref_from_iri(&self.ks.iris, c).is_some_and(|c| costly.contains(&c.table.source)));
                (!paid.is_empty() || !columns.is_empty()).then(|| Fitting { title: types.iter().find(|t| t.list == list).map_or_else(|| self.titled(&list), |t| t.title.clone()), list, columns, paid })
            })
            .collect()
    }

    /// Reads these columns with the dictionary that fits, or only those in `only`. That waits in Review.
    pub async fn read_fitting(self: &Arc<Self>, only: Option<&HashSet<String>>, with_paid: bool, who: &str) -> Result<Vec<Proposal>> {
        let mut done = vec![];
        let now = self.fitting_columns();
        if only.is_none() {
            self.withdraw_former_fits(&now)?;
        }
        for u in now {
            let mut samples: Vec<ValueSample> = vec![];
            for (c, _) in u.columns.iter().chain(u.paid.iter().filter(|_| with_paid)).filter(|c| only.is_none_or(|o| o.contains(&c.0))) {
                let Some(c) = column_ref_from_iri(&self.ks.iris, c) else { continue };
                match self.values_of(&c).await {
                    Ok(Some(s)) => samples.push(s),
                    Ok(None) => {}
                    // One table that cannot be read does not keep the others from it.
                    Err(e) => self.log("error", format!("{} could not be read: {e:#}", c.display())),
                }
            }
            if samples.is_empty() {
                continue;
            }
            let (cs, head) = self.fitting_changeset(&u.list, &samples);
            let key = format!("fits:{}", u.list);
            if cs.is_empty() {
                self.no_longer_waits(&key)?;
                continue;
            }
            let mut evidence: Vec<_> =
                samples.iter().take(20).map(|s| told("Read from", format!("{}: {}", s.column.display(), s.values.iter().take(5).map(|v| v.0.as_str()).collect::<Vec<_>>().join(", ")))).collect();
            if samples.len() > 20 {
                evidence.push(told("Read from", format!("{} more columns", samples.len() - 20)));
            }
            for s in &samples {
                let r = self.read_as(&u.list, s);
                evidence.push(told("Why", format!("{} of {} values of {} are in the dictionary {}", r.named, s.values.len(), s.column.display(), u.title)));
                if !r.alike.is_empty() {
                    let all: Vec<String> = r.alike.iter().map(|(v, e)| format!("\"{v}\" is {}", e.label)).collect();
                    evidence.push(told("Written differently", all.join(", ")));
                }
            }
            done.push(self.put_forward(
                Finding {
                    key,
                    domain: "shared".into(),
                    title: format!("{}: {} {} read with it", u.title, samples.len(), if samples.len() == 1 { "column is" } else { "columns are" }),
                    subject: u.list,
                    evidence,
                    columns: samples.iter().map(|s| self.ks.iris.column(&s.column).into_string()).collect(),
                    asked: only.is_some(),
                    more: serde_json::json!({}),
                },
                &cs,
                head,
                who,
            )?);
        }
        Ok(done)
    }

    /// A column has one dictionary. If another one fits better by now, such as a list that was
    /// imported, what waited for the former would refuse to be published together with it.
    fn withdraw_former_fits(&self, now: &[Fitting]) -> Result<()> {
        let list_of: HashMap<&str, &str> = now.iter().flat_map(|u| u.columns.iter().chain(&u.paid).map(|(c, _)| (c.as_str(), u.list.as_str()))).collect();
        let former: Vec<String> = self
            .review
            .list()
            .into_iter()
            .filter(|p| matches!(p.status, Status::Pending | Status::Approved))
            .filter(|p| {
                let Some(list) = p.key.strip_prefix("fits:") else { return false };
                p.payload["columns"].as_array().into_iter().flatten().filter_map(|c| list_of.get(c.as_str()?)).any(|l| *l != list)
            })
            .map(|p| p.id)
            .collect();
        if !former.is_empty() {
            self.review.supersede(&former, "another dictionary fits these columns better")?;
            self.emit("review");
        }
        Ok(())
    }

    async fn values_of(&self, c: &ColumnRef) -> Result<Option<ValueSample>> {
        self.ready(&c.table.source).await?;
        let Some(src) = self.engine.source(&c.table.source) else { return Ok(None) };
        let s = src.distinct_values(c, invariant_query::limits::values()).await?;
        if s.truncated {
            self.log("discovery", format!("{} was not read with a dictionary: it has more different values than fit into the memory of this server", c.display()));
        }
        Ok((!s.truncated && !s.values.is_empty()).then_some(s))
    }

    fn read_as(&self, list: &str, s: &ValueSample) -> ReadAs {
        let index = self.resolver.get();
        let in_list = |v: &str| index.named(&normalize(v)).any(|e| e.schemes.iter().any(|x| x == list));
        let (there, open): (Vec<&str>, Vec<&str>) = s.values.iter().map(|(v, _)| v.as_str()).partition(|v| in_list(v));
        // Where a column has both `M` and `M?`, the sign makes a difference to whoever wrote it.
        let mut spelled: HashMap<Vec<String>, usize> = HashMap::new();
        there.iter().chain(&open).map(|v| normalize(v)).collect::<HashSet<_>>().iter().for_each(|v| *spelled.entry(tokens(v)).or_default() += 1);
        let alike = open.iter().filter(|v| spelled.get(&tokens(&normalize(v))) == Some(&1)).filter_map(|v| Some((v.to_string(), index.written_like(v, list)?.clone()))).collect();
        ReadAs { named: there.len(), alike }
    }

    fn fitting_changeset(&self, list: &str, samples: &[ValueSample]) -> (Changeset, u64) {
        let mut cs = Changeset::default();
        for s in samples {
            // A column that names hardly any of them by now is something else.
            let r = self.read_as(list, s);
            if r.named * 2 < s.values.len() {
                continue;
            }
            let domain = self.domain_of(&s.column.table);
            cs.extend(semantics::binding_changeset(&self.ks.iris, &s.column, list, &domain));
            cs.extend(self.collected(std::slice::from_ref(s), &domain));
            for (v, e) in &r.alike {
                cs.extend(semantics::decision_changeset(&self.ks.iris, &s.column, v, inv::DENOTES, &e.iri, "written differently", 0.9, &domain, None));
            }
        }
        let v = self.ks.read();
        // The revision says when it was decided. Without the time, what is found again is the same.
        cs.added.retain(|q| q.predicate != prov::GENERATED_AT && !v.store.contains(q).unwrap_or(false));
        (cs.normalized(), v.head)
    }

    /// Which lists somebody else could say more about, without asking anybody.
    pub fn opportunities(&self, types: &[EntityType]) -> Vec<Opportunity> {
        let providers = self.providers();
        let index = self.resolver.get();
        let lists = self.named_lists(types);
        // A dictionary of things that no own table lists is often public knowledge.
        let mut all: Vec<(String, String, bool)> = lists.iter().map(|l| (l.list.clone(), l.title.clone(), true)).collect();
        all.extend(types.iter().filter(|t| t.entries > 0 && !t.off).map(|t| (t.list.clone(), t.title.clone(), false)));
        let used = self.used_entries();
        let mut out = vec![];
        for (list, title, public) in all {
            // Of a published list only what the data has is of interest.
            let entries: Vec<&invariant_semantic::resolve::EntityInfo> = index.entities().iter().filter(|e| e.schemes.contains(&list) && used.contains(&e.iri)).collect();
            if entries.is_empty() {
                continue;
            }
            // Whoever lists them says nothing new about them.
            let from: HashSet<String> =
                types.iter().filter(|t| t.list == list).flat_map(EntityType::on).filter_map(|l| Some(format!("source:{}", semantics::table_ref_from_iri(&self.ks.iris, &l.table)?.source))).collect();
            for p in providers.iter().filter(|p| p.refused.is_none() && p.id != format!("list:{list}") && !(from.len() == 1 && from.contains(&p.id))) {
                let linked = self.linked_among(&entries, p);
                let offer = |gives: Vec<String>, same: Option<usize>, of: usize| Opportunity {
                    list: list.clone(),
                    title: title.clone(),
                    entries: entries.len(),
                    open: of.saturating_sub(linked),
                    provider: p.id.clone(),
                    provider_title: p.title.clone(),
                    host: p.host.clone(),
                    gives,
                    same,
                };
                let o = if let Some(other) = p.id.strip_prefix("list:") {
                    let same = entries.iter().filter(|e| e.labels.iter().any(|l| index.named(&normalize(&l.0)).any(|x| x.schemes.iter().any(|s| s == other)))).count();
                    if same * 2 < entries.len() || linked > 0 {
                        continue;
                    }
                    offer(vec![], Some(same), same)
                } else {
                    // What an organisation lists itself is only offered where a person said what
                    // its properties mean there.
                    let gives = if p.id == WIKIDATA { self.means_there(&list) } else { vec![] };
                    if !public && gives.is_empty() {
                        continue;
                    }
                    offer(gives, None, entries.len())
                };
                if o.open > 0 {
                    out.push(o);
                }
            }
        }
        out.sort_by(|a, b| a.host.is_some().cmp(&b.host.is_some()).then(b.open.cmp(&a.open)));
        out
    }

    /// The properties of a type that somebody gave a meaning in Wikidata.
    fn means_there(&self, list: &str) -> Vec<String> {
        let v = self.ks.read();
        let Some(class) = v.store.iri(list, inv::ENTITY_CLASS) else { return vec![] };
        super::properties::defined(v.store, &self.ks.iris, &class).into_iter().filter(|p| p.external.as_ref().is_some_and(|e| e.starts_with(crate::linking::DIRECT))).map(|p| p.title).collect()
    }

    fn linked_among(&self, entries: &[&invariant_semantic::resolve::EntityInfo], p: &About) -> usize {
        let Ok(provider) = self.provider(&p.id) else { return 0 };
        let v = self.ks.read();
        entries.iter().filter(|e| e.links.iter().any(|l| provider.id_of(v.store, &l.target).is_some())).count()
    }

    /// Entries that a value of some column denotes.
    pub(crate) fn used_entries(&self) -> HashSet<String> {
        let v = self.ks.read();
        v.store
            .quads_for_pattern(None, Some(inv::DENOTES), None, None)
            .flatten()
            .filter_map(|q| match q.object {
                invariant_semantic::oxigraph::model::Term::NamedNode(n) => Some(n.into_string()),
                _ => None,
            })
            .collect()
    }
}
