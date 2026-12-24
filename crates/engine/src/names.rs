//! What tables and columns are called and what they mean: published, suggested, and changed for
//! many at once.
//!
//! A company has tens of thousands of columns such as `INBETR_DAT`. Nobody describes them one by
//! one, so everything here works on many: the suggestions of the glossary are accepted together,
//! one explained short form names all columns that use it, and a table of names from a
//! spreadsheet is read as a whole. Each of these is one revision that can be rolled back.
//!
//! Suggestions are made when somebody looks. They are never stored, so they cannot be outdated.

use crate::app::App;
use anyhow::{Result, anyhow, bail};
use invariant_core::vocab::TableRef;
use invariant_query::hybrid::{HybridEngine, Readable};
use invariant_semantic::documentation::{self, Change, Own};
use invariant_semantic::glossary::{self, Entry, Glossary, Meaning};
use invariant_semantic::model::{Sensitivity, SourceMeta, classify_sensitivity};
use invariant_semantic::review::{Evidence, Proposal, ProposalKind};
use invariant_semantic::semantics::{column_ref_from_iri, table_ref_from_iri};
use invariant_semantic::store::{Changeset, RevisionKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

pub(crate) type Names = HashMap<String, Own>;

/// The most columns one answer lists.
const PAGE: usize = 200;

/// How far a name is understood.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Described by a person or the source, or it says itself what it is.
    Clear,
    /// The glossary knows what it means; nobody has accepted that yet.
    Suggested,
    /// The glossary is not sure, or nobody has explained a part of it.
    Unclear,
}

/// A table, or a column of the table before it.
#[derive(Clone, Debug, Serialize)]
pub struct Row {
    pub iri: String,
    #[serde(skip)]
    pub table: Arc<TableRef>,
    pub column: Option<String>,
    pub data_type: String,
    pub rows: Option<i64>,
    /// What the source says.
    pub comment: String,
    pub title: String,
    pub description: String,
    pub sensitivity: Sensitivity,
    /// A person decided how sensitive it is.
    pub decided: bool,
    pub state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<Meaning>,
}

#[derive(Default)]
pub struct Documentation {
    pub rows: Vec<Row>,
    /// What is open to everybody.
    open: Arc<Readable>,
}

/// What somebody may read of the sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sees {
    Open,
    All,
}

impl Sees {
    pub fn may_read(self, s: &Sensitivity) -> bool {
        match s {
            Sensitivity::Secret => self == Sees::All,
            _ => true,
        }
    }
}

/// Numbers of one source or table.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Ready {
    pub tables: usize,
    pub columns: usize,
    pub clear: usize,
    pub suggested: usize,
    pub unclear: usize,
    pub protected: usize,
    /// Protected by its name only; a person has not looked at it.
    pub undecided: usize,
    /// Tables that belong to at least one other.
    pub connected: usize,
}

impl Ready {
    fn add(&mut self, r: &Row) {
        match r.column {
            None => self.tables += 1,
            Some(_) => self.columns += 1,
        }
        match r.state {
            State::Clear => self.clear += 1,
            State::Suggested => self.suggested += 1,
            State::Unclear => self.unclear += 1,
        }
        self.protected += usize::from(r.sensitivity.protected());
        self.undecided += usize::from(r.sensitivity.protected() && !r.decided);
    }
}

/// A short form nobody explained, with what it would explain.
#[derive(Clone, Debug, Serialize)]
pub struct Unknown {
    pub short: String,
    pub uses: usize,
    pub examples: Vec<String>,
}

#[derive(schemars::JsonSchema, Clone, Debug, Default, Deserialize)]
pub struct Filter {
    pub source: Option<String>,
    /// The IRI of a table.
    pub table: Option<String>,
    #[serde(default)]
    pub q: String,
    /// `clear`, `suggested`, `unclear`, `protected`; or all.
    #[serde(default)]
    pub show: String,
    /// Columns that use this short form.
    pub short: Option<String>,
    #[serde(default)]
    pub offset: usize,
    pub limit: Option<usize>,
}

/// What reading a file of names would do.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Import {
    pub changes: Vec<Change>,
    /// Lines that name nothing that exists.
    pub unknown: Vec<String>,
    pub same: usize,
}

fn said(s: &str) -> bool {
    !s.trim().is_empty()
}

