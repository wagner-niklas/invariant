//! What cryptic names mean: `INBETR_DAT` is a commissioning date.
//!
//! Two places are asked, in this order:
//!
//! 1. What the organisation wrote down itself ([`Entry`]). One entry explains the short form
//!    wherever it occurs, so forty entries can explain thousands of columns.
//! 2. Common short forms and German words (`glossary/words.txt`).
//!
//! No product or trade is built in: what no list knows is recovered from the data, by
//! `invariant_engine::recover`, and whoever has the dictionary of a product can load it as
//! entries of their own.
//!
//! No model is asked and nothing leaves the computer. What is found is a suggestion with its
//! reason; only a person makes it the published name.

use crate::model::TableMeta;
use crate::store::Changeset;
use crate::things::words;
use anyhow::{Result, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{Iris, Layer, dct, inv, rdf, skos};
use oxigraph::model::*;
use oxigraph::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// A short form the organisation explained.
#[derive(schemars::JsonSchema, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// `KST`, or a whole name such as `ZZ_MAP_07`.
    pub short: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// It means this in one source only.
    #[serde(default)]
    pub source: Option<String>,
}

/// What a name means, as far as known.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Meaning {
    pub name: String,
    pub description: String,
    /// Clear enough to be accepted together with others.
    pub sure: bool,
    /// Where it comes from, for the person who decides.
    pub because: String,
    /// Short forms nobody has explained.
    pub unknown: Vec<String>,
}

type Words = HashMap<&'static str, (&'static str, bool)>;

/// The common short forms: the name, and whether it is clear.
fn known() -> &'static Words {
    static KNOWN: OnceLock<Words> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let mut k = Words::new();
        for line in include_str!("glossary/words.txt").lines().filter(|l| !l.starts_with('#')) {
            if let Some(same) = line.strip_prefix('=') {
                k.entry(same).or_insert((same, true));
            } else if let Some((short, name)) = line.split_once('|') {
                k.insert(short.trim_start_matches('?'), (name, !short.starts_with('?')));
            }
        }
        k
    })
}

/// Words that say a table lists people. Two people can have the same name, so there a name never
/// decides alone; nothing else is different for people.
const PEOPLE: [&str; 20] = [
    "employee",
    "person",
    "people",
    "contact",
    "user",
    "worker",
    "driver",
    "patient",
    "student",
    "staff",
    "personnel",
    "mitarbeiter",
    "ansprechpartner",
    "teacher",
    "technician",
    "operator",
    "member",
    "passenger",
    "fahrer",
    "benutzer",
];

/// Whether something that is called like this is a list of people.
pub fn lists_people(singular: &[String]) -> bool {
    singular.iter().any(|w| PEOPLE.contains(&w.as_str()))
}

/// `contact_name` and `driver name`: the name of somebody, whatever the table is about. It is not
/// suggested as something that is known about the things in the table.
pub fn names_somebody(column: &str) -> bool {
    let w = words(column);
    w.len() > 1 && matches!(w.last().map(String::as_str), Some("name" | "names")) && w.iter().any(|w| PEOPLE.contains(&w.as_str()))
}

/// The short forms the organisation explained, ready to be looked up.
#[derive(Clone, Debug, Default)]
pub struct Glossary {
    /// By the short form as one word in small letters, and the source it is limited to.
    own: HashMap<(String, Option<String>), Entry>,
    /// The longest short form in words, for `EST_DT` in `EST_DT_FROM`.
    longest: usize,
}

fn plain(s: &str) -> String {
    words(s).concat()
}

/// With a capital letter at the start, where that is right.
pub fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        // `pH value` and `°C` stay.
        Some(first) if c.clone().next().is_none_or(|n| !n.is_uppercase()) => first.to_uppercase().collect::<String>() + c.as_str(),
        _ => s.to_string(),
    }
}

