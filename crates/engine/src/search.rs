//! One local full-text index over concept pages, entities, tables, views and documents.
//! Built from the published revision, rebuilt when it changes. Never uses a model.

use crate::app::App;
use crate::ask::table_sql;
use crate::find::{self, Name, Tier};
use anyhow::{Result, anyhow};
use invariant_core::vocab::{Layer, csvw, dct, rdf, rdfs, rr, skos};
use invariant_semantic::oxigraph::model::{NamedNode, NamedOrBlankNode, Term};
use invariant_semantic::pages;
use invariant_semantic::rules::label_of;
use invariant_semantic::semantics::table_ref_from_iri;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tantivy::collector::TopDocs;
use tantivy::query::{AllQuery, BooleanQuery, BoostQuery, FuzzyTermQuery, Occur, Query, QueryParser, TermQuery};
use tantivy::schema::{Field, IndexRecordOption, STORED, STRING, Schema, TEXT, Value as _};
use tantivy::snippet::SnippetGenerator;
use tantivy::{DocAddress, Index, IndexReader, TantivyDocument, Term as SearchTerm, doc};

#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    pub kind: String,
    pub iri: String,
    pub title: String,
    pub snippet: String,
}

/// One thing of the published knowledge, as a result shows it.
#[derive(Debug, Default)]
pub struct Entry {
    pub iri: String,
    /// `page`, `table`, `view`, `entity` or `document`.
    pub kind: &'static str,
    pub metric: bool,
    pub title: String,
    /// Its home, where it has one, then the others that include it.
    pub domains: Vec<String>,
    /// `published`, `certified` or `deprecated`, for concepts and metrics.
    pub status: Option<String>,
    pub summary: String,
    /// There is data or a calculation behind it that a query can read.
    pub queryable: bool,
    /// How a query names it: the table or view, or `METRIC(name)`.
    pub in_query: Option<String>,
    /// The title first.
    names: Vec<Name>,
}

/// A thing that fits what was asked for, and how.
pub struct Found<'a> {
    pub entry: &'a Entry,
    pub tier: Tier,
    /// The other name that fitted, where it was not the title.
    pub by: Option<&'a str>,
    /// Where the words stand, for a match in the text.
    pub snippet: Option<String>,
    at: Option<DocAddress>,
    far: usize,
}

pub struct SearchIndex {
    entries: Vec<Entry>,
    by_iri: HashMap<String, usize>,
    index: Index,
    reader: IndexReader,
    kind: Field,
    domain: Field,
    name: Field,
    iri: Field,
    title: Field,
    body: Field,
}

#[derive(Default)]
struct Item {
    /// Its home and the others that include it.
    domains: Vec<String>,
    metric: bool,
    aliases: Vec<String>,
    kind: &'static str,
    iri: String,
    title: String,
    body: String,
    status: Option<String>,
    summary: String,
    queryable: bool,
    in_query: Option<String>,
}

/// The first sentence, at most 160 characters.
fn summary(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or_default();
    let first = line.split_once(". ").map_or(line, |(a, _)| a).trim_end_matches('.');
    match first.char_indices().nth(160) {
        Some((end, _)) => format!("{}…", first[..end].trim_end()),
        None => first.to_string(),
    }
}

