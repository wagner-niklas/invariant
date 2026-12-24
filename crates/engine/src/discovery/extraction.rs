//! What each column gives: the number of a thing, a thing itself, a code with a meaning, or
//! nothing. It is suggested from the types, the relationships and what the values look like, and a
//! person can choose something else.
//!
//! Extracting says how the data of a source is read. Whether two of the things are the same one,
//! or what they are called elsewhere, is another question ([`super::directory`]).

use super::resolution::declare;
use super::types::inside;
use super::{Chosen, Listed, Progress, Roles, Version};
use crate::app::App;
use crate::catalog::Switched;
use crate::things::columns_of;
use crate::waiting::{Finding, told};
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, inv, rdf, skos};
use invariant_semantic::mapping;
use invariant_semantic::model::{ExtractionDecision, TableMeta, extraction_decision};
use invariant_semantic::oxigraph::model::{NamedNode, NamedOrBlankNode, Quad, Term};
use invariant_semantic::review::{ProposalKind, Status};
use invariant_semantic::rules::label_of;
use invariant_semantic::semantics::{self, column_ref_from_iri};
use invariant_semantic::store::Changeset;
use invariant_semantic::things::{self, table_words, words};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// A column with more different values than this is hardly a list of codes.
const CODES: u64 = 50;

#[derive(schemars::JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum As {
    /// The number of a thing, here or where it is listed.
    Identifier,
    /// Things: companies, cities, products.
    Entity,
    /// Codes with a meaning, such as a status.
    Dictionary,
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    On,
    Suggested,
    /// It was suggested, and a person said no.
    LeftOut,
    /// What it gives waits in Review.
    Waiting,
    Nothing,
}

/// The type or dictionary that the values are in.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Of {
    pub list: String,
    pub title: String,
    pub slug: Option<String>,
    /// It is made when the column is extracted.
    pub new: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Extract {
    pub iri: String,
    pub source: String,
    pub source_title: String,
    pub table: String,
    pub table_iri: String,
    pub table_title: String,
    pub column: String,
    /// What it is called in plain words, if somebody or something explained it.
    pub title: String,
    pub data_type: String,
    /// About how many different values it has. Unknown until the values were read.
    pub values: Option<u64>,
    pub now: As,
    pub suggested: As,
    pub state: State,
    pub of: Option<Of>,
    pub why: String,
    pub options: Vec<As>,
    /// Extracting it asks a source that is paid by use.
    pub paid: bool,
}

#[derive(schemars::JsonSchema, Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ExtractFilter {
    pub source: Option<String>,
    pub table: Option<String>,
    pub q: String,
    /// `on`, `suggested`, `nothing`, or empty for all.
    pub show: String,
    pub offset: usize,
    pub limit: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct ExtractCounts {
    pub all: usize,
    pub on: usize,
    pub suggested: usize,
    pub nothing: usize,
    /// Of the suggested ones, those in a source that is paid by use.
    pub paid: usize,
}

pub(crate) type Kept = (Version, Arc<Vec<Extract>>);

fn quiet(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "kind:date" | "kind:time" | "kind:year" | "kind:month" => "Dates",
        "kind:yes" => "Yes or no",
        "kind:url" => "Web addresses",
        "kind:email" | "kind:phone" | "kind:street" | "kind:iban" => "Contact data",
        _ => return None,
    })
}

impl App {
    /// Every column of the selected tables, worked out again when the tables or the graph changed.
    fn extracts(&self) -> Arc<Vec<Extract>> {
        let at = self.version();
        if let Some((_, e)) = self.discovery.extracts.lock().as_ref().filter(|e| e.0 == at) {
            return e.clone();
        }
        let e = Arc::new(self.look_at_columns());
        *self.discovery.extracts.lock() = Some((at, e.clone()));
        e
    }

