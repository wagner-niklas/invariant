//! One page for everything that is an entity: a customer, a city, a currency, a machine.
//!
//! It says what is known and from where: what the thing is called, how it belongs to others,
//! which records of which source it is, and what other knowledge adds. Rows of the sources are
//! read when somebody asks for them, with what that person may see.

use crate::app::App;
use crate::names::Sees;
use crate::providers::last;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, dct, inv, org, pav, prov, rdf, rdfs, skos};
use invariant_query::hybrid::{HybridEngine, Params, QueryResult};
use invariant_semantic::mapping;
use invariant_semantic::oxigraph::model::{NamedNode, NamedOrBlankNode, Term};
use invariant_semantic::resolve::{EntityInfo, ResolverIndex};
use invariant_semantic::rules::label_of;
use invariant_semantic::semantics::column_ref_from_iri;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Named {
    pub name: String,
    pub iri: String,
}

/// What an entity is: the type or list it is in.
#[derive(Clone, Debug, Serialize)]
pub struct Kind {
    pub title: String,
    pub list: String,
    pub slug: Option<String>,
}

/// One way in which it belongs to others.
#[derive(Clone, Debug, Serialize)]
pub struct Related {
    pub property: String,
    pub title: String,
    /// The others point at this one: the customers of a country.
    pub incoming: bool,
    /// What the others are.
    pub to: Option<Kind>,
    pub total: usize,
    pub entries: Vec<Named>,
    /// The columns that say it. None if a person or an import did.
    pub from: Vec<Origin>,
}

/// A column that a fact was read from.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Origin {
    pub column: String,
    /// `customers.town`
    pub name: String,
    pub source_title: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Said {
    pub property: String,
    pub title: String,
    pub value: String,
    pub iri: Option<String>,
    /// The columns that say it. None if a person, an import or another source of knowledge did.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub from: Vec<Origin>,
    /// For a fact from elsewhere: the property here that says the same, and whether both agree.
    /// Nothing where that cannot be told, or nothing is said here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agrees: Option<bool>,
    /// It is an amount and no text that looks like one.
    pub number: bool,
}

/// Whether a value is a number by its type. A key of digits is text.
pub(crate) fn is_number(l: &invariant_semantic::oxigraph::model::Literal) -> bool {
    l.datatype().as_str().strip_prefix(invariant_core::vocab::XSD).is_some_and(|t| ["integer", "decimal", "double", "float"].contains(&t))
}

/// A property for which several columns say something different.
#[derive(Clone, Debug, Serialize)]
pub struct Differs {
    pub property: String,
    pub title: String,
    pub said: Vec<super::properties::Observed>,
}

/// The same thing in another source of knowledge.
#[derive(Clone, Debug, Serialize)]
pub struct Elsewhere {
    pub iri: String,
    pub name: String,
    pub source: String,
    pub relation: String,
    pub licence: Option<String>,
    pub retrieved: Option<String>,
    pub facts: Vec<Said>,
    /// Who can be asked again, and the facts that were read so long ago that they may be wrong.
    pub provider: Option<String>,
    pub old: Vec<String>,
}

/// A column that names it, and how.
#[derive(Clone, Debug, Serialize)]
pub struct Held {
    /// What the page calls it when it asks for its rows.
    pub id: String,
    pub column_iri: String,
    pub table_iri: String,
    pub table: String,
    pub table_title: String,
    pub column: String,
    pub source: String,
    pub source_title: String,
    pub values: Vec<String>,
    /// The table lists such things: these are records of it, not rows that name it.
    pub record: bool,
    /// The column points at this one, which has the values.
    pub through: Option<String>,
    /// Its rows belong to the entity by way of another table.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub way: Option<super::around::Way>,
    /// Reading it costs money.
    pub paid: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct EntityPage {
    pub iri: String,
    pub name: String,
    pub kinds: Vec<Kind>,
    pub aliases: Vec<String>,
    pub note: Option<String>,
    pub identifiers: Vec<String>,
    /// The values of its properties.
    pub facts: Vec<Said>,
    /// Where its sources do not agree: all they say, whichever counts.
    pub differing: Vec<Differs>,
    pub related: Vec<Related>,
    pub elsewhere: Vec<Elsewhere>,
    /// What only a person can say about it.
    pub doubts: Vec<super::directory::Doubt>,
    pub held: Vec<Held>,
    /// Tables whose rows belong to it by way of those: the orders of its customers.
    pub beyond: Vec<Held>,
    /// What most others of its kind have, and it does not.
    pub missing: Vec<super::around::Missing>,
    pub questions: Vec<super::questions::Question>,
    pub revision: u64,
}

/// One change of an entity.
#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub revision: u64,
    pub at: String,
    pub by: String,
    pub message: String,
    pub added: usize,
    pub removed: usize,
}