impl Row {
    pub fn name(&self) -> String {
        let t = self.table.sql_name();
        self.column.as_ref().map_or(t.clone(), |c| format!("{t}.{c}"))
    }
    fn new(iri: String, table: &Arc<TableRef>, column: Option<String>, data_type: String, comment: Option<&String>, own: Option<&Own>, sensitivity: Sensitivity, m: Meaning) -> Row {
        let own = own.cloned().unwrap_or_default();
        let comment = comment.map(|c| c.trim().to_string()).unwrap_or_default();
        let state = if said(&own.title) || said(&own.description) || said(&comment) || m.name.is_empty() && m.unknown.is_empty() {
            State::Clear
        } else if m.sure && !m.name.is_empty() {
            State::Suggested
        } else {
            State::Unclear
        };
        let known = m.name.is_empty() && m.unknown.is_empty() || said(&own.title);
        Row {
            iri,
            table: table.clone(),
            column,
            data_type,
            rows: None,
            comment,
            title: own.title,
            description: own.description,
            sensitivity,
            decided: own.sensitivity.is_some(),
            state,
            suggestion: (!known).then_some(m),
        }
    }
}

impl App {
    /// The short forms the organisation explained, of the current revision.
    pub fn glossary(&self) -> Arc<Glossary> {
        let head = self.ks.head();
        if let Some((_, g)) = self.words.read().as_ref().filter(|(at, _)| *at == head) {
            return g.clone();
        }
        let v = self.ks.read();
        let g = Arc::new(Glossary::new(glossary::entries(v.store, &self.ks.iris)));
        *self.words.write() = Some((v.head, g.clone()));
        g
    }

    /// What people wrote about tables and columns, in the current revision.
    pub(crate) fn own_names(&self) -> Arc<Names> {
        let head = self.ks.head();
        if let Some((_, n)) = self.own_names.read().as_ref().filter(|(at, _)| *at == head) {
            return n.clone();
        }
        let v = self.ks.read();
        let n = Arc::new(documentation::all(v.store, &self.ks.iris));
        *self.own_names.write() = Some((v.head, n.clone()));
        n
    }

    /// Adds the decisions of people about how sensitive columns are, and with `words` what they
    /// wrote in the place of what the source says.
    pub fn annotate(&self, meta: &mut SourceMeta, words: bool) {
        let (own, facts) = (self.own_names(), self.facts());
        let facts = facts.get(&meta.id);
        if own.is_empty() && facts.is_none() {
            return;
        }
        let iris = &self.ks.iris;
        let text = |o: &Own, comment: &mut Option<String>| {
            let about = if said(&o.description) { Some(o.description.clone()) } else { comment.take() };
            *comment = match (said(&o.title), about) {
                (true, Some(a)) => Some(format!("{}. {a}", o.title)),
                (true, None) => Some(o.title.clone()),
                (false, a) => a,
            };
        };
        for t in &mut meta.tables {
            if let Some(o) = own.get(iris.table(&t.table).as_str()).filter(|_| words) {
                text(o, &mut t.comment);
            }
            for c in &mut t.columns {
                let iri = iris.column(&invariant_core::vocab::ColumnRef::new(t.table.clone(), &c.name));
                let Some(o) = own.get(iri.as_str()) else {
                    continue;
                };
                if let Some(s) = &o.sensitivity {
                    c.decide(s);
                }
                if words {
                    text(o, &mut c.comment);
                }
            }
        }
    }

    /// Every table and column in use with what is known and suggested, by source and table.
    pub fn documentation(&self) -> Arc<Documentation> {
        let head = (self.ks.head(), self.review.relationships_changed());
        if let Some((_, d)) = self.documentation.read().as_ref().filter(|(at, _)| *at == head) {
            return d.clone();
        }
        let (glossary, own, iris) = (self.glossary(), self.own_names(), &self.ks.iris);
        let (mut rows, mut open) = (vec![], Readable::default());
        let (facts, mut tables) = (self.facts(), vec![]);
        for mut meta in self.selected_as_told() {
            meta.tables.sort_by_cached_key(|t| t.table.sql_name());
            for t in &meta.tables {
                let table = Arc::new(t.table.clone());
                let iri = iris.table(&t.table).into_string();
                let mut row = Row::new(iri.clone(), &table, None, t.kind.clone(), t.comment.as_ref(), own.get(&iri), Sensitivity::Internal, glossary.table(t));
                row.rows = t.row_estimate;
                rows.push(row);
                for (c, m) in t.columns.iter().zip(glossary.columns(t)) {
                    let iri = iris.column(&t.column_ref(&c.name)).into_string();
                    let own = own.get(&iri);
                    let sensitivity = own.and_then(|o| o.sensitivity.clone()).unwrap_or_else(|| classify_sensitivity(c));
                    if Sees::Open.may_read(&sensitivity) { &mut open.open } else { &mut open.closed }.insert(t.column_ref(&c.name));
                    rows.push(Row::new(iri, &table, Some(c.name.clone()), c.data_type.clone(), c.comment.as_ref(), own, sensitivity, m));
                }
            }
            tables.extend(meta.tables);
        }
        self.recover(&mut rows, &glossary, &tables);
        let d = Arc::new(Documentation { rows, open: Arc::new(open) });
        if (self.ks.head(), self.review.relationships_changed()) == head && Arc::ptr_eq(&facts, &self.facts()) {
            *self.documentation.write() = Some((head, d.clone()));
        }
        d
    }

