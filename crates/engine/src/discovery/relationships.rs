//! How the entities belong together: a product has a supplier, a machine a location.
//!
//! A join says that two tables fit together, not what that means. The meaning is in the column:
//! `billing_country` and `shipping_country` both point at a country and are two different
//! relationships. So each column of a table that lists things, and that names something else that
//! is known, is a property of its own, called like the column. A person can call it differently
//! or switch it off. Two systems that call it the same say the same.
//!
//! A table that only connects two things, such as the members of a project, is one relationship
//! too, with its own properties like the time it is valid.
//!
//! Transactions do not become relationships. Who bought what is a question, and its answer is in
//! the rows at the source.

use super::findings::number;
use super::resolution::{class_of, local_name};
use super::types::inside;
use super::{EntityType, Listed};
use crate::app::App;
use crate::effect::What;
use crate::names::Row;
use crate::recover::thing;
use crate::waiting::{Finding, RELATIONS, told};
use anyhow::{Result, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, Layer, dct, inv, owl, prov, rdf, rdfs, schema, short_hash, skos};
use invariant_semantic::glossary::capital;
use invariant_semantic::mapping;
use invariant_semantic::model::TableMeta;
use invariant_semantic::oxigraph::model::{Literal, NamedNode, NamedOrBlankNode, Quad, Term};
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::reference::graph_description;
use invariant_semantic::review::{Evidence, Proposal};
use invariant_semantic::rules::label_of;
use invariant_semantic::semantics::{column_ref_from_iri, singular};
use invariant_semantic::store::Changeset;
use invariant_semantic::things::{table_words, words};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

pub(crate) const GRAPH: &str = "relationships";
/// So many rows of a large table tell whether it says again and again the same two things.
const FIRST: usize = 20_000;

/// What a person says a column means for the things of its table.
#[derive(schemars::JsonSchema, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wording {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default = "yes")]
    pub on: bool,
}
fn yes() -> bool {
    true
}

/// One way in which things of a type belong to something else.
#[derive(Clone, Debug, Serialize)]
pub struct Relationship {
    pub iri: String,
    pub title: String,
    /// `hierarchy`, `identity`, `classification`, `temporal` or `other`.
    pub kind: &'static str,
    /// The type of the things that have it, and the list the others are in.
    pub from: String,
    pub from_list: String,
    pub from_title: String,
    pub to: Option<String>,
    pub to_title: String,
    /// Where it comes from: the columns, each with the reason.
    pub columns: Vec<Origin>,
    /// How many are published.
    pub published: usize,
    pub on: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Origin {
    pub column: String,
    pub name: String,
    pub because: String,
}

/// A table that connects two things.
pub(crate) struct Link {
    pub(crate) table: TableMeta,
    a: (String, usize),
    b: (String, usize),
    from: Option<String>,
    until: Option<String>,
    /// What somebody called it, as a property of the first of the two.
    said: Option<(String, String)>,
}

/// The columns of a table that say since when and until when a row is true, next to those that
/// name the two things.
pub(crate) fn period(t: &TableMeta, a: &str, b: &str) -> (Option<String>, Option<String>) {
    let day = |any: &[&str]| t.columns.iter().find(|c| words(&c.name).iter().any(|w| any.contains(&w.as_str())) && c.name != a && c.name != b).map(|c| c.name.clone());
    (day(&["from", "since", "start", "begin", "ab", "von", "begda", "datab"]), day(&["to", "until", "end", "bis", "endda", "datbi"]))
}

/// Whether something is true today. Without a date it is.
pub(crate) fn now(from: &str, until: &str) -> bool {
    let day = |s: &str| s.chars().filter(char::is_ascii_digit).take(8).collect::<String>();
    let (since, until, today) = (day(from), day(until), chrono::Utc::now().format("%Y%m%d").to_string());
    !(since.len() == 8 && since > today || until.len() == 8 && until < today)
}

/// The graph that says how entities belong together.
fn g(iris: &invariant_core::vocab::Iris) -> String {
    iris.graph(Layer::Entities, GRAPH).into_string()
}

impl App {
    /// The columns of a table that name something else that is known or can be.
    pub(crate) fn pointing_columns(&self, t: &TableMeta, key: &str) -> Vec<String> {
        self.pointing_among(&self.may_point(&self.waiting_relations(Some(&t.table))), t, key)
    }

    /// The columns that seem to point at something, as nobody agreed to yet.
    pub(crate) fn may_point(&self, waiting: &[Proposal]) -> HashSet<String> {
        let mut waiting: HashSet<String> = waiting.iter().filter_map(|p| p.payload["from"].as_str().map(String::from)).collect();
        // Columns that identify things by themselves point at them.
        waiting
            .extend(self.choices().types.values().filter(|c| !c.off).flat_map(|c| c.tables.iter().flatten()).filter(|l| l.on && l.roles.identifies).filter_map(|l| self.key_and_name(l)).map(|k| k.0));
        waiting
    }