/// One step of a way from one entity to another.
#[derive(Clone, Debug, Serialize)]
pub struct Step {
    pub from: Named,
    pub title: String,
    /// It is said of the other one.
    pub incoming: bool,
    pub to: Named,
}

/// Which entity is connected with which, over which property, and in which direction.
pub(crate) type Neighbours = HashMap<String, Vec<(String, String, bool)>>;

/// Statements about an entity that are no relationships to another.
const STRUCTURE: [&str; 8] = ["inScheme", "type", "exactMatch", "closeMatch", "sameAs", "topConceptOf", "hasTopConcept", "isReplacedBy"];
const SHOWN: usize = 12;

impl App {
    pub(crate) fn table_titles(&self) -> HashMap<String, String> {
        self.documentation().rows.iter().filter(|r| r.column.is_none() && !r.title.trim().is_empty()).map(|r| (r.iri.clone(), r.title.clone())).collect()
    }

    /// The lists with what they are called: types first, then named things, then dictionaries.
    pub(crate) fn kinds_by_list(&self) -> HashMap<String, Kind> {
        let types = self.entity_types();
        let mut out: HashMap<String, Kind> = self.entity_sets().into_iter().map(|s| (s.iri.clone(), Kind { title: s.title, list: s.iri, slug: None })).collect();
        out.extend(self.all_types().into_iter().filter(|t| t.only_named()).map(|t| (t.list.clone(), Kind { title: t.title, list: t.list, slug: Some(t.slug) })));
        out.extend(types.iter().filter(|t| t.entries > 0).map(|t| (t.list.clone(), Kind { title: t.title.clone(), list: t.list.clone(), slug: Some(t.slug.clone()) })));
        out
    }

    fn is_link(p: &str) -> bool {
        !STRUCTURE.contains(&p.rsplit(['#', '/']).next().unwrap_or_default())
    }

    /// What a relationship is called.
    pub(crate) fn said(&self, titles: &HashMap<String, String>, p: &str) -> String {
        if let Some(t) = titles.get(p) {
            return t.clone();
        }
        match p {
            _ if p == skos::BROADER.as_str() => "Part of".into(),
            _ => {
                let l = label_of(self.ks.read().store, p);
                invariant_semantic::glossary::capital(&if l.is_empty() || l == p { invariant_semantic::things::words(&last(p)).join(" ") } else { l })
            }
        }
    }

