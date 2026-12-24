//! Questions that take several steps: a runway is in the country of its airport.
//!
//! The rows of one table are counted. What is asked about them may only be known of something they
//! point at. Every step there is a published statement:
//!
//! * a column holds the keys of another table, and the row there says more, or
//! * a column names a thing, and the things of the graph belong to others: an airport to a
//!   country. Whatever system said so.
//!
//! Two systems that each say one such thing say the same. Two columns of one table do not: where a
//! flight starts is not where it lands. When several ways are left the words of the question
//! decide, and when they do not, a person has to say which one is meant.

use super::{GROUPING, forms, quote, words_of};
use crate::app::App;
use crate::classes::plain;
use crate::discovery::EntityType;
use crate::discovery::relationships::Relationship;
use crate::discovery::types::inside;
use crate::recover::noun;
use anyhow::{Result, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, TableRef, inv};
use invariant_semantic::mapping;
use invariant_semantic::oxigraph::model::NamedNode;
use invariant_semantic::rules::label_of;
use invariant_semantic::semantics::column_ref_from_iri;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// More steps than this connect almost everything with everything.
const STEPS: usize = 3;
/// How many ways a person is told about.
const TOLD: usize = 5;

/// One way from the rows of a table to things of a list.
#[derive(Clone, Debug)]
pub(super) struct Way {
    /// The columns from table to table. The last one names a thing.
    columns: Vec<ColumnRef>,
    /// Then from thing to thing: the properties that say it, one or the other.
    then: Vec<Vec<String>>,
    /// The list it arrives at.
    pub list: String,
    /// What it goes through, in words.
    through: Vec<String>,
}

impl Way {
    pub fn said(&self) -> String {
        self.through.join(", then ")
    }

    /// Several systems say where it goes on, and they can say different things.
    pub fn told_twice(&self) -> bool {
        self.then.iter().any(|p| p.len() > 1)
    }

    /// The thing that the last column names, in SQL.
    fn thing(&self) -> String {
        match &self.columns[..] {
            [one] => format!("ENTITY(t.{})", quote(&one.column)),
            many => format!("t.{}.entity", many.iter().map(|c| quote(&c.column)).collect::<Vec<_>>().join(".")),
        }
    }

    /// From `?x`, what the column names, to `?y`, where the way arrives.
    fn pattern(&self) -> String {
        if self.then.is_empty() {
            return "BIND(?x AS ?y)".into();
        }
        let step = |p: &Vec<String>| format!("({})", p.iter().map(|p| format!("<{p}>")).collect::<Vec<_>>().join("|"));
        format!("?x {} ?y", self.then.iter().map(step).collect::<Vec<_>>().join("/"))
    }

    /// Keeps the rows that lead to one of these things. A row stays one row.
    pub fn only(&self, alias: &str, things: &[&str]) -> String {
        let values = things.iter().map(|t| format!("<{t}>")).collect::<Vec<_>>().join(" ");
        let wanted = if self.then.is_empty() { format!("VALUES ?x {{ {values} }}") } else { format!("VALUES ?y {{ {values} }} {}", self.pattern()) };
        format!("\nJOIN SPARQL_TABLE('{}') {alias}\n  ON {} = {alias}.x", in_sql(&format!("SELECT DISTINCT ?x WHERE {{ {wanted} }}")), self.thing())
    }

    /// Says for every row what it leads to, as `alias.y` and `alias.label`. Rows that lead nowhere stay.
    pub fn each(&self, alias: &str) -> String {
        let known = "?y skos:prefLabel ?l FILTER(LANG(?l) IN (\"\", \"en\"))";
        let listed = format!("?y skos:inScheme <{}>", self.list);
        let pattern = if self.then.is_empty() { "?x skos:inScheme ?any . BIND(?x AS ?y)".to_string() } else { self.pattern() };
        let query = format!("SELECT ?x ?y (COALESCE(SAMPLE(?l), STR(?y)) AS ?label) WHERE {{ {pattern} . {listed} OPTIONAL {{ {known} }} }} GROUP BY ?x ?y");
        format!("\nLEFT JOIN SPARQL_TABLE('{}') {alias}\n  ON {} = {alias}.x", in_sql(&query), self.thing())
    }
}

fn in_sql(sparql: &str) -> String {
    sparql.replace('\'', "''")
}

/// What is published about how things belong together, read once for a question.
pub(super) struct Map<'a> {
    app: &'a App,
    types: Vec<EntityType>,
    /// The column that identifies the things of a table, and their list.
    keys: HashMap<String, String>,
    relations: Vec<Relationship>,
    titles: HashMap<String, String>,
    columns: HashMap<TableRef, Vec<(String, String)>>,
}