    /// The same as `pointing_columns` for many tables, with what `may_point` gave.
    pub(crate) fn pointing_among(&self, waiting: &HashSet<String>, t: &TableMeta, key: &str) -> Vec<String> {
        let v = self.ks.read();
        t.columns
            .iter()
            .filter(|c| c.name != key && !c.is_measure())
            .filter(|c| {
                let iri = self.ks.iris.column(&t.column_ref(&c.name)).into_string();
                waiting.contains(&iri) || v.store.iri(&iri, inv::USES_CODE_LIST).is_some() || !mapping::targets(v.store, &iri).is_empty()
            })
            .map(|c| c.name.clone())
            .collect()
    }

    /// What a column says about the things of its table: `Supplier` for `supplier_id`.
    fn said_by(&self, store: &Store, column: &ColumnRef, wording: &BTreeMap<String, Wording>, rows: &HashMap<&str, &Row>) -> String {
        let iri = self.ks.iris.column(column).into_string();
        if let Some(t) = wording.get(&iri).and_then(|w| w.title.clone()) {
            return t;
        }
        // A person said that it holds the identifier of something: `ags` is the municipality.
        let named =
            |c: &str| mapping::properties(store, c).into_iter().find(|p| store.iris(p, rdfs::SUBPROPERTYOF).iter().any(|a| a == dct::IDENTIFIER.as_str())).and_then(|p| store.iri(&p, rdfs::DOMAIN));
        if let Some(class) = named(&iri) {
            let table = self.ks.iris.table(&column.table).into_string();
            if store.subjects(dct::IS_PART_OF, &table).iter().filter(|c| named(c).as_ref() == Some(&class)).count() < 2 {
                return capital(&label_of(store, &class));
            }
        }
        let said = rows
            .get(iri.as_str())
            .map(|r| if r.title.trim().is_empty() { r.suggestion.as_ref().filter(|m| m.sure).map(|m| m.name.clone()).unwrap_or_default() } else { r.title.clone() })
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| words(&column.column).join(" "));
        // `V3` says nothing, but its values are those of a dictionary of things. Two of them in one table are two things.
        if words(&said).iter().all(|w| invariant_semantic::glossary::cryptic(w))
            && let Some(list) = store.iri(&iri, inv::USES_CODE_LIST)
        {
            let one = store.iri(&list, inv::ENTITY_CLASS).map(|c| label_of(store, &c));
            if let Some(one) = one.filter(|o| !o.is_empty()) {
                let table = self.ks.iris.table(&column.table).into_string();
                let several = store.subjects(inv::USES_CODE_LIST, &list).iter().filter(|c| c.rsplit_once('/').is_some_and(|(t, _)| t == table)).count() > 1;
                return if several { format!("{one} ({})", column.column) } else { one };
            }
        }
        capital(&thing(&said).unwrap_or(said))
    }

    fn relation_iri(&self, t: &EntityType, title: &str) -> NamedNode {
        let mut w = words(&t.title);
        if let Some(l) = w.last_mut() {
            *l = singular(l)
        }
        let one = local_name(&w.join(" "));
        let first = one.chars().next().map(|c| c.to_lowercase().to_string()).unwrap_or_default();
        self.ks.iris.ontology_term("entities", &format!("{first}{}{}", one.chars().skip(1).collect::<String>(), local_name(title)))
    }

    /// The relationship that somebody defined for a column, and what it is called. Otherwise it
    /// follows from the name of the column.
    fn relation_of(&self, store: &Store, t: &EntityType, class: &str, column: &ColumnRef, wording: &BTreeMap<String, Wording>, rows: &HashMap<&str, &Row>) -> (NamedNode, String, bool) {
        let iri = self.ks.iris.column(column).into_string();
        let own = mapping::properties(store, &iri).into_iter().find(|p| store.is_a(p, owl::OBJECT_PROPERTY) && store.iris(p, rdfs::DOMAIN).iter().any(|c| c == class));
        match own {
            Some(p) => {
                let title = label_of(store, &p);
                (NamedNode::new_unchecked(p), title, true)
            }
            None => {
                let title = self.said_by(store, column, wording, rows);
                (self.relation_iri(t, &title), title, false)
            }
        }
    }