fn items(app: &App) -> Vec<Item> {
    let mut out = vec![];
    let mut included = app.included();
    for p in app.pages() {
        let held = p.held_in.iter().map(|h| h.label.as_str()).collect::<Vec<_>>().join(" ");
        let mut aliases = p.synonyms;
        if let Some(m) = &p.metric {
            aliases.push(m.name.clone());
        }
        let domains = std::iter::once(p.domain).chain(included.remove(&p.iri).unwrap_or_default()).collect();
        let queryable = p.metric.as_ref().map_or(!p.held_in.is_empty(), |m| m.broken.is_none());
        out.push(Item {
            kind: "page",
            iri: p.iri,
            title: p.title,
            domains,
            metric: p.metric.is_some(),
            status: Some(p.status),
            summary: summary(&p.definition),
            queryable,
            in_query: p.metric.map(|m| format!("METRIC({})", m.name)),
            body: format!("{} {} {} {held}", aliases.join(" "), p.definition, p.markdown),
            aliases,
        });
    }
    let docs = app.documents();
    for d in &docs {
        let text = app.document_text(&d.id).unwrap_or_default();
        let v = app.ks.read();
        let page = pages::asset_page(v.store, &app.ks.iris, &d.iri);
        out.push(Item {
            kind: "document",
            iri: d.iri.clone(),
            title: d.title.clone(),
            summary: summary(&page.description),
            body: format!("{} {} {text}", page.description, page.markdown),
            ..Default::default()
        });
    }
    // What the columns mean, also where nobody has confirmed it: whoever looks for a cost center
    // finds KOSTL.
    let documentation = app.documentation();
    let mut meanings: std::collections::HashMap<String, Vec<&str>> = std::collections::HashMap::new();
    for r in &documentation.rows {
        let e = meanings.entry(app.ks.iris.table(&r.table).into_string()).or_default();
        e.extend([r.title.as_str(), r.description.as_str(), r.comment.as_str()].into_iter().filter(|t| !t.is_empty()));
        e.extend(r.suggestion.iter().map(|m| m.name.as_str()).filter(|n| !n.is_empty()));
    }
    let table_domains: HashMap<String, String> = app.table_domains().into_iter().map(|t| (t.iri, t.domain)).collect();
    let v = app.ks.read();
    let iris = &app.ks.iris;
    let one = |s: &NamedNode, p| {
        v.store.quads_for_pattern(Some(s.as_ref().into()), Some(p), None, None).flatten().find_map(|q| if let Term::Literal(l) = q.object { Some(l.value().to_string()) } else { None })
    };
    // Tables and views, with their column names and pages.
    for (class, members) in [(csvw::TABLE, dct::IS_PART_OF), (rr::R2RML_VIEW, dct::IS_PART_OF)] {
        for q in v.store.quads_for_pattern(None, Some(rdf::TYPE), Some(class.into()), None).flatten() {
            let NamedOrBlankNode::NamedNode(t) = q.subject else { continue };
            let columns: Vec<String> = v
                .store
                .quads_for_pattern(None, Some(members), Some(t.as_ref().into()), None)
                .flatten()
                .filter_map(|q| if let NamedOrBlankNode::NamedNode(c) = q.subject { one(&c, rdfs::LABEL) } else { None })
                .collect();
            let page = pages::asset_page(v.store, iris, t.as_str());
            let comment = one(&t, dct::DESCRIPTION).unwrap_or_default();
            let title = pages::asset_label(v.store, iris, t.as_str());
            let meaning = meanings.get(t.as_str()).map(|m| m.join(" ")).unwrap_or_default();
            let aliases = one(&t, dct::IDENTIFIER).map(|name| vec![format!("views.{name}")]).unwrap_or_default();
            out.push(Item {
                kind: if class == rr::R2RML_VIEW { "view" } else { "table" },
                iri: t.as_str().to_string(),
                title,
                domains: table_domains.get(t.as_str()).cloned().into_iter().collect(),
                summary: match summary(if comment.is_empty() { &page.description } else { &comment }) {
                    s if s.is_empty() => format!("Columns: {}", summary(&columns.join(", "))),
                    s => s,
                },
                queryable: true,
                in_query: if class == rr::R2RML_VIEW { one(&t, dct::IDENTIFIER).map(|n| format!("views.{n}")) } else { table_ref_from_iri(iris, t.as_str()).map(|t| table_sql(&t)) },
                body: format!("{comment} {meaning} {} {} {} {}", aliases.join(" "), columns.join(" "), page.description, page.markdown),
                aliases,
                ..Default::default()
            });
        }
    }
    // Entities: values of code lists and entity sets.
    let glossary = iris.concept_scheme();
    let mut seen = HashSet::new();
    let mut schemes: HashMap<String, String> = HashMap::new();
    for q in v.store.quads_for_pattern(None, Some(skos::IN_SCHEME), None, None).flatten() {
        let (NamedOrBlankNode::NamedNode(e), Term::NamedNode(scheme)) = (q.subject, q.object) else { continue };
        if scheme == glossary || !matches!(&q.graph_name, invariant_semantic::oxigraph::model::GraphName::NamedNode(g) if g.as_str().contains(&format!("graph/{}/", Layer::Entities.slug()))) {
            continue;
        }
        // An entry of several dictionaries is one thing.
        if !seen.insert(e.as_str().to_string()) {
            continue;
        }
        let mut labels = vec![];
        for p in [skos::PREF_LABEL, skos::ALT_LABEL, skos::NOTATION] {
            labels.extend(
                v.store.quads_for_pattern(Some(e.as_ref().into()), Some(p), None, None).flatten().filter_map(|q| if let Term::Literal(l) = q.object { Some(l.value().to_string()) } else { None }),
            );
        }
        // Prefer the English or untagged preferred label over whichever was stored first.
        let english = v.store.quads_for_pattern(Some(e.as_ref().into()), Some(skos::PREF_LABEL), None, None).flatten().find_map(|q| match q.object {
            Term::Literal(l) if matches!(l.language(), None | Some("en")) => Some(l.value().to_string()),
            _ => None,
        });
        let title = english.or_else(|| labels.first().cloned()).unwrap_or_else(|| e.as_str().to_string());
        let what = match one(&e, dct::DESCRIPTION).or_else(|| one(&e, skos::DEFINITION)) {
            Some(text) => summary(&text),
            None => schemes.entry(scheme.as_str().to_string()).or_insert_with(|| format!("Entry of {}", label_of(v.store, scheme.as_str()))).clone(),
        };
        out.push(Item { kind: "entity", iri: e.into_string(), title, summary: what, queryable: true, body: labels.join(" "), aliases: labels, ..Default::default() });
    }
    out
}