    fn look_at_columns(&self) -> Vec<Extract> {
        struct Role {
            title: String,
            slug: String,
            list: String,
            on: bool,
            off: bool,
            refused: Option<String>,
            key: bool,
            key_iri: String,
            because: String,
        }
        let types = self.entity_types();
        let things_lists: HashMap<String, (String, Option<String>)> =
            self.named_lists(&types).into_iter().map(|l| (l.list, (l.title, None))).chain(types.iter().map(|t| (t.list.clone(), (t.title.clone(), Some(t.slug.clone()))))).collect();
        let mut roles: HashMap<String, Role> = HashMap::new();
        for t in &types {
            for l in &t.tables {
                let Some((k, n)) = self.key_and_name(l) else { continue };
                for (iri, key) in [(k.clone(), true), (n, false)] {
                    let r = Role {
                        title: t.title.clone(),
                        slug: t.slug.clone(),
                        list: t.list.clone(),
                        on: l.on,
                        off: t.off,
                        refused: t.refused.clone(),
                        key,
                        key_iri: k.clone(),
                        because: l.because.clone(),
                    };
                    // Where a table was moved to another type, the one that counts wins.
                    if roles.get(&iri).is_none_or(|o| !o.on && r.on) {
                        roles.insert(iri, r);
                    }
                }
            }
        }
        // What is compared to tell the things of a table apart.
        let compared: HashMap<String, String> = types
            .iter()
            .filter(|t| !t.off)
            .flat_map(|t| {
                t.on()
                    .filter_map(|l| {
                        let of = semantics::table_ref_from_iri(&self.ks.iris, &l.table)?;
                        Some(l.roles.traits.values().map(|c| (self.ks.iris.column(&ColumnRef::new(of.clone(), c)).into_string(), t.title.clone())).collect::<Vec<_>>())
                    })
                    .flatten()
                    .collect::<Vec<_>>()
            })
            .collect();
        let documentation = self.documentation();
        let rows: HashMap<&str, &crate::names::Row> = documentation.rows.iter().map(|r| (r.iri.as_str(), r)).collect();
        let configs = self.source_configs();
        let facts = self.facts();
        let keys = self.keys();
        let fitting: HashMap<String, (String, String, f64)> =
            self.fitting_columns().into_iter().flat_map(|u| u.columns.into_iter().chain(u.paid).map(move |(c, share)| (c, (u.list.clone(), u.title.clone(), share)))).collect();
        let mut out = vec![];
        for m in self.metas() {
            let config = configs.iter().find(|c| c.id == m.id);
            let (source_title, paid) = (config.map_or(m.id.clone(), |c| c.title.clone()), config.is_some_and(|c| invariant_query::meter::paid(&c.kind)));
            let known = facts.get(&m.id);
            for t in m.tables.iter().filter(|t| !t.is_metric_view()) {
                let table_iri = self.ks.iris.table(&t.table).into_string();
                let named = |iri: &str| rows.get(iri).map(|r| r.title.clone()).filter(|t| !t.trim().is_empty());
                let table_title = named(&table_iri).unwrap_or_else(|| t.table.table.clone());
                let parts: Vec<(things::Thing, String)> = things::things(t, &self.policy)
                    .into_iter()
                    .map(|x| {
                        let title = self.thing_title(t, &x);
                        (x, title)
                    })
                    .collect();
                let v = self.ks.read();
                // Its values are in the graph with what they mean.
                let is_read = |key: &str| v.store.iri(key, inv::USES_CODE_LIST).is_some() || v.store.pointing(inv::FIELD, key).next().is_some();
                for c in t.columns.iter().filter(|c| !c.is_measure()) {
                    let iri = self.ks.iris.column(&t.column_ref(&c.name)).into_string();
                    let (fact, row) = (known.and_then(|k| k.get(&iri)), rows.get(iri.as_str()));
                    let scheme = v.store.iri(&iri, inv::USES_CODE_LIST);
                    let decision = extraction_decision(t, c, &self.policy);
                    let values = fact.map(|f| f.values).filter(|n| *n > 0).or_else(|| c.distinct_estimate.and_then(|n| u64::try_from(n).ok()).filter(|n| *n > 0));
                    let mut e = Extract {
                        source: m.id.clone(),
                        source_title: source_title.clone(),
                        table: t.table.sql_name(),
                        table_iri: table_iri.clone(),
                        table_title: table_title.clone(),
                        column: c.name.clone(),
                        title: named(&iri).unwrap_or_default(),
                        data_type: c.data_type.clone(),
                        values,
                        now: As::Nothing,
                        suggested: As::Nothing,
                        state: State::Nothing,
                        of: None,
                        why: String::new(),
                        options: vec![],
                        paid,
                        iri: iri.clone(),
                    };
                    let protected = row.is_some_and(|r| r.sensitivity.protected());
                    let kind = fact.and_then(|f| f.kind.as_deref());
                    if let Some(r) = roles.get(&iri).filter(|r| r.on || r.off || scheme.is_none()) {
                        let role = if r.key { As::Identifier } else { As::Entity };
                        e.of = Some(Of { list: r.list.clone(), title: r.title.clone(), slug: Some(r.slug.clone()), new: !v.store.known(&r.list) });
                        (e.why, e.options) = (r.because.clone(), vec![role, As::Nothing]);
                        let read = r.on && !r.off && is_read(&r.key_iri);
                        if let Some(why) = &r.refused {
                            (e.why, e.options) = (why.clone(), vec![]);
                        } else if read {
                            (e.now, e.suggested, e.state) = (role, role, State::On);
                        } else if r.on && !r.off {
                            (e.suggested, e.state) = (role, State::Suggested);
                        } else {
                            (e.suggested, e.state) = (role, State::LeftOut);
                        }
                    } else if let Some(list) = scheme {
                        let thing = things_lists.get(&list).cloned().or_else(|| v.store.iri(&list, inv::ENTITY_CLASS).map(|_| (label_of(v.store, &list), None)));
                        let points = !mapping::targets(v.store, &iri).is_empty() || keys.points.contains_key(&iri);
                        let role = match &thing {
                            Some(_) if points => As::Identifier,
                            Some(_) => As::Entity,
                            None => As::Dictionary,
                        };
                        let (title, slug) = thing.unwrap_or_else(|| (label_of(v.store, &list), None));
                        e.options = if role == As::Identifier || slug.is_some() { vec![role, As::Nothing] } else { vec![As::Entity, As::Dictionary, As::Nothing] };
                        (e.now, e.suggested, e.state, e.why) = (role, role, State::On, format!("Its values are read with {title}"));
                        e.of = Some(Of { list, title, slug, new: false });
                    } else if protected {
                        e.why = "Secret. Open it for everybody under Tables & columns first".into();
                    } else if let Some((key, list, title, slug, read)) = mapping::targets(v.store, &iri).into_iter().find_map(|k| {
                        let of = roles.get(&k).filter(|r| r.key && r.on && !r.off && r.refused.is_none()).map(|r| (r.list.clone(), r.title.clone(), Some(r.slug.clone())));
                        let list = v.store.iri(&k, inv::USES_CODE_LIST);
                        let read = is_read(&k);
                        let (l, t, s) = of.or_else(|| {
                            list.clone().map(|l| {
                                let t = label_of(v.store, &l);
                                (l, t, None)
                            })
                        })?;
                        Some((k, l, t, s, read))
                    }) {
                        let at = column_ref_from_iri(&self.ks.iris, &key).map(|k| format!("{}.{}", k.table.table, k.column)).unwrap_or_default();
                        // Whoever does not want it removes the relationship.
                        (e.suggested, e.why, e.options) = (As::Identifier, format!("It points at {at}"), vec![As::Identifier]);
                        if read {
                            (e.now, e.state) = (As::Identifier, State::On)
                        } else {
                            e.state = State::Suggested
                        }
                        e.of = Some(Of { new: !v.store.known(&list), list, title, slug });
                    } else if let Some((list, title, share)) = fitting.get(&iri).cloned() {
                        let role = if v.store.iri(&list, inv::ENTITY_CLASS).is_some() { As::Entity } else { As::Dictionary };
                        e.why = if share >= 0.995 { format!("Its values are in {title}") } else { format!("{:.0}% of its values are in {title}", share * 100.0) };
                        e.of = Some(Of { new: false, list, title, slug: None });
                        (e.suggested, e.state, e.options) = (role, State::Suggested, vec![role, As::Nothing]);
                    } else {
                        let points = self.points_at(&keys, t, &c.name);
                        let part = parts.iter().find(|(x, _)| x.key == c.name || x.name == c.name).filter(|(x, _)| !(x.own && t.row_estimate.is_some_and(|n| n > self.policy.max_distinct)));
                        let repeats = values.is_some_and(|n| (2..=CODES).contains(&n) && t.row_estimate.is_none_or(|r| u64::try_from(r).unwrap_or(0) >= n * 3)) && fact.is_none_or(|f| !f.key);
                        let may = decision == ExtractionDecision::Extract;
                        if let Some((list, title)) = points {
                            (e.suggested, e.state, e.why, e.options) = (As::Dictionary, State::Suggested, format!("It is called like the key of {title}"), vec![As::Dictionary, As::Nothing]);
                            e.of = Some(Of { list, title, slug: None, new: false });
                        } else if let Some((x, title)) = part.filter(|_| !t.is_computed()) {
                            let title = title.clone();
                            (e.suggested, e.state, e.why, e.options) =
                                (As::Dictionary, State::Suggested, format!("{} and {} are the code and the name of one thing", x.key, x.name), vec![As::Dictionary, As::Entity, As::Nothing]);
                            e.of = Some(Of { list: self.ks.iris.code_list(&invariant_semantic::rules::slugify(&title)).into_string(), title, slug: None, new: true });
                        } else if may && repeats && kind.and_then(quiet).is_none() && !t.is_computed() {
                            (e.suggested, e.state, e.why, e.options) =
                                (As::Dictionary, State::Suggested, "A few values that come again and again".into(), vec![As::Dictionary, As::Entity, As::Nothing]);
                        } else {
                            e.why = match (&decision, kind.and_then(quiet)) {
                                _ if compared.contains_key(&iri) => format!("It is compared to find the same {}", compared[&iri].to_lowercase()),
                                (_, Some(what)) => what.into(),
                                (ExtractionDecision::SkipType { .. }, _) => "Numbers, dates or other data that names nothing".into(),
                                (ExtractionDecision::SkipHighCardinality { .. }, _) => "Many different values. It can be chosen all the same".into(),
                                (ExtractionDecision::SkipKey, _) => "It numbers the rows of this table".into(),
                                _ if fact.is_some_and(|f| f.key) => "Different in every row".into(),
                                _ => match values {
                                    None => "Its values were not read yet".into(),
                                    Some(1) => "Always the same value".into(),
                                    Some(n) if n > CODES => "Many different values".into(),
                                    _ => "Nothing says what its values are".into(),
                                },
                            };
                            if invariant_semantic::model::may_be_chosen(&decision, c) {
                                e.options = vec![As::Dictionary, As::Entity, As::Nothing];
                            } else if matches!(decision, ExtractionDecision::SkipKey) {
                                e.options = vec![As::Entity, As::Nothing];
                            }
                        }
                    }
                    out.push(e);
                }
            }
        }
        out
    }

