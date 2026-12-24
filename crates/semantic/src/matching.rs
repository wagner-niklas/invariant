//! What a raw value in a column means.
//!
//! A value dictionary (`skos:ConceptScheme`) says what exists. A column names the dictionary
//! its values are read with (`inv:usesCodeList`). From those two statements follows what every
//! observed value denotes, so it is computed here and never reviewed value by value:
//!
//! 1. An exception recorded for the column wins: a value that denotes something else there, or
//!    that is not read with the dictionary at all (`inv:excludedFrom`).
//! 2. Otherwise the value denotes the one entry of the dictionary that has it as a notation or
//!    label, compared after [`normalize`].
//! 3. With no such entry, or more than one, it denotes nothing. It stays visible as an observed
//!    value without `inv:denotes` and is never treated as an empty field.
//!
//! Computed statements carry `inv:matchedIn`, which tells them from recorded decisions. They are
//! brought up to date inside every revision that touches a dictionary, a column's link or an
//! observed value, so SQL, SPARQL and the resolver change together or not at all.
//!
//! What is published follows these rules already. A change can only affect values that are written
//! like something it touches, in the columns that read them with the same dictionary: only those
//! are read again ([`Scope`]). A large change reads everything once instead, and so does the first one
//! after a start, which repairs anything that went out of step.

use crate::resolve::{meant, normalize};
use crate::store::Changeset;
use anyhow::Result;
use invariant_core::vocab::{inv, rdf, skos};
use oxigraph::model::*;
use oxigraph::store::Store;
use std::collections::{BTreeSet, HashMap, HashSet};