    /// Tables that connect two published types and say nothing else than that and since when.
    pub(crate) fn links(&self, types: &[EntityType]) -> Vec<Link> {
        let mut keys: HashMap<String, usize> = HashMap::new();
        for (n, t) in types.iter().enumerate().filter(|(_, t)| t.entries > 0) {
            t.on().filter_map(|l| self.key_and_name(l)).for_each(|(k, _)| {
                keys.insert(k, n);
            });
        }
        let lists = |l: &&Listed| !l.roles.identifies || self.table_by_iri(&l.table).is_some_and(|t| self.one_each(&t, &l.roles.key));
        let listed: HashSet<&str> = types.iter().flat_map(|t| t.on()).filter(lists).flat_map(|l| [Some(l.table.as_str()), l.roles.names_in.as_ref().map(|n| n.table.as_str())]).flatten().collect();
        let paid: HashSet<String> = self.source_configs().into_iter().filter(|c| invariant_query::meter::paid(&c.kind)).map(|c| c.id).collect();
        let (events, facts) = (self.discovery.events.lock().clone(), self.facts());
        let v = self.ks.read();
        self.metas()
            .into_iter()
            .flat_map(|m| m.tables)
            .filter(|t| !t.is_computed() && !paid.contains(&t.table.source))
            .filter_map(|t| {
                let iri = self.ks.iris.table(&t.table).into_string();
                if listed.contains(iri.as_str()) || events.contains(&iri) {
                    return None;
                }
                let ends: Vec<(String, usize)> = t
                    .columns
                    .iter()
                    .filter_map(|c| {
                        let own = self.ks.iris.column(&t.column_ref(&c.name)).into_string();
                        let to = mapping::targets(v.store, &own);
                        Some((c.name.clone(), *keys.get(&own).or_else(|| to.iter().find_map(|k| keys.get(k)))?))
                    })
                    .collect();
                let [mut a, mut b] = <[(String, usize); 2]>::try_from(ends).ok()?;
                // Somebody may have said what one of the two columns is, for the things in the other.
                let said = |of: &(String, usize), to: &(String, usize)| {
                    let class = v.store.iri(&types[of.1].list, inv::ENTITY_CLASS)?;
                    let p = mapping::properties(v.store, self.ks.iris.column(&t.column_ref(&to.0)).as_str())
                        .into_iter()
                        .find(|p| v.store.is_a(p, owl::OBJECT_PROPERTY) && v.store.iris(p, rdfs::DOMAIN).contains(&class))?;
                    Some((p.clone(), label_of(v.store, &p)))
                };
                let mut called = said(&a, &b);
                if called.is_none() {
                    called = said(&b, &a);
                    if called.is_some() {
                        std::mem::swap(&mut a, &mut b);
                    }
                }
                // Its links were read with the property.
                if let Some((p, _)) = &called {
                    let read = self.ks.iris.graph(Layer::Entities, &format!("{}-properties", types[a.1].slug));
                    if v.store.quads_for_pattern(None, Some(NamedNode::new_unchecked(p).as_ref()), None, Some(read.as_ref().into())).next().is_some() {
                        return None;
                    }
                }
                // A row with a number of its own is something that happened, such as an order.
                let own = |c: &str| facts.get(&t.table.source).and_then(|f| f.get(self.ks.iris.column(&t.column_ref(c)).as_str())).is_some_and(|f| f.key);
                if t.columns.iter().any(|c| c.name != a.0 && c.name != b.0 && (own(&c.name) || t.primary_key == [c.name.clone()])) {
                    return None;
                }
                let (from, until) = period(&t, &a.0, &b.0);
                Some(Link { table: t, a, b, from, until, said: called })
            })
            .collect()
    }