    /// The one column that numbers the rows of a table, other than this one.
    fn key_of(&self, t: &TableMeta, not: &str) -> Option<String> {
        let one = (t.primary_key.len() == 1).then(|| t.primary_key[0].clone());
        one.or_else(|| {
            let facts = self.facts();
            let known = facts.get(&t.table.source)?;
            t.columns
                .iter()
                .find(|c| c.name != not && things::code_type(c) && known.get(self.ks.iris.column(&t.column_ref(&c.name)).as_str()).is_some_and(|f| f.key && f.kind.is_none()))
                .map(|c| c.name.clone())
        })
        .filter(|k| k != not)
    }

    /// The columns with what they give, and how many there are of each state.
    pub fn extraction(&self, want: &ExtractFilter) -> (Vec<Extract>, usize, ExtractCounts) {
        let all = self.extracts();
        let (waiting, declined) = (self.waiting_columns(), self.declined_columns());
        let q = want.q.trim().to_lowercase();
        let (mut counts, mut out, mut total) = (ExtractCounts::default(), vec![], 0);
        for e in all.iter() {
            if want.source.as_ref().is_some_and(|s| !s.is_empty() && *s != e.source) || want.table.as_ref().is_some_and(|t| !t.is_empty() && *t != e.table_iri) {
                continue;
            }
            if !q.is_empty() && !format!("{}.{} {} {} {}", e.table, e.column, e.title, e.table_title, e.of.as_ref().map_or("", |o| &o.title)).to_lowercase().contains(&q) {
                continue;
            }
            let (e, state) = self.as_it_waits(e, &waiting, &declined);
            counts.all += 1;
            let show = match state {
                State::On => {
                    counts.on += 1;
                    "on"
                }
                State::Suggested => {
                    counts.suggested += 1;
                    counts.paid += usize::from(e.paid);
                    "suggested"
                }
                // Somebody has to answer it, so it is with the open ones.
                State::Waiting => "suggested",
                State::LeftOut | State::Nothing => {
                    counts.nothing += 1;
                    "nothing"
                }
            };
            if !want.show.is_empty() && want.show != show {
                continue;
            }
            total += 1;
            if total > want.offset && want.limit.is_none_or(|n| out.len() < n) {
                out.push(e);
            }
        }
        (out, total, counts)
    }