const NAMES: [NamedNodeRef<'static>; 4] = [skos::PREF_LABEL, skos::ALT_LABEL, skos::HIDDEN_LABEL, skos::NOTATION];

/// From this many statements to look up one by one, reading all of them in a row is faster.
const FEW: usize = 20_000;

/// What a change can have an effect on.
#[derive(Default)]
struct Scope {
    values: HashSet<NamedOrBlankNode>,
    /// The records of decisions about these values.
    records: HashSet<NamedOrBlankNode>,
    /// The dictionaries they are read with, and the entries of those.
    schemes: HashSet<Term>,
    entries: HashSet<NamedOrBlankNode>,
}

/// The names in a column that a change touches. None stands for all of them.
type Names = Option<HashSet<String>>;

impl Scope {
    /// None where so much is affected that all of it should be read.
    fn of(data: &Candidate, cs: &Changeset) -> Result<Option<Scope>> {
        if cs.added.len() + cs.removed.len() > FEW {
            return Ok(None);
        }
        // Before and after: what is removed has an effect too.
        let changed: Vec<&Quad> = cs.added.iter().chain(&cs.removed).collect();
        let mut by: HashMap<(&NamedOrBlankNode, NamedNodeRef), Vec<&Quad>> = HashMap::new();
        changed.iter().for_each(|q| by.entry((&q.subject, q.predicate.as_ref())).or_default().push(q));
        let objects = |s: &NamedOrBlankNode, p: NamedNodeRef<'static>| -> Result<Vec<Term>> {
            let mut all: Vec<Term> = by.get(&(s, p)).into_iter().flatten().map(|q| q.object.clone()).collect();
            for q in data.store.quads_for_pattern(Some(s.as_ref()), Some(p), None, None) {
                all.push(q?.object);
            }
            Ok(all)
        };
        let key = |t: &Term| if let Term::Literal(l) = t { Some(normalize(l.value())) } else { None };
        let mut out = Scope::default();
        let mut names: HashMap<Term, HashSet<String>> = HashMap::new();
        let mut wanted: HashMap<Term, Names> = HashMap::new();
        for q in &changed {
            let p = q.predicate.as_ref();
            if [inv::FIELD, inv::VALUE, inv::DENOTES, inv::MATCHED_IN, inv::EXCLUDED_FROM].contains(&p) {
                out.values.insert(q.subject.clone());
            } else if [rdf::SUBJECT, rdf::OBJECT].contains(&p) {
                out.values.extend(objects(&q.subject, rdf::SUBJECT)?.into_iter().filter_map(|t| if let Term::NamedNode(n) = t { Some(n.into()) } else { None }));
            } else if p == inv::USES_CODE_LIST {
                wanted.insert(q.subject.clone().into(), None);
            } else if NAMES.contains(&p) {
                for s in objects(&q.subject, skos::IN_SCHEME)? {
                    names.entry(s).or_default().extend(key(&q.object));
                }
            } else if p == skos::IN_SCHEME {
                for n in NAMES {
                    let all = objects(&q.subject, n)?;
                    names.entry(q.object.clone()).or_default().extend(all.iter().filter_map(key));
                }
            }
        }
        let mut lists: HashMap<Term, HashSet<Term>> = HashMap::new();
        for q in data.stored(inv::USES_CODE_LIST)?.into_iter().chain(changed.iter().filter(|q| q.predicate == inv::USES_CODE_LIST).map(|q| (*q).clone())) {
            lists.entry(q.subject.into()).or_default().insert(q.object);
        }
        for (column, of) in &lists {
            for more in of.iter().filter_map(|s| names.get(s)) {
                if let Some(all) = wanted.entry(column.clone()).or_insert_with(|| Some(HashSet::new())) {
                    all.extend(more.iter().cloned());
                }
            }
        }
        // The same value written slightly differently follows the exception in its column.
        let want = |wanted: &mut HashMap<Term, Names>, value: &NamedOrBlankNode| -> Result<bool> {
            let keys: Vec<String> = objects(value, inv::VALUE)?.iter().filter_map(key).collect();
            let mut new = false;
            for column in objects(value, inv::FIELD)? {
                if let Some(all) = wanted.entry(column).or_insert_with(|| Some(HashSet::new())) {
                    keys.iter().for_each(|k| new |= all.insert(k.clone()));
                }
            }
            Ok(new)
        };
        for v in &out.values {
            want(&mut wanted, v)?;
        }
        let mut read = 0;
        loop {
            let mut found = vec![];
            for (column, names) in &wanted {
                if names.as_ref().is_some_and(HashSet::is_empty) {
                    continue;
                }
                for q in data.store.quads_for_pattern(None, Some(inv::FIELD), Some(column.as_ref()), None) {
                    let value = q?.subject;
                    read += 1;
                    if read > FEW {
                        return Ok(None);
                    }
                    if !out.values.contains(&value) && (names.is_none() || objects(&value, inv::VALUE)?.iter().filter_map(key).any(|k| names.as_ref().is_some_and(|n| n.contains(&k)))) {
                        found.push(value);
                    }
                }
            }
            // A value that is in a second column brings what is written like it there.
            let mut more = false;
            for v in found {
                more |= want(&mut wanted, &v)?;
                out.values.insert(v);
            }
            if !more {
                break;
            }
        }
        if out.values.is_empty() {
            return Ok(Some(out));
        }
        for v in &out.values {
            for q in data.store.quads_for_pattern(None, Some(rdf::SUBJECT), Some(Term::from(v.clone()).as_ref()), None) {
                out.records.insert(q?.subject);
            }
        }
        out.schemes = wanted.keys().filter_map(|c| lists.get(c)).flatten().cloned().collect();
        for s in &out.schemes {
            for q in data.store.quads_for_pattern(None, Some(skos::IN_SCHEME), Some(s.as_ref()), None) {
                out.entries.insert(q?.subject);
                if out.entries.len() > FEW {
                    return Ok(None);
                }
            }
        }
        out.entries.extend(changed.iter().filter(|q| q.predicate == skos::IN_SCHEME).map(|q| q.subject.clone()));
        Ok(Some(out))
    }
}

/// The published dataset with a change applied to it.
struct Candidate<'a> {
    store: &'a Store,
    /// Read only this of what is published.
    scope: Option<Scope>,
    added: HashMap<NamedNodeRef<'a>, Vec<&'a Quad>>,
    removed: HashSet<&'a Quad>,
}

impl<'a> Candidate<'a> {
    fn new(store: &'a Store, cs: &'a Changeset) -> Self {
        let mut added: HashMap<NamedNodeRef, Vec<&Quad>> = HashMap::new();
        for q in &cs.added {
            added.entry(q.predicate.as_ref()).or_default().push(q);
        }
        Candidate { store, scope: None, added, removed: cs.removed.iter().collect() }
    }