    /// The engine for a query of somebody who may not read everything.
    pub fn engine_for(&self, sees: Sees) -> HybridEngine {
        match sees {
            Sees::Open => self.engine.limited(self.documentation().open.clone()),
            Sees::All => self.engine.clone(),
        }
    }

    /// The columns somebody may not read: their IRIs and names.
    pub(crate) fn closed_to(&self, sees: Sees) -> HashMap<String, String> {
        if sees == Sees::All {
            return HashMap::new();
        }
        self.documentation().rows.iter().filter(|r| !sees.may_read(&r.sensitivity)).map(|r| (r.iri.clone(), r.name())).collect()
    }

    /// The first of these changes that would open a column to somebody who may not read it.
    pub fn opens(&self, changes: &[Change], sees: Sees) -> Option<String> {
        let wanted: HashSet<&str> = changes.iter().filter(|c| c.sensitivity.is_some()).map(|c| c.iri.as_str()).collect();
        if sees == Sees::All || wanted.is_empty() {
            return None;
        }
        let d = self.documentation();
        d.rows.iter().find(|r| wanted.contains(r.iri.as_str()) && !sees.may_read(&r.sensitivity)).map(|r| format!("{}.{}", r.table.sql_name(), r.column.clone().unwrap_or_default()))
    }

    /// The rows a filter asks for, and how many there are of each kind before `show`.
    pub fn descriptions(&self, f: &Filter) -> Result<(Vec<Row>, usize, Ready)> {
        let d = self.documentation();
        let table = f.table.as_deref().map(|t| table_ref_from_iri(&self.ks.iris, t).ok_or_else(|| anyhow!("no such table"))).transpose()?;
        let q = f.q.trim().to_lowercase();
        let short = f.short.as_ref().map(|s| s.to_uppercase());
        let (mut ready, mut total, mut out) = (Ready::default(), 0, vec![]);
        let limit = f.limit.unwrap_or(PAGE).min(PAGE * 5);
        for r in &d.rows {
            if f.source.as_ref().is_some_and(|s| *s != r.table.source) || table.as_ref().is_some_and(|t| *t != *r.table) {
                continue;
            }
            if short.as_ref().is_some_and(|s| !r.suggestion.as_ref().is_some_and(|m| m.unknown.contains(s))) {
                continue;
            }
            let has = |t: &str| t.to_lowercase().contains(&q);
            if !q.is_empty() && !has(&r.name()) && !has(&r.title) && !has(&r.description) && !has(&r.comment) && !r.suggestion.as_ref().is_some_and(|m| has(&m.name)) {
                continue;
            }
            ready.add(r);
            let shown = match f.show.as_str() {
                "clear" => r.state == State::Clear,
                "suggested" => r.state == State::Suggested,
                "unclear" => r.state == State::Unclear,
                "protected" => r.sensitivity.protected(),
                _ => true,
            };
            if shown {
                if total >= f.offset && out.len() < limit {
                    out.push(r.clone());
                }
                total += 1;
            }
        }
        Ok((out, total, ready))
    }

    /// How far each source and each of its tables is.
    pub fn readiness(&self) -> BTreeMap<String, (Ready, BTreeMap<String, Ready>)> {
        let mut out: BTreeMap<String, (Ready, BTreeMap<String, Ready>)> = BTreeMap::new();
        for r in &self.documentation().rows {
            let s = out.entry(r.table.source.clone()).or_default();
            s.0.add(r);
            s.1.entry(self.ks.iris.table(&r.table).into_string()).or_default().add(r);
        }
        let connected: HashSet<TableRef> = self.relations().into_iter().filter(|r| r.from.table != r.to.table).flat_map(|r| [r.from.table, r.to.table]).collect();
        for t in connected {
            if let Some(s) = out.get_mut(&t.source)
                && let Some(own) = s.1.get_mut(self.ks.iris.table(&t).as_str())
            {
                own.connected = 1;
                s.0.connected += 1;
            }
        }
        out
    }