    /// With what waits in Review and what somebody refused there.
    fn as_it_waits(&self, e: &Extract, waiting: &HashMap<String, Vec<invariant_semantic::review::Proposal>>, declined: &HashSet<String>) -> (Extract, State) {
        let mut e = e.clone();
        if let Some(open) = waiting.get(&e.iri) {
            let on = e.state == State::On;
            if open.iter().any(|p| p.kind == ProposalKind::Entities || p.kind == ProposalKind::Unbinding && e.state == State::LeftOut) {
                let waits = State::Waiting;
                e.state = waits;
                return (e, waits);
            }
            if let Some(p) = open.iter().find(|p| (p.kind == ProposalKind::Unbinding) == on) {
                if on || p.status == Status::Approved || !p.found() {
                    e.state = State::Waiting;
                } else if e.state == State::Nothing {
                    // Reading the values found a list that fits.
                    let title = p.payload["set_title"].as_str().map(str::to_string).unwrap_or_else(|| label_of(self.ks.read().store, &p.object));
                    (e.state, e.suggested, e.of) = (State::Suggested, As::Dictionary, Some(Of { list: p.object.clone(), title, slug: None, new: p.kind == ProposalKind::EntitySet }));
                    e.why = "Its values fit".into();
                }
            }
        } else if declined.contains(&e.iri) && e.state == State::Suggested && e.of.as_ref().is_none_or(|o| o.slug.is_none()) {
            e.state = State::LeftOut;
        }
        let state = e.state;
        (e, state)
    }