/// Two consonants that words begin with, in English, German and their neighbours.
const BEGIN: [&str; 47] = [
    "bh", "bj", "bl", "br", "ch", "cl", "cr", "cz", "dh", "dj", "dr", "dw", "fj", "fl", "fr", "gh", "gl", "gn", "gr", "kh", "kl", "kn", "kr", "kw", "ll", "mc", "pf", "ph", "pl", "pn", "pr", "ps",
    "rh", "sc", "sh", "sk", "sl", "sm", "sn", "sp", "sq", "st", "sw", "th", "tr", "ts", "tw",
];

/// Whether a word looks like a short form and not like a word of a language.
pub fn cryptic(w: &str) -> bool {
    let vowel = |c: char| "aeiouyäöüáéíóúàèìòù".contains(c);
    // No word begins like `VKORG` or `HKONT`.
    let begin: String = w.chars().take(2).collect();
    if begin.chars().count() == 2
        && begin.chars().all(|c| c.is_ascii_lowercase() && !vowel(c))
        && !BEGIN.contains(&begin.as_str())
        && !["wh", "wr", "vl", "zw", "tz", "sz", "sj", "sv", "vr"].contains(&begin.as_str())
    {
        return true;
    }
    if w.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let n = w.chars().count();
    let longest = w.split(vowel).map(|run| run.chars().count()).max().unwrap_or(0);
    n <= 3 || !w.chars().any(vowel) || w.chars().any(|c| c.is_ascii_digit()) || longest >= 3 && n <= 6
}

impl Glossary {
    pub fn new(entries: impl IntoIterator<Item = Entry>) -> Glossary {
        let mut g = Glossary::default();
        for e in entries {
            g.longest = g.longest.max(words(&e.short).len());
            g.own.insert((plain(&e.short), e.source.clone()), e);
        }
        g
    }

    pub fn entries(&self) -> Vec<Entry> {
        let mut all: Vec<Entry> = self.own.values().cloned().collect();
        all.sort_by(|a, b| a.short.to_lowercase().cmp(&b.short.to_lowercase()).then(a.source.cmp(&b.source)));
        all
    }

    /// The same with more short forms, which count less than the others.
    pub fn with(&self, more: impl IntoIterator<Item = Entry>) -> Glossary {
        let mut g = self.clone();
        for e in more {
            let short = plain(&e.short);
            if !known().contains_key(short.as_str()) {
                g.longest = g.longest.max(1);
                g.own.entry((short, e.source.clone())).or_insert(e);
            }
        }
        g
    }

    fn own(&self, short: &str, source: &str) -> Option<&Entry> {
        self.own.get(&(short.to_string(), Some(source.to_string()))).or_else(|| self.own.get(&(short.to_string(), None)))
    }

    /// What a table holds.
    pub fn table(&self, t: &TableMeta) -> Meaning {
        if let Some(e) = self.own(&plain(&t.table.table), &t.table.source) {
            return Meaning { name: e.name.clone(), description: e.description.clone(), sure: true, because: format!("Your glossary: {}", e.short), ..Default::default() };
        }
        self.by_words(&t.table.table, &t.table.source)
    }

    /// What the columns of a table hold, in their order.
    pub fn columns(&self, t: &TableMeta) -> Vec<Meaning> {
        t.columns
            .iter()
            .map(|c| {
                if let Some(e) = self.own(&plain(&c.name), &t.table.source) {
                    return Meaning { name: e.name.clone(), description: e.description.clone(), sure: true, because: format!("Your glossary: {}", e.short), ..Default::default() };
                }
                self.by_words(&c.name, &t.table.source)
            })
            .collect()
    }

    /// Word by word. The name is empty if the words say nothing new.
    fn by_words(&self, name: &str, source: &str) -> Meaning {
        let w = words(name);
        let (mut out, mut why, mut unknown) = (vec![], vec![], vec![]);
        let (mut sure, mut i) = (true, 0);
        while i < w.len() {
            // The longest form that is explained.
            let own = (1..=self.longest.min(w.len() - i)).rev().find_map(|n| self.own(&w[i..i + n].concat(), source).map(|e| (n, e)));
            if let Some((n, e)) = own {
                out.push(e.name.clone());
                why.push(format!("{} = {}", e.short, e.name));
                i += n;
                continue;
            }
            let word = w[i].as_str();
            i += 1;
            match known().get(word) {
                Some((name, clear)) => {
                    if *name != word {
                        why.push(format!("{} = {name}", word.to_uppercase()));
                        sure &= clear;
                    }
                    out.push(name.to_string());
                }
                None if cryptic(word) => {
                    // A number at the end counts: `F1`, `ADDRESS_2`.
                    unknown.push(word.to_uppercase());
                    out.push(word.to_uppercase());
                }
                None => out.push(word.to_string()),
            }
        }
        // `Customer number number`
        out.dedup();
        if why.is_empty() {
            return Meaning { unknown, ..Default::default() };
        }
        Meaning { name: capital(&out.join(" ")), sure: sure && unknown.is_empty(), because: why.join(", "), unknown, ..Default::default() }
    }
}