    pub fn entity_page(&self, iri: &str, sees: Sees) -> Result<EntityPage> {
        let index = self.resolver.get();
        let kinds = self.kinds_by_list();
        let e = index.entity(iri).filter(|e| e.schemes.iter().any(|s| kinds.contains_key(s))).ok_or_else(|| anyhow!("this is no entity of a list"))?;
        let mut mine: Vec<Kind> = e.schemes.iter().filter_map(|s| kinds.get(s).cloned()).collect();
        mine.sort_by_key(|k| k.slug.is_none());
        let titles = self.relation_titles();
        let mut held = self.held(iri, sees);
        let own: HashSet<String> = self
            .entity_types()
            .iter()
            .filter(|t| mine.iter().any(|k| k.slug.as_ref() == Some(&t.slug)))
            .flat_map(|t| {
                t.on()
                    .filter(|l| !l.roles.identifies || self.table_by_iri(&l.table).is_some_and(|m| self.one_each(&m, &l.roles.key)))
                    .filter_map(|l| self.key_and_name(l))
                    .map(|k| k.0)
                    .collect::<Vec<_>>()
            })
            .collect();
        // Rows that only mention a thing by its number are about it, and no records of it.
        held.iter_mut().for_each(|h| h.record = own.contains(&h.column_iri));
        held.sort_by(|a, b| b.record.cmp(&a.record).then_with(|| (&a.source_title, &a.table, &a.column).cmp(&(&b.source_title, &b.table, &b.column))));
        let mut seen = HashSet::from([e.label.to_lowercase()]);
        let aliases = e.labels.iter().filter(|(l, _)| seen.insert(l.to_lowercase())).map(|l| l.0.clone()).collect();
        let (note, identifiers, revision) = {
            let v = self.ks.read();
            let texts = |p| {
                let all: BTreeSet<String> = v.store.objects(iri, p).filter_map(|t| if let Term::Literal(l) = t { Some(l.value().to_string()) } else { None }).collect();
                all
            };
            let mut ids = texts(dct::IDENTIFIER);
            ids.extend(texts(org::IDENTIFIER));
            // Codes of a published list, such as DE and DEU.
            ids.extend(texts(skos::NOTATION).into_iter().filter(|n| !n.eq_ignore_ascii_case(&e.label)));
            (v.store.text(iri, skos::DEFINITION).or_else(|| v.store.description(iri)).or_else(|| v.store.text(iri, skos::SCOPE_NOTE)), ids.into_iter().collect(), v.head)
        };
        let mut related = self.others(&index, iri, &titles, &kinds);
        let mut facts = self.valued(iri);
        let tables: HashSet<&str> = held.iter().map(|h| h.table_iri.as_str()).collect();
        let (differing, mut elsewhere, beyond) = (self.said_differently(iri, sees), self.elsewhere(e), self.beyond(&held, sees));
        self.matched(&mine, &facts, &related, &mut elsewhere);
        let mut missing = self.missing(e, &mine, &facts, &differing, &related, &elsewhere);
        let origins = self.origins(facts.iter().map(|f| &f.property).chain(related.iter().map(|r| &r.property)).chain(missing.iter().filter_map(|m| m.property.as_ref())), &tables, sees);
        facts.iter_mut().for_each(|f| f.from = origins.get(&f.property).cloned().unwrap_or_default());
        related.iter_mut().for_each(|r| r.from = origins.get(&r.property).cloned().unwrap_or_default());
        missing.iter_mut().for_each(|m| m.from = m.property.as_ref().and_then(|p| origins.get(p)).cloned().unwrap_or_default());
        let questions = self.entity_questions_for(e, &held, &beyond, &related);
        Ok(EntityPage {
            iri: iri.into(),
            name: e.label.clone(),
            kinds: mine,
            aliases,
            note,
            identifiers,
            facts,
            differing,
            elsewhere,
            doubts: self.entity_doubts(iri),
            related,
            held,
            beyond,
            missing,
            questions,
            revision,
        })
    }

    /// Where an entity is in the data: the raw values that mean it, with their columns.
    pub fn places_of(&self, iri: &str, limit: usize) -> serde_json::Value {
        let v = self.ks.read();
        let mut values: Vec<(ColumnRef, String)> = v
            .store
            .pointing(inv::DENOTES, iri)
            .filter_map(|q| if let NamedOrBlankNode::NamedNode(n) = q.subject { Some(n.into_string()) } else { None })
            .filter_map(|fv| Some((column_ref_from_iri(&self.ks.iris, &v.store.iri(&fv, inv::FIELD)?)?, v.store.text(&fv, inv::VALUE)?)))
            .collect();
        values.sort_by(|a, b| (a.0.table.sql_name(), &a.0.column, &a.1).cmp(&(b.0.table.sql_name(), &b.0.column, &b.1)));
        values.dedup();
        serde_json::json!({"values_total": values.len(), "values": values.iter().take(limit).map(|(c, value)| serde_json::json!({"table": crate::ask::table_sql(&c.table), "table_iri": self.ks.iris.table(&c.table).as_str(), "column": c.column, "value": value})).collect::<Vec<_>>()})
    }