    /// The published statements with this predicate.
    fn stored(&self, p: NamedNodeRef<'static>) -> Result<Vec<Quad>> {
        let all = |s: Option<&NamedOrBlankNode>, o: Option<&Term>| self.store.quads_for_pattern(s.map(|s| s.as_ref()), Some(p), o.map(|o| o.as_ref()), None);
        let Some(scope) = self.scope.as_ref().filter(|_| p != inv::USES_CODE_LIST) else { return Ok(all(None, None).collect::<Result<_, _>>()?) };
        let mut out = vec![];
        let mut add = |quads: oxigraph::store::QuadIter<'_>| -> Result<()> {
            for q in quads {
                out.push(q?)
            }
            Ok(())
        };
        if p == rdf::SUBJECT {
            for v in &scope.values {
                add(all(None, Some(&v.clone().into())))?
            }
        } else if p == skos::IN_SCHEME {
            for s in &scope.schemes {
                add(all(None, Some(s)))?
            }
        } else {
            let subjects = if p == rdf::OBJECT {
                &scope.records
            } else if NAMES.contains(&p) {
                &scope.entries
            } else {
                &scope.values
            };
            for s in subjects {
                add(all(Some(s), None))?
            }
        }
        Ok(out)
    }

    /// Statements with this predicate, each with whether it is already published.
    fn with(&self, p: NamedNodeRef<'static>) -> Result<Vec<(Quad, bool)>> {
        let mut out: Vec<(Quad, bool)> = self.stored(p)?.into_iter().filter(|q| !self.removed.contains(q)).map(|q| (q, true)).collect();
        out.extend(self.added.get(&p).into_iter().flatten().map(|q| ((*q).clone(), false)));
        Ok(out)
    }
}

/// The entries of a dictionary that have a name.
#[derive(Default)]
struct Named {
    all: HashSet<Term>,
    /// Those whose code it is.
    coded: HashSet<Term>,
    /// Those whose main name it is.
    called: HashSet<Term>,
}

#[derive(Default)]
struct Observed {
    column: Option<(Term, GraphName)>,
    value: Option<String>,
    /// Someone's decision for exactly this value: what it denotes, or that it denotes nothing.
    decision: Option<Option<Term>>,
    /// Statements computed earlier.
    computed: Vec<Quad>,
}

pub(crate) fn touches(cs: &Changeset) -> bool {
    cs.added.iter().chain(&cs.removed).any(|q| {
        let p = q.predicate.as_ref();
        NAMES.contains(&p) || [skos::IN_SCHEME, inv::USES_CODE_LIST, inv::FIELD, inv::VALUE, inv::DENOTES, inv::MATCHED_IN, inv::EXCLUDED_FROM, rdf::SUBJECT, rdf::OBJECT].contains(&p)
    })
}

/// Adds to a change the computed meanings that follow from it.
/// `all` looks at everything that is published, not only at what the change can affect.
pub fn complete(store: &Store, cs: Changeset, all: bool) -> Result<Changeset> {
    if !touches(&cs) {
        return Ok(cs);
    }
    let derived = if all { derive_from(Candidate::new(store, &cs))? } else { derive(store, &cs)? };
    let (gone, new): (HashSet<Quad>, HashSet<Quad>) = (derived.removed.into_iter().collect(), derived.added.into_iter().collect());
    let mut out = Changeset::default();
    for q in cs.removed {
        // A statement that is restored was never removed.
        if !new.contains(&q) {
            out.removed.push(q);
        }
    }
    let mut dropped = HashSet::new();
    for q in cs.added {
        if gone.contains(&q) {
            dropped.insert(q);
        } else {
            out.added.push(q);
        }
    }
    out.removed.extend(gone.into_iter().filter(|q| !dropped.contains(q)));
    for q in new {
        if !store.contains(&q)? {
            out.added.push(q);
        }
    }
    Ok(out)
}

/// The computed statements that are missing from, or outdated in, the dataset with `cs` applied.
/// Without a change it looks at everything that is published.
pub fn derive(store: &Store, cs: &Changeset) -> Result<Changeset> {
    let mut data = Candidate::new(store, cs);
    if !cs.added.is_empty() || !cs.removed.is_empty() {
        data.scope = Scope::of(&data, cs)?;
    }
    let nothing = data.scope.as_ref().is_some_and(|s| s.values.is_empty());
    let out = if nothing { Changeset::default() } else { derive_from(data)? };
    #[cfg(test)]
    {
        let set = |c: &Changeset| -> [BTreeSet<String>; 2] { [&c.added, &c.removed].map(|q| q.iter().map(|q| q.to_string()).collect()) };
        assert_eq!(set(&out), set(&derive_from(Candidate::new(store, cs))?), "the short way differs from the long one");
    }
    Ok(out)
}