impl<'a> Map<'a> {
    pub fn new(app: &'a App) -> Map<'a> {
        let types: Vec<EntityType> = app.entity_types().into_iter().filter(|t| !t.off && t.entries > 0).collect();
        let keys = types.iter().flat_map(|t| t.on().filter_map(|l| Some((app.key_and_name(l)?.0, t.list.clone())))).collect();
        let relations = app.relationship_types().into_iter().filter(|r| r.on && r.published > 0).collect();
        let mut titles: HashMap<String, String> = app.entity_sets().into_iter().map(|s| (s.iri, s.title)).collect();
        titles.extend(types.iter().map(|t| (t.list.clone(), t.title.clone())));
        let mut columns: HashMap<TableRef, Vec<(String, String)>> = HashMap::new();
        for r in &app.documentation().rows {
            if let Some(c) = &r.column {
                columns.entry((*r.table).clone()).or_default().push((c.clone(), r.title.clone()));
            }
        }
        Map { app, types, keys, relations, titles, columns }
    }

    /// The lists that are called so.
    pub fn lists_called(&self, phrase: &str) -> HashSet<String> {
        let wanted = forms(phrase);
        let classes = self.app.classes();
        // The vocabulary can have several names for one kind.
        let kind = classes.called(phrase).map(|c| &c.label);
        self.titles
            .iter()
            .filter(|(_, title)| !wanted.is_empty() && (forms(title) == wanted || noun(title).is_some_and(|n| n == plain(phrase))) || kind.is_some() && classes.called(title).map(|c| &c.label) == kind)
            .map(|(list, _)| list.clone())
            .collect()
    }

    pub fn title(&self, list: &str) -> String {
        self.titles.get(list).cloned().unwrap_or_default()
    }

    /// The dictionary or the kind of things that the values of a column are read with.
    pub fn read_with(&self, column: &ColumnRef) -> Option<String> {
        self.app.ks.read().store.iri(self.app.ks.iris.column(column).as_str(), inv::USES_CODE_LIST)
    }

    /// The list whose things a column names, by itself or because it holds their keys.
    fn list_of(&self, column: &str) -> Option<String> {
        let v = self.app.ks.read();
        let own = |c: &str| v.store.iri(c, inv::USES_CODE_LIST).or_else(|| self.keys.get(c).cloned());
        own(column).or_else(|| mapping::targets(v.store, column).iter().find_map(|t| own(t)))
    }

    /// The column that identifies the things a table lists, and their list.
    fn listed(&self, table: &TableRef) -> Option<(ColumnRef, String)> {
        let iri = self.app.ks.iris.table(table).into_string();
        self.types.iter().find_map(|t| t.on().find(|l| l.table == iri && !l.roles.identifies).map(|l| (ColumnRef::new(table.clone(), &l.roles.key), t.list.clone())))
    }

    /// How the things of a list go on: to which list, by which properties, and what that is called.
    fn onward(&self, list: &str) -> Vec<(String, Vec<String>, String)> {
        let mut to: BTreeMap<&String, Vec<&Relationship>> = BTreeMap::new();
        for r in self.relations.iter().filter(|r| r.from_list == list) {
            if let Some(l) = &r.to {
                to.entry(l).or_default().push(r);
            }
        }
        let mut out = vec![];
        for (l, all) in to {
            let from = |r: &Relationship| r.columns.iter().filter_map(|c| column_ref_from_iri(&self.app.ks.iris, &c.column)).map(|c| c.table).collect::<Vec<_>>();
            let tables: Vec<TableRef> = all.iter().flat_map(|r| from(r)).collect();
            let once = !tables.is_empty() && all.iter().all(|r| !r.columns.is_empty()) && tables.iter().collect::<HashSet<_>>().len() == tables.len();
            let groups: Vec<Vec<&Relationship>> = if once { vec![all] } else { all.into_iter().map(|r| vec![r]).collect() };
            for g in groups {
                let title = g.iter().map(|r| r.title.as_str()).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(" or ");
                out.push((l.clone(), g.iter().map(|r| r.iri.clone()).collect(), title));
            }
        }
        out
    }

    /// Every way from the rows of a table to one of these lists.
    pub fn ways(&self, table: &TableRef, wanted: &HashSet<String>) -> Vec<Way> {
        let mut out = vec![];
        self.follow_columns(table, &[], &mut vec![table.clone()], wanted, &mut out);
        out
    }

    fn follow_columns(&self, table: &TableRef, before: &[ColumnRef], seen: &mut Vec<TableRef>, wanted: &HashSet<String>, out: &mut Vec<Way>) {
        let iri = self.app.ks.iris.table(table).into_string();
        // What identifies a row of the table leads to the row itself, and its columns say the rest.
        let own: HashSet<&str> = self.types.iter().flat_map(|t| t.on()).filter(|l| l.table == iri && !l.roles.identifies).map(|l| l.roles.key.as_str()).collect();
        // Each with the columns that go to it, what it is called and the list it names a thing of.
        let mut names: Vec<(Vec<ColumnRef>, String, String)> = vec![];
        for (column, title) in self.columns.get(table).into_iter().flatten().filter(|c| !own.contains(c.0.as_str())) {
            let c = ColumnRef::new(table.clone(), column);
            let iri = self.app.ks.iris.column(&c).into_string();
            if let Some(list) = self.list_of(&iri) {
                names.push((vec![c], title.clone(), list));
                continue;
            }
            let to: Vec<TableRef> = mapping::targets(self.app.ks.read().store, &iri).iter().filter_map(|t| column_ref_from_iri(&self.app.ks.iris, t)).map(|t| t.table).collect();
            let [next] = &to[..] else { continue };
            // Another number of a row that is a thing names that thing.
            if let Some((key, list)) = self.listed(next) {
                names.push((vec![c, key], title.clone(), list));
            } else if !seen.contains(next) && before.len() + 1 < STEPS {
                seen.push(next.clone());
                self.follow_columns(next, &[before, &[c]].concat(), seen, wanted, out);
                seen.pop();
            }
        }
        // Two numbers of the same thing, one of them read as the thing.
        let twice: HashSet<String> = names.iter().map(|n| n.2.clone()).filter(|l| names.iter().filter(|n| n.2 == *l).count() > 1).collect();
        let read = |c: &[ColumnRef]| c.len() == 1 && super::names_entities(self.app, table, &c[0].column);
        for (to, title, list) in &names {
            if twice.contains(list) && !read(to) && names.iter().any(|n| n.2 == *list && read(&n.0)) {
                continue;
            }
            let c = &to[0];
            let called = if title.is_empty() { c.column.clone() } else { format!("{title} ({})", c.column) };
            let mut through: Vec<String> = before.iter().map(|b| b.column.clone()).collect();
            through.push(called);
            let way = Way { columns: [before, to].concat(), then: vec![], list: list.clone(), through };
            self.follow_things(way, &mut vec![list.clone()], wanted, out);
        }
    }

    fn follow_things(&self, way: Way, seen: &mut Vec<String>, wanted: &HashSet<String>, out: &mut Vec<Way>) {
        if wanted.contains(&way.list) {
            out.push(way);
            return;
        }
        if way.columns.len() + way.then.len() >= STEPS {
            return;
        }
        for (list, by, title) in self.onward(&way.list) {
            if seen.contains(&list) {
                continue;
            }
            let mut next = way.clone();
            next.through.push(format!("{title} of {}", inside(&self.title(&way.list))));
            next.then.push(by);
            next.list = list.clone();
            seen.push(list);
            self.follow_things(next, seen, wanted, out);
            seen.pop();
        }
    }

    /// Where one system says that something leads to these things and another says it does not:
    /// a sentence, as the number has them and nobody would know.
    pub fn disputed(&self, way: &Way, things: &[&str]) -> Option<String> {
        let last = way.then.last().filter(|p| p.len() > 1)?;
        let by: Vec<NamedNode> = last.iter().map(NamedNode::new_unchecked).collect();
        let v = self.app.ks.read();
        let mut other: BTreeSet<String> = BTreeSet::new();
        for (p, thing) in by.iter().flat_map(|p| things.iter().map(move |t| (p, t))) {
            for x in v.store.subjects(p.as_ref(), thing) {
                let elsewhere = |q: &NamedNode| {
                    let to = v.store.iris(&x, q.as_ref());
                    !to.is_empty() && !to.iter().any(|t| things.contains(&t.as_str()))
                };
                if by.iter().any(elsewhere) {
                    other.insert(label_of(v.store, &x));
                }
            }
        }
        let example = other.first()?;
        let what = self.relations.iter().find(|r| last.contains(&r.iri)).map(|r| inside(&r.from_title)).unwrap_or_default();
        Some(format!("Two systems disagree about {} of the {what}, such as {example}. What belongs to them is counted", other.len()))
    }

    /// The one way that is meant, with the words of the question that say so.
    pub fn choose(&self, ways: Vec<Way>, open: &[String], what: &str, table: &TableRef) -> Result<Option<(Way, Vec<String>)>> {
        let said = |w: &Way| -> Vec<String> {
            let has: HashSet<String> = w.through.iter().flat_map(|t| forms(t)).collect();
            open.iter().filter(|o| forms(o).is_subset(&has)).cloned().collect()
        };
        let most = ways.iter().map(|w| said(w).len()).max().unwrap_or_default();
        let mut fit: Vec<Way> = ways.into_iter().filter(|w| said(w).len() == most).collect();
        match fit.len() {
            0 => Ok(None),
            1 => {
                let way = fit.remove(0);
                let words = said(&way);
                Ok(Some((way, words)))
            }
            n => {
                let mut told: Vec<String> = fit.iter().take(TOLD).map(Way::said).collect();
                if n > TOLD {
                    told.push(format!("{} more", n - TOLD));
                }
                bail!("{} leads to {what} in several ways: {}. Write which one you mean", table.sql_name(), told.join("; "))
            }
        }
    }
}

/// What a question wants one number for each of, longest first: `phase of flight`, then `phase`.
pub(super) fn asked_per(question: &str) -> Vec<Vec<String>> {
    let words: Vec<String> = words_of(question).iter().map(|w| w.to_lowercase()).collect();
    let Some(at) = words.iter().position(|w| GROUPING.contains(&w.as_str())).map(|i| i + 1) else { return vec![] };
    (at + 1..=words.len().min(at + 4)).rev().map(|end| words[at..end].to_vec()).collect()
}