/// What the general glossary makes of a name, word by word. Empty if it says nothing new.
pub fn explained(name: &str) -> String {
    let bare: Vec<String> = words(name).iter().map(|w| w.trim_end_matches(|c: char| c.is_ascii_digit()).to_string()).filter(|w| !w.is_empty()).collect();
    Glossary::default().by_words(&bare.join(" "), "").name
}

fn entry_iri(iris: &Iris, e: &Entry) -> NamedNode {
    iris.entity(
        "abbreviation",
        &match &e.source {
            Some(s) => format!("{s}.{}", plain(&e.short)),
            None => plain(&e.short),
        },
    )
}

fn entry_quads(iris: &Iris, e: &Entry) -> Vec<Quad> {
    let g = iris.graph(Layer::Mappings, "shared");
    let s = entry_iri(iris, e);
    let mut cs = Changeset::default();
    cs.add(s.clone(), rdf::TYPE.into_owned(), inv::ABBREVIATION.into_owned(), &g);
    cs.add(s.clone(), skos::NOTATION.into_owned(), Literal::new_simple_literal(&e.short), &g);
    cs.add(s.clone(), skos::PREF_LABEL.into_owned(), Literal::new_language_tagged_literal_unchecked(&e.name, "en"), &g);
    if !e.description.is_empty() {
        cs.add(s.clone(), skos::DEFINITION.into_owned(), Literal::new_language_tagged_literal_unchecked(&e.description, "en"), &g);
    }
    if let Some(source) = &e.source {
        cs.add(s, dct::IS_PART_OF.into_owned(), iris.source(source), &g);
    }
    cs.added
}

/// What is published.
pub fn entries(store: &Store, iris: &Iris) -> Vec<Entry> {
    let sources = format!("{}source/", iris.base);
    store
        .subjects(rdf::TYPE, inv::ABBREVIATION.as_str())
        .into_iter()
        .filter_map(|s| {
            Some(Entry {
                short: store.text(&s, skos::NOTATION)?,
                name: store.text(&s, skos::PREF_LABEL)?,
                description: store.text(&s, skos::DEFINITION).unwrap_or_default(),
                source: store.iri(&s, dct::IS_PART_OF).and_then(|i| i.strip_prefix(&sources).map(invariant_core::vocab::dec)),
            })
        })
        .collect()
}