impl SearchIndex {
    pub fn build(app: &App) -> Result<SearchIndex> {
        let mut schema = Schema::builder();
        let kind = schema.add_text_field("kind", STRING | STORED);
        let domain = schema.add_text_field("domain", STRING);
        let name = schema.add_text_field("name", STRING);
        let iri = schema.add_text_field("iri", STRING | STORED);
        let title = schema.add_text_field("title", TEXT | STORED);
        let body = schema.add_text_field("body", TEXT | STORED);
        let index = Index::create_in_ram(schema.build());
        let mut w = index.writer_with_num_threads(1, 30_000_000)?;
        let mut entries = vec![];
        let mut by_iri = HashMap::new();
        for it in items(app) {
            let mut document = doc!(kind => it.kind, iri => it.iri.as_str(), title => it.title.as_str(), body => it.body);
            for label in std::iter::once(&it.title).chain(&it.aliases) {
                document.add_text(name, label.trim().to_lowercase());
            }
            if it.metric {
                document.add_text(kind, "metric");
            }
            for d in &it.domains {
                document.add_text(domain, d);
            }
            w.add_document(document)?;
            let mut names = vec![Name::new(&it.title)];
            names.extend(it.aliases.iter().filter(|a| **a != it.title).map(|a| Name::new(a)));
            by_iri.insert(it.iri.clone(), entries.len());
            entries.push(Entry {
                iri: it.iri,
                kind: it.kind,
                metric: it.metric,
                title: it.title,
                domains: it.domains,
                status: it.status,
                summary: it.summary,
                queryable: it.queryable,
                in_query: it.in_query,
                names,
            });
        }
        w.commit()?;
        let reader = index.reader()?;
        Ok(SearchIndex { entries, by_iri, index, reader, kind, domain, name, iri, title, body })
    }

    pub fn search(&self, q: &str, limit: usize) -> Result<Vec<Hit>> {
        let q = q.trim();
        if q.is_empty() {
            return Ok(vec![]);
        }
        self.browse(q, None, None, 0, limit)
    }

