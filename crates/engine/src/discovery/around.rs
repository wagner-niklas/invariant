//! What surrounds an entity, for somebody who does not know the tables: which rows belong to it,
//! also by way of another table, how many there are, and what is known about most others of its
//! kind but not about it.
//!
//! Rows are counted by their source and never read for it. A source that is paid by use is only
//! asked when a person asks for that one number.

use super::entity::{Differs, Elsewhere, Held, Kind, Origin, Related, Said};
use super::properties::{PropertyRole, defined};
use super::questions::{count_with, value_of};
use crate::app::App;
use crate::linking::Fact;
use crate::names::Sees;
use crate::refresh::{Own, agree};
use anyhow::{Result, anyhow};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, TableRef, inv};
use invariant_query::hybrid::{HybridEngine, Params};
use invariant_query::meter::paid;
use invariant_semantic::mapping;
use invariant_semantic::oxigraph::model::{NamedNode, NamedOrBlankNode};
use invariant_semantic::resolve::EntityInfo;
use invariant_semantic::rules::label_of;
use invariant_semantic::semantics::table_ref_from_iri;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// A number on a page is not worth more waiting than this.
const PATIENCE: Duration = Duration::from_secs(15);

/// How the rows of a table belong to an entity that they do not name: over a table that does.
#[derive(Clone, Debug, Serialize)]
pub struct Way {
    /// The table between, and its column that names the entity.
    pub title: String,
    pub column: String,
    /// The rows between are the thing itself, so there is nothing between for a reader.
    pub record: bool,
    #[serde(skip)]
    pub table: String,
    /// The condition that joins them: `a` is this table, `b` the one between.
    #[serde(skip)]
    pub on: String,
}

/// How many rows belong to an entity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum Counted {
    Rows {
        rows: u64,
    },
    /// Counting would cost money, and nobody said yes to that.
    Paid,
    /// The source needs too long for a number on a page.
    Slow,
}

/// Something that most of a kind have and this one does not.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Missing {
    /// The property. None for a link to the same thing elsewhere.
    pub property: Option<String>,
    pub title: String,
    /// So many of the kind have it.
    pub have: usize,
    pub of: usize,
    pub kind: String,
    /// The columns that would say it.
    pub from: Vec<Origin>,
}

/// What the things of a list usually have. Kept for one revision.
#[derive(Debug, Default)]
pub(crate) struct Usual {
    of: usize,
    linked: usize,
    /// The property, its name, and how many have it.
    have: Vec<(String, String, usize)>,
}
pub(crate) type Usually = (u64, HashMap<String, Arc<Usual>>);

impl App {
    /// Tables whose rows point at the rows that name an entity: the orders of the customers of a
    /// town. One step only. What is further away says little about it.
    pub(crate) fn beyond(&self, held: &[Held], sees: Sees) -> Vec<Held> {
        let named: HashSet<&str> = held.iter().map(|h| h.table_iri.as_str()).collect();
        let (titles, sources): (_, HashMap<String, (String, bool)>) = (self.table_titles(), self.source_configs().into_iter().map(|c| (c.id, (c.title, paid(&c.kind)))).collect());
        let mut out: BTreeMap<(bool, String, String), Held> = BTreeMap::new();
        for h in held {
            let Some(between) = table_ref_from_iri(&self.ks.iris, &h.table_iri) else { continue };
            for r in self.relations_of(&between) {
                let table_iri = self.ks.iris.table(&r.from.table).into_string();
                // What points at the column itself names the entity, or something else on purpose.
                if r.to.table != between || r.to_iri == h.column_iri || named.contains(table_iri.as_str()) {
                    continue;
                }
                let iri = |t: &TableRef, c: &str| self.ks.iris.column(&ColumnRef::new(t.clone(), c)).into_string();
                let columns: HashSet<String> = r.with.iter().flat_map(|(a, b)| [iri(&r.from.table, a), iri(&r.to.table, b)]).chain([r.from_iri.clone(), r.to_iri.clone()]).collect();
                if sees == Sees::Open && !self.protected(&columns).is_empty() {
                    continue;
                }
                let Some(on) = self.joined_on(&r) else { continue };
                let (source_title, costs) = sources.get(&r.from.table.source).cloned().unwrap_or_else(|| (r.from.table.source.clone(), false));
                let id = format!("{} {}", r.from_iri, h.column_iri);
                out.entry((!h.record, table_iri.clone(), id.clone())).or_insert_with(|| Held {
                    id,
                    column_iri: r.from_iri.clone(),
                    table: r.from.table.sql_name(),
                    table_title: titles.get(&table_iri).cloned().unwrap_or_else(|| r.from.table.table.clone()),
                    column: r.from.column.clone(),
                    source: r.from.table.source.clone(),
                    source_title,
                    paid: costs || h.paid,
                    table_iri,
                    values: vec![],
                    record: false,
                    through: None,
                    way: Some(Way { title: h.table_title.clone(), column: h.column.clone(), record: h.record, table: h.table.clone(), on }),
                });
            }
        }
        out.into_values().collect()
    }