    /// The short forms nobody explained, those with the most uses first.
    pub fn unknown_words(&self, source: Option<&str>) -> Vec<Unknown> {
        let mut out: HashMap<String, Unknown> = HashMap::new();
        for r in self.documentation().rows.iter().filter(|r| r.state == State::Unclear && source.is_none_or(|s| s == r.table.source)) {
            for short in r.suggestion.iter().flat_map(|m| &m.unknown) {
                let u = out.entry(short.clone()).or_insert_with(|| Unknown { short: short.clone(), uses: 0, examples: vec![] });
                u.uses += 1;
                if u.examples.len() < 3 {
                    u.examples.push(r.column.as_ref().map_or(r.table.table.clone(), |c| format!("{}.{c}", r.table.table)));
                }
            }
        }
        let mut out: Vec<Unknown> = out.into_values().collect();
        out.sort_by(|a, b| b.uses.cmp(&a.uses).then(a.short.cmp(&b.short)));
        out
    }

    /// The clear suggestions of a source, a table or all, as changes.
    pub fn suggested(&self, source: Option<&str>, table: Option<&str>) -> Result<Vec<Change>> {
        let table = table.map(|t| table_ref_from_iri(&self.ks.iris, t).ok_or_else(|| anyhow!("no such table"))).transpose()?;
        Ok(self
            .documentation()
            .rows
            .iter()
            .filter(|r| r.state == State::Suggested && source.is_none_or(|s| s == r.table.source) && table.as_ref().is_none_or(|t| *t == *r.table))
            .filter_map(|r| {
                r.suggestion.as_ref().map(|m| Change { iri: r.iri.clone(), title: Some(m.name.clone()), description: said(&m.description).then(|| m.description.clone()), sensitivity: None })
            })
            .collect())
    }

    pub(crate) fn physical_domain(&self) -> impl Fn(&str) -> Option<String> {
        let mut known: HashMap<TableRef, (String, HashSet<String>)> = HashMap::new();
        for t in self.metas().into_iter().flat_map(|m| m.tables) {
            let columns = t.columns.iter().map(|c| c.name.clone()).collect();
            known.insert(t.table.clone(), (self.domain_of(&t.table), columns));
        }
        let iris = self.ks.iris.clone();
        move |iri| match column_ref_from_iri(&iris, iri) {
            Some(c) => known.get(&c.table).filter(|(_, columns)| columns.contains(&c.column)).map(|(d, _)| d.clone()),
            None => known.get(&table_ref_from_iri(&iris, iri)?).map(|(d, _)| d.clone()),
        }
    }

    pub(crate) fn names_changeset(&self, changes: &[Change]) -> Result<Changeset> {
        let domain = self.physical_domain();
        let mut cs = {
            let v = self.ks.read();
            documentation::changeset(v.store, &self.ks.iris, domain, changes)?
        };
        // The values of a column that is protected now do not stay in the graph.
        for c in changes.iter().filter(|c| c.sensitivity.as_deref().and_then(Sensitivity::parse).is_some_and(|s| s.protected())) {
            cs.removed.extend(self.entity_matching_quads(&c.iri));
        }
        if cs.is_empty() {
            bail!("nothing changed");
        }
        Ok(cs.normalized())
    }

    fn names_title(&self, changes: &[Change]) -> String {
        let name = |iri: &str| {
            column_ref_from_iri(&self.ks.iris, iri).map(|c| format!("{}.{}", c.table.table, c.column)).or_else(|| table_ref_from_iri(&self.ks.iris, iri).map(|t| t.table)).unwrap_or_default()
        };
        match changes {
            [one] => format!("Describe {}", name(&one.iri)),
            all => format!("Describe {} tables and columns", all.len()),
        }
    }

    /// Writes names, descriptions and sensitivity as one revision, for somebody who saw exactly
    /// these and agreed to them. What is typed waits in Review instead: [`App::propose_names`].
    pub async fn write_names(&self, changes: &[Change], who: &str) -> Result<u64> {
        // Who may read a column is protection and no definition.
        let words = changes.iter().filter(|c| c.title.is_some() || c.description.is_some());
        let domains: BTreeSet<String> = words.filter_map(|c| self.physical_domain()(&c.iri)).collect();
        self.may_change_in(domains.iter().map(String::as_str))?;
        let _pipeline = self.pipeline.lock().await;
        let head = self.ks.head();
        let cs = self.names_changeset(changes)?;
        let number = self.publish_words(cs, who, &self.names_title(changes), head)?;
        self.protect(changes)?;
        Ok(number)
    }

