//! All entities of the business in one list, whatever source or column they come from, and
//! whether each is linked to the same thing elsewhere.
//!
//! An entity is *linked* when another source of knowledge has it too, *ambiguous* while a person
//! has to say whether it is the same as another one, and *unmatched* when it is neither.
//!
//! This is also the one place where entities are counted: every page, the API and MCP show
//! [`Totals`], and each number is as long as the list that it leads to.

use super::entity::{Kind, Named};
use super::{Key, Version, resolution};
use crate::app::App;
use crate::names::Sees;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, TableRef, inv};
use invariant_semantic::oxigraph::model::{NamedOrBlankNode, Term};
use invariant_semantic::review::{ProposalKind, Status};
use invariant_semantic::semantics::{column_ref_from_iri, table_ref_from_iri};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Match {
    Linked,
    Ambiguous,
    Unmatched,
}

/// Why an entity needs a person.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Doubt {
    /// The one it may be the same as. Without it, several outside may be.
    pub with: Option<Named>,
    pub why: String,
    /// Who has several that fit.
    pub provider: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub iri: String,
    pub name: String,
    pub kind: Kind,
    pub aliases: usize,
    /// Titles of the sources that have it.
    pub sources: Vec<String>,
    pub columns: usize,
    pub state: Match,
    /// The names of who else has it: `Wikidata`.
    pub links: Vec<String>,
    pub doubts: Vec<Doubt>,
}

/// How much is published. Each number says what it counts and where the same ones are listed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Totals {
    /// Published entities, each once: `GET /api/entities`.
    pub entities: usize,
    /// Those of them that a column of a connected table names. The others: `state=absent`.
    pub in_data: usize,
    /// Those of them that another source of knowledge has too: `state=linked`.
    pub linked_entities: usize,
    /// The links to others. One entity can have several.
    pub external_links: usize,
    /// Statements that connect one entity with another: `GET /api/relationships/meaning`.
    pub relationships: usize,
    /// How many kinds of them there are.
    pub relationship_kinds: usize,
    /// Columns that hold the keys of another table: `GET /api/relations`.
    pub table_relationships: usize,
}

#[derive(schemars::JsonSchema, Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct EntryFilter {
    pub q: String,
    /// The list of a type.
    pub list: Option<String>,
    pub source: Option<String>,
    /// `entity` or `dictionary`, or empty for both.
    #[serde(default)]
    pub read: String,
    /// `linked`, `ambiguous`, `unmatched`, `absent` for those that no column names, or empty for all.
    pub state: String,
    pub sort: String,
    pub offset: usize,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub total: usize,
    /// By state, for this search and type.
    pub counts: BTreeMap<&'static str, usize>,
    /// The types with how many this search finds.
    pub kinds: Vec<(Kind, usize)>,
    /// The lists among them whose entries are codes and no things.
    pub dictionaries: Vec<String>,
    /// Types that were not compared since the server started, so their duplicates are not known.
    pub not_compared: Vec<(String, String)>,
}

/// An entity as it is kept, without what waits.
#[derive(Clone, Debug)]
pub(crate) struct Known {
    iri: String,
    name: String,
    /// All names in small letters, for the search.
    text: String,
    aliases: usize,
    kind: usize,
    sources: BTreeSet<String>,
    columns: usize,
    links: usize,
}
pub(crate) struct Directory {
    kinds: Vec<Kind>,
    /// Which of them are dictionaries. Their entries are listed, and counted as no things.
    dictionaries: HashSet<usize>,
    known: Vec<Known>,
}
impl Directory {
    /// Without what dictionaries hold.
    fn things(&self) -> impl Iterator<Item = &Known> {
        self.known.iter().filter(|k| !self.dictionaries.contains(&k.kind))
    }
}
pub(crate) type Kept = (Version, bool, Arc<Directory>);

impl App {
    fn directory(&self, sees: Sees) -> Arc<Directory> {
        let (at, open) = (self.version(), sees == Sees::Open);
        if let Some((_, _, d)) = self.discovery.directory.lock().as_ref().filter(|d| d.0 == at && d.1 == open) {
            return d.clone();
        }
        let d = Arc::new(self.look_up(open));
        *self.discovery.directory.lock() = Some((at, open, d.clone()));
        d
    }

    /// Counted from the list itself, so that no page can come to another number.
    pub fn totals(&self, sees: Sees) -> Totals {
        self.discovered(sees).counts
    }