    /// How many rows of one of its tables belong to an entity, as the reader may see them.
    pub async fn entity_count(&self, engine: &HybridEngine, sees: Sees, iri: &str, of: &str, pay: bool) -> Result<Counted> {
        let h = self.reached(iri, sees, of)?;
        if h.paid && !pay {
            return Ok(Counted::Paid);
        }
        let sql = count_with(&h, &value_of(iri));
        let none = Params::new();
        let asked = engine.sql(&sql, &none, 1, false);
        // A person who pays for it has decided to wait; the day's limit of the source holds.
        let r = if pay {
            asked.await?
        } else {
            match tokio::time::timeout(PATIENCE, asked).await {
                Ok(r) => r?,
                Err(_) => return Ok(Counted::Slow),
            }
        };
        let n = r.rows.first().and_then(|r| r.first()).ok_or_else(|| anyhow!("the source gave no number"))?;
        let rows = n.as_u64().or_else(|| n.as_str().and_then(|s| s.parse().ok())).ok_or_else(|| anyhow!("the source gave no number"))?;
        Ok(Counted::Rows { rows })
    }

    /// One of the tables of an entity, by what its page calls it.
    pub(crate) fn reached(&self, iri: &str, sees: Sees, id: &str) -> Result<Held> {
        let held = self.held(iri, sees);
        if let Some(h) = held.iter().find(|h| h.id == id) {
            return Ok(h.clone());
        }
        self.beyond(&held, sees).into_iter().find(|h| h.id == id).ok_or_else(|| anyhow!("this column does not name it"))
    }

    /// Which facts from elsewhere say what a property here says, and whether both agree.
    pub(crate) fn matched(&self, kinds: &[Kind], facts: &[Said], related: &[Related], elsewhere: &mut [Elsewhere]) {
        let v = self.ks.read();
        let classes: BTreeSet<String> = kinds.iter().filter_map(|k| v.store.iri(&k.list, inv::ENTITY_CLASS)).collect();
        for p in classes.iter().flat_map(|c| defined(v.store, &self.ks.iris, c)) {
            let Some(external) = &p.external else { continue };
            let ours: Vec<String> = if p.role == PropertyRole::Relationship {
                related.iter().filter(|r| !r.incoming && r.property == p.iri).flat_map(|r| r.entries.iter().map(|n| n.name.clone())).collect()
            } else {
                facts.iter().filter(|f| f.property == p.iri).map(|f| f.value.clone()).collect()
            };
            for x in elsewhere.iter_mut() {
                let theirs: Vec<Fact> = v.store.objects(&x.iri, NamedNode::new_unchecked(external).as_ref()).filter_map(|t| Fact::published(&t, v.store)).collect();
                if theirs.is_empty() {
                    continue;
                }
                let own = Own { title: p.title.clone(), id: external.clone(), identifies: p.role == PropertyRole::Identifier, ignore: p.ignore.clone(), values: BTreeMap::new() };
                let agrees = if ours.is_empty() { None } else { agree(&own, &ours, &theirs) };
                x.facts.iter_mut().filter(|f| f.property == *external).for_each(|f| (f.own, f.agrees) = (Some(p.iri.clone()), agrees));
            }
        }
    }