fn derive_from(data: Candidate) -> Result<Changeset> {
    // Columns and the dictionaries they are read with.
    let mut schemes: HashMap<Term, BTreeSet<String>> = HashMap::new();
    for (q, _) in data.with(inv::USES_CODE_LIST)? {
        if let (NamedOrBlankNode::NamedNode(column), Term::NamedNode(scheme)) = (q.subject, q.object) {
            schemes.entry(column.into()).or_default().insert(scheme.into_string());
        }
    }
    let marks = data.with(inv::MATCHED_IN)?;
    if schemes.is_empty() && marks.is_empty() {
        return Ok(Changeset::default());
    }

    let mut observed: HashMap<NamedOrBlankNode, Observed> = HashMap::new();
    for (q, _) in data.with(inv::FIELD)? {
        let o = observed.entry(q.subject).or_default();
        // Described in two graphs: always the same one, whatever order the store lists them in.
        if o.column.as_ref().is_none_or(|(_, graph)| q.graph_name.to_string() < graph.to_string()) {
            o.column = Some((q.object, q.graph_name));
        }
    }
    // An arriving mark covers everything said about the value. A published one covers what is
    // published: a statement that arrives without a mark of its own is someone's decision.
    let mut marked: HashSet<(NamedOrBlankNode, bool)> = HashSet::new();
    for (q, published) in marks {
        marked.insert((q.subject.clone(), published));
        observed.entry(q.subject.clone()).or_default().computed.push(q);
    }
    for q in data.stored(inv::MATCHED_IN)? {
        marked.insert((q.subject, true));
    }
    for (q, _) in data.with(inv::VALUE)? {
        if let (Some(o), Term::Literal(l)) = (observed.get_mut(&q.subject), &q.object) {
            o.value = Some(l.value().to_string());
        }
    }
    for (q, _) in data.with(inv::EXCLUDED_FROM)? {
        if let Some(o) = observed.get_mut(&q.subject) {
            o.decision.get_or_insert(None);
        }
    }
    let recorded = records(&data)?;
    for (q, published) in data.with(inv::DENOTES)? {
        let key = (q.subject.clone(), q.object.clone());
        let Some(o) = observed.get_mut(&q.subject) else { continue };
        let covered = marked.contains(&(q.subject.clone(), false)) || published && marked.contains(&(q.subject.clone(), true));
        if !recorded.contains(&key) && covered {
            o.computed.push(q);
        } else {
            o.decision = Some(Some(q.object));
        }
    }

    let mut decisions: HashMap<(Term, String), HashSet<Option<Term>>> = HashMap::new();
    for o in observed.values() {
        if let (Some(d), Some((column, _)), Some(v)) = (&o.decision, &o.column, &o.value) {
            decisions.entry((column.clone(), normalize(v))).or_default().insert(d.clone());
        }
    }
    let entries = entries(&data, &schemes.values().flatten().cloned().collect())?;
    let meaning = |column: &Term, raw: &str| -> Option<(Term, String)> {
        let read_with = schemes.get(column)?;
        let key = normalize(raw);
        if key.is_empty() {
            return None;
        }
        let same = decisions.get(&(column.clone(), key.clone()));
        let found: HashSet<Term> = match same {
            // The same value written slightly differently follows the exception.
            Some(d) if d.len() == 1 => d.iter().flatten().cloned().collect(),
            Some(_) => return None,
            None => {
                let mut n = Named::default();
                for x in read_with.iter().filter_map(|s| entries.get(&(s.clone(), key.clone()))) {
                    n.all.extend(x.all.iter().cloned());
                    n.coded.extend(x.coded.iter().cloned());
                    n.called.extend(x.called.iter().cloned());
                }
                meant(&n.all, &n.coded, &n.called).cloned().into_iter().collect()
            }
        };
        let only = (found.len() == 1).then(|| found.into_iter().next()).flatten()?;
        Some((only, read_with.first()?.clone()))
    };

    let mut out = Changeset::default();
    for (value, o) in &observed {
        let mut expected = vec![];
        if let (None, Some((column, graph)), Some(raw)) = (&o.decision, &o.column, &o.value)
            && let Some((target, scheme)) = meaning(column, raw)
        {
            expected.push(Quad::new(value.clone(), inv::DENOTES.into_owned(), target, graph.clone()));
            expected.push(Quad::new(value.clone(), inv::MATCHED_IN.into_owned(), NamedNode::new_unchecked(scheme), graph.clone()));
        }
        out.removed.extend(o.computed.iter().filter(|q| !expected.contains(q)).cloned());
        out.added.extend(expected.into_iter().filter(|q| !o.computed.contains(q)));
    }
    Ok(out)
}