    /// Every way in which entities belong together, published or not yet.
    pub fn relationship_types(&self) -> Vec<Relationship> {
        let (types, choices, documentation) = (self.entity_types(), self.choices(), self.documentation());
        let rows: HashMap<&str, &Row> = documentation.rows.iter().map(|r| (r.iri.as_str(), r)).collect();
        let lists = self.named_lists(&types);
        let mut by_key: HashMap<String, &EntityType> = HashMap::new();
        for t in types.iter().filter(|t| !t.off) {
            t.on().filter_map(|l| self.key_and_name(l)).for_each(|(k, _)| {
                by_key.insert(k, t);
            });
        }
        let waiting = self.waiting_relations(None);
        let mut pending: HashMap<&str, &str> = HashMap::new();
        for p in &waiting {
            if let (Some(a), Some(b)) = (p.payload["from"].as_str(), p.payload["to"].as_str()) {
                pending.entry(a).or_insert(b);
            }
        }
        let may_point = self.may_point(&waiting);
        let mut out: BTreeMap<String, Relationship> = BTreeMap::new();
        for t in types.iter().filter(|t| !t.off && t.refused.is_none()) {
            let class = self.class_iri(t);
            for l in t.on() {
                let Some(meta) = self.table_by_iri(&l.table).filter(|m| !l.roles.identifies || self.one_each(m, &l.roles.key)) else { continue };
                let hidden = self.protected(&meta.columns.iter().map(|c| self.ks.iris.column(&meta.column_ref(&c.name)).into_string()).collect());
                for c in self.pointing_among(&may_point, &meta, &l.roles.key) {
                    let col = meta.column_ref(&c);
                    let iri = self.ks.iris.column(&col).into_string();
                    if hidden.contains(&iri) || c == l.roles.name && l.roles.names_in.is_none() {
                        continue;
                    }
                    let v = self.ks.read();
                    let target = mapping::targets(v.store, &iri).into_iter().next().or_else(|| pending.get(iri.as_str()).map(|s| s.to_string()));
                    let list = v.store.iri(&iri, inv::USES_CODE_LIST);
                    let target = target.or_else(|| by_key.contains_key(&iri).then(|| iri.clone()));
                    let to = target.as_deref().and_then(|k| by_key.get(k)).map(|t| (t.list.clone(), t.title.clone())).or_else(|| {
                        list.clone().map(|s| {
                            let title = lists.iter().find(|l| l.list == s).map_or_else(|| label_of(v.store, &s), |l| l.title.clone());
                            (s, title)
                        })
                    });
                    let Some((to, to_title)) = to else { continue };
                    let (property, title, _) = self.relation_of(v.store, t, &class, &col, &choices.relations, &rows);
                    let property = property.into_string();
                    let because = match (&target, &list) {
                        (Some(k), _) if by_key.contains_key(k) => {
                            let k = column_ref_from_iri(&self.ks.iris, k);
                            format!("Its values are in {}", k.map(|k| format!("{}.{}", k.table.table, k.column)).unwrap_or_default())
                        }
                        _ => format!("Its values are read with the dictionary {to_title}"),
                    };
                    let kind = if to == t.list {
                        "hierarchy"
                    } else if types.iter().any(|x| x.list == to) {
                        "other"
                    } else {
                        "classification"
                    };
                    let r = out.entry(property.clone()).or_insert_with(|| Relationship {
                        published: 0,
                        iri: property,
                        title,
                        kind,
                        from: t.slug.clone(),
                        from_list: t.list.clone(),
                        from_title: t.title.clone(),
                        to: Some(to),
                        to_title,
                        columns: vec![],
                        on: false,
                    });
                    r.on |= choices.relations.get(&iri).is_none_or(|w| w.on);
                    r.columns.push(Origin { name: format!("{}.{}", col.table.sql_name(), c), column: iri, because });
                }
            }
        }
        // One that says much more may be about events. That is seen when it is read, and what it is
        // about then is published and shown further down.
        for l in self.links(&types).into_iter().filter(|l| l.said.is_some() || l.table.columns.len() <= 8) {
            let (a, b) = (&types[l.a.1], &types[l.b.1]);
            let col = l.table.column_ref(&l.b.0);
            let iri = self.ks.iris.column(&col).into_string();
            let (property, title) = l.said.clone().unwrap_or_else(|| {
                let title = self.link_title(&l, b, &choices.relations, &rows);
                (self.relation_iri(a, &title).into_string(), title)
            });
            let because = format!("{} connects {} with {}", l.table.table.table, inside(&a.title), inside(&b.title));
            let r = out.entry(property.clone()).or_insert_with(|| Relationship {
                iri: property,
                title,
                kind: if l.from.is_some() { "temporal" } else { "other" },
                from: a.slug.clone(),
                from_list: a.list.clone(),
                from_title: a.title.clone(),
                to: Some(b.list.clone()),
                to_title: b.title.clone(),
                columns: vec![],
                published: 0,
                on: false,
            });
            r.on |= choices.relations.get(&iri).is_none_or(|w| w.on);
            r.columns.push(Origin { name: format!("{}.{}", col.table.sql_name(), l.b.0), column: iri, because });
        }
        self.published_before(&types, &lists, &choices.relations, &mut out);
        let v = self.ks.read();
        let mut out: Vec<Relationship> = out.into_values().collect();
        for r in &mut out {
            r.published = v.store.quads_for_pattern(None, Some(NamedNode::new_unchecked(&r.iri).as_ref()), None, None).count();
            if r.kind == "hierarchy" && r.published == 0 {
                r.kind = "identity";
            }
        }
        out.sort_by(|a, b| b.published.cmp(&a.published).then(a.from_title.cmp(&b.from_title)).then(a.title.cmp(&b.title)));
        out
    }