    fn usual(&self, list: &str) -> Arc<Usual> {
        let head = self.ks.head();
        if let Some(u) = self.discovery.usual.lock().as_ref().filter(|u| u.0 == head).and_then(|u| u.1.get(list)) {
            return u.clone();
        }
        let (index, near, titles) = (self.resolver.get(), self.neighbours(), self.relation_titles());
        let all: Vec<&EntityInfo> = index.entities().iter().filter(|e| e.schemes.iter().any(|s| s == list)).collect();
        let members: HashSet<&str> = all.iter().map(|e| e.iri.as_str()).collect();
        let mut have: BTreeMap<String, usize> = BTreeMap::new();
        for e in &all {
            let own: HashSet<&str> = near.get(&e.iri).into_iter().flatten().filter(|n| !n.2).map(|n| n.0.as_str()).collect();
            own.into_iter().for_each(|p| *have.entry(p.into()).or_default() += 1);
        }
        let mut out: Vec<(String, String, usize)> = have.into_iter().map(|(p, n)| (p.clone(), self.said(&titles, &p), n)).collect();
        {
            let v = self.ks.read();
            for p in v.store.iri(list, inv::ENTITY_CLASS).into_iter().flat_map(|c| defined(v.store, &self.ks.iris, &c)).filter(|p| matches!(p.role, PropertyRole::Identifier | PropertyRole::Attribute))
            {
                let n = v
                    .store
                    .quads_for_pattern(None, Some(NamedNode::new_unchecked(&p.iri).as_ref()), None, None)
                    .flatten()
                    .filter_map(|q| if let NamedOrBlankNode::NamedNode(n) = q.subject { Some(n.into_string()) } else { None })
                    .filter(|s| members.contains(s.as_str()))
                    .collect::<HashSet<_>>()
                    .len();
                out.push((p.iri.clone(), label_of(v.store, &p.iri), n));
            }
        }
        let out = Arc::new(Usual { of: all.len(), linked: all.iter().filter(|e| !e.links.is_empty()).count(), have: out });
        let mut kept = self.discovery.usual.lock();
        if kept.as_ref().is_none_or(|k| k.0 != head) {
            *kept = Some((head, HashMap::new()));
        }
        kept.as_mut().unwrap().1.insert(list.into(), out.clone());
        out
    }

    /// What at least half of its kind have, and it does not. A value that its sources disagree
    /// about, or that is known from elsewhere, is not missing.
    pub(crate) fn missing(&self, e: &EntityInfo, kinds: &[Kind], facts: &[Said], differing: &[Differs], related: &[Related], elsewhere: &[Elsewhere]) -> Vec<Missing> {
        let known: HashSet<&str> = facts
            .iter()
            .map(|f| f.property.as_str())
            .chain(differing.iter().map(|d| d.property.as_str()))
            .chain(related.iter().filter(|r| !r.incoming).map(|r| r.property.as_str()))
            .chain(elsewhere.iter().flat_map(|x| x.facts.iter().filter_map(|f| f.own.as_deref())))
            .collect();
        let mut seen = HashSet::new();
        let mut out = vec![];
        for k in kinds {
            let u = self.usual(&k.list);
            // Of two things one is no rule.
            let most = |n: usize| u.of >= 3 && n * 2 >= u.of;
            for (p, title, n) in u.have.iter().filter(|p| most(p.2) && !known.contains(p.0.as_str())) {
                if seen.insert(p.clone()) {
                    out.push(Missing { property: Some(p.clone()), title: title.clone(), have: *n, of: u.of, kind: k.title.clone(), from: vec![] });
                }
            }
            if e.links.is_empty() && most(u.linked) && seen.insert(String::new()) {
                out.push(Missing { property: None, title: "The same thing elsewhere".into(), have: u.linked, of: u.of, kind: k.title.clone(), from: vec![] });
            }
        }
        out.sort_by(|a, b| (b.have * a.of).cmp(&(a.have * b.of)).then_with(|| a.title.cmp(&b.title)));
        out
    }

    /// The condition that joins the rows of two tables, or nothing if one of them is gone.
    fn joined_on(&self, r: &crate::relate::Relation) -> Option<String> {
        let (a, b) = (self.table_of(&r.from)?, self.table_of(&r.to)?);
        let padded = mapping::padded_targets(self.ks.read().store, &r.from_iri).contains(&r.to_iri);
        let pairs: Vec<(String, String)> = [(r.from.column.clone(), r.to.column.clone())].into_iter().chain(r.with.iter().cloned()).collect();
        crate::relate::on_sql(&a, &b, &pairs, padded)
    }
}
