//! What the classes of the uploaded vocabularies are called.
//!
//! A vocabulary says that a solar panel, a PV module and a solar module are one kind of thing. A
//! table that is called like one of them lists that kind, and a question can use any of its names.

use crate::app::App;
use crate::discovery::alignment::{LABELS, text};
use crate::recover::noun;
use invariant_core::graph::{Lookup, text_of};
use invariant_core::vocab::{TableRef, owl, rdf, rdfs, skos};
use invariant_semantic::semantics::singular;
use invariant_semantic::things::{table_words, words};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A class of an uploaded vocabulary.
#[derive(Clone, Debug, Default)]
pub(crate) struct Class {
    /// As the vocabulary writes it.
    pub label: String,
    /// All its names, in the form that [`plain`] gives.
    pub names: BTreeSet<String>,
    pub comment: Option<String>,
}

#[derive(Default)]
pub(crate) struct Classes {
    all: Vec<Class>,
    /// The class of each name that only one has.
    by: HashMap<String, usize>,
}

/// The words of a name, with the last one for one thing: `pv module` for `PV_Modules`.
pub(crate) fn plain(name: &str) -> String {
    let mut w = words(name);
    if let Some(l) = w.last_mut() {
        *l = singular(l);
    }
    w.join(" ")
}

impl Classes {
    pub fn called(&self, name: &str) -> Option<&Class> {
        self.by.get(&plain(name)).map(|i| &self.all[*i])
    }

    /// The class whose things a table lists, by what the source or a person calls it.
    pub fn of_table(&self, table: &TableRef, title: &str) -> Option<&Class> {
        let own = table_words(&table.table);
        // The facts of a star are a list of what they are about.
        let bare = match &own[..] {
            [first, rest @ ..] if !rest.is_empty() && ["fact", "fct"].contains(&first.as_str()) => rest.join(" "),
            _ => own.join(" "),
        };
        noun(title).into_iter().chain([title.to_string(), bare]).find_map(|n| self.called(&n))
    }
}

impl App {
    pub(crate) fn classes(&self) -> Classes {
        let v = self.ks.read();
        // What was made of the tables here says nothing new about them.
        let own = self.ks.iris.ontology("entities").into_string();
        let iris: BTreeSet<String> = [owl::CLASS, rdfs::CLASS].iter().flat_map(|k| v.store.subjects(rdf::TYPE, k.as_str())).filter(|c| !c.starts_with(&own)).collect();
        let mut all: Vec<Class> = vec![];
        let mut by: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for c in iris {
            let Some(label) = text(v.store, &c, &LABELS) else { continue };
            let names: BTreeSet<String> = [rdfs::LABEL, skos::PREF_LABEL, skos::ALT_LABEL]
                .into_iter()
                .flat_map(|p| v.store.objects(&c, p).filter_map(text_of).collect::<Vec<_>>())
                .map(|n| plain(&n))
                .filter(|n| !n.is_empty())
                .collect();
            names.iter().for_each(|n| by.entry(n.clone()).or_default().push(all.len()));
            all.push(Class { label, names, comment: text(v.store, &c, &[rdfs::COMMENT.as_str(), skos::DEFINITION.as_str()]) });
        }
        // A name that several classes have says nothing.
        Classes { all, by: by.into_iter().filter(|(_, c)| c.len() == 1).map(|(n, c)| (n, c[0])).collect() }
    }
}
