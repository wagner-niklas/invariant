//! What is worth seeing first, worked out from what is known already.
//!
//! Opening Discover reads no source and asks nobody: everything here comes from the graph, the
//! tables as they were connected, and what the last searches found. It is worked out again when
//! one of these changed. Each finding says in numbers why it is there and leads to the place
//! where it can be explored.

use super::directory::Totals;
use super::types::inside;
use super::{EntityType, Progress, Version};
use crate::app::App;
use crate::names::Sees;
use anyhow::{Result, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::inv;
use invariant_query::meter::paid;
use invariant_semantic::oxigraph::model::{NamedOrBlankNode, Term};
use invariant_semantic::review::{ProposalKind, Status};
use invariant_semantic::semantics::column_ref_from_iri;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Entries of one kind, to start from.
#[derive(Clone, Debug, Serialize)]
pub struct Tile {
    pub title: String,
    pub list: String,
    /// The type, where tables list these things.
    pub slug: Option<String>,
    pub entries: usize,
    /// Those that a column of a connected table names.
    pub in_data: usize,
    /// The sources that have them.
    pub sources: Vec<String>,
}

/// Where a finding leads.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    Entity {
        iri: String,
    },
    List {
        list: String,
    },
    Type {
        slug: String,
    },
    Relationship {
        iri: String,
    },
    Enrich {
        list: String,
        provider: String,
    },
    /// It was read and waits for a person.
    Review {
        id: String,
    },
    /// Read the tables. What is found waits in Review.
    Build,
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub id: String,
    /// `shared`, `several`, `connected`, `enrich`, `old`, `property`, `describe`, `conflict`, `found` or `new`.
    pub kind: &'static str,
    pub title: String,
    pub detail: String,
    /// What it rests on.
    pub evidence: Vec<String>,
    pub action: Action,
    #[serde(skip)]
    score: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Attention {
    pub id: String,
    pub title: String,
    pub count: usize,
}

/// One step from tables to knowledge, and how far it is.
#[derive(Clone, Debug, Serialize)]
pub struct Stage {
    pub id: &'static str,
    pub title: &'static str,
    /// `todo`, `running`, `partly`, `done` or `none` where there is nothing to do.
    pub state: &'static str,
    /// What it found, what it used, and what it could not decide.
    pub found: String,
    pub from: String,
    pub open: Option<String>,
    /// When it last ran, if it runs on request.
    pub at: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Discover {
    pub revision: u64,
    pub tiles: Vec<Tile>,
    pub findings: Vec<Finding>,
    pub counts: Totals,
}

pub(crate) struct Kept {
    at: Version,
    all_of_it: bool,
    found: Arc<Discover>,
}

/// `1,328`
pub(crate) fn number(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',')
        }
        out.push(c);
    }
    out
}

fn some(all: &[String], most: usize) -> String {
    match all {
        [] => String::new(),
        [one] => one.clone(),
        _ if all.len() > most => format!("{} and {} more", all[..most].join(", "), all.len() - most),
        [start @ .., last] => format!("{} and {last}", start.join(", ")),
    }
}

impl App {
    pub(super) fn version(&self) -> Version {
        (self.discovery.changes(), self.ks.head(), self.review.relationships_changed(), self.discovery.chosen.load(Ordering::SeqCst))
    }

    /// The first page. Numbers only count what the caller may see.
    pub fn discover_page(&self, sees: Sees) -> Discover {
        let mut page = self.discovered(sees).as_ref().clone();
        // What was read leads to its approval, and what was rejected is not brought up again. The
        // next search puts it forward again if its evidence changed.
        let mut read = vec![];
        page.findings.retain_mut(|f| {
            let Some(of) = f.id.strip_prefix("new:") else { return true };
            let key = if of.starts_with("fits:") { of.to_string() } else { format!("entities:{of}") };
            let Some(p) = self.review.find_key(&key) else { return true };
            let detail = match p.status {
                Status::Pending => "Waits for your approval",
                Status::Approved => "Approved, and not published yet",
                Status::Rejected => return false,
                _ => return true,
            };
            read.push(Finding { kind: "found", title: p.title, detail: detail.into(), action: Action::Review { id: p.id }, ..f.clone() });
            false
        });
        page.findings.splice(0..0, read);
        page
    }