    /// One column of [`App::extraction`].
    pub fn extract_of(&self, column: &str) -> Result<Extract> {
        let all = self.extracts();
        let e = all.iter().find(|e| e.iri == column).ok_or_else(|| anyhow!("this is no column of a selected table"))?;
        Ok(self.as_it_waits(e, &self.waiting_columns(), &self.declined_columns()).0)
    }

    /// Whether changing it only concerns this column and its dictionary, so that the answer is
    /// there at once. Everything else reads whole tables.
    pub fn extracts_at_once(&self, column: &str, to: As) -> Result<bool> {
        let e = self.extract_of(column)?;
        Ok(e.of.as_ref().is_none_or(|o| o.slug.is_none()) && (to != As::Entity || e.options.contains(&As::Dictionary)))
    }

    /// Reads a column as something else. What that gives waits in Review.
    pub async fn extract_as(self: &Arc<Self>, column: &str, to: As, who: &str) -> Result<Switched> {
        let e = self.extract_of(column)?;
        let (done, waits) = (Switched { applied: true }, Switched { applied: false });
        if e.now == to && e.state != State::Waiting {
            return Ok(done);
        }
        // Back to how it is: what waits is taken back.
        if e.now == to
            && let Some(p) = self.review.list().into_iter().find(|p| p.kind == ProposalKind::Entities && matches!(p.status, Status::Pending | Status::Approved) && columns_of(p).contains(&column))
        {
            let tables: HashSet<_> = columns_of(&p).into_iter().filter_map(|c| column_ref_from_iri(&self.ks.iris, c)).map(|c| c.table).collect();
            if tables.len() > 1 {
                bail!("this waits together with {} other tables: \"{}\". Decide about it in Review", tables.len() - 1, p.title);
            }
            self.decide(&p.id, false, who, Some("Withdrawn with the column".into()), None)?;
            return Ok(done);
        }
        if !e.options.contains(&to) {
            bail!("{}.{} cannot be read like that. {}", e.table, e.column, e.why);
        }
        if let Some(slug) = e.of.as_ref().and_then(|o| o.slug.clone()) {
            if to == As::Identifier && e.options == [As::Identifier] {
                return self.build_type(&slug, Some(who), true).await.map(|_| waits);
            }
            let listed = self.entity_type(&slug)?.tables.into_iter().find(|l| self.key_and_name(l).is_some_and(|(k, n)| k == e.iri || n == e.iri));
            return match listed {
                Some(l) => self.list_table(&slug, &l, to != As::Nothing, who).await.map(|()| waits),
                None => self.set_matching(column, to != As::Nothing, who).await,
            };
        }
        match to {
            As::Nothing => self.set_matching(column, false, who).await,
            As::Identifier => bail!("add the relationship to the table that lists them under Relationships"),
            As::Entity | As::Dictionary => {
                let fits = self.fitting_columns().iter().any(|u| u.columns.iter().chain(&u.paid).any(|c| c.0 == e.iri));
                if fits && !self.read_fitting(Some(&HashSet::from([e.iri.clone()])), true, who).await?.is_empty() {
                    return Ok(waits);
                }
                if to == As::Entity && !e.options.contains(&As::Dictionary) && !fits {
                    return self.new_type_of(&e, who).await.map(|()| waits);
                }
                if e.now != As::Nothing {
                    return self.mark_things(column, &e, to == As::Entity, who).map(|()| waits);
                }
                let r = self.read_column(column, true, to == As::Entity, who).await?;
                if !fits {
                    for p in self.waiting_columns().remove(column).unwrap_or_default().iter().filter(|p| p.kind != ProposalKind::Unbinding && p.status == Status::Pending) {
                        self.review.update(&p.id, |p| {
                            p.payload["things"] = (to == As::Entity).into();
                            Ok(())
                        })?;
                    }
                }
                Ok(r)
            }
        }
    }