/// Decisions with a record: the observed value and what it was decided to denote.
fn records(data: &Candidate) -> Result<HashSet<(NamedOrBlankNode, Term)>> {
    let mut subjects: HashMap<NamedOrBlankNode, NamedOrBlankNode> = HashMap::new();
    for (q, _) in data.with(rdf::SUBJECT)? {
        if let Term::NamedNode(value) = q.object {
            subjects.insert(q.subject, value.into());
        }
    }
    Ok(data.with(rdf::OBJECT)?.into_iter().filter_map(|(q, _)| Some((subjects.get(&q.subject)?.clone(), q.object))).collect())
}

/// The entries of the given dictionaries by dictionary and normalised name.
fn entries(data: &Candidate, schemes: &HashSet<String>) -> Result<HashMap<(String, String), Named>> {
    let mut member_of: HashMap<NamedOrBlankNode, Vec<String>> = HashMap::new();
    for (q, _) in data.with(skos::IN_SCHEME)? {
        if let Term::NamedNode(s) = q.object
            && schemes.contains(s.as_str())
        {
            member_of.entry(q.subject).or_default().push(s.into_string());
        }
    }
    let mut out: HashMap<(String, String), Named> = HashMap::new();
    for p in NAMES {
        for (q, _) in data.with(p)? {
            let (Some(of), Term::Literal(l), NamedOrBlankNode::NamedNode(entry)) = (member_of.get(&q.subject), &q.object, &q.subject) else { continue };
            for s in of {
                let named = out.entry((s.clone(), normalize(l.value()))).or_default();
                named.all.insert(entry.clone().into());
                if p == skos::NOTATION {
                    named.coded.insert(entry.clone().into());
                } else if p == skos::PREF_LABEL {
                    named.called.insert(entry.clone().into());
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ValueSample;
    use crate::resolve::{Resolution, ResolverIndex};
    use crate::semantics::{ValueMeaning, binding_changeset, exception_changeset, extraction_changeset};
    use crate::store::{KnowledgeStore, RevisionKind};
    use invariant_core::graph::Lookup;
    use invariant_core::vocab::{ColumnRef, Iris, Layer, TableRef, rdf};

    const BASE: &str = "https://example.test/";

    fn col(name: &str) -> ColumnRef {
        ColumnRef::new(TableRef::new("erp", "db", "sales", "orders"), name)
    }
    fn name(iris: &Iris, list: &str, entry: &str, p: NamedNodeRef<'static>, text: &str) -> Changeset {
        let g = iris.graph(Layer::Entities, "shared");
        let e = iris.entity(list, entry);
        let mut cs = Changeset::default();
        cs.add(e.clone(), rdf::TYPE.into_owned(), skos::CONCEPT.into_owned(), &g);
        cs.add(e.clone(), skos::IN_SCHEME.into_owned(), iris.code_list(list), &g);
        cs.add(e, p.into_owned(), Literal::new_simple_literal(text), &g);
        cs
    }
    fn seen(iris: &Iris, c: &str, values: &[&str]) -> Changeset {
        extraction_changeset(iris, &ValueSample { column: col(c), values: values.iter().map(|v| (v.to_string(), 1)).collect(), distinct_total: Default::default(), truncated: false }, "sales")
    }
    fn publish(ks: &KnowledgeStore, cs: Changeset) {
        ks.publish(cs, RevisionKind::Publish, "test", "test", vec![]).unwrap();
    }
    fn except(ks: &KnowledgeStore, c: &str, value: &str, list: &str, meaning: ValueMeaning) {
        let cs = exception_changeset(&ks.iris, ks.raw(), &col(c), value, ks.iris.code_list(list).as_str(), &meaning, "sales");
        publish(ks, cs);
    }
    /// The entry a value denotes in the graph, checked against the lookup path.
    fn denotes(ks: &KnowledgeStore, c: &str, value: &str) -> Option<String> {
        let fv = ks.iris.field_value(&col(c), value);
        let all = ks.raw().iris(fv.as_str(), inv::DENOTES);
        assert!(all.len() <= 1, "{value}: {all:?}");
        let ix = ResolverIndex::build(ks.raw(), ks.head(), BASE);
        let looked_up = match ix.resolve(value, Some(ks.iris.column(&col(c)).as_str())) {
            Resolution::Resolved { entity, .. } => Some(entity.iri),
            _ => None,
        };
        assert_eq!(all.first(), looked_up.as_ref(), "graph and lookup disagree on {value:?} in {c}");
        looked_up.map(|e| e.rsplit('/').next().unwrap().to_string())
    }
    fn store() -> KnowledgeStore {
        let ks = KnowledgeStore::in_memory(BASE).unwrap();
        let i = ks.iris.clone();
        let mut cs = Changeset::default();
        for (list, entry, p, text) in [
            ("country", "DEU", skos::NOTATION, "DE"),
            ("country", "DEU", skos::PREF_LABEL, "Germany"),
            ("country", "FRA", skos::NOTATION, "FR"),
            ("country", "FRA", skos::PREF_LABEL, "France"),
            ("state", "US-DE", skos::NOTATION, "DE"),
            ("state", "US-DE", skos::PREF_LABEL, "Delaware"),
        ] {
            cs.extend(name(&i, list, entry, p, text));
        }
        cs.extend(binding_changeset(&i, &col("ship"), i.code_list("country").as_str(), "sales"));
        cs.extend(binding_changeset(&i, &col("bill"), i.code_list("country").as_str(), "sales"));
        cs.extend(binding_changeset(&i, &col("state"), i.code_list("state").as_str(), "sales"));
        cs.extend(seen(&i, "ship", &["DE", "germany ", "FR", "Allemagne", "99", "."]));
        cs.extend(seen(&i, "bill", &["DE", "Allemagne"]));
        cs.extend(seen(&i, "state", &["DE"]));
        cs.extend(seen(&i, "loose", &["DE"]));
        publish(&ks, cs);
        ks
    }

    #[test]
    fn values_follow_the_dictionary_of_their_column() {
        let ks = store();
        assert_eq!(denotes(&ks, "ship", "DE").as_deref(), Some("DEU"));
        assert_eq!(denotes(&ks, "ship", "germany ").as_deref(), Some("DEU"));
        assert_eq!(denotes(&ks, "state", "DE").as_deref(), Some("US-DE"));
        for open in ["Allemagne", "99", "."] {
            assert_eq!(denotes(&ks, "ship", open), None);
        }
        assert!(ks.raw().iris(ks.iris.field_value(&col("loose"), "DE").as_str(), inv::DENOTES).is_empty(), "a column without a dictionary has no meanings");

        // One name in the dictionary counts in every column, in the same revision.
        let head = ks.head();
        publish(&ks, name(&ks.iris, "country", "DEU", skos::ALT_LABEL, "Allemagne"));
        assert_eq!(ks.head(), head + 1);
        assert_eq!((denotes(&ks, "ship", "Allemagne").as_deref(), denotes(&ks, "bill", "Allemagne").as_deref()), (Some("DEU"), Some("DEU")));
        ks.rollback(head, "test").unwrap();
        assert_eq!((denotes(&ks, "ship", "Allemagne"), denotes(&ks, "bill", "Allemagne")), (None, None));

        // A name two entries share has no single meaning, and never a guessed one.
        publish(&ks, name(&ks.iris, "country", "FRA", skos::ALT_LABEL, "germany"));
        assert_eq!(denotes(&ks, "ship", "germany "), None);
    }

    /// Every publication pays for what is read here, so it must not grow with the graph.
    #[test]
    fn a_change_reads_only_what_it_can_affect() {
        let ks = store();
        let read = |cs: Changeset| {
            let data = Candidate::new(ks.raw(), &cs);
            Scope::of(&data, &cs).unwrap().expect("few").values.len()
        };
        let i = &ks.iris;
        let name = |text| Changeset { added: name(i, "country", "DEU", skos::ALT_LABEL, text).added.into_iter().filter(|q| !ks.raw().contains(q).unwrap()).collect(), removed: vec![] };
        assert_eq!(read(name("Tyskland")), 0, "nobody writes it like that");
        assert_eq!(read(name("Allemagne")), 2, "in two columns");
        assert_eq!(read(seen(i, "ship", &["FR"])), 1);
    }

    /// For a graph in which something went out of step.
    #[test]
    fn the_first_change_about_values_completes_all_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let i = Iris::new(BASE);
        let fv = i.field_value(&col("ship"), "DE");
        {
            let ks = KnowledgeStore::open(dir.path(), BASE).unwrap();
            let mut cs = name(&i, "country", "DEU", skos::NOTATION, "DE");
            cs.extend(binding_changeset(&i, &col("ship"), i.code_list("country").as_str(), "sales"));
            cs.extend(seen(&i, "ship", &["DE"]));
            publish(&ks, cs);
            for q in ks.raw().about(fv.as_str()).into_iter().filter(|q| [inv::DENOTES, inv::MATCHED_IN].contains(&q.predicate.as_ref())) {
                ks.raw().remove(&q).unwrap();
            }
        }
        let ks = KnowledgeStore::open(dir.path(), BASE).unwrap();
        let mut other = Changeset::default();
        other.add(i.entity("x", "y"), rdf::TYPE.into_owned(), skos::CONCEPT.into_owned(), &i.graph(Layer::Entities, "shared"));
        publish(&ks, other);
        assert!(ks.raw().iris(fv.as_str(), inv::DENOTES).is_empty(), "has nothing to do with values");
        publish(&ks, name(&i, "state", "US-DE", skos::PREF_LABEL, "Delaware"));
        assert_eq!(denotes(&ks, "ship", "DE").as_deref(), Some("DEU"));
    }

    #[test]
    fn an_exception_counts_in_its_column_only() {
        let ks = store();
        let fra = ks.iris.entity("country", "FRA").into_string();
        except(&ks, "ship", "DE", "country", ValueMeaning::Entry(fra));
        assert_eq!((denotes(&ks, "ship", "DE").as_deref(), denotes(&ks, "bill", "DE").as_deref()), (Some("FRA"), Some("DEU")));
        // A value it was never written as exactly still follows it.
        publish(&ks, seen(&ks.iris, "ship", &["de"]));
        assert_eq!(denotes(&ks, "ship", "de").as_deref(), Some("FRA"));
        // The dictionary changes; the decision does not.
        publish(&ks, name(&ks.iris, "country", "DEU", skos::ALT_LABEL, "DE"));
        assert_eq!(denotes(&ks, "ship", "DE").as_deref(), Some("FRA"));

        except(&ks, "ship", "DE", "country", ValueMeaning::Nothing);
        assert_eq!((denotes(&ks, "ship", "DE"), denotes(&ks, "ship", "de")), (None, None));
        assert_eq!(denotes(&ks, "bill", "DE").as_deref(), Some("DEU"));

        // An exception that says what the dictionary says is still a decision.
        except(&ks, "ship", "DE", "country", ValueMeaning::Dictionary);
        let (head, computed) = (ks.head(), ks.iter_all());
        except(&ks, "ship", "DE", "country", ValueMeaning::Entry(ks.iris.entity("country", "DEU").into_string()));
        ks.rollback(head, "test").unwrap();
        assert_eq!(ks.iter_all(), computed);
        except(&ks, "ship", "DE", "country", ValueMeaning::Entry(ks.iris.entity("country", "DEU").into_string()));
        assert!(ks.raw().iri(ks.iris.field_value(&col("ship"), "DE").as_str(), inv::MATCHED_IN).is_none());
        except(&ks, "ship", "DE", "country", ValueMeaning::Dictionary);
        assert_eq!(denotes(&ks, "ship", "DE").as_deref(), Some("DEU"));
        assert!(ks.raw().iri(ks.iris.field_value(&col("ship"), "DE").as_str(), inv::MATCHED_IN).is_some());
        assert_eq!(ks.raw().subjects(rdf::TYPE, inv::MAPPING_ASSERTION.as_str()).len(), 0, "nothing is left of the exceptions");
    }

    #[test]
    fn statements_without_a_record_are_kept() {
        let ks = store();
        let fv = ks.iris.field_value(&col("ship"), "99");
        let mut cs = Changeset::default();
        cs.add(fv, inv::DENOTES.into_owned(), ks.iris.entity("country", "FRA"), &ks.iris.graph(Layer::Mappings, "sales"));
        publish(&ks, cs);
        publish(&ks, name(&ks.iris, "country", "DEU", skos::ALT_LABEL, "99"));
        assert_eq!(denotes(&ks, "ship", "99").as_deref(), Some("FRA"));
    }

    /// Random edits: after each one the graph equals a computation from scratch, agrees with
    /// the lookup path, and rolling everything back restores the first state.
    #[test]
    fn random_edits_never_leave_an_outdated_meaning() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut pick = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let words = ["DE", "de", "De.", "FR", "Germany", "GERMANY", "x", "X ", "1", "01"];
        let (columns, lists, entries) = (["a", "b", "c"], ["country", "state"], ["E1", "E2", "E3", "E4"]);
        let ks = store();
        let first = ks.head();
        let mut states = std::collections::BTreeMap::from([(first, ks.iter_all())]);
        for step in 0..400 {
            if step % 10 == 9 && ks.head() > first {
                let back = first + pick((ks.head() - first) as usize) as u64;
                ks.rollback(back, "test").unwrap();
                assert_eq!(ks.iter_all(), states[&back], "step {step}: rolled back to {back}");
            }
            let i = ks.iris.clone();
            let (c, list, entry, word) = (columns[pick(3)], lists[pick(2)], entries[pick(4)], words[pick(words.len())]);
            let label = [skos::PREF_LABEL, skos::ALT_LABEL, skos::NOTATION, skos::HIDDEN_LABEL][pick(4)];
            let bound = ks.raw().iri(i.column(&col(c)).as_str(), inv::USES_CODE_LIST);
            match pick(9) {
                0 | 1 => publish(&ks, name(&i, list, entry, label, word)),
                2 => {
                    let cs = name(&i, list, entry, label, word);
                    publish(&ks, Changeset { added: vec![], removed: vec![cs.added[2].clone()] });
                }
                3 => publish(&ks, seen(&i, c, &[word])),
                4 => {
                    let mut cs = binding_changeset(&i, &col(c), i.code_list(list).as_str(), "sales");
                    cs.removed = ks.raw().about(i.column(&col(c)).as_str());
                    publish(&ks, cs);
                }
                5 => publish(&ks, Changeset { added: vec![], removed: ks.raw().about(i.field_value(&col(c), word).as_str()).into_iter().chain(decision(&ks, c, word)).collect() }),
                _ => {
                    let Some(scheme) = bound else { continue };
                    if !ks.raw().known(i.field_value(&col(c), word).as_str()) {
                        continue;
                    }
                    let list = if scheme.ends_with("state") { "state" } else { "country" };
                    if !ks.raw().known(i.entity(list, entry).as_str()) {
                        continue;
                    }
                    let meaning = [ValueMeaning::Entry(i.entity(list, entry).into_string()), ValueMeaning::Nothing, ValueMeaning::Dictionary][pick(3)].clone();
                    except(&ks, c, word, list, meaning);
                }
            }
            for n in *states.last_key_value().unwrap().0 + 1..=ks.head() {
                states.insert(n, if n == ks.head() { ks.iter_all() } else { ks.dataset_at(n).unwrap().iter().flatten().map(|q| q.to_string()).filter(|q| !q.contains("/graph/system/")).collect() });
            }
            let left = derive(ks.raw(), &Changeset::default()).unwrap();
            assert!(left.is_empty(), "step {step}: {left:?}");
            for c in columns {
                if ks.raw().iri(ks.iris.column(&col(c)).as_str(), inv::USES_CODE_LIST).is_none() {
                    continue;
                }
                for w in words {
                    if ks.raw().known(ks.iris.field_value(&col(c), w).as_str()) {
                        denotes(&ks, c, w);
                    }
                }
            }
        }
        ks.rollback(first, "test").unwrap();
        assert_eq!(ks.iter_all(), states[&first]);
    }

    fn decision(ks: &KnowledgeStore, c: &str, value: &str) -> Vec<Quad> {
        crate::semantics::decision_quads(ks.raw(), ks.iris.field_value(&col(c), value).as_str())
    }
    impl KnowledgeStore {
        fn iter_all(&self) -> BTreeSet<String> {
            self.raw().iter().flatten().map(|q| q.to_string()).filter(|q| !q.contains("/graph/system/")).collect()
        }
    }
}