    pub(crate) fn count_all(&self, sees: Sees, relationships: &[super::relationships::Relationship]) -> Totals {
        let d = self.directory(sees);
        Totals {
            entities: d.things().count(),
            in_data: d.things().filter(|k| k.columns > 0).count(),
            linked_entities: d.things().filter(|k| k.links > 0).count(),
            external_links: d.things().map(|k| k.links).sum(),
            relationships: relationships.iter().map(|r| r.published).sum(),
            relationship_kinds: relationships.iter().filter(|r| r.published > 0).count(),
            table_relationships: self.relations_count(),
        }
    }

    /// The kinds with how many entities each has, and how many of them the data names.
    pub(crate) fn by_kind(&self, sees: Sees) -> Vec<(Kind, usize, usize)> {
        let d = self.directory(sees);
        let mut n = vec![(0, 0); d.kinds.len()];
        d.known.iter().for_each(|k| {
            n[k.kind].0 += 1;
            n[k.kind].1 += usize::from(k.columns > 0);
        });
        d.kinds.iter().cloned().zip(n).enumerate().filter(|(i, (_, n))| n.0 > 0 && !d.dictionaries.contains(i)).map(|(_, k)| k).map(|(k, (all, used))| (k, all, used)).collect()
    }

    /// How many entities each list has. A long vocabulary counts with those that the data names.
    pub fn entities_by_list(&self, sees: Sees) -> BTreeMap<String, usize> {
        self.by_kind(sees).into_iter().map(|(k, all, _)| (k.list, all)).collect()
    }

    /// Whether these are entities, and not entries of a dictionary for values.
    pub(crate) fn are_entities(&self, iris: &HashSet<String>) -> usize {
        let d = self.directory(Sees::All);
        d.things().filter(|k| iris.contains(&k.iri)).count()
    }

    fn look_up(&self, open: bool) -> Directory {
        let types = self.entity_types();
        // Also of a type that is left out from now on: what is published stays in sight until it is taken away.
        let mut kinds: Vec<Kind> = types.iter().filter(|t| t.entries > 0).map(|t| Kind { title: t.title.clone(), list: t.list.clone(), slug: Some(t.slug.clone()) }).collect();
        let listed = kinds.len();
        let mut own = HashSet::new();
        let mut dictionaries = HashSet::new();
        // Things first: what is in both is one of them.
        let mut lists = self.value_lists(&types);
        lists.sort_by_key(|l| !l.things);
        // Codes are listed while a column reads them: a dictionary that was switched off is gone.
        for l in lists.into_iter().filter(|l| l.things || !l.columns.is_empty()) {
            if !l.things {
                dictionaries.insert(kinds.len());
            }
            if l.own {
                own.insert(kinds.len());
            }
            kinds.push(Kind { title: l.title, list: l.list, slug: None });
        }
        let at: HashMap<&str, usize> = kinds.iter().enumerate().rev().map(|(n, k)| (k.list.as_str(), n)).collect();
        let mut named: HashMap<String, BTreeSet<String>> = HashMap::new();
        let all: HashSet<String> = {
            let v = self.ks.read();
            for q in v.store.quads_for_pattern(None, Some(inv::DENOTES), None, None).flatten() {
                if let (NamedOrBlankNode::NamedNode(value), Term::NamedNode(e)) = (q.subject, q.object)
                    && let Some(c) = v.store.iri(value.as_str(), inv::FIELD)
                {
                    named.entry(e.into_string()).or_default().insert(c);
                }
            }
            named.values().flatten().cloned().collect()
        };
        let hidden = if open { self.protected(&all) } else { HashSet::new() };
        let titles: HashMap<String, String> = self.source_configs().into_iter().map(|c| (c.id, c.title)).collect();
        let source: HashMap<&str, String> = all
            .iter()
            .filter(|c| !hidden.contains(*c))
            .filter_map(|c| {
                let s = column_ref_from_iri(&self.ks.iris, c)?.table.source;
                Some((c.as_str(), titles.get(&s).cloned().unwrap_or(s)))
            })
            .collect();
        let index = self.resolver.get();
        let mut known: Vec<Known> = index
            .entities()
            .iter()
            .filter_map(|e| {
                let kind = e.schemes.iter().filter_map(|s| at.get(s.as_str())).min().copied()?;
                let columns = named.get(&e.iri);
                // Of a vocabulary that others publish only what the data has belongs to the business.
                if columns.is_none() && kind >= listed && !own.contains(&kind) {
                    return None;
                }
                let seen: Vec<&String> = columns.into_iter().flatten().filter_map(|c| source.get(c.as_str())).collect();
                if columns.is_some() && seen.is_empty() && !hidden.is_empty() {
                    return None;
                }
                let mut names: BTreeSet<String> = e.labels.iter().map(|l| l.0.to_lowercase()).collect();
                names.insert(e.label.to_lowercase());
                Some(Known {
                    iri: e.iri.clone(),
                    name: e.label.clone(),
                    aliases: names.len() - 1,
                    text: names.into_iter().collect::<Vec<_>>().join("\n"),
                    kind,
                    columns: seen.len(),
                    sources: seen.into_iter().cloned().collect(),
                    links: e.links.len(),
                })
            })
            .collect();
        known.sort_by_cached_key(|k| (k.name.to_lowercase(), k.iri.clone()));
        Directory { kinds, dictionaries, known }
    }