    /// Whether a table counts for its type. What it said is added or taken back after a review.
    async fn list_table(self: &Arc<Self>, slug: &str, listed: &Listed, on: bool, who: &str) -> Result<()> {
        let t = self.entity_type(slug)?;
        let mut tables = t.tables.clone();
        let l = tables.iter_mut().find(|l| l.table == listed.table && l.roles.key == listed.roles.key).ok_or_else(|| anyhow!("{} does not list {}", listed.table, inside(&t.title)))?;
        l.on = on;
        let key = self.key_and_name(l).map(|k| k.0);
        let left = tables.iter().any(|l| l.on);
        let before = self.choices().types.get(slug).cloned();
        self.choose_entity_type(Some(slug), Chosen { tables: Some(tables), off: !left, ..before.clone().unwrap_or_default() })?;
        let waits = if left {
            self.build_type(slug, Some(who), true).await?
        } else {
            self.no_longer_waits(&format!("entities:{slug}"))?;
            // The key of a listed table is read with its type, also where no dictionary was chosen for it.
            match key.filter(|k| self.ks.read().store.pointing(inv::FIELD, k).next().is_some()) {
                Some(k) => Some(self.stop_reading(&k, self.scheme_of_column(&k).or(Some((t.list.clone(), t.title.clone()))), who)?),
                None => None,
            }
        };
        match waits {
            Some(p) => self.undo_with(&p.id, "types", slug, serde_json::to_value(before)?),
            None => Ok(()),
        }
    }

