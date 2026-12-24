//! The lookup path: a compiled, immutable index built from the **published** graph only.
//!
//! No inference and no model calls happen here. After a publish a new index is built and
//! swapped in atomically; until then `resolve` answers from the previous revision, which
//! every answer names.

use crate::store::KnowledgeStore;
use invariant_core::identity::tokens;
use invariant_core::vocab::{inv, owl, rdf, skos};
use oxigraph::model::*;
use oxigraph::store::Store;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use unicode_normalization::UnicodeNormalization;

/// NFKC, case-folded, trimmed, inner whitespace collapsed, trailing dots removed.
pub fn normalize(s: &str) -> String {
    let n: String = s.nfkc().collect::<String>().to_lowercase();
    let mut out = String::with_capacity(n.len());
    let mut space = false;
    for ch in n.trim().chars() {
        if ch.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(ch);
    }
    while out.ends_with('.') {
        out.pop();
    }
    out
}

/// Which of the entries that have a value as a name it stands for: the only one, or the one whose
/// code it is. The code says which entry is meant, another name that somebody uses for one does
/// not. A main name says as much as a code. The lookup and the graph both go by this.
pub(crate) fn meant<'a, T: Eq + std::hash::Hash>(all: &'a HashSet<T>, coded: &HashSet<T>, called: &HashSet<T>) -> Option<&'a T> {
    let one = |s: &HashSet<T>| (s.len() == 1).then(|| all.iter().find(|e| s.contains(e))).flatten();
    if all.len() == 1 {
        return all.iter().next();
    }
    one(coded).filter(|e| called.iter().all(|c| c == *e))
}