    pub(crate) fn discovered(&self, sees: Sees) -> Arc<Discover> {
        let (at, all_of_it) = (self.version(), sees != Sees::Open);
        if let Some(k) = self.discovery.findings.lock().as_ref().filter(|k| k.at == at && k.all_of_it == all_of_it) {
            return k.found.clone();
        }
        let found = Arc::new(self.look_around(sees));
        *self.discovery.findings.lock() = Some(Kept { at, all_of_it, found: found.clone() });
        found
    }

    fn look_around(&self, sees: Sees) -> Discover {
        let all_of_it = sees != Sees::Open;
        let types = self.entity_types();
        let index = self.resolver.get();
        let titles: HashMap<String, String> = self.source_configs().into_iter().map(|c| (c.id, c.title)).collect();
        // Which columns name which entity.
        let mut columns: HashMap<String, BTreeSet<String>> = HashMap::new();
        {
            let v = self.ks.read();
            for q in v.store.quads_for_pattern(None, Some(inv::DENOTES), None, None).flatten() {
                if let (NamedOrBlankNode::NamedNode(value), Term::NamedNode(e)) = (q.subject, q.object)
                    && let Some(c) = v.store.iri(value.as_str(), inv::FIELD)
                {
                    columns.entry(e.into_string()).or_default().insert(c);
                }
            }
        }
        if !all_of_it {
            let all: HashSet<String> = columns.values().flatten().cloned().collect();
            let hidden = self.protected(&all);
            columns.values_mut().for_each(|c| c.retain(|c| !hidden.contains(c)));
            columns.retain(|_, c| !c.is_empty());
        }
        let source_of: HashMap<&String, String> =
            columns.values().flatten().collect::<HashSet<_>>().into_iter().filter_map(|c| Some((c, column_ref_from_iri(&self.ks.iris, c)?.table.source))).collect();
        let sources = |e: &str| -> BTreeSet<&String> { columns.get(e).into_iter().flatten().filter_map(|c| source_of.get(c)).collect() };
        let names = |s: &BTreeSet<&String>| -> Vec<String> { s.iter().map(|s| titles.get(*s).cloned().unwrap_or_else(|| s.to_string())).collect() };
        let mut members: HashMap<&str, Vec<&str>> = HashMap::new();
        for e in index.entities() {
            e.schemes.iter().for_each(|s| members.entry(s).or_default().push(&e.iri));
        }

        let mut tiles = vec![];
        let mut findings = vec![];
        for (super::entity::Kind { title, list, slug }, entries, in_data) in self.by_kind(sees) {
            let used: Vec<&str> = members.get(list.as_str()).into_iter().flatten().copied().filter(|e| columns.contains_key(*e)).collect();
            if used.is_empty() || types.iter().any(|t| t.off && t.list == list) {
                // Published, and not named by any column at the moment, or left out by somebody.
                let of: BTreeSet<&String> = used.iter().flat_map(|e| sources(e)).collect();
                tiles.push(Tile { title, list, slug, entries, in_data, sources: names(&of) });
                continue;
            }
            let shared: Vec<&str> = used.iter().copied().filter(|e| sources(e).len() > 1).collect();
            let of: BTreeSet<&String> = used.iter().flat_map(|e| sources(e)).collect();
            // That none of them is in two sources is no discovery.
            if slug.is_some() && of.len() > 1 && !shared.is_empty() {
                findings.push(Finding {
                    id: format!("several:{list}"),
                    kind: "several",
                    title: format!("{title} are in {} sources", of.len()),
                    detail: format!("{} of {} are in more than one: {}", number(shared.len()), number(used.len()), some(&names(&of), 4)),
                    evidence: vec!["Each is one entity, with its number in every source, so a query over one source finds it in the others".to_string()],
                    action: match &slug {
                        Some(s) => Action::Type { slug: s.clone() },
                        None => Action::List { list: list.clone() },
                    },
                    score: 85.0 + (shared.len() as f64 / used.len() as f64) * 10.0,
                });
            }
            // The one that connects the most, as an example of what the list is good for.
            let best = used.iter().copied().filter(|e| columns[*e].len() > 1).max_by(|a, b| (sources(a).len(), columns[*a].len()).cmp(&(sources(b).len(), columns[*b].len())).then(b.cmp(a)));
            if let Some(e) = best.filter(|_| slug.is_none()) {
                let (n, s) = (columns[e].len(), sources(e));
                let label = index.entity(e).map(|e| e.label.clone()).unwrap_or_default();
                let at: Vec<String> = columns[e].iter().filter_map(|c| column_ref_from_iri(&self.ks.iris, c)).map(|c| format!("{}.{}", c.table.table, c.column)).collect();
                findings.push(Finding {
                    id: format!("shared:{e}"),
                    kind: "shared",
                    title: if s.len() > 1 { format!("{label} appears in {n} columns of {} sources", s.len()) } else { format!("{label} appears in {n} columns") },
                    detail: some(&at, 3),
                    evidence: vec!["However it is written there, it is one entity".into()],
                    action: Action::Entity { iri: e.to_string() },
                    // What connects sources comes first. Within one source everybody could see it.
                    score: if s.len() > 1 { 74.0 + s.len().min(5) as f64 + n.min(10) as f64 / 2.0 } else { 40.0 + n.min(10) as f64 },
                });
            }
            tiles.push(Tile { title, list, slug, entries, in_data, sources: names(&of) });
        }
        tiles.sort_by(|a, b| b.sources.len().cmp(&a.sources.len()).then(b.entries.cmp(&a.entries)).then(a.title.cmp(&b.title)));

        let relationships = self.relationship_types();
        for r in relationships.iter().filter(|r| r.published > 0 && r.on) {
            let from: BTreeSet<String> = r.columns.iter().filter_map(|o| column_ref_from_iri(&self.ks.iris, &o.column)).map(|c| c.table.source).collect();
            let to: BTreeSet<String> = types
                .iter()
                .filter(|t| Some(&t.list) == r.to.as_ref())
                .flat_map(EntityType::on)
                .filter_map(|l| invariant_semantic::semantics::table_ref_from_iri(&self.ks.iris, &l.table))
                .map(|t| t.source)
                .collect();
            // Within one source everybody could join it before.
            if to.is_empty() || !from.is_disjoint(&to) {
                continue;
            }
            let title = |s: &BTreeSet<String>| some(&s.iter().map(|s| titles.get(s).cloned().unwrap_or_else(|| s.clone())).collect::<Vec<_>>(), 2);
            findings.push(Finding {
                id: format!("connected:{}", r.iri),
                kind: "connected",
                title: format!("{} and {} are connected", r.from_title, inside(&r.to_title)),
                detail: format!("{} links from {} to {}, by {}", number(r.published), title(&from), title(&to), r.columns[0].name.rsplit('.').next().unwrap_or_default()),
                evidence: r.columns.iter().map(|c| c.because.clone()).collect(),
                action: Action::Relationship { iri: r.iri.clone() },
                score: 88.0,
            });
        }

        // Nothing is known about the tables yet but their names. What a search learned outlasts a start.
        if self.relations.progress().last.is_none() && self.facts().values().all(|f| f.is_empty()) && tiles.is_empty() && !self.metas().is_empty() {
            let (n, of) = (self.metas().iter().map(|m| m.tables.len()).sum::<usize>(), self.metas().len());
            findings.push(Finding {
                id: "start".into(),
                kind: "new",
                title: format!("{} tables of {of} {} are not explored yet", number(n), if of == 1 { "source" } else { "sources" }),
                detail: "Reading them shows what they are about and how they belong together".into(),
                evidence: vec!["Values are compared on this server".into()],
                action: Action::Build,
                score: 99.0,
            });
        }

        for o in self.opportunities(&types) {
            let what = if o.open == 1 { inside(&super::types::one_of(&o.title)) } else { inside(&o.title) };
            findings.push(Finding {
                id: format!("enrich:{}:{}", o.list, o.provider),
                kind: "enrich",
                title: format!("{} {what} can be linked to {}", number(o.open), o.provider_title),
                detail: match (&o.same, o.gives.is_empty()) {
                    (Some(n), _) => format!("{} have the same name there", number(*n)),
                    (_, false) => format!("Usually adds {}", some(&o.gives, 4).to_lowercase()),
                    _ => "What is known there is shown before anything is published".into(),
                },
                evidence: vec![match &o.host {
                    Some(h) => format!("You see which names would go to {h} and decide before anything is sent"),
                    None => "Compared on this server. Nothing is sent".into(),
                }],
                action: Action::Enrich { list: o.list, provider: o.provider },
                score: if o.host.is_none() { 48.0 } else { 45.0 },
            });
        }

        let lists: BTreeMap<String, String> = tiles.iter().map(|t| (t.list.clone(), t.title.clone())).collect();
        for o in self.outdated(&lists) {
            findings.push(Finding {
                id: format!("old:{}:{}", o.list, o.provider),
                kind: "old",
                title: format!("Facts about {} from {} may be outdated", inside(&o.title), o.provider_title),
                detail: some(&o.facts, 4),
                evidence: vec![format!("The oldest were read on {}", o.since), "You see what is different before anything changes".into()],
                action: Action::Enrich { list: o.list, provider: o.provider },
                score: 60.0,
            });
        }

        let ground = self.ground();
        // Columns that say what somebody defined, such as those of a source that came later.
        for (slug, title, fits) in self.open_fits(&ground, &types) {
            let names: Vec<String> = fits.iter().map(|f| f.1.name.clone()).collect();
            findings.push(Finding {
                id: format!("property:{slug}"),
                kind: "property",
                title: format!("{} {} to {}", number(fits.len()), if fits.len() == 1 { "more column belongs" } else { "more columns belong" }, inside(&title)),
                detail: some(&names, 3),
                evidence: fits.iter().take(4).map(|(p, f)| format!("{}: {}", p, f.because)).collect(),
                action: Action::Type { slug },
                score: 70.0,
            });
        }

        // Columns that already name something else say nothing more.
        let taken: HashSet<String> = relationships.iter().filter(|r| r.on).flat_map(|r| r.columns.iter().map(|c| c.column.clone())).collect();
        let says = |t: &EntityType| self.found_attributes(&ground, t, &taken);
        for t in types.iter().filter(|t| !t.off && t.entries > 0) {
            let more = says(t);
            if !more.is_empty() {
                findings.push(Finding {
                    id: format!("describe:{}", t.slug),
                    kind: "describe",
                    title: format!("Your tables say more about {}", inside(&t.title)),
                    detail: some(&more.iter().map(|p| p.0.title.clone()).collect::<Vec<_>>(), 4),
                    evidence: more.iter().map(|p| p.1.clone()).collect::<BTreeSet<_>>().into_iter().take(4).collect(),
                    action: Action::Type { slug: t.slug.clone() },
                    score: 62.0,
                });
            }
            let differ = self.contradictions(t);
            if let Some(most) = differ.iter().map(|d| d.1).max() {
                findings.push(Finding {
                    id: format!("conflict:{}", t.slug),
                    kind: "conflict",
                    title: format!("Sources disagree about {}", inside(&t.title)),
                    detail: differ.iter().map(|(p, n)| format!("{p} of {}", number(*n))).collect::<Vec<_>>().join(", "),
                    evidence: vec!["Every value is kept with its source until you say which column counts".into()],
                    action: Action::Type { slug: t.slug.clone() },
                    score: 85.0 + most.min(9) as f64,
                });
            }
        }

        // What the tables list and the graph does not have yet.
        for t in types.iter().filter(|t| !t.off && t.entries == 0 && t.refused.is_none() && t.on().next().is_some()) {
            let of: BTreeSet<String> =
                t.on().filter_map(|l| invariant_semantic::semantics::table_ref_from_iri(&self.ks.iris, &l.table)).map(|x| titles.get(&x.source).cloned().unwrap_or(x.source)).collect();
            let of: Vec<String> = of.into_iter().collect();
            let (n, listed) = (t.on().count(), t.on().any(|l| !l.roles.identifies));
            let how = match (listed, n) {
                (true, 1) => "1 table lists them".to_string(),
                (true, _) => format!("{n} tables list them"),
                (false, 1) => "1 column names them".into(),
                _ => format!("{n} columns name them, and no table lists them"),
            };
            let more: Vec<String> = says(t).into_iter().map(|p| p.0.title).collect();
            findings.push(Finding {
                id: format!("new:{}", t.slug),
                kind: "new",
                title: format!("{} in {}", t.title, some(&of, 3)),
                detail: if more.is_empty() { how } else { format!("{how}. They also say: {}", some(&more, 4)) },
                evidence: t.on().take(4).map(|l| l.because.clone()).collect(),
                action: if t.paid { Action::Type { slug: t.slug.clone() } } else { Action::Build },
                score: 50.0 + t.on().count() as f64,
            });
        }
        for u in self.fitting_columns() {
            let n = u.columns.len() + u.paid.len();
            findings.push(Finding {
                id: format!("new:fits:{}", u.list),
                kind: "new",
                title: format!("{} {} what is in {}", number(n), if n == 1 { "column names" } else { "columns name" }, u.title),
                detail: "Read with one dictionary they connect these tables".into(),
                evidence: vec![format!("At least {:.0} % of the values of each are there", u.columns.iter().chain(&u.paid).map(|c| c.1).fold(1.0, f64::min) * 100.0)],
                action: Action::Build,
                score: 48.0,
            });
        }
        findings.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.id.cmp(&b.id)));
        // Several of one kind are less interesting than one of each.
        let mut seen: HashMap<&str, usize> = HashMap::new();
        findings.iter_mut().for_each(|f| {
            let n = seen.entry(f.kind).or_default();
            f.score -= *n as f64 * 12.0;
            *n += 1;
        });
        findings.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.id.cmp(&b.id)));
        findings.truncate(24);
        Discover { revision: self.ks.head(), counts: self.count_all(sees, &relationships), tiles, findings }
    }

    /// What waits for a person.
    pub fn attention(&self) -> Vec<Attention> {
        let mut out = vec![];
        let mut add = |id: &str, title: String, count: usize| {
            if count > 0 {
                out.push(Attention { id: id.into(), title, count })
            }
        };
        add("sources", "Sources that could not be connected".into(), self.source_status().iter().filter(|s| s.error.is_some() && !s.connecting).count());
        for t in self.entity_types().iter().filter(|t| !t.off) {
            if let Some(c) = self.entity_counts(&t.slug) {
                add(&format!("type:{}", t.slug), format!("Are these the same {}?", inside(&t.title)), c.open);
            }
        }
        add("relationships", "Relationships to confirm".into(), self.waiting_relations(None).into_iter().filter(|p| p.found()).count());
        let counts = self.review.counts();
        let other = counts.pending.saturating_sub(self.proposals_of(Some(ProposalKind::Relationship), Some(Status::Pending)).len());
        add("review", "Changes to review".into(), other);
        add("approved", "Approved changes to publish".into(), counts.approved);
        out
    }

    /// How far each step is. Every one says what it used and what it could not decide.
    pub fn discovery_stages(&self) -> Vec<Stage> {
        let progress = self.entity_progress();
        let status = self.source_status();
        let metas = self.metas();
        let (tables, columns) = (metas.iter().map(|m| m.tables.len()).sum::<usize>(), metas.iter().flat_map(|m| &m.tables).map(|t| t.columns.len()).sum::<usize>());
        let search = self.relations.progress();
        let types = self.entity_types();
        let usable: Vec<&EntityType> = types.iter().filter(|t| !t.off && t.refused.is_none() && t.on().next().is_some()).collect();
        let refused = types.iter().filter(|t| t.refused.is_some()).count();
        let built = usable.iter().filter(|t| t.entries > 0).count();
        let counts: Vec<super::resolution::Counts> = types.iter().filter_map(|t| self.entity_counts(&t.slug)).collect();
        let open: usize = counts.iter().map(|c| c.open).sum();
        let relationships = self.relationship_types();
        let page = self.discover_page(Sees::Open);
        let offers = page.findings.iter().filter(|f| f.kind == "enrich").count();
        let n = page.counts;
        let linked = n.linked_entities;
        let unread: usize = self.fitting_columns().iter().map(|u| u.columns.len()).sum();
        let waiting = self.waiting_relations(None).len();
        let running = |id: &str| progress.running && progress.at == id;
        let state = |id: &str, all: usize, done: usize| {
            if running(id) {
                "running"
            } else if all == 0 {
                "none"
            } else if done == 0 {
                "todo"
            } else if done < all {
                "partly"
            } else {
                "done"
            }
        };
        let connected = status.iter().filter(|s| s.connected).count();
        vec![
            Stage {
                id: "structure",
                title: "Tables and columns",
                state: state("structure", status.len(), connected),
                found: format!("{} tables with {} columns", number(tables), number(columns)),
                from: format!("{} of {} sources", connected, status.len()),
                open: None,
                at: status.iter().filter_map(|s| s.discovered_at.clone()).max(),
            },
            Stage {
                id: "values",
                title: "What the columns hold",
                state: if search.running || running("values") {
                    "running"
                } else if search.last.is_some() || n.table_relationships > 0 {
                    "done"
                } else if tables == 0 {
                    "none"
                } else {
                    "todo"
                },
                found: format!("{} columns hold the keys of another table", number(n.table_relationships)),
                from: search.last.as_ref().map_or("Values are read when you ask for it".into(), |r| format!("Values of {} columns in {} tables", number(r.columns), number(r.tables))),
                open: (waiting > 0).then(|| format!("{} to confirm", number(waiting))),
                at: search.last.as_ref().map(|r| r.at.clone()),
            },
            Stage {
                id: "types",
                title: "Kinds of things",
                state: state("types", types.len(), types.len()),
                found: format!("{} kinds, in {} tables", types.len(), types.iter().flat_map(EntityType::on).count()),
                from: "Names, keys and values of the tables".into(),
                open: (refused > 0).then(|| format!("{refused} with secret names")),
                at: None,
            },
            Stage {
                id: "entities",
                title: "Entities",
                state: state("entities", usable.len() + usize::from(unread > 0), built),
                found: format!("{} entities of {} kinds", number(n.entities), page.tiles.len()),
                from: format!("{} records", number(counts.iter().map(|c| c.records).sum())),
                open: (open > 0).then(|| format!("{} may be the same", number(open))),
                at: counts.iter().map(|c| c.at.clone()).max(),
            },
            Stage {
                id: "relationships",
                title: "Relationships",
                state: state("relationships", relationships.iter().filter(|r| r.on && r.kind != "identity").count(), relationships.iter().filter(|r| r.on && r.published > 0).count()),
                found: format!("{} between entities, of {} kinds", number(n.relationships), n.relationship_kinds),
                from: "Columns that name other entities".into(),
                open: None,
                at: None,
            },
            Stage {
                id: "enrichment",
                title: "External knowledge",
                state: if linked == 0 && offers == 0 {
                    "none"
                } else if offers == 0 {
                    "done"
                } else if linked == 0 {
                    "todo"
                } else {
                    "partly"
                },
                found: format!("{} entities have {} external links", number(linked), number(n.external_links)),
                from: "Names are only sent after you allowed it".into(),
                open: (offers > 0).then(|| format!("{offers} {} can be enriched", if offers == 1 { "list" } else { "lists" })),
                at: None,
            },
        ]
    }

    /// Goes through all steps that need nobody: reads what the columns hold, looks for
    /// relationships, reads columns with the dictionary that fits, and puts the records of every kind of
    /// entity together. All of it waits in Review; nothing is published. Sources that are paid
    /// by use are only read with `with_paid`.
    pub fn start_building(self: &Arc<Self>, with_paid: bool, who: &str) -> Result<()> {
        if self.source_status().iter().all(|s| !s.connected) {
            bail!("connect a source first");
        }
        {
            let mut p = self.discovery.progress.lock();
            if p.running {
                bail!("this is running already");
            }
            *p = Progress { running: true, at: "values".into(), of: 4, step: "Reading what the columns hold".into(), ..Default::default() };
        }
        self.emit("entities");
        let (app, who) = (self.clone(), who.to_string());
        tokio::spawn(async move {
            let at = |id: &str, done: usize, step: &str| {
                let mut p = app.discovery.progress.lock();
                (p.at, p.done, p.step) = (id.into(), done, step.into());
                drop(p);
                app.emit("entities");
            };
            let failed = |id: &str, e: anyhow::Error| {
                app.log("error", format!("{id}: {e:#}"));
                app.discovery.progress.lock().errors.insert(id.into(), format!("{e:#}"));
            };
            app.start_relations(!with_paid);
            while app.relations.progress().running {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }
            if let Some(e) = app.relations.progress().error {
                failed("values", anyhow::anyhow!(e));
            }
            at("entities", 1, "Reading columns that a dictionary fits");
            if let Err(e) = app.read_fitting(None, with_paid, &who).await {
                failed("dictionaries", e);
            }
            let slugs: Vec<String> = app.entity_types().into_iter().filter(|t| !t.off && t.refused.is_none() && (with_paid || !t.paid) && t.on().next().is_some()).map(|t| t.slug).collect();
            at("entities", 2, "Comparing records");
            for slug in &slugs {
                if let Err(e) = app.build_type(slug, Some(&who), false).await {
                    failed(slug, e);
                }
                app.emit("entities");
            }
            at("relationships", 3, "Connecting entities");
            if let Err(e) = app.propose_relationships(&who).await {
                failed("relationships", e);
            }
            app.discovery.progress.lock().end();
            app.emit("entities");
        });
        Ok(())
    }

    /// Whether some sources were left out because reading them costs money.
    pub fn costly_sources(&self) -> Vec<String> {
        self.source_configs().into_iter().filter(|c| paid(&c.kind)).map(|c| c.title).collect()
    }
}