    /// A column that nobody recognised. In a table with a key it is the name of what the table lists.
    /// Otherwise each of its values is one thing.
    async fn new_type_of(self: &Arc<Self>, e: &Extract, who: &str) -> Result<()> {
        let t = self.listed_table(&e.table_iri)?;
        let itself = t.column(&e.column).is_some_and(|c| matches!(extraction_decision(&t, c, &self.policy), ExtractionDecision::SkipKey));
        let roles = match self.key_of(&t, &e.column).filter(|_| !itself) {
            Some(key) => Roles { key, name: e.column.clone(), ..Default::default() },
            None => Roles { key: e.column.clone(), identifies: true, ..Default::default() },
        };
        let title = if e.table_title == t.table.table { invariant_semantic::glossary::capital(&crate::recover::plural(&table_words(&t.table.table).join(" "))) } else { e.table_title.clone() };
        let listed = Listed { table: e.table_iri.clone(), on: true, because: String::new(), roles };
        let slug = self.choose_entity_type(None, Chosen { title: Some(title), tables: Some(vec![listed]), ..Default::default() })?;
        match self.build_type(&slug, Some(who), true).await? {
            Some(p) => self.undo_with(&p.id, "types", &slug, serde_json::Value::Null),
            None => Ok(()),
        }
    }

    /// Says that the entries of a column's list are things, or only codes.
    fn mark_things(&self, column: &str, e: &Extract, things: bool, who: &str) -> Result<()> {
        let Some((list, title)) = self.scheme_of_column(column) else { return Ok(()) };
        let (cs, head) = self.things_changeset(&list, if title.trim().is_empty() { &e.column } else { &title }, things, &[]);
        if cs.is_empty() {
            return Ok(());
        }
        self.put_forward(
            Finding {
                key: format!("things:{list}"),
                domain: "shared".into(),
                title: format!("{title}: read as {}", if things { "entities" } else { "a dictionary" }),
                subject: list,
                evidence: vec![
                    told("What changes", if things { "Its entries are things that have a page and relationships of their own" } else { "Its entries are codes with a meaning, and no things" }),
                    told("Chosen for", format!("{}.{}", e.table, e.column)),
                ],
                columns: vec![column.to_string()],
                asked: true,
                more: serde_json::json!({}),
            },
            &cs,
            head,
            who,
        )
        .map(drop)
    }

    /// The statements for that. `new` are entries that are published together with it.
    pub(crate) fn things_changeset(&self, list: &str, title: &str, things: bool, new: &[Quad]) -> (Changeset, u64) {
        let v = self.ks.read();
        let mut cs = Changeset::default();
        match (things, v.store.iri(list, inv::ENTITY_CLASS)) {
            (true, None) => {
                let added = new
                    .iter()
                    .filter(|q| q.predicate == skos::IN_SCHEME && matches!(&q.object, Term::NamedNode(o) if o.as_str() == list))
                    .filter_map(|q| if let NamedOrBlankNode::NamedNode(n) = &q.subject { Some(n.as_str().to_string()) } else { None });
                let entries: BTreeSet<String> = v.store.subjects(skos::IN_SCHEME, list).into_iter().chain(added).collect();
                let entries: Vec<NamedNode> = entries.into_iter().map(NamedNode::new_unchecked).collect();
                let one = super::types::one_of(title);
                declare(&self.ks.iris, &mut cs, &NamedNode::new_unchecked(list), None, &invariant_semantic::glossary::capital(&words(&one).join(" ")), &entries);
            }
            (false, Some(class)) => {
                cs.removed.extend(v.store.about(list).into_iter().filter(|q| q.predicate == inv::ENTITY_CLASS));
                for entry in v.store.subjects(skos::IN_SCHEME, list) {
                    cs.removed.extend(v.store.about(&entry).into_iter().filter(|q| q.predicate == rdf::TYPE && q.object.to_string() == format!("<{class}>")));
                }
            }
            _ => {}
        }
        (cs, v.head)
    }