    /// What is published stays in the list, also where no column says it any more. Otherwise there
    /// would be statements that no page shows.
    fn published_before(&self, types: &[EntityType], lists: &[super::NamedList], wording: &BTreeMap<String, Wording>, out: &mut BTreeMap<String, Relationship>) {
        let g = self.ks.iris.graph(Layer::Entities, GRAPH);
        let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        {
            let v = self.ks.read();
            for q in v.store.quads_for_pattern(None, Some(prov::WAS_DERIVED_FROM), None, Some(g.as_ref().into())).flatten() {
                let (NamedOrBlankNode::NamedNode(p), Term::NamedNode(c)) = (q.subject, q.object) else { continue };
                if !out.contains_key(p.as_str()) && column_ref_from_iri(&self.ks.iris, c.as_str()).is_some() && v.store.quads_for_pattern(None, Some(p.as_ref()), None, None).next().is_some() {
                    found.entry(p.into_string()).or_default().insert(c.into_string());
                }
            }
        }
        if found.is_empty() {
            return;
        }
        let hidden = self.protected(&found.values().flatten().cloned().collect());
        for (iri, columns) in found {
            let columns: Vec<ColumnRef> = columns.iter().filter(|c| !hidden.contains(*c)).filter_map(|c| column_ref_from_iri(&self.ks.iris, c)).collect();
            if columns.is_empty() {
                continue;
            }
            // Of which type: the one whose class it was defined for, or whose table says it.
            let v = self.ks.read();
            let class = v.store.iri(&iri, rdfs::DOMAIN);
            let list = class.as_ref().and_then(|c| v.store.subjects(inv::ENTITY_CLASS, c).into_iter().next());
            let t = types.iter().find(|t| Some(&t.list) == list.as_ref()).or_else(|| {
                columns.iter().find_map(|c| {
                    let table = self.ks.iris.table(&c.table).into_string();
                    types.iter().find(|t| t.tables.iter().any(|l| l.table == table))
                })
            });
            let (from, from_list, from_title) = match (t, list, class) {
                (Some(t), ..) => (t.slug.clone(), t.list.clone(), t.title.clone()),
                (_, Some(l), _) => (String::new(), l.clone(), label_of(v.store, &l)),
                (_, _, Some(c)) => (String::new(), String::new(), label_of(v.store, &c)),
                _ => continue,
            };
            let to = v.store.iri(&iri, dct::RELATION);
            let to_title = to
                .as_ref()
                .map(|to| {
                    types.iter().find(|t| t.list == *to).map(|t| t.title.clone()).or_else(|| lists.iter().find(|l| l.list == *to).map(|l| l.title.clone())).unwrap_or_else(|| label_of(v.store, to))
                })
                .unwrap_or_default();
            let kind = if to.as_ref().is_some_and(|to| types.iter().any(|t| t.list == *to)) { "other" } else { "classification" };
            let columns: Vec<Origin> = columns
                .iter()
                .map(|c| Origin {
                    name: format!("{}.{}", c.table.sql_name(), c.column),
                    column: self.ks.iris.column(c).into_string(),
                    because: "Published earlier. The last search did not find it any more".into(),
                })
                .collect();
            let on = columns.iter().any(|c| wording.get(&c.column).is_none_or(|w| w.on));
            out.insert(iri.clone(), Relationship { title: label_of(v.store, &iri), iri, kind, from, from_list, from_title, to, to_title, columns, published: 0, on });
        }
    }