    /// Which entities need a person, and why.
    pub(crate) fn doubts(&self) -> HashMap<String, Vec<Doubt>> {
        let mut out: HashMap<String, Vec<Doubt>> = HashMap::new();
        let index = self.resolver.get();
        let types = self.entity_types();
        let named = |iri: &str| Named { name: index.entity(iri).map_or_else(|| iri.to_string(), |e| e.label.clone()), iri: iri.to_string() };
        for t in types.iter().filter(|t| !t.off) {
            let Ok(open) = self.open_pairs(&t.slug) else { continue };
            let keys: HashMap<&str, (TableRef, &str)> = t.on().filter_map(|l| Some((l.table.as_str(), (table_ref_from_iri(&self.ks.iris, &l.table)?, l.roles.key.as_str())))).collect();
            let v = self.ks.read();
            // What a record is published as.
            let entity = |(table, key): &Key| {
                let (t, c) = keys.get(table.as_str())?;
                v.store.iri(self.ks.iris.field_value(&ColumnRef::new(t.clone(), c), key).as_str(), inv::DENOTES)
            };
            for (a, b, why) in open {
                let (Some(a), Some(b)) = (entity(&a), entity(&b)) else { continue };
                if a != b {
                    for (x, y) in [(&a, &b), (&b, &a)] {
                        let d = Doubt { with: Some(named(y)), why: why.clone(), provider: None };
                        let all = out.entry(x.clone()).or_default();
                        if !all.iter().any(|o| o.with == d.with) {
                            all.push(d)
                        }
                    }
                }
            }
        }
        let providers: HashMap<String, String> = self.providers().into_iter().map(|p| (p.id, p.title)).collect();
        for (entry, provider) in self.links.to_choose() {
            if index.entity(&entry).is_some_and(|e| e.links.is_empty()) {
                let title = providers.get(&provider).cloned().unwrap_or(provider);
                out.entry(entry).or_default().push(Doubt { with: None, why: format!("Several in {title} have this name"), provider: Some(title) });
            }
        }
        for p in self.review.list().into_iter().filter(|p| p.kind == ProposalKind::ExternalLink && p.status == Status::Pending) {
            if index.entity(&p.subject).is_some_and(|e| e.links.is_empty()) {
                out.entry(p.subject).or_default().push(Doubt { with: None, why: p.title, provider: None });
            }
        }
        out
    }

    /// One page of the entities.
    pub fn entities(&self, want: &EntryFilter, sees: Sees) -> Listing {
        let (d, doubts, index) = (self.directory(sees), self.doubts(), self.resolver.get());
        let q = want.q.trim().to_lowercase();
        let mut kinds = vec![0; d.kinds.len()];
        let mut counts = BTreeMap::from([("all", 0), ("linked", 0), ("ambiguous", 0), ("unmatched", 0), ("absent", 0)]);
        let mut hits: Vec<(&Known, Match)> = vec![];
        for k in d
            .known
            .iter()
            .filter(|k| want.read.is_empty() || d.dictionaries.contains(&k.kind) == (want.read == "dictionary"))
            .filter(|k| (q.is_empty() || k.text.contains(&q)) && want.source.as_ref().is_none_or(|s| s.is_empty() || k.sources.contains(s)))
        {
            let state = if doubts.contains_key(&k.iri) {
                Match::Ambiguous
            } else if k.links > 0 {
                Match::Linked
            } else {
                Match::Unmatched
            };
            // One that is linked can still be a question.
            let is = [
                ("all", true),
                ("linked", k.links > 0),
                ("ambiguous", state == Match::Ambiguous),
                ("unmatched", state == Match::Unmatched && !d.dictionaries.contains(&k.kind)),
                ("absent", k.columns == 0),
            ];
            let of_state = want.state.is_empty() || is.iter().any(|(s, yes)| *yes && *s == want.state);
            kinds[k.kind] += usize::from(of_state);
            if want.list.as_ref().is_some_and(|l| !l.is_empty() && *l != d.kinds[k.kind].list) {
                continue;
            }
            is.iter().filter(|(_, yes)| *yes).for_each(|(s, _)| *counts.entry(s).or_default() += 1);
            if of_state {
                hits.push((k, state))
            }
        }
        match want.sort.as_str() {
            "sources" => hits.sort_by_key(|a| std::cmp::Reverse((a.0.sources.len(), a.0.columns))),
            "kind" => hits.sort_by(|a, b| d.kinds[a.0.kind].title.cmp(&d.kinds[b.0.kind].title)),
            // Who starts to type a name means that one.
            _ if !q.is_empty() => hits.sort_by_key(|(k, _)| !k.name.to_lowercase().starts_with(&q)),
            _ => {}
        }
        let total = hits.len();
        let entries = hits
            .into_iter()
            .skip(want.offset)
            .take(want.limit.unwrap_or(50))
            .map(|(k, state)| Entry {
                iri: k.iri.clone(),
                name: k.name.clone(),
                kind: d.kinds[k.kind].clone(),
                aliases: k.aliases,
                sources: k.sources.iter().cloned().collect(),
                columns: k.columns,
                state,
                links: index.entity(&k.iri).map(|e| self.elsewhere(e).into_iter().map(|x| x.source).collect::<BTreeSet<_>>().into_iter().collect()).unwrap_or_default(),
                doubts: doubts.get(&k.iri).cloned().unwrap_or_default(),
            })
            .collect();
        let types = self.entity_types();
        let not_compared = types.iter().filter(|t| t.entries > 0 && !t.off && t.on().count() > 0 && self.entity_counts(&t.slug).is_none()).map(|t| (t.slug.clone(), t.title.clone())).collect();
        Listing {
            entries,
            total,
            counts,
            kinds: d.kinds.iter().cloned().zip(kinds).filter(|(_, n)| *n > 0).collect(),
            dictionaries: d.dictionaries.iter().map(|k| d.kinds[*k].list.clone()).collect(),
            not_compared,
        }
    }