    /// Extracts these columns as suggested, in the background: what fits a dictionary first, then each type once,
    /// then the dictionaries. One that fails does not keep the others from it.
    pub fn start_extraction(self: &Arc<Self>, columns: &[String], to: Option<As>, with_paid: bool, who: &str) -> Result<()> {
        let wanted: HashSet<&String> = columns.iter().collect();
        let (all, ..) = self.extraction(&ExtractFilter { ..Default::default() });
        let mut todo: Vec<Extract> = all.into_iter().filter(|e| if wanted.is_empty() { e.state == State::Suggested } else { wanted.contains(&e.iri) }).filter(|e| with_paid || !e.paid).collect();
        if todo.is_empty() {
            bail!("there is nothing to extract");
        }
        let slug_of = |e: &Extract| e.of.as_ref().and_then(|o| o.slug.clone());
        let single = to.filter(|_| todo.len() == 1).map(|to| (todo[0].iri.clone(), to));
        let slugs: BTreeSet<String> = todo.iter().filter(|_| single.is_none()).filter_map(slug_of).collect();
        let fitting: HashSet<String> = self.fitting_columns().into_iter().flat_map(|u| u.columns.into_iter().chain(u.paid)).map(|c| c.0).collect();
        let fits: HashSet<String> = todo.iter().filter(|e| single.is_none() && fitting.contains(&e.iri)).map(|e| e.iri.clone()).collect();
        todo.retain(|e| slug_of(e).is_none() && !fits.contains(&e.iri) && single.is_none());
        let steps = slugs.len() + todo.len() + usize::from(!fits.is_empty()) + usize::from(single.is_some());
        {
            let mut p = self.discovery.progress.lock();
            if p.running {
                bail!("something is being read already; wait until that is done");
            }
            *p = Progress { running: true, at: "extraction".into(), of: steps, step: "Reading".into(), ..Default::default() };
        }
        self.emit("entities");
        let (app, who) = (self.clone(), who.to_string());
        tokio::spawn(async move {
            let mut n = 0;
            let mut at = |step: String| {
                let mut p = app.discovery.progress.lock();
                (p.step, p.done) = (step, n);
                n += 1;
                drop(p);
                app.emit("entities");
            };
            let failed = |what: &str, e: anyhow::Error| {
                app.log("error", format!("{what}: {e:#}"));
                app.discovery.progress.lock().errors.insert(what.into(), format!("{e:#}"));
            };
            if let Some((c, to)) = single {
                at("Reading the table".into());
                if let Err(e) = app.extract_as(&c, to, &who).await {
                    failed(c.rsplit('/').next().unwrap_or_default(), e)
                }
            }
            if !fits.is_empty() {
                at("Columns that a dictionary fits".into());
                if let Err(e) = app.read_fitting(Some(&fits), with_paid, &who).await {
                    failed("Dictionaries", e)
                }
            }
            for s in &slugs {
                let title = app.entity_type(s).map_or(s.clone(), |t| t.title);
                at(title.clone());
                if let Err(e) = app.build_type(s, Some(&who), true).await {
                    failed(&title, e)
                }
            }
            for e in &todo {
                at(format!("{}.{}", e.table, e.column));
                if let Err(x) = app.extract_as(&e.iri, e.suggested, &who).await {
                    failed(&format!("{}.{}", e.table, e.column), x)
                }
            }
            if let Err(e) = app.propose_relationships(&who).await {
                failed("Relationships", e)
            }
            app.discovery.progress.lock().end();
            app.emit("entities");
        });
        Ok(())
    }
}