    /// A table is called like what it connects, or it has a name of its own: `Project members`.
    fn link_title(&self, l: &Link, to: &EntityType, wording: &BTreeMap<String, Wording>, rows: &HashMap<&str, &Row>) -> String {
        let iri = self.ks.iris.column(&l.table.column_ref(&l.b.0)).into_string();
        if let Some(t) = wording.get(&iri).and_then(|w| w.title.clone()) {
            return t;
        }
        let row = rows.get(self.ks.iris.table(&l.table.table).as_str());
        let named = row
            .map(|r| if r.title.is_empty() { r.suggestion.as_ref().map(|m| m.name.clone()).unwrap_or_default() } else { r.title.clone() })
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| table_words(&l.table.table.table).join(" "));
        if words(&named).iter().any(|w| invariant_semantic::glossary::cryptic(w)) { capital(&to.title) } else { capital(&named) }
    }

    /// Calls a relationship differently or switches it off, for these columns.
    pub async fn word_relationship(self: &Arc<Self>, columns: &[String], to: Wording, who: &str) -> Result<()> {
        if columns.is_empty() || columns.iter().any(|c| column_ref_from_iri(&self.ks.iris, c).is_none()) {
            bail!("name the columns the relationship comes from");
        }
        let to = Wording { title: to.title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()), ..to };
        if to.title.as_ref().is_some_and(|t| words(t).is_empty() || t.chars().count() > 80) {
            bail!("give it a short name, such as \"Supplier\"");
        }
        let before = self.choices().relations;
        self.choose(|c| {
            columns.iter().for_each(|x| {
                c.relations.insert(x.clone(), to.clone());
            })
        })?;
        if let Some(p) = self.propose_relationships(who).await? {
            for c in columns {
                self.undo_with(&p.id, "relations", c, serde_json::to_value(before.get(c))?)?;
            }
        }
        Ok(())
    }

    /// How all published entities belong together, for the types that were read since the start,
    /// as one change for Review. What is said about the others stays.
    pub(crate) async fn propose_relationships(self: &Arc<Self>, who: &str) -> Result<Option<Proposal>> {
        let types = self.entity_types();
        let mut links = vec![];
        for l in self.links(&types) {
            let mut columns = vec![Some(&l.a.0), Some(&l.b.0), l.from.as_ref(), l.until.as_ref()];
            let hidden = self.protected(&columns.iter().flatten().map(|c| self.ks.iris.column(&l.table.column_ref(c)).into_string()).collect());
            if hidden.is_empty() {
                columns.truncate(4);
                // The same two again and again is something that happens, not how they belong together.
                let once = |rows: &[Vec<String>]| rows.iter().map(|r| (&r[0], &r[1], &r[2])).collect::<HashSet<_>>().len() * 20 >= rows.len() * 19;
                let small = l.table.row_estimate.is_some_and(|n| n <= FIRST as i64);
                let connects = small || once(&self.read_first(&l.table.table, &columns, Some(FIRST)).await?.0);
                let (rows, cut) = if connects { self.read_columns(&l.table.table, &columns).await? } else { Default::default() };
                if connects && once(&rows) {
                    links.push((l, rows, cut));
                } else {
                    self.discovery.events.lock().insert(self.ks.iris.table(&l.table.table).into_string());
                }
            }
        }
        let (cs, head) = self.relationship_changeset(&types, &links);
        if !crate::effect::material(&cs) {
            self.no_longer_waits(RELATIONS)?;
            return Ok(None);
        }
        let evidence = self.why_relations(&cs);
        let title = format!("Relationships between entities: {}", Some(self.effect(&cs).sum(What::Relationships)).filter(|s| !s.is_empty()).unwrap_or_else(|| "how they are called".into()));
        let p = self.put_forward(
            Finding { key: RELATIONS.into(), domain: "shared".into(), title, subject: g(&self.ks.iris), evidence, columns: vec![], asked: false, more: serde_json::json!({}) },
            &cs,
            head,
            who,
        )?;
        Ok(Some(p))
    }

    /// Why each part of the change is there: what the tables say now, what somebody decided, and
    /// what follows from something else.
    fn why_relations(&self, cs: &Changeset) -> Vec<Evidence> {
        let (v, choices) = (self.ks.read(), self.choices());
        let subject = |q: &Quad| if let NamedOrBlankNode::NamedNode(n) = &q.subject { n.as_str().to_string() } else { String::new() };
        let of_entity = |q: &&Quad| subject(q).starts_with(&format!("{}entity/", self.ks.iris.base)) && !subject(q).contains("/entity/relationship/");
        let added: HashSet<(String, &NamedNode)> = cs.added.iter().filter(of_entity).map(|q| (subject(q), &q.predicate)).collect();
        let (mut gone, mut off, mut other, mut silent) = (0, 0, 0, 0);
        for q in cs.removed.iter().filter(of_entity) {
            let from = v.store.iris(q.predicate.as_str(), prov::WAS_DERIVED_FROM);
            *(if v.store.iri(&subject(q), skos::IN_SCHEME).is_none() {
                &mut gone
            } else if !from.is_empty() && from.iter().all(|c| choices.relations.get(c).is_some_and(|w| !w.on)) {
                &mut off
            } else if added.contains(&(subject(q), &q.predicate)) {
                &mut other
            } else {
                &mut silent
            }) += 1;
        }
        let columns: BTreeSet<String> = cs
            .added
            .iter()
            .chain(&cs.removed)
            .filter(of_entity)
            .map(|q| q.predicate.as_str())
            .collect::<HashSet<_>>()
            .into_iter()
            .flat_map(|p| {
                v.store.iris(p, prov::WAS_DERIVED_FROM).into_iter().chain(
                    cs.added
                        .iter()
                        .filter(move |q| q.predicate == prov::WAS_DERIVED_FROM && subject(q) == p)
                        .filter_map(|q| if let Term::NamedNode(c) = &q.object { Some(c.as_str().to_string()) } else { None }),
                )
            })
            .filter_map(|c| column_ref_from_iri(&self.ks.iris, &c))
            .map(|c| format!("{}.{}", c.table.table, c.column))
            .collect();
        let mut out = vec![];
        if !columns.is_empty() {
            out.push(told("Read from", columns.into_iter().take(12).collect::<Vec<_>>().join(", ")));
        }
        for (n, why) in
            [(other, "say something else in the tables now"), (silent, "are not in the tables any more"), (off, "were switched off by a person"), (gone, "belong to entities that were taken away")]
        {
            if n > 0 {
                out.push(told("Why", format!("{} {why}", number(n))));
            }
        }
        out
    }

    fn relationship_changeset(&self, types: &[EntityType], links: &[(Link, Vec<Vec<String>>, bool)]) -> (Changeset, u64) {
        let (iris, choices, documentation) = (&self.ks.iris, self.choices(), self.documentation());
        let rows: HashMap<&str, &Row> = documentation.rows.iter().map(|r| (r.iri.as_str(), r)).collect();
        let g = iris.graph(Layer::Entities, GRAPH);
        let classes: HashMap<&str, String> = types.iter().map(|t| (t.slug.as_str(), self.class_iri(t))).collect();
        let v = self.ks.read();
        let node = |s: &str| NamedNode::new_unchecked(s);
        let mut cs = Changeset::default();
        let mut n = 0;
        // The entities this run can speak about.
        let mut about: HashSet<String> = HashSet::new();
        // The columns it read, and tables that connect things of which one side is not known.
        let mut spoken: HashSet<String> = HashSet::new();
        let mut mute: HashSet<String> = HashSet::new();
        let mut described: HashSet<(String, String)> = HashSet::new();
        let mut describe = |cs: &mut Changeset, property: &NamedNode, title: Option<&str>, t: &EntityType, column: &str, to: &str| {
            if described.insert((property.as_str().to_string(), column.to_string())) {
                // One that somebody defined is described where they did.
                if let Some(title) = title {
                    cs.add(property.clone(), rdf::TYPE.into_owned(), owl::OBJECT_PROPERTY.into_owned(), &g);
                    cs.add(property.clone(), rdfs::LABEL.into_owned(), Literal::new_language_tagged_literal_unchecked(title, "en"), &g);
                    cs.add(property.clone(), rdfs::DOMAIN.into_owned(), class_of(self, t), &g);
                }
                cs.add(property.clone(), prov::WAS_DERIVED_FROM.into_owned(), node(column), &g);
                cs.add(property.clone(), dct::RELATION.into_owned(), node(to), &g);
            }
        };
        let list_of = |e: &str| v.store.iri(e, skos::IN_SCHEME);
        for t in types.iter().filter(|t| t.entries > 0) {
            let Ok(f) = self.found(&t.slug) else { continue };
            let class = classes[t.slug.as_str()].clone();
            let of: Vec<Option<String>> = f
                .records
                .iter()
                .map(|r| {
                    let c = ColumnRef::new(f.tables[r.table].table.clone(), &f.tables[r.table].key);
                    v.store.iri(iris.field_value(&c, &r.key).as_str(), inv::DENOTES)
                })
                .collect();
            about.extend(of.iter().flatten().cloned());
            for r in f.references.iter() {
                let col = ColumnRef::new(f.tables[r.table].table.clone(), &r.column);
                let iri = iris.column(&col).into_string();
                if choices.relations.get(&iri).is_some_and(|w| !w.on) {
                    continue;
                }
                let means: HashMap<String, String> = invariant_query::labels::read_as(v.store, &iri).into_iter().collect();
                if means.is_empty() {
                    continue;
                }
                spoken.insert(iri.clone());
                let (property, title, authored) = self.relation_of(v.store, t, &class, &col, &choices.relations, &rows);
                // The number that the same thing has in another system says who it is, and nothing
                // about others. Where it names another one, one of the two is wrong.
                let known: Vec<bool> = r.values.iter().filter_map(|(i, value)| Some(of[*i].as_ref()? == means.get(value)?)).collect();
                if known.iter().filter(|same| **same).count() * 2 > known.len() {
                    continue;
                }
                for (i, value) in &r.values {
                    if let (Some(a), Some(b)) = (&of[*i], means.get(value).filter(|b| Some(*b) != of[*i].as_ref())) {
                        cs.add(node(a), property.clone(), node(b), &g);
                        if let Some(list) = list_of(b) {
                            describe(&mut cs, &property, (!authored).then_some(title.as_str()), t, &iri, &list);
                        }
                        n += 1;
                    }
                }
            }
        }
        for (l, read, cut) in links {
            // What the rest of its rows say stays as it is.
            if *cut {
                mute.insert(iris.table(&l.table.table).into_string());
                self.log("discovery", format!("{} was read in part. {}", l.table.table.sql_name(), invariant_query::limits::PART));
            }
            let (a, b) = (&types[l.a.1], &types[l.b.1]);
            let (from, to) = (iris.column(&l.table.column_ref(&l.a.0)).into_string(), iris.column(&l.table.column_ref(&l.b.0)).into_string());
            if choices.relations.get(&to).is_some_and(|w| !w.on) {
                continue;
            }
            let (x, y): (HashMap<String, String>, HashMap<String, String>) =
                (invariant_query::labels::read_as(v.store, &from).into_iter().collect(), invariant_query::labels::read_as(v.store, &to).into_iter().collect());
            if x.is_empty() || y.is_empty() {
                mute.insert(iris.table(&l.table.table).into_string());
                continue;
            }
            let (property, title) = l.said.as_ref().map(|(p, title)| (node(p), title.clone())).unwrap_or_else(|| {
                let title = self.link_title(l, b, &choices.relations, &rows);
                (self.relation_iri(a, &title), title)
            });
            for r in read {
                let (Some(s), Some(o)) = (x.get(&r[0]), y.get(&r[1])) else { continue };
                n += 1;
                if now(&r[2], &r[3]) {
                    cs.add(node(s), property.clone(), node(o), &g);
                }
                describe(&mut cs, &property, l.said.is_none().then_some(title.as_str()), a, &to, &b.list);
                let e = iris.entity("relationship", &short_hash(&format!("{to}\n{}", r.join("\n"))));
                cs.add(e.clone(), rdf::TYPE.into_owned(), inv::RELATIONSHIP.into_owned(), &g);
                cs.add(e.clone(), rdf::SUBJECT.into_owned(), node(s), &g);
                cs.add(e.clone(), rdf::PREDICATE.into_owned(), property.clone(), &g);
                cs.add(e.clone(), rdf::OBJECT.into_owned(), node(o), &g);
                cs.add(e.clone(), prov::WAS_DERIVED_FROM.into_owned(), iris.table(&l.table.table), &g);
                for (p, value) in [(schema::VALID_FROM, &r[2]), (schema::VALID_THROUGH, &r[3])].into_iter().filter(|(_, v)| !v.is_empty()) {
                    cs.add(e.clone(), p.into_owned(), Literal::new_simple_literal(value), &g);
                }
            }
        }
        // What this run could have said and did not is no longer so. It says nothing about an entity
        // that none of its rows named, and nothing about a column that it could not read: one that
        // still names others, but whose values nobody can explain at the moment.
        let pointing = |c: &str| v.store.iri(c, inv::USES_CODE_LIST).is_some() || mapping::targets(v.store, c).iter().any(|k| column_ref_from_iri(iris, k).is_some());
        let listing: HashSet<&str> = types.iter().flat_map(|t| t.on()).map(|l| l.table.as_str()).collect();
        let mut origins: HashMap<String, (bool, bool)> = HashMap::new();
        // Whether somebody switched it off, and whether it was not read.
        let mut origin = |p: &str| {
            *origins.entry(p.to_string()).or_insert_with(|| {
                let from = v.store.iris(p, prov::WAS_DERIVED_FROM);
                let off = !from.is_empty() && from.iter().all(|c| choices.relations.get(c).is_some_and(|w| !w.on));
                (
                    off,
                    from.iter().any(|c| {
                        c.rsplit_once('/').is_some_and(|(t, _)| mute.contains(t) || listing.contains(t) && !spoken.contains(c) && pointing(c) && choices.relations.get(c).is_none_or(|w| w.on))
                    }),
                )
            })
        };
        let wanted: HashSet<Quad> = cs.added.iter().cloned().collect();
        let subject = |q: &Quad| if let NamedOrBlankNode::NamedNode(n) = &q.subject { n.as_str().to_string() } else { String::new() };
        let mut left: HashSet<String> = HashSet::new();
        let mut stay = false;
        let (mut properties, mut itself): (Vec<Quad>, Vec<Quad>) = (vec![], vec![]);
        for q in v.store.quads_for_pattern(None, None, None, Some(g.as_ref().into())).flatten() {
            let s = subject(&q);
            if s.contains("/ontology/entities") {
                properties.push(q);
                continue;
            }
            if s == g.as_str() {
                itself.push(q);
                continue;
            }
            let link = s.contains("/entity/relationship/");
            let dead = if link {
                // Of a table that is gone or no longer connects them, too.
                !v.store.iri(&s, prov::WAS_DERIVED_FROM).is_some_and(|t| mute.contains(&t))
            } else {
                let (off, unread) = origin(q.predicate.as_str());
                list_of(&s).is_none() || off || about.contains(&s) && !unread
            };
            if dead && !wanted.contains(&q) {
                cs.removed.push(q)
            } else {
                stay = true;
                if !link {
                    left.insert(q.predicate.as_str().to_string());
                }
            }
        }
        if n == 0 && !stay {
            cs.removed.extend(itself);
        } else {
            cs.extend(graph_description(iris, Layer::Entities, GRAPH, "shared", "Relationships between entities"));
        }
        let still: HashSet<&str> = cs.added.iter().map(|q| q.predicate.as_str()).chain(left.iter().map(String::as_str)).collect();
        let said: HashSet<String> = described.iter().map(|d| d.0.clone()).collect();
        let gone: Vec<Quad> = properties
            .into_iter()
            .filter(|q| {
                let s = subject(q);
                !wanted.contains(q) && (said.contains(&s) || !still.contains(s.as_str()))
            })
            .collect();
        cs.removed.extend(gone);
        cs.added.retain(|q| !v.store.contains(q).unwrap_or(false));
        (cs.normalized(), v.head)
    }

    /// The properties that connect entities, with what they are called.
    pub(crate) fn relation_titles(&self) -> HashMap<String, String> {
        let v = self.ks.read();
        let g = self.ks.iris.graph(Layer::Entities, GRAPH);
        v.store
            .quads_for_pattern(None, Some(rdfs::LABEL), None, Some(g.as_ref().into()))
            .flatten()
            .filter_map(|q| match (q.subject, q.object) {
                (NamedOrBlankNode::NamedNode(p), Term::Literal(l)) => Some((p.into_string(), l.value().to_string())),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_row_counts_while_it_is_true() {
        use super::now;
        assert!(now("", "") && now("2001-01-01", "") && now("20010101", "99991231") && now("", "9999-12-31T00:00:00"));
        assert!(!now("9998-01-01", "") && !now("2001-01-01", "2002-01-01"));
        // What is no date says nothing.
        assert!(now("first", "never"));
    }
}