#[derive(Clone, Debug, Serialize)]
pub struct EntityInfo {
    pub iri: String,
    pub label: String,
    pub labels: Vec<(String, Option<String>)>,
    pub types: Vec<String>,
    pub scheme: Option<String>,
    /// Every dictionary that has this entry; `scheme` is the first of them.
    pub schemes: Vec<String>,
    pub links: Vec<LinkInfo>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LinkInfo {
    pub target: String,
    pub relation: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Resolution {
    Resolved { entity: EntityInfo, via: String, revision: u64 },
    Ambiguous { candidates: Vec<EntityInfo>, revision: u64, hint: String },
    Unknown { revision: u64 },
}

#[derive(Default)]
pub struct ResolverIndex {
    pub revision: u64,
    entities: Vec<EntityInfo>,
    entity_ids: FxHashMap<String, u32>,
    /// field IRI -> (field id, the dictionaries it is read with)
    fields: FxHashMap<String, (u32, Vec<String>)>,
    /// `source.schema.table.column` -> field IRI
    field_names: FxHashMap<String, String>,
    /// what a field's observed values denote
    field_values: FxHashMap<(u32, String), u32>,
    /// decisions for values of one field by normalised value: an entity, or no meaning
    decided: FxHashMap<(u32, String), Decided>,
    /// alias -> candidate entities
    aliases: FxHashMap<String, Vec<u32>>,
    /// The code of an entry, and the entries whose code it is
    codes: FxHashMap<String, Vec<u32>>,
    /// The main name of an entry, and the entries that are called so
    main: FxHashMap<String, Vec<u32>>,
    /// The same by the words alone, made when somebody asks for what a value may mean.
    spelled: OnceLock<Spelled>,
    pub stats: IndexStats,
}

#[derive(Default)]
struct Spelled {
    /// The words of a name, and the entities that have it.
    names: FxHashMap<String, Vec<u32>>,
    /// A word, and the names that have it by their place in `all`.
    words: FxHashMap<String, Vec<u32>>,
    all: Vec<(Vec<String>, u32)>,
}

/// Decisions that agree need one entry. Where spellings of one normalised value were decided
/// differently, each spelling keeps its own.
enum Decided {
    Same(Option<u32>),
    BySpelling(FxHashMap<String, Option<u32>>),
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct IndexStats {
    pub entities: usize,
    pub aliases: usize,
    pub field_values: usize,
    pub fields: usize,
    pub build_ms: f64,
}

fn obj_str(t: &Term) -> Option<String> {
    match t {
        Term::NamedNode(n) => Some(n.as_str().to_string()),
        Term::Literal(l) => Some(l.value().to_string()),
        _ => None,
    }
}

impl ResolverIndex {
    pub fn build(store: &Store, revision: u64, base: &str) -> ResolverIndex {
        let t0 = std::time::Instant::now();
        let mut ix = ResolverIndex { revision, ..Default::default() };
        let pat = |p: NamedNodeRef<'_>| store.quads_for_pattern(None, Some(p), None, None).filter_map(|q| q.ok());

        // Entities: SKOS concepts in a scheme.
        for q in pat(skos::IN_SCHEME) {
            let NamedOrBlankNode::NamedNode(s) = &q.subject else { continue };
            let id = ix.entity_id(s.as_str());
            if let Some(s) = obj_str(&q.object) {
                let e = &mut ix.entities[id as usize];
                if let Err(at) = e.schemes.binary_search(&s) {
                    e.schemes.insert(at, s);
                }
                e.scheme = e.schemes.first().cloned();
            }
        }
        for q in pat(rdf::TYPE) {
            let NamedOrBlankNode::NamedNode(s) = &q.subject else { continue };
            if let Some(&id) = ix.entity_ids.get(s.as_str())
                && let Some(t) = obj_str(&q.object)
                && !ix.entities[id as usize].types.contains(&t)
            {
                ix.entities[id as usize].types.push(t);
            }
        }
        // All four match a lookup. Preferred labels and aliases are an entry's names, and only
        // a preferred label can be the one it is shown under.
        for (pred, named, preferred) in [(skos::PREF_LABEL, true, true), (skos::ALT_LABEL, true, false), (skos::HIDDEN_LABEL, false, false), (skos::NOTATION, false, false)] {
            for q in pat(pred) {
                let NamedOrBlankNode::NamedNode(s) = &q.subject else { continue };
                let Some(&id) = ix.entity_ids.get(s.as_str()) else { continue };
                let Term::Literal(l) = &q.object else { continue };
                let key = normalize(l.value());
                if pred == skos::NOTATION || preferred {
                    let of = if preferred { &mut ix.main } else { &mut ix.codes };
                    let of = of.entry(key.clone()).or_default();
                    if !of.contains(&id) {
                        of.push(id);
                    }
                }
                let v = ix.aliases.entry(key).or_default();
                if !v.contains(&id) {
                    v.push(id);
                }
                let e = &mut ix.entities[id as usize];
                if named {
                    e.labels.push((l.value().to_string(), l.language().map(str::to_string)));
                    if preferred && (e.label.is_empty() || l.language() == Some("en")) {
                        e.label = l.value().to_string();
                    }
                }
            }
        }
        for (pred, rel) in [(skos::EXACT_MATCH, "skos:exactMatch"), (skos::CLOSE_MATCH, "skos:closeMatch"), (owl::SAME_AS, "owl:sameAs")] {
            for q in pat(pred) {
                let NamedOrBlankNode::NamedNode(s) = &q.subject else { continue };
                let Some(&id) = ix.entity_ids.get(s.as_str()) else { continue };
                if let Some(t) = obj_str(&q.object) {
                    ix.entities[id as usize].links.push(LinkInfo { target: t, relation: rel.into() });
                }
            }
        }
        for q in pat(inv::USES_CODE_LIST) {
            let NamedOrBlankNode::NamedNode(s) = &q.subject else { continue };
            let n = ix.fields.len() as u32;
            let e = ix.fields.entry(s.as_str().to_string()).or_insert((n, vec![]));
            e.1.extend(obj_str(&q.object).filter(|s| !e.1.contains(s)));
        }
        // Approved field-specific mappings: ?fv inv:field ?col ; inv:value ?v ; inv:denotes ?e
        let mut fv_field: FxHashMap<String, String> = FxHashMap::default();
        let mut fv_value: FxHashMap<String, String> = FxHashMap::default();
        for q in pat(inv::FIELD) {
            if let (NamedOrBlankNode::NamedNode(s), Some(o)) = (&q.subject, obj_str(&q.object)) {
                fv_field.insert(s.as_str().to_string(), o);
            }
        }
        for q in pat(inv::VALUE) {
            if let (NamedOrBlankNode::NamedNode(s), Some(o)) = (&q.subject, obj_str(&q.object)) {
                fv_value.insert(s.as_str().to_string(), o);
            }
        }
        // Computed from the dictionary, as opposed to decided for this field.
        let computed: FxHashSet<String> = pat(inv::MATCHED_IN).filter_map(invariant_core::graph::subject_of).collect();
        let mut decisions: FxHashMap<(u32, String), FxHashMap<String, Option<u32>>> = FxHashMap::default();
        for q in pat(inv::DENOTES).chain(pat(inv::EXCLUDED_FROM)) {
            let NamedOrBlankNode::NamedNode(s) = &q.subject else { continue };
            let (Some(field), Some(value)) = (fv_field.get(s.as_str()), fv_value.get(s.as_str())) else { continue };
            let entity = if q.predicate.as_ref() == inv::DENOTES {
                let Some(&id) = obj_str(&q.object).and_then(|t| ix.entity_ids.get(&t)) else { continue };
                Some(id)
            } else {
                None
            };
            let n = ix.fields.len() as u32;
            let fid = ix.fields.entry(field.clone()).or_insert((n, vec![])).0;
            if let Some(e) = entity {
                ix.field_values.insert((fid, normalize(value)), e);
            }
            if !computed.contains(s.as_str()) {
                decisions.entry((fid, normalize(value))).or_default().insert(value.clone(), entity);
            }
        }
        for (key, spellings) in decisions {
            let mut all = spellings.values();
            let first = *all.next().expect("recorded with a spelling");
            let same = all.all(|d| *d == first);
            ix.decided.insert(key, if same { Decided::Same(first) } else { Decided::BySpelling(spellings) });
        }
        for f in ix.fields.keys() {
            if let Some(rest) = f.strip_prefix(base).and_then(|r| r.strip_prefix("source/")) {
                let parts: Vec<String> = rest.split('/').map(invariant_core::vocab::dec).collect();
                if parts.len() == 5 {
                    ix.field_names.insert(format!("{}.{}.{}.{}", parts[0], parts[2], parts[3], parts[4]), f.clone());
                }
            }
        }
        ix.stats = IndexStats { entities: ix.entities.len(), aliases: ix.aliases.len(), field_values: ix.field_values.len(), fields: ix.fields.len(), build_ms: t0.elapsed().as_secs_f64() * 1000.0 };
        ix
    }

    fn entity_id(&mut self, iri: &str) -> u32 {
        if let Some(&id) = self.entity_ids.get(iri) {
            return id;
        }
        let id = self.entities.len() as u32;
        self.entities.push(EntityInfo { iri: iri.to_string(), label: String::new(), labels: vec![], types: vec![], scheme: None, schemes: vec![], links: vec![] });
        self.entity_ids.insert(iri.to_string(), id);
        id
    }

    pub fn field_iri<'a>(&'a self, field: &'a str) -> Option<&'a str> {
        if self.fields.contains_key(field) {
            return Some(field);
        }
        self.field_names.get(field).map(|s| s.as_str())
    }

    pub fn entity(&self, iri: &str) -> Option<&EntityInfo> {
        self.entity_ids.get(iri).map(|&i| &self.entities[i as usize])
    }

    pub fn entities(&self) -> &[EntityInfo] {
        &self.entities
    }

    /// Entries of any dictionary that have this normalised name.
    pub fn named(&self, key: &str) -> impl Iterator<Item = &EntityInfo> {
        self.aliases.get(key).into_iter().flatten().map(|&i| &self.entities[i as usize])
    }

    fn spelled(&self) -> &Spelled {
        self.spelled.get_or_init(|| {
            let mut s = Spelled::default();
            for (name, ids) in &self.aliases {
                let words = tokens(name);
                for &id in ids {
                    let of = s.names.entry(words.join(" ")).or_default();
                    if of.contains(&id) {
                        continue;
                    }
                    of.push(id);
                    let at = s.all.len() as u32;
                    for w in words.iter().collect::<FxHashSet<_>>() {
                        s.words.entry(w.clone()).or_default().push(at);
                    }
                    s.all.push((words.clone(), id));
                }
            }
            s
        })
    }

    /// The one entry of a dictionary that a value names with other punctuation, accents or case:
    /// `KLM*` is KLM. Too little is left of a short code to say that.
    pub fn written_like(&self, value: &str, list: &str) -> Option<&EntityInfo> {
        let words = tokens(value);
        if words.iter().map(|w| w.chars().count()).sum::<usize>() < 3 {
            return None;
        }
        let mut found = self.spelled().names.get(&words.join(" "))?.iter().map(|&i| &self.entities[i as usize]).filter(|e| e.schemes.iter().any(|s| s == list));
        let one = found.next()?;
        found.next().is_none().then_some(one)
    }

    /// The entries that a value may mean, the likeliest first. Only a person can tell. A word that
    /// few names have says more than `Airlines`.
    pub fn likely(&self, value: &str, field: &str) -> Vec<&EntityInfo> {
        const MOST: usize = 5;
        const COMMON: usize = 1000;
        let Some((_, lists)) = self.field_iri(field).and_then(|f| self.fields.get(f)) else { return vec![] };
        let s = self.spelled();
        let words = tokens(value);
        let weight = |w: &String| (1.0 + s.all.len() as f64 / s.words.get(w).map_or(1, Vec::len) as f64).ln();
        let all = |words: &[String]| words.iter().map(weight).sum::<f64>();
        let near: FxHashSet<u32> = words.iter().filter_map(|w| s.words.get(w)).filter(|n| n.len() <= COMMON).flatten().copied().collect();
        let mut best: FxHashMap<u32, f64> = FxHashMap::default();
        for at in near {
            let (name, id) = &s.all[at as usize];
            if !self.entities[*id as usize].schemes.iter().any(|x| lists.contains(x)) {
                continue;
            }
            let both = name.iter().filter(|w| words.contains(w)).map(weight).sum::<f64>();
            let score = 2.0 * both / (all(&words) + all(name));
            let b = best.entry(*id).or_default();
            *b = b.max(score);
        }
        let mut found: Vec<(u32, f64)> = best.into_iter().filter(|(_, score)| *score >= 0.4).collect();
        let label = |id: u32| &self.entities[id as usize].label;
        found.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| label(a.0).cmp(label(b.0))));
        found.into_iter().take(MOST).map(|(id, _)| &self.entities[id as usize]).collect()
    }

    /// Whether it was decided that this value of the field has no meaning in its dictionary.
    pub fn is_excluded(&self, value: &str, field: &str) -> bool {
        let Some((fid, _)) = self.field_iri(field).and_then(|f| self.fields.get(f)) else { return false };
        match self.decided.get(&(*fid, normalize(value))) {
            Some(Decided::Same(d)) => d.is_none(),
            Some(Decided::BySpelling(all)) => matches!(all.get(value), Some(None)),
            None => false,
        }
    }

    /// The entry of a dictionary that a value stands for, of those that have it as a name.
    fn meant(&self, key: &str, among: &[u32]) -> Option<u32> {
        let of = |m: &FxHashMap<String, Vec<u32>>| m.get(key).into_iter().flatten().copied().filter(|e| among.contains(e)).collect();
        meant(&among.iter().copied().collect(), &of(&self.codes), &of(&self.main)).copied()
    }

    /// Resolves a raw value, optionally in the context of the field it came from.
    pub fn resolve(&self, value: &str, field: Option<&str>) -> Resolution {
        let key = normalize(value);
        let rev = self.revision;
        let ent = |id: u32| self.entities[id as usize].clone();
        let ambiguous = |ids: &[u32], hint: &str| Resolution::Ambiguous { candidates: ids.iter().map(|&c| ent(c)).collect(), revision: rev, hint: hint.into() };
        let mut schemes: &[String] = &[];
        if let Some((fid, read_with)) = field.and_then(|f| self.field_iri(f)).and_then(|f| self.fields.get(f)) {
            let decision = match self.decided.get(&(*fid, key.clone())) {
                Some(Decided::Same(d)) => Some(*d),
                Some(Decided::BySpelling(all)) => match all.get(value) {
                    Some(d) => Some(*d),
                    None => {
                        let mut ids: Vec<u32> = all.values().flatten().copied().collect();
                        ids.sort_unstable();
                        ids.dedup();
                        return ambiguous(&ids, "Spellings of this value were decided differently for the field.");
                    }
                },
                None => None,
            };
            match decision {
                Some(Some(e)) => return Resolution::Resolved { entity: ent(e), via: "field_mapping".into(), revision: rev },
                Some(None) => return Resolution::Unknown { revision: rev },
                None => schemes = read_with,
            }
        }
        if key.is_empty() {
            return Resolution::Unknown { revision: rev };
        }
        let Some(cands) = self.aliases.get(&key) else { return Resolution::Unknown { revision: rev } };
        if !schemes.is_empty() {
            let inscheme: Vec<u32> = cands.iter().copied().filter(|&c| self.entities[c as usize].schemes.iter().any(|s| schemes.contains(s))).collect();
            return match inscheme[..] {
                [] => Resolution::Unknown { revision: rev },
                [e] => Resolution::Resolved { entity: ent(e), via: "code_list".into(), revision: rev },
                _ if let Some(e) = self.meant(&key, &inscheme) => Resolution::Resolved { entity: ent(e), via: "code_list".into(), revision: rev },
                _ => ambiguous(&inscheme, "Several entries of the field's dictionary have this name. Record an exception for the field to choose one."),
            };
        }
        if cands.len() == 1 {
            return Resolution::Resolved { entity: ent(cands[0]), via: "alias".into(), revision: rev };
        }
        ambiguous(cands, "Pass the source field (for example erp.public.shipments.ship_to_state) to resolve in context.")
    }
}

/// Swappable handle shared by every query surface.
pub struct Resolver {
    current: arc_swap::ArcSwap<ResolverIndex>,
}

impl Resolver {
    pub fn new(ks: &KnowledgeStore) -> Resolver {
        let r = Resolver { current: arc_swap::ArcSwap::from_pointee(ResolverIndex::default()) };
        r.rebuild(ks);
        r
    }
    pub fn rebuild(&self, ks: &KnowledgeStore) {
        let view = ks.read();
        let ix = ResolverIndex::build(view.store, view.head, &ks.iris.base);
        self.current.store(Arc::new(ix));
    }
    pub fn get(&self) -> Arc<ResolverIndex> {
        self.current.load_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_code_says_more_than_another_name() {
        let store = Store::new().unwrap();
        let ttl = r#"@prefix skos: <http://www.w3.org/2004/02/skos/core#> . @prefix x: <https://x.example/> .
            x:sa a skos:Concept ; skos:inScheme x:lands ; skos:notation "SA" ; skos:prefLabel "Saudi Arabia" .
            x:za a skos:Concept ; skos:inScheme x:lands ; skos:notation "ZA" ; skos:prefLabel "South Africa" ; skos:altLabel "SA" .
            x:go a skos:Concept ; skos:inScheme x:lands ; skos:notation "XX" ; skos:prefLabel "Go" .
            x:other a skos:Concept ; skos:inScheme x:lands ; skos:notation "GO" ; skos:prefLabel "Other" .
            x:field <COL> x:lands ."#
            .replace("<COL>", &inv::USES_CODE_LIST.to_string());
        store.load_from_slice(oxigraph::io::RdfFormat::Turtle, ttl.as_bytes()).unwrap();
        let ix = ResolverIndex::build(&store, 1, "https://x.example/");
        let is = |v: &str| match ix.resolve(v, Some("https://x.example/field")) {
            Resolution::Resolved { entity, .. } => entity.label,
            other => format!("{other:?}").split(' ').next().unwrap().to_string(),
        };
        assert_eq!(is("SA"), "Saudi Arabia");
        // Called so and having the code say the same, so somebody has to choose.
        assert_eq!(is("GO"), "Ambiguous");
        let likely = |v: &str| ix.likely(v, "https://x.example/field").into_iter().map(|e| e.label.as_str()).collect::<Vec<_>>();
        assert_eq!(likely("Kingdom of Saudi Arabia"), ["Saudi Arabia"]);
        assert!(likely("nothing like it").is_empty());
        assert_eq!(ix.written_like("*South Africa", "https://x.example/lands").map(|e| e.label.as_str()), Some("South Africa"));
        assert!(ix.written_like("ZA*", "https://x.example/lands").is_none(), "a short code with a sign may be another code");
    }

    #[test]
    fn normalizes() {
        assert_eq!(normalize("  Deutschland "), "deutschland");
        assert_eq!(normalize("U.S."), "u.s");
        assert_eq!(normalize("United   States"), "united states");
        assert_eq!(normalize("ＤＥ"), "de");
    }
}