    /// The columns that each of these properties is read from. Those of a table that has the thing
    /// come alone; where none has, it is said by way of another table.
    fn origins<'a>(&self, properties: impl Iterator<Item = &'a String>, tables: &HashSet<&str>, sees: Sees) -> HashMap<String, Vec<Origin>> {
        let mut columns: HashMap<String, Vec<String>> = HashMap::new();
        {
            let v = self.ks.read();
            for p in properties {
                columns.entry(p.clone()).or_insert_with(|| {
                    // A column says it, or its relationship to another type was found in one.
                    let mut all = mapping::columns_saying(v.store, p);
                    all.extend(v.store.iris(p, prov::WAS_DERIVED_FROM));
                    all
                });
            }
        }
        let hidden = if sees == Sees::Open { self.protected(&columns.values().flatten().cloned().collect()) } else { HashSet::new() };
        let sources: HashMap<String, String> = self.source_configs().into_iter().map(|c| (c.id, c.title)).collect();
        columns
            .into_iter()
            .map(|(p, all)| {
                let all: Vec<(bool, Origin)> = all
                    .into_iter()
                    .filter(|c| !hidden.contains(c))
                    .filter_map(|c| {
                        let r = column_ref_from_iri(&self.ks.iris, &c)?;
                        Some((
                            tables.contains(self.ks.iris.table(&r.table).as_str()),
                            Origin { name: format!("{}.{}", r.table.table, r.column), source_title: sources.get(&r.table.source).cloned().unwrap_or(r.table.source), column: c },
                        ))
                    })
                    .collect();
                let near = all.iter().any(|(near, _)| *near);
                let mut from: Vec<Origin> = all.into_iter().filter(|(n, _)| *n || !near).map(|(_, o)| o).collect();
                from.sort();
                from.dedup();
                (p, from)
            })
            .collect()
    }

    /// The columns that name an entity, with the values they use for it.
    pub(crate) fn held(&self, iri: &str, sees: Sees) -> Vec<Held> {
        let mut by_column: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let through = {
            let v = self.ks.read();
            for q in v.store.pointing(inv::DENOTES, iri) {
                let NamedOrBlankNode::NamedNode(fv) = q.subject else { continue };
                if let (Some(c), Some(value)) = (v.store.iri(fv.as_str(), inv::FIELD), v.store.text(fv.as_str(), inv::VALUE)) {
                    by_column.entry(c).or_default().insert(value);
                }
            }
            // Columns that point at the key of a record name it as well.
            let mut through: HashMap<String, String> = HashMap::new();
            let keys: Vec<(String, BTreeSet<String>)> = by_column.iter().map(|(c, v)| (c.clone(), v.clone())).collect();
            for (key, values) in keys {
                for from in mapping::referrers(v.store, &key) {
                    if !by_column.contains_key(&from) && v.store.iri(&from, inv::USES_CODE_LIST).is_none() {
                        by_column.insert(from.clone(), values.clone());
                        through.insert(from, key.clone());
                    }
                }
            }
            through
        };
        if sees == Sees::Open {
            let hidden = self.protected(&by_column.keys().cloned().collect());
            by_column.retain(|c, _| !hidden.contains(c));
        }
        let (titles, sources): (_, HashMap<String, (String, bool)>) =
            (self.table_titles(), self.source_configs().into_iter().map(|c| (c.id, (c.title, invariant_query::meter::paid(&c.kind)))).collect());
        by_column
            .into_iter()
            .filter_map(|(iri, values)| {
                let c: ColumnRef = column_ref_from_iri(&self.ks.iris, &iri)?;
                // A table that is not connected any more cannot be asked.
                self.table_of(&c)?;
                let table_iri = self.ks.iris.table(&c.table).into_string();
                let (source_title, paid) = sources.get(&c.table.source).cloned().unwrap_or_else(|| (c.table.source.clone(), false));
                Some(Held {
                    id: iri.clone(),
                    way: None,
                    paid,
                    source_title,
                    table: c.table.sql_name(),
                    table_title: titles.get(&table_iri).cloned().unwrap_or_else(|| c.table.table.clone()),
                    column: c.column.clone(),
                    source: c.table.source,
                    table_iri,
                    column_iri: iri.clone(),
                    values: values.into_iter().collect(),
                    record: false,
                    through: through.get(&iri).and_then(|k| column_ref_from_iri(&self.ks.iris, k)).map(|k| format!("{}.{}", k.table.table, k.column)),
                })
            })
            .collect()
    }

    fn others(&self, index: &ResolverIndex, iri: &str, titles: &HashMap<String, String>, kinds: &HashMap<String, Kind>) -> Vec<Related> {
        let near = self.neighbours();
        let mut by: BTreeMap<(bool, String, Option<String>), BTreeSet<Named>> = BTreeMap::new();
        for (p, other, incoming) in near.get(iri).into_iter().flatten() {
            let Some(o) = index.entity(other) else { continue };
            let list = o.schemes.iter().find(|s| kinds.contains_key(*s)).cloned();
            by.entry((*incoming, p.clone(), list)).or_default().insert(Named { name: o.label.clone(), iri: other.clone() });
        }
        let mut out: Vec<Related> = by
            .into_iter()
            .map(|((incoming, p, list), all)| Related {
                title: self.said(titles, &p),
                from: vec![],
                property: p,
                incoming,
                to: list.and_then(|l| kinds.get(&l).cloned()),
                total: all.len(),
                entries: all.into_iter().take(SHOWN).collect(),
            })
            .collect();
        out.sort_by(|a, b| a.incoming.cmp(&b.incoming).then(b.total.cmp(&a.total)).then(a.title.cmp(&b.title)));
        out
    }

    /// More of the others of one relationship.
    pub fn related_page(&self, iri: &str, property: &str, incoming: bool, list: Option<&str>, q: &str, offset: usize, limit: usize) -> (Vec<Named>, usize) {
        let (index, near, q) = (self.resolver.get(), self.neighbours(), q.trim().to_lowercase());
        let all: BTreeSet<Named> = near
            .get(iri)
            .into_iter()
            .flatten()
            .filter(|(p, _, i)| p == property && *i == incoming)
            .filter_map(|(_, o, _)| index.entity(o))
            .filter(|o| list.is_none_or(|l| o.schemes.iter().any(|s| s == l)) && (q.is_empty() || o.labels.iter().any(|l| l.0.to_lowercase().contains(&q))))
            .map(|o| Named { name: o.label.clone(), iri: o.iri.clone() })
            .collect();
        (all.iter().skip(offset).take(limit).cloned().collect(), all.len())
    }

    pub(crate) fn elsewhere(&self, e: &EntityInfo) -> Vec<Elsewhere> {
        let v = self.ks.read();
        let base = self.ks.iris.base.as_str();
        let name = |i: &str| Some(label_of(v.store, i)).filter(|l| !l.is_empty() && l != i).unwrap_or_else(|| last(i));
        e.links
            .iter()
            .map(|l| {
                let about = v.store.about(&l.target);
                let graph = about.iter().map(|q| q.graph_name.to_string().trim_matches(['<', '>']).to_string()).find(|g| g.starts_with(base));
                let meta = |p| {
                    graph.as_ref().and_then(|g| v.store.objects(g, p).next()).map(|t| match t {
                        Term::NamedNode(n) => n.into_string(),
                        Term::Literal(l) => l.value().to_string(),
                        _ => String::new(),
                    })
                };
                let mut facts: Vec<Said> = about
                    .iter()
                    .filter(|q| ![rdf::TYPE, rdfs::LABEL, pav::RETRIEVED_ON, inv::RETRIEVED_IN, skos::IN_SCHEME, skos::PREF_LABEL, skos::ALT_LABEL, inv::DENOTES].contains(&q.predicate.as_ref()))
                    .filter_map(|q| {
                        let p = q.predicate.as_str();
                        let (value, iri) = match &q.object {
                            Term::NamedNode(n) => (name(n.as_str()), Some(n.as_str().to_string())),
                            Term::Literal(l) => (l.value().to_string(), None),
                            _ => return None,
                        };
                        // A property without a name is one nobody chose to show.
                        let title = v.store.text(p, rdfs::LABEL).or_else(|| p.starts_with(base).then(|| last(p)))?;
                        Some(Said {
                            property: p.into(),
                            title: invariant_semantic::glossary::capital(&title),
                            value,
                            iri,
                            from: vec![],
                            own: None,
                            agrees: None,
                            number: matches!(&q.object, Term::Literal(l) if is_number(l)),
                        })
                    })
                    .collect();
                facts.sort_by(|a, b| (&a.title, &a.value).cmp(&(&b.title, &b.value)));
                facts.dedup_by(|a, b| a.title == b.title && a.value == b.value);
                let host = reqwest::Url::parse(&l.target).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string())).unwrap_or_default();
                let source = match host.as_str() {
                    "wikidata.org" => "Wikidata".into(),
                    "sws.geonames.org" | "geonames.org" => "GeoNames".into(),
                    "dbpedia.org" => "DBpedia".into(),
                    _ if l.target.starts_with(base) => v.store.iri(&l.target, skos::IN_SCHEME).map_or("Your graph".into(), |s| label_of(v.store, &s)),
                    _ => meta(dct::TITLE).map(|t| t.trim_start_matches("Facts from ").to_string()).unwrap_or(host),
                };
                let retrieved =
                    v.store.objects(&l.target, pav::RETRIEVED_ON).next().and_then(|t| if let Term::Literal(l) = t { Some(l.value().to_string()) } else { None }).or_else(|| meta(pav::RETRIEVED_ON));
                let provider = graph.as_deref().map(crate::refresh::provider_of).filter(|p| p == crate::providers::WIKIDATA || p.starts_with("source:"));
                let old: BTreeSet<&str> = facts
                    .iter()
                    .filter(|f| provider.is_some() && crate::refresh::read_on(v.store, &l.target, &f.property).as_deref().is_some_and(crate::refresh::is_old))
                    .map(|f| f.title.as_str())
                    .collect();
                let old = old.into_iter().map(str::to_string).collect();
                Elsewhere {
                    provider,
                    old,
                    name: name(&l.target),
                    iri: l.target.clone(),
                    source,
                    relation: l.relation.rsplit([':', '/', '#']).next().unwrap_or_default().to_string(),
                    licence: meta(dct::LICENSE),
                    retrieved,
                    facts,
                }
            })
            .collect()
    }

    /// Every connection between entities, both ways. Worked out once for a revision.
    pub(crate) fn neighbours(&self) -> Arc<Neighbours> {
        let head = self.ks.head();
        if let Some((_, n)) = self.discovery.neighbours.lock().as_ref().filter(|n| n.0 == head) {
            return n.clone();
        }
        let index = self.resolver.get();
        let mut out = Neighbours::new();
        {
            let v = self.ks.read();
            let listed = |i: &str| index.entity(i).is_some_and(|e| !e.schemes.is_empty());
            for e in index.entities().iter().filter(|e| !e.schemes.is_empty()) {
                let mut seen = HashSet::new();
                for q in v.store.quads_for_pattern(Some(NamedNode::new_unchecked(&e.iri).as_ref().into()), None, None, None).flatten() {
                    let (Term::NamedNode(o), p) = (&q.object, q.predicate.as_str()) else { continue };
                    if o.as_str() != e.iri && Self::is_link(p) && listed(o.as_str()) && seen.insert((p.to_string(), o.as_str().to_string())) {
                        out.entry(e.iri.clone()).or_default().push((p.into(), o.as_str().into(), false));
                        out.entry(o.as_str().into()).or_default().push((p.into(), e.iri.clone(), true));
                    }
                }
            }
        }
        let out = Arc::new(out);
        *self.discovery.neighbours.lock() = Some((head, out.clone()));
        out
    }

    /// The shortest ways between two entities that say something. Nearly everything is near a
    /// country, so a way over things with few connections counts as shorter.
    pub fn way(&self, from: &str, to: &str) -> Result<Vec<Step>> {
        let index = self.resolver.get();
        let name = |i: &str| Named { name: index.entity(i).map(|e| e.label.clone()).unwrap_or_default(), iri: i.to_string() };
        if index.entity(from).is_none() || index.entity(to).is_none() {
            bail!("choose two entities");
        }
        let near = self.neighbours();
        let weight = |i: &str| 10 + (near.get(i).map_or(0, Vec::len).max(1) as f64).ln().mul_add(6.0, 0.0) as u64;
        let mut open = std::collections::BinaryHeap::from([(std::cmp::Reverse(0u64), from.to_string())]);
        let mut best: HashMap<String, (u64, Option<(String, String, bool)>)> = HashMap::from([(from.to_string(), (0, None))]);
        let mut done = 0;
        while let Some((std::cmp::Reverse(cost), at)) = open.pop() {
            if at == to || done > 200_000 {
                break;
            }
            if best[&at].0 < cost {
                continue;
            }
            for (p, other, incoming) in near.get(&at).into_iter().flatten() {
                done += 1;
                let next = cost + if other == to { 10 } else { weight(other) };
                if best.get(other).is_none_or(|b| next < b.0) {
                    best.insert(other.clone(), (next, Some((at.clone(), p.clone(), *incoming))));
                    open.push((std::cmp::Reverse(next), other.clone()));
                }
            }
        }
        let titles = self.relation_titles();
        let mut out: VecDeque<Step> = VecDeque::new();
        let mut at = to.to_string();
        while let Some((_, Some((before, p, incoming)))) = best.get(&at) {
            out.push_front(Step { from: name(before), title: self.said(&titles, p), incoming: *incoming, to: name(&at) });
            at = before.clone();
        }
        if at != from {
            return Ok(vec![]);
        }
        Ok(out.into())
    }

    /// The revisions that said something about an entity, the last first. Each has to be opened, so
    /// some at a time: the second one says before which to go on, if there are older ones.
    pub fn entity_history(&self, iri: &str, before: Option<u64>) -> Result<(Vec<Change>, Option<u64>)> {
        const AT_ONCE: usize = 200;
        let mut out = vec![];
        let about =
            |q: &invariant_semantic::oxigraph::model::Quad| matches!(&q.subject, NamedOrBlankNode::NamedNode(n) if n.as_str() == iri) || matches!(&q.object, Term::NamedNode(n) if n.as_str() == iri);
        let mut all = self.ks.revisions().into_iter().rev().filter(|r| before.is_none_or(|b| r.number < b)).peekable();
        let mut last = None;
        for r in all.by_ref().take(AT_ONCE) {
            last = Some(r.number);
            let cs = self.ks.read_changeset(r.number)?;
            let (added, removed) = (cs.added.iter().filter(|q| about(q)).count(), cs.removed.iter().filter(|q| about(q)).count());
            if added + removed > 0 {
                out.push(Change { revision: r.number, at: r.created_at, by: r.author, message: r.message, added, removed });
            }
        }
        Ok((out, last.filter(|_| all.peek().is_some())))
    }

    /// The rows of one of its tables that belong to an entity, as the reader may see them.
    pub async fn entity_rows(&self, engine: &HybridEngine, sees: Sees, iri: &str, column: &str, limit: usize) -> Result<(String, QueryResult)> {
        let held = self.reached(iri, sees, column)?;
        let sql = super::questions::rows_with(&held, &super::questions::value_of(iri), limit);
        Ok((sql.clone(), engine.sql(&sql, &Params::new(), limit, false).await?))
    }
}
