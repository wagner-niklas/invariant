//! The business as a graph: kinds of things, and how they belong together. Tables and columns
//! are where this comes from; they are drawn in the other perspectives.

use super::findings::Tile;
use crate::app::App;
use crate::names::Sees;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, Serialize)]
pub struct KindNode {
    /// The list of the entities, or the address of a provider.
    pub id: String,
    pub title: String,
    pub entries: usize,
    pub slug: Option<String>,
    /// `published`, `found` for what tables list and nobody published, or `external`.
    pub state: &'static str,
    pub sources: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct KindEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    pub title: String,
    pub count: usize,
    pub state: &'static str,
    /// `geographic`, `hierarchical`, … as the relationship says.
    pub kind: String,
    pub because: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Perspective {
    pub revision: u64,
    pub nodes: Vec<KindNode>,
    pub edges: Vec<KindEdge>,
}

impl App {
    /// Kinds of entities with the relationships between them, as somebody may see them.
    pub fn knowledge_graph(&self, sees: Sees) -> Perspective {
        let page = self.discover_page(sees);
        let mut nodes: Vec<KindNode> = page
            .tiles
            .iter()
            .map(|t: &Tile| KindNode { id: t.list.clone(), title: t.title.clone(), entries: t.entries, slug: t.slug.clone(), state: "published", sources: t.sources.clone() })
            .collect();
        let shown: HashSet<String> = nodes.iter().map(|n| n.id.clone()).collect();
        nodes.extend(self.entity_types().into_iter().filter(|t| !t.off && t.refused.is_none() && t.entries == 0 && t.on().next().is_some() && !shown.contains(&t.list)).map(|t| KindNode {
            id: t.list,
            title: t.title,
            entries: 0,
            slug: Some(t.slug),
            state: "found",
            sources: vec![],
        }));
        let known: HashSet<String> = nodes.iter().map(|n| n.id.clone()).collect();
        // Several columns say the same: one line for each meaning between two kinds.
        let mut edges: BTreeMap<(String, String, String), KindEdge> = BTreeMap::new();
        for r in self.relationship_types().into_iter().filter(|r| r.on && r.kind != "identity") {
            let Some(to) = r.to.clone().filter(|t| known.contains(t) && known.contains(&r.from_list)) else { continue };
            let e = edges.entry((r.from_list.clone(), to.clone(), r.title.clone())).or_insert_with(|| KindEdge {
                id: r.iri.clone(),
                from: r.from_list.clone(),
                to,
                title: r.title.clone(),
                count: 0,
                state: "found",
                kind: r.kind.to_string(),
                because: vec![],
            });
            e.count = e.count.max(r.published);
            if r.published > 0 {
                e.state = "published"
            }
            e.because.extend(r.columns.iter().map(|c| format!("{}: {}", c.name, c.because)));
        }
        let index = self.resolver.get();
        for p in self.providers().into_iter().filter(|p| p.linked > 0) {
            let Ok(provider) = self.provider(&p.id) else { continue };
            let of: Vec<(String, usize)> = {
                let v = self.ks.read();
                nodes
                    .iter()
                    .map(|n| (n.id.clone(), index.entities().iter().filter(|e| e.schemes.contains(&n.id) && e.links.iter().any(|l| provider.id_of(v.store, &l.target).is_some())).count()))
                    .filter(|n| n.1 > 0)
                    .collect()
            };
            if of.is_empty() || known.contains(p.id.trim_start_matches("list:")) {
                continue;
            }
            edges.extend(of.into_iter().map(|(list, n)| {
                (
                    (list.clone(), p.id.clone(), String::new()),
                    KindEdge { id: format!("{list} {}", p.id), from: list, to: p.id.clone(), title: "Same as".into(), count: n, state: "external", kind: "identity".into(), because: vec![] },
                )
            }));
            nodes.push(KindNode { id: p.id, title: p.title, entries: p.linked, slug: None, state: "external", sources: vec![] });
        }
        Perspective { revision: self.ks.head(), nodes, edges: edges.into_values().collect() }
    }
}