    /// The source layer says how sensitive each column is, so it follows the decision.
    pub(crate) fn protect(&self, changes: &[Change]) -> Result<()> {
        let sources: BTreeSet<String> = changes.iter().filter(|c| c.sensitivity.is_some()).filter_map(|c| column_ref_from_iri(&self.ks.iris, &c.iri)).map(|c| c.table.source).collect();
        for s in sources {
            self.publish_structure(&s, false)?;
        }
        Ok(())
    }

    fn publish_words(&self, cs: Changeset, who: &str, message: &str, head: u64) -> Result<u64> {
        let rev = self.publish_semantic(cs, RevisionKind::Publish, who, message, vec![], Some(head))?;
        self.resolver.rebuild(&self.ks);
        self.log("revision", format!("Revision {}: {message}", rev.number));
        self.emit("published");
        Ok(rev.number)
    }

    /// Puts names, descriptions and sensitivity into Review.
    pub fn propose_names(&self, changes: &[Change], who: &str) -> Result<Proposal> {
        let cs = self.names_changeset(changes)?;
        let evidence = changes
            .iter()
            .take(20)
            .map(|c| Evidence {
                label: self.names_title(std::slice::from_ref(c)).trim_start_matches("Describe ").into(),
                detail: [&c.title, &c.description, &c.sensitivity].into_iter().flatten().filter(|t| said(t)).cloned().collect::<Vec<_>>().join(". "),
                weight: 0.0,
            })
            .collect();
        let domain = changes.first().and_then(|c| self.physical_domain()(&c.iri)).unwrap_or_else(|| "shared".into());
        let subject = changes.first().map(|c| c.iri.clone()).unwrap_or_default();
        let mut p = Proposal::new(ProposalKind::Names, format!("names:{}", uuid::Uuid::now_v7()), &domain, self.names_title(changes), subject, String::new(), 1.0, evidence, &cs);
        p.proposed_by = who.into();
        p.payload = serde_json::json!({"changes": changes});
        self.submit_one(p, "Names proposed")
    }

    pub(crate) fn glossary_changeset(&self, entries: &[Entry]) -> Result<(Changeset, String)> {
        if let Some(s) = entries.iter().filter_map(|e| e.source.as_ref()).find(|s| said(s) && !self.configs.read().iter().any(|c| c.id == **s)) {
            bail!("there is no source {s}");
        }
        let cs = {
            let v = self.ks.read();
            glossary::changeset(v.store, &self.ks.iris, entries)?
        };
        if cs.is_empty() {
            bail!("nothing changed");
        }
        Ok((
            cs,
            match entries {
                [one] if said(&one.name) => format!("Explain {}: {}", one.short.trim(), one.name.trim()),
                [one] => format!("Remove {} from the glossary", one.short.trim()),
                all => format!("Explain {} abbreviations", all.len()),
            },
        ))
    }

    pub fn propose_glossary(&self, entries: &[Entry], who: &str) -> Result<Proposal> {
        let (cs, message) = self.glossary_changeset(entries)?;
        let evidence = entries
            .iter()
            .take(20)
            .map(|e| Evidence { label: e.short.clone(), detail: [&e.name, &e.description].into_iter().filter(|t| said(t)).cloned().collect::<Vec<_>>().join(". "), weight: 0.0 })
            .collect();
        let mut p = Proposal::new(ProposalKind::Names, format!("glossary:{}", uuid::Uuid::now_v7()), "shared", message, String::new(), String::new(), 1.0, evidence, &cs);
        p.proposed_by = who.into();
        p.payload = serde_json::json!({"entries": entries});
        self.submit_one(p, "Glossary proposed")
    }