/// Writes these entries, each in the place of the one with the same short form. One without a
/// name is removed.
pub fn changeset(store: &Store, iris: &Iris, entries: &[Entry]) -> Result<Changeset> {
    // The last one counts, as in a list that somebody corrected at its end.
    let mut wanted: BTreeMap<String, Entry> = BTreeMap::new();
    for e in entries {
        let e = Entry { short: e.short.trim().into(), name: e.name.trim().into(), description: e.description.trim().into(), source: e.source.clone().filter(|s| !s.trim().is_empty()) };
        if plain(&e.short).is_empty() {
            bail!("a short form needs letters or digits");
        }
        if e.short.chars().count() > 100 || e.name.chars().count() > 200 || e.description.chars().count() > 4000 {
            bail!("{} is too long", e.short.chars().take(40).collect::<String>());
        }
        wanted.insert(entry_iri(iris, &e).into_string(), e);
    }
    let mut cs = Changeset::default();
    for (iri, e) in &wanted {
        cs.removed.extend(store.about(iri));
        if !e.name.is_empty() {
            cs.added.extend(entry_quads(iris, e));
        }
    }
    Ok(cs.normalized())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ColumnMeta;
    use invariant_core::vocab::TableRef;

    fn table(name: &str, columns: &str) -> TableMeta {
        let columns = columns
            .split(' ')
            .enumerate()
            .map(|(i, c)| ColumnMeta { name: c.into(), data_type: "text".into(), nullable: true, ordinal: i as i32, comment: None, distinct_estimate: None, tags: vec![] })
            .collect();
        TableMeta {
            table: TableRef::new("s", "c", "p", name),
            native_id: String::new(),
            kind: "TABLE".into(),
            comment: None,
            row_estimate: None,
            columns,
            primary_key: vec![],
            foreign_keys: vec![],
            constraints: vec![],
            tags: vec![],
        }
    }

    #[test]
    fn no_product_is_built_in() {
        let g = Glossary::default();
        let t = table("KNA1", "MANDT KUNNR STRAS LAND1");
        assert_eq!(g.table(&t).name, "");
        assert!(g.columns(&t).iter().all(|m| !m.sure), "{:?}", g.columns(&t));
    }

    #[test]
    fn short_forms_are_read_word_by_word() {
        let g = Glossary::default();
        let of = |c: &str| g.columns(&table("x", c)).remove(0);
        assert_eq!((of("INBETR_DAT").name.as_str(), of("INBETR_DAT").sure), ("Commissioning date", true));
        assert_eq!(of("GES_MUTTER").name, "Company parent");
        assert_eq!(of("GUELTIG_AB").name, "Valid from");
        assert_eq!(of("KdNr").name, "Customer number");
        // What is clear is left alone, and what nobody knows is said.
        assert_eq!(of("account_id"), Meaning::default());
        let m = of("KST_XQV");
        assert!(m.name == "Cost center XQV" && !m.sure && m.unknown == ["XQV"], "{m:?}");
        assert!(!of("ST_CD").sure || of("ST_CD").name == "Status code");
    }

    #[test]
    fn own_words_come_first() {
        let e = |short: &str, name: &str, source: Option<&str>| Entry { short: short.into(), name: name.into(), source: source.map(Into::into), ..Default::default() };
        let g = Glossary::new([
            e("XQV", "quality grade", None),
            e("KST", "customer status", Some("s")),
            e("PA", "polyamide", None),
            e("PA", "purchase agreement", Some("other")),
            e("ZZ_MAP_07", "Cost centers by plant", None),
        ]);
        let t = table("ZZ_MAP_07", "KST_XQV PA_TYP");
        assert_eq!(g.table(&t).name, "Cost centers by plant");
        assert_eq!(g.columns(&t).iter().map(|m| (m.name.as_str(), m.sure)).collect::<Vec<_>>(), [("Customer status quality grade", true), ("Polyamide type", true)]);
    }

    #[test]
    fn entries_are_kept_in_the_graph() {
        let (iris, store) = (Iris::new("https://example.test/"), Store::new().unwrap());
        let write = |all: &[Entry]| {
            let cs = changeset(&store, &iris, all).unwrap();
            cs.removed.iter().for_each(|q| {
                store.remove(q).unwrap();
            });
            cs.added.iter().for_each(|q| {
                store.insert(q).unwrap();
            });
        };
        let kst = Entry { short: "KST".into(), name: "cost center".into(), description: "Who pays".into(), source: Some("my plant".into()) };
        let pa = Entry { short: "PA".into(), name: "polyamide".into(), ..Default::default() };
        write(&[kst.clone(), pa.clone()]);
        assert_eq!(Glossary::new(entries(&store, &iris)).entries(), [kst.clone(), pa]);
        // The same short form again replaces it, and without a name it goes.
        write(&[Entry { name: "polyamides".into(), short: "pa".into(), ..Default::default() }, Entry { name: String::new(), ..kst }]);
        let left = entries(&store, &iris);
        assert!(left.len() == 1 && left[0].name == "polyamides", "{left:?}");
        assert!(changeset(&store, &iris, &[Entry { short: " - ".into(), ..Default::default() }]).is_err());
    }
}