    /// Everything that fits `q`, the best first; all of it without `q`. Names are compared word
    /// by word, so that spellings and typos are found and told apart from the name itself.
    /// Text matches get their snippet only where they are `shown`, which costs the most.
    pub fn find(&self, q: &str, kind: Option<&str>, domain: Option<&str>, shown: std::ops::Range<usize>) -> Result<Vec<Found<'_>>> {
        let wanted = |e: &Entry| kind.is_none_or(|k| e.kind == k || (k == "metric" && e.metric)) && domain.is_none_or(|d| e.domains.iter().any(|x| x.eq_ignore_ascii_case(d)));
        let asked = Name::new(q);
        let browsing = q.trim().is_empty();
        let mut out: Vec<Found> = vec![];
        for e in self.entries.iter().filter(|e| wanted(e)) {
            if browsing {
                out.push(Found { entry: e, tier: Tier::Exact, by: None, snippet: None, at: None, far: 0 });
                continue;
            }
            let best = e.names.iter().enumerate().filter_map(|(i, n)| find::fit(&asked, n, i == 0).map(|(tier, far)| (tier, far, i))).min();
            if let Some((tier, far, i)) = best {
                out.push(Found { entry: e, tier, by: (i > 0).then(|| e.names[i].raw.as_str()), snippet: None, at: None, far });
            }
        }
        // Where the thing itself is there, what shares only some words with it is noise.
        if out.iter().any(|f| f.tier <= Tier::Spelling) {
            out.retain(|f| f.tier != Tier::Partial);
        }
        // Then what says all of the words somewhere in its text.
        let words = asked.text_words().join(" ");
        if !words.is_empty() {
            let mut parser = QueryParser::for_index(&self.index, vec![self.title, self.body]);
            parser.set_conjunction_by_default();
            parser.set_field_boost(self.title, 3.0);
            let query = parser.parse_query_lenient(&words.to_lowercase()).0;
            let named: HashSet<&str> = out.iter().map(|f| f.entry.iri.as_str()).collect();
            let searcher = self.reader.searcher();
            let mut text = vec![];
            for (_, at) in searcher.search(&query, &TopDocs::with_limit(self.entries.len().max(1)).order_by_score())? {
                let document: TantivyDocument = searcher.doc(at)?;
                let iri = document.get_first(self.iri).and_then(|v| v.as_str()).unwrap_or_default();
                let Some(entry) = self.by_iri.get(iri).map(|&i| &self.entries[i]) else { continue };
                if !named.contains(iri) && wanted(entry) {
                    text.push(Found { entry, tier: Tier::Text, by: None, snippet: None, at: Some(at), far: text.len() });
                }
            }
            out.extend(text);
        }
        let order = |f: &Found| {
            let e = f.entry;
            let kind = match e.kind {
                "page" if e.metric => 0,
                "page" => 1,
                "table" => 2,
                "view" => 3,
                "entity" => 4,
                _ => 5,
            };
            let status = match e.status.as_deref() {
                Some("certified") => 0,
                Some("deprecated") => 2,
                _ => 1,
            };
            (f.tier, f.far, status, kind)
        };
        out.sort_by(|a, b| order(a).cmp(&order(b)).then_with(|| a.entry.title.cmp(&b.entry.title)).then_with(|| a.entry.iri.cmp(&b.entry.iri)));
        if !words.is_empty() {
            let searcher = self.reader.searcher();
            let query = QueryParser::for_index(&self.index, vec![self.body]).parse_query_lenient(&words.to_lowercase()).0;
            let snippets = SnippetGenerator::create(&searcher, &query, self.body)?;
            for f in out.iter_mut().take(shown.end).skip(shown.start) {
                if let Some(at) = f.at {
                    let text = snippets.snippet_from_doc(&searcher.doc::<TantivyDocument>(at)?).fragment().split_whitespace().collect::<Vec<_>>().join(" ");
                    f.snippet = (!text.is_empty()).then_some(text);
                }
            }
        }
        Ok(out)
    }

    fn exact(field: Field, value: &str) -> TermQuery {
        TermQuery::new(SearchTerm::from_field_text(field, value), IndexRecordOption::Basic)
    }

    /// Exact names and aliases only. A fuzzy hit must never decide which resource to describe.
    pub fn named(&self, name: &str, limit: usize) -> Result<Vec<Hit>> {
        self.hits(&Self::exact(self.name, &name.trim().to_lowercase()), 0, limit)
    }

    /// Apply filters before ranking and paging, so other kinds cannot crowd out a match.
    pub fn browse(&self, q: &str, kind: Option<&str>, domain: Option<&str>, offset: usize, limit: usize) -> Result<Vec<Hit>> {
        let terms: Box<dyn Query> = if q.trim().is_empty() { Box::new(AllQuery) } else { Box::new(self.full_text(q)) };
        let mut required = vec![(Occur::Must, terms)];
        for (field, value) in [(self.kind, kind), (self.domain, domain)] {
            if let Some(value) = value {
                required.push((Occur::Must, Box::new(Self::exact(field, value))));
            }
        }
        self.hits(&BooleanQuery::new(required), offset, limit)
    }

    fn full_text(&self, q: &str) -> BooleanQuery {
        let mut parser = QueryParser::for_index(&self.index, vec![self.title, self.body]);
        parser.set_field_boost(self.title, 3.0);
        let (parsed, _) = parser.parse_query_lenient(q);
        // Also match words that start like a query word, or are one typo away.
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![(Occur::Should, parsed)];
        for word in q.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2) {
            let term = SearchTerm::from_field_text(self.title, &word.to_lowercase());
            clauses.push((Occur::Should, Box::new(FuzzyTermQuery::new_prefix(term, 1, true))));
        }
        // The whole name counts most. It is also found when it has no word to search for.
        clauses.push((Occur::Should, Box::new(BoostQuery::new(Box::new(Self::exact(self.name, &q.trim().to_lowercase())), 100.0))));
        BooleanQuery::new(clauses)
    }

    fn hits(&self, query: &dyn Query, offset: usize, limit: usize) -> Result<Vec<Hit>> {
        let searcher = self.reader.searcher();
        if offset as u64 >= searcher.num_docs() || limit == 0 {
            return Ok(vec![]);
        }
        let top = searcher.search(query, &TopDocs::with_limit(limit).and_offset(offset).order_by_score())?;
        let snippets = SnippetGenerator::create(&searcher, query, self.body)?;
        let text = |d: &TantivyDocument, f: Field| d.get_first(f).and_then(|v| v.as_str()).unwrap_or("").to_string();
        top.into_iter()
            .map(|(_, addr)| {
                let d: TantivyDocument = searcher.doc(addr)?;
                let mut snippet = snippets.snippet_from_doc(&d).fragment().to_string();
                if snippet.is_empty() {
                    snippet = text(&d, self.body).chars().take(160).collect();
                }
                Ok(Hit { kind: text(&d, self.kind), iri: text(&d, self.iri), title: text(&d, self.title), snippet: snippet.split_whitespace().collect::<Vec<_>>().join(" ") })
            })
            .collect()
    }
}

impl App {
    pub fn search(&self, q: &str, limit: usize) -> Result<Vec<Hit>> {
        self.current_index()?.search(q, limit)
    }

    /// The index of the current revision, built when it is asked for the first time.
    pub fn current_index(&self) -> Result<Arc<SearchIndex>> {
        let head = self.ks.head();
        let known = |slot: &Option<(u64, Arc<SearchIndex>)>| slot.as_ref().filter(|(r, _)| *r == head).map(|(_, i)| i.clone());
        if let Some(index) = known(&self.search_index.read()) {
            return Ok(index);
        }
        // Held while building, so that several requests after a change build it once.
        let mut slot = self.search_index.write();
        if let Some(index) = known(&slot) {
            return Ok(index);
        }
        let built = Arc::new(SearchIndex::build(self).map_err(|e| anyhow!("search index: {e}"))?);
        *slot = Some((head, built.clone()));
        Ok(built)
    }
}