    /// All of a source, or of all sources, to be edited in a spreadsheet and read again.
    pub fn names_csv(&self, f: &Filter) -> Result<Vec<u8>> {
        let (mut rows, mut offset) = (vec![], 0);
        loop {
            let (more, total, _) = self.descriptions(&Filter { offset, limit: Some(usize::MAX), ..f.clone() })?;
            offset += more.len();
            let done = more.is_empty() || offset >= total;
            rows.extend(more);
            if done {
                break;
            }
        }
        // Excel reads umlauts only right when the file starts with this mark.
        let mut w = csv::Writer::from_writer(b"\xef\xbb\xbf".to_vec());
        w.write_record(["table", "column", "type", "source_comment", "name", "description", "sensitivity", "suggested_name"])?;
        for r in rows {
            let suggestion = r.suggestion.as_ref().map(|m| m.name.clone()).unwrap_or_default();
            let sensitivity = if r.column.is_some() { r.sensitivity.slug() } else { "" };
            let cells = [r.table.sql_name(), r.column.unwrap_or_default(), r.data_type, r.comment, r.title, r.description, sensitivity.to_string(), suggestion];
            w.write_record(cells.map(|c| guarded(&c)))?;
        }
        Ok(w.into_inner()?)
    }

    /// Reads such a file. An empty cell changes nothing, so that a list with a few columns filled
    /// in cannot remove the rest.
    pub fn read_names(&self, file: &[u8]) -> Result<Import> {
        let text = invariant_query::uploads::decode(file)?;
        let file = text.as_bytes();
        let first = file.split(|b| *b == b'\n').next().unwrap_or_default();
        // A German spreadsheet separates with semicolons.
        let delimiter = b";\t,".iter().copied().max_by_key(|d| (first.iter().filter(|b| *b == d).count(), *d == b',')).unwrap_or(b',');
        let mut r = csv::ReaderBuilder::new().delimiter(delimiter).flexible(true).from_reader(file);
        let head: Vec<String> = r.headers()?.iter().map(|h| h.trim().to_lowercase()).collect();
        let at = |names: &[&str]| head.iter().position(|h| names.contains(&h.as_str()));
        let Some(table) = at(&["table", "tabelle"]) else { bail!("the file needs a column called table; the others are column, name, description and sensitivity") };
        let (column, name, description, sensitivity) = (at(&["column", "spalte", "field", "feld"]), at(&["name", "title", "bezeichnung"]), at(&["description", "beschreibung"]), at(&["sensitivity"]));
        if name.is_none() && description.is_none() && sensitivity.is_none() {
            bail!("the file has none of the columns name, description and sensitivity");
        }
        let d = self.documentation();
        // By the full name, and by the last parts of it where that is clear.
        let mut known: HashMap<(String, String), Option<&Row>> = HashMap::new();
        for r in &d.rows {
            let column = r.column.clone().unwrap_or_default().to_lowercase();
            for t in BTreeSet::from([r.table.sql_name(), format!("{}.{}", r.table.schema, r.table.table), format!("{}.{}", r.table.source, r.table.table), r.table.table.clone()]) {
                known.entry((t.to_lowercase(), column.clone())).and_modify(|x| *x = None).or_insert(Some(r));
            }
        }
        let mut out = Import::default();
        for line in r.records() {
            let line = line?;
            let cell = |i: Option<usize>| i.and_then(|i| line.get(i)).map(|c| unguarded(c.trim())).filter(|c| !c.is_empty());
            let Some(t) = cell(Some(table)) else { continue };
            let c = cell(column).unwrap_or_default();
            let Some(Some(row)) = known.get(&(t.to_lowercase(), c.to_lowercase())) else {
                if out.unknown.len() < 1000 {
                    out.unknown.push(if c.is_empty() { t } else { format!("{t}.{c}") });
                }
                continue;
            };
            let sensitivity = cell(sensitivity).map(|s| s.to_lowercase()).filter(|_| row.column.is_some());
            if let Some(s) = sensitivity.as_ref().filter(|s| Sensitivity::parse(s).is_none()) {
                bail!("line {}: {s} is none of public, internal, secret", line.position().map_or(0, |p| p.line()));
            }
            let change = Change {
                iri: row.iri.clone(),
                title: cell(name).filter(|n| *n != row.title),
                description: cell(description).filter(|n| *n != row.description),
                sensitivity: sensitivity.filter(|s| *s != row.sensitivity.slug()),
            };
            if change.title.is_none() && change.description.is_none() && change.sensitivity.is_none() { out.same += 1 } else { out.changes.push(change) }
        }
        Ok(out)
    }
}

/// A spreadsheet runs a cell that starts like this as a formula.
fn guarded(c: &str) -> String {
    if c.starts_with(['=', '+', '-', '@', '\t']) { format!("'{c}") } else { c.into() }
}

fn unguarded(c: &str) -> String {
    match c.strip_prefix('\'') {
        Some(rest) if rest.starts_with(['=', '+', '-', '@']) => rest.into(),
        _ => c.into(),
    }
}