    /// What a person has to say about one entity.
    pub fn entity_doubts(&self, iri: &str) -> Vec<Doubt> {
        self.doubts().remove(iri).unwrap_or_default()
    }

    /// Says that entities are the same thing, or that they are not. The answer is kept, and what
    /// it changes waits in Review: their records are put together, and the entity with the most of
    /// them keeps its address.
    pub async fn same_entities(self: &Arc<Self>, iris: &[String], same: bool, who: &str) -> Result<resolution::Counts> {
        let iris: Vec<String> = iris.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
        if iris.len() < 2 || iris.len() > 20 {
            bail!("choose between 2 and 20 entities");
        }
        let index = self.resolver.get();
        let lists: Vec<Vec<String>> = iris.iter().map(|i| index.entity(i).map(|e| e.schemes.clone()).ok_or_else(|| anyhow!("{i} is no entity"))).collect::<Result<_>>()?;
        let t = self.entity_types().into_iter().find(|t| lists.iter().all(|l| l.contains(&t.list)));
        let Some(t) = t else { bail!("these are of different kinds, or no table lists them. Add the other name to one of them instead") };
        let mut records: Vec<Vec<Key>> = {
            let v = self.ks.read();
            let keys: HashMap<String, String> = t.on().filter_map(|l| Some((self.key_and_name(l)?.0, l.table.clone()))).collect();
            iris.iter()
                .map(|i| {
                    v.store
                        .pointing(inv::DENOTES, i)
                        .filter_map(|q| {
                            let NamedOrBlankNode::NamedNode(value) = q.subject else { return None };
                            Some((keys.get(&v.store.iri(value.as_str(), inv::FIELD)?)?.clone(), v.store.text(value.as_str(), inv::VALUE)?))
                        })
                        .collect()
                })
                .collect()
        };
        if records.iter().any(Vec::is_empty) {
            bail!("one of them has no record in a connected table");
        }
        records.iter_mut().for_each(|r| r.sort());
        if self.entity_counts(&t.slug).is_none() {
            if t.paid {
                bail!("{} were not compared since the server started. Compare them first; that reads a source that is paid by use", t.title);
            }
            self.find_entities(&t.slug).await?;
        }
        let mut pairs: Vec<(Key, Key)> = vec![];
        for (n, a) in records.iter().enumerate() {
            for b in &records[n + 1..] {
                // One bond holds two together. Apart they are only if no two of their records match.
                if same { pairs.push((a[0].clone(), b[0].clone())) } else { a.iter().for_each(|x| pairs.extend(b.iter().map(|y| (x.clone(), y.clone())))) }
            }
        }
        if pairs.len() > 10_000 {
            bail!("they have too many records to be kept apart one by one");
        }
        self.decide_entities(&t.slug, &pairs, same, who).await?;
        match self.propose_entities(&t.slug, who) {
            Err(e) if !resolution::nothing_new(&e) => return Err(e),
            _ => {}
        }
        self.entity_counts(&t.slug).ok_or_else(|| anyhow!("nothing was found"))
    }
}
