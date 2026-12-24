//! Documents (files uploaded into the data layer) and entity sets (which columns hold
//! entities). Both are selections a person makes; rows stay at the source.

use crate::app::App;
use crate::things::{REPLACES, columns_of};
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, TableRef, dct, inv, rdf, skos};
use invariant_semantic::mapping;
use invariant_semantic::model::{ExtractionDecision, ValueSample, extraction_decision, may_be_chosen};
use invariant_semantic::oxigraph::model::{NamedNode, NamedOrBlankNode, Quad};
use invariant_semantic::pages::{self, DocumentInfo};
use invariant_semantic::review::{Evidence, Proposal, ProposalKind, Status};
use invariant_semantic::rules::{label_of, slugify};
use invariant_semantic::semantics::{self, ValueMeaning};
use invariant_semantic::store::{Changeset, RevisionKind};
use invariant_semantic::things;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

fn media_type(name: &str) -> Result<&'static str> {
    Ok(match name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "md" | "markdown" => "text/markdown",
        "txt" => "text/plain",
        "pdf" => "application/pdf",
        _ => bail!("{name}: Markdown, plain text and PDF files are supported"),
    })
}

/// PDF parsing runs on untrusted input: a parser panic is reported, not propagated.
async fn extract_text(media: &str, bytes: Vec<u8>) -> Result<String> {
    if media != "application/pdf" {
        return String::from_utf8(bytes).map_err(|_| anyhow!("the file is not valid UTF-8 text"));
    }
    tokio::task::spawn_blocking(move || {
        std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes)).map_err(|_| anyhow!("this PDF could not be read"))?.map_err(|e| anyhow!("this PDF could not be read: {e}"))
    })
    .await?
}

/// Which columns are asked for. Nothing set means all of them.
#[derive(schemars::JsonSchema, Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ColumnFilter {
    pub source: Option<String>,
    pub table: Option<String>,
    pub iri: Option<String>,
    /// Part of `source.schema.table.column`.
    pub q: String,
    /// Only columns that are read with a dictionary, or could be: suggested or waiting for review.
    pub matched: bool,
    /// Only columns for which a dictionary is suggested.
    pub suggested: bool,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ColumnInfo {
    pub iri: String,
    pub source: String,
    pub table: String,
    pub table_iri: String,
    pub column: String,
    pub data_type: String,
    /// Why values may or may not be collected from this column.
    pub decision: ExtractionDecision,
    pub scheme: Option<(String, String)>,
    pub state: Matching,
    /// The entity set behind the state: the published one, or the one proposed.
    pub set: Option<(String, String)>,
    /// The proposed set does not exist yet.
    pub new_set: bool,
    /// A proposal that puts one dictionary in the place of this column's.
    pub merge: Option<String>,
    pub pages: Vec<(String, String)>,
}

/// Where entity matching stands for one column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Matching {
    Off,
    /// Off, but discovery proposed it: a suggestion waits in Review.
    Suggested,
    /// Switched on; waits for review and publication.
    WaitingOn,
    On,
    /// Switched off; the removal waits for review and publication.
    WaitingOff,
    /// Values are never collected from this column.
    Blocked,
}

/// What flipping a column's switch did.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Switched {
    /// There is nothing to wait for. Otherwise the change is in Review.
    pub applied: bool,
}

/// One distinct value of a column and what it means there.
#[derive(Clone, Debug, Serialize)]
pub struct ValueInfo {
    pub value: String,
    pub rows: i64,
    /// The dictionary entry it denotes: IRI and name.
    pub entry: Option<(String, String)>,
    pub how: ValueSource,
}

/// Where the meaning of a value comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueSource {
    /// The column's dictionary has one entry of this name.
    Dictionary,
    /// Someone decided it for this column.
    Exception,
    /// Someone decided that it means nothing in this column.
    NoMeaning,
    /// Neither: it waits for a decision and is reported as unmatched.
    Open,
}

#[derive(Clone, Debug, Serialize)]
pub struct EntitySetInfo {
    pub iri: String,
    pub title: String,
    pub values: usize,
    pub columns: Vec<(String, String)>,
}

#[derive(Clone, Debug, Serialize)]
pub struct EntityInfo {
    pub iri: String,
    pub label: String,
    pub labels: Vec<(String, Option<String>)>,
    pub links: Vec<(String, String)>,
    /// Its codes (`skos:notation`).
    pub codes: Vec<String>,
    /// Raw values in source columns that denote this entity: (column label, value).
    pub mapped: Vec<(String, String)>,
}

#[derive(schemars::JsonSchema, Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetChoice {
    /// Use an existing code list or entity set.
    Existing(String),
    /// Create a new entity set, named like this, from the column's values.
    New(String),
}

impl App {
    fn doc_path(&self, id: &str, text: bool) -> Option<std::path::PathBuf> {
        self.data_dir().map(|d| d.join("documents").join(if text { format!("{id}.txt") } else { id.to_string() }))
    }

    pub fn documents(&self) -> Vec<DocumentInfo> {
        let v = self.ks.read();
        pages::documents(v.store, &self.ks.iris)
    }

    pub fn document(&self, id: &str) -> Option<DocumentInfo> {
        self.documents().into_iter().find(|d| d.id == id)
    }

    /// Stores an uploaded file, extracts its text and publishes its metadata.
    pub async fn upload_document(self: &Arc<Self>, name: &str, bytes: Vec<u8>, domain: &str, who: &str) -> Result<DocumentInfo> {
        let name = name.rsplit(['/', '\\']).next().unwrap_or("").trim().to_string();
        if name.is_empty() || name.len() > 200 {
            bail!("the file needs a name of at most 200 characters");
        }
        invariant_query::limits::check_upload(bytes.len())?;
        let media = media_type(&name)?;
        let fingerprint = hex::encode(Sha256::digest(&bytes));
        if let Some(d) = self.documents().into_iter().find(|d| d.fingerprint == fingerprint) {
            bail!("this file is already uploaded as \"{}\"", d.title);
        }
        let size = bytes.len() as u64;
        let id = uuid::Uuid::now_v7().to_string();
        let text = extract_text(media, bytes.clone()).await?;
        if let (Some(p), Some(t)) = (self.doc_path(&id, false), self.doc_path(&id, true)) {
            std::fs::create_dir_all(p.parent().unwrap())?;
            invariant_query::secret_file::write_private(&p, &bytes)?;
            std::fs::write(&t, &text)?;
        } else {
            self.memory_text.write().insert(id.clone(), text);
        }
        let doc = DocumentInfo {
            iri: self.ks.iris.document(&id).into_string(),
            id,
            title: name,
            media_type: media.into(),
            bytes: size,
            fingerprint,
            created: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            owner: who.to_string(),
            domain: if domain.trim().is_empty() { "shared".into() } else { slugify(domain) },
        };
        let cs = pages::document_changeset(&self.ks.iris, &doc);
        self.publish_semantic(cs, RevisionKind::Discovery, who, &format!("Uploaded {}", doc.title), vec![], None)?;
        self.log("document", format!("{who} uploaded {}", doc.title));
        self.emit("published");
        Ok(doc)
    }

    pub fn document_text(&self, id: &str) -> Result<String> {
        self.document(id).ok_or_else(|| anyhow!("no such document"))?;
        match self.doc_path(id, true) {
            Some(p) => Ok(std::fs::read_to_string(p)?),
            None => self.memory_text.read().get(id).cloned().ok_or_else(|| anyhow!("no text stored")),
        }
    }

    pub fn document_bytes(&self, id: &str) -> Result<(DocumentInfo, Vec<u8>)> {
        let d = self.document(id).ok_or_else(|| anyhow!("no such document"))?;
        let p = self.doc_path(id, false).ok_or_else(|| anyhow!("no file stored"))?;
        Ok((d, std::fs::read(p)?))
    }

    pub fn remove_document(&self, id: &str, who: &str) -> Result<()> {
        let d = self.document(id).ok_or_else(|| anyhow!("no such document"))?;
        let removed = {
            let v = self.ks.read();
            pages::document_quads(v.store, &self.ks.iris, id)
        };
        self.publish_semantic(Changeset { added: vec![], removed }, RevisionKind::Discovery, who, &format!("Removed document {}", d.title), vec![], None)?;
        for p in [self.doc_path(id, false), self.doc_path(id, true)].into_iter().flatten() {
            let _ = std::fs::remove_file(p);
        }
        self.memory_text.write().remove(id);
        self.log("document", format!("{who} removed {}", d.title));
        self.emit("published");
        Ok(())
    }

    pub(crate) fn scheme_of_column(&self, column: &str) -> Option<(String, String)> {
        let v = self.ks.read();
        let n = invariant_semantic::oxigraph::model::NamedNode::new(column).ok()?;
        let s = v.store.iri(n.as_str(), inv::USES_CODE_LIST)?;
        let label = label_of(v.store, &s);
        Some((s, label))
    }

    /// Column proposals that have not been published or rejected yet, by column.
    pub(crate) fn waiting_columns(&self) -> HashMap<String, Vec<Proposal>> {
        let mut out: HashMap<String, Vec<Proposal>> = HashMap::new();
        for p in self.review.list() {
            if matches!(p.kind, ProposalKind::CodeListBinding | ProposalKind::EntitySet | ProposalKind::Unbinding | ProposalKind::Entities) && matches!(p.status, Status::Pending | Status::Approved) {
                for c in columns_of(&p).into_iter().map(str::to_string).collect::<Vec<_>>() {
                    out.entry(c).or_default().push(p.clone());
                }
            }
        }
        out
    }

    /// Columns a person declined: discovery does not suggest them again.
    pub(crate) fn declined_columns(&self) -> HashSet<String> {
        self.review
            .list()
            .into_iter()
            .filter(|p| match p.kind {
                ProposalKind::CodeListBinding | ProposalKind::EntitySet => p.status == Status::Rejected,
                ProposalKind::Unbinding => p.status == Status::Published,
                ProposalKind::Entities => p.status == Status::Rejected && (p.key.starts_with("fits:") || p.key.starts_with("places:")),
                _ => false,
            })
            .flat_map(|p| columns_of(&p).into_iter().map(str::to_string).collect::<Vec<_>>())
            .collect()
    }

    /// Columns of the selected tables, with what each one is currently used for.
    pub fn columns(&self) -> Vec<ColumnInfo> {
        self.find_columns(&ColumnFilter::default()).0
    }

    /// The columns that match, up to the limit, and how many there are.
    pub fn find_columns(&self, want: &ColumnFilter) -> (Vec<ColumnInfo>, usize) {
        let (mut out, mut total) = (vec![], 0);
        let text = want.q.trim().to_lowercase();
        let (waiting, declined, keys) = (self.waiting_columns(), self.declined_columns(), self.keys());
        for m in self.metas().into_iter().filter(|m| want.source.as_ref().is_none_or(|s| *s == m.id)) {
            for t in &m.tables {
                let (table_iri, table) = (self.ks.iris.table(&t.table).into_string(), t.table.sql_name());
                if want.table.as_ref().is_some_and(|x| *x != table_iri) || want.iri.as_ref().is_some_and(|x| !x.starts_with(&table_iri)) {
                    continue;
                }
                let parts = things::things(t, &self.policy);
                for c in &t.columns {
                    if !text.is_empty() && !format!("{table}.{}", c.name).to_lowercase().contains(&text) {
                        continue;
                    }
                    let col = t.column_ref(&c.name);
                    let iri = self.ks.iris.column(&col).into_string();
                    if want.iri.as_ref().is_some_and(|x| *x != iri) {
                        continue;
                    }
                    let scheme = self.scheme_of_column(&iri);
                    // The code or the name of a thing, or a column that points at one.
                    let points_at = if scheme.is_none() { self.points_at(&keys, t, &c.name) } else { None };
                    let part = parts.iter().find(|x| x.key == c.name || x.name == c.name).filter(|_| scheme.is_none() && points_at.is_none());
                    let large = |x: &things::Thing| x.own && t.row_estimate.is_some_and(|n| n > self.policy.max_distinct);
                    let fits = !t.is_computed() && !declined.contains(&iri) && (points_at.is_some() || part.is_some_and(|x| !large(x)));
                    if want.matched && scheme.is_none() && !waiting.contains_key(&iri) && !fits {
                        continue;
                    }
                    let decision = extraction_decision(t, c, &self.policy);
                    let open = waiting.get(&iri).map(Vec::as_slice).unwrap_or_default();
                    let proposed = open.iter().find(|p| p.kind != ProposalKind::Unbinding);
                    let merge = proposed.filter(|p| scheme.is_some() && p.flags.iter().any(|f| f == REPLACES)).map(|p| p.id.clone());
                    let state = if scheme.is_some() {
                        if open.iter().any(|p| p.kind == ProposalKind::Unbinding) { Matching::WaitingOff } else { Matching::On }
                    } else {
                        match proposed {
                            Some(p) if p.status == Status::Pending && p.found() => Matching::Suggested,
                            Some(_) => Matching::WaitingOn,
                            None if fits => Matching::Suggested,
                            None if decision == ExtractionDecision::Extract || points_at.is_some() || part.is_some_and(|x| !large(x)) => Matching::Off,
                            None => Matching::Blocked,
                        }
                    };
                    if want.suggested && !matches!(state, Matching::Suggested) {
                        continue;
                    }
                    total += 1;
                    if want.limit.is_some_and(|n| out.len() >= n) {
                        continue;
                    }
                    let pages = {
                        let v = self.ks.read();
                        let n = invariant_semantic::oxigraph::model::NamedNode::new_unchecked(iri.clone());
                        v.store
                            .iris(n.as_str(), dct::SUBJECT)
                            .into_iter()
                            .map(|p| {
                                let l = label_of(v.store, &p);
                                (p, l)
                            })
                            .collect()
                    };
                    let (set, new_set) = match (&scheme, proposed) {
                        (Some(s), _) => (Some(s.clone()), false),
                        (None, Some(p)) => {
                            let title = p.payload["set_title"].as_str().map(str::to_string).unwrap_or_else(|| label_of(self.ks.read().store, &p.object));
                            (Some((p.object.clone(), title)), p.kind == ProposalKind::EntitySet)
                        }
                        (None, None) if fits => match (points_at, part) {
                            (Some(list), _) => (Some(list), false),
                            (_, Some(x)) => {
                                let other = if x.key == c.name { &x.name } else { &x.key };
                                match self.scheme_of_column(self.ks.iris.column(&t.column_ref(other)).as_str()) {
                                    Some(list) => (Some(list), false),
                                    None => {
                                        let title = self.thing_title(t, x);
                                        (Some((self.ks.iris.code_list(&slugify(&title)).into_string(), title)), true)
                                    }
                                }
                            }
                            _ => (None, false),
                        },
                        (None, None) => (None, false),
                    };
                    out.push(ColumnInfo {
                        scheme,
                        state,
                        set,
                        new_set,
                        merge,
                        table_iri: table_iri.clone(),
                        iri,
                        source: m.id.clone(),
                        table: table.clone(),
                        column: c.name.clone(),
                        data_type: c.data_type.clone(),
                        decision,
                        pages,
                    });
                }
            }
        }
        (out, total)
    }

    pub fn entity_sets(&self) -> Vec<EntitySetInfo> {
        let v = self.ks.read();
        let glossary = self.ks.iris.concept_scheme();
        semantics::scheme_titles(v.store)
            .into_iter()
            .filter(|(iri, _)| iri != glossary.as_str())
            .map(|(iri, title)| {
                let n = invariant_semantic::oxigraph::model::NamedNode::new_unchecked(iri.clone());
                let values = v.store.pointing(skos::IN_SCHEME, n.as_str()).count();
                let columns = v
                    .store
                    .subjects(inv::USES_CODE_LIST, n.as_str())
                    .into_iter()
                    .map(|c| {
                        let l = pages::asset_label(v.store, &self.ks.iris, &c);
                        (c, l)
                    })
                    .collect();
                EntitySetInfo { iri, title, values, columns }
            })
            .collect()
    }

    /// The members of one entity set, with their aliases, external links and source values.
    pub fn entity_set(&self, scheme: &str) -> Vec<EntityInfo> {
        self.entity_set_part(scheme, "", usize::MAX).0
    }

    /// The first entries of a list, or of those with this text in a name or code, and how many
    /// there are. A list can have a hundred thousand.
    pub fn entity_set_part(&self, scheme: &str, q: &str, limit: usize) -> (Vec<EntityInfo>, usize) {
        let idx = self.resolver.get();
        let v = self.ks.read();
        let q = q.trim().to_lowercase();
        let codes = |iri: &str| {
            let mut c: Vec<String> = v.store.objects(iri, skos::NOTATION).filter_map(invariant_core::graph::text_of).collect();
            c.sort();
            c.dedup();
            c
        };
        let has = |text: &str| text.to_lowercase().contains(&q);
        let mut found: Vec<(String, String)> = v
            .store
            .subjects(skos::IN_SCHEME, scheme)
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|iri| (idx.entity(&iri).map(|i| i.label.clone()).unwrap_or_else(|| label_of(v.store, &iri)), iri))
            .filter(|(label, iri)| q.is_empty() || has(label) || idx.entity(iri).is_some_and(|i| i.labels.iter().any(|l| has(&l.0))) || codes(iri).iter().any(|c| has(c)))
            .collect();
        found.sort();
        let total = found.len();
        found.truncate(limit);
        let out = found
            .into_iter()
            .map(|(label, iri)| {
                let info = idx.entity(&iri);
                let mut mapped: Vec<(String, String)> = v
                    .store
                    .subjects(inv::DENOTES, &iri)
                    .into_iter()
                    .filter_map(|fv| Some((v.store.iri(&fv, inv::FIELD).map(|f| pages::asset_label(v.store, &self.ks.iris, &f))?, v.store.text(&fv, inv::VALUE)?)))
                    .collect();
                mapped.sort();
                EntityInfo {
                    codes: codes(&iri),
                    label,
                    mapped,
                    labels: info.map(|i| i.labels.clone()).unwrap_or_default(),
                    links: info.map(|i| i.links.iter().map(|l| (l.target.clone(), l.relation.clone())).collect()).unwrap_or_default(),
                    iri,
                }
            })
            .collect();
        (out, total)
    }

    /// The switch behind "entity matching" for one column. What it changes waits in Review;
    /// switching back before somebody approved it withdraws it.
    pub async fn set_matching(self: &Arc<Self>, column: &str, on: bool, by: &str) -> Result<Switched> {
        self.read_column(column, on, false, by).await
    }

    /// With `things` somebody said that each value of the column is a thing, and not only a code.
    pub(crate) async fn read_column(self: &Arc<Self>, column: &str, on: bool, things: bool, by: &str) -> Result<Switched> {
        let done = Switched { applied: true };
        let waiting = Switched { applied: false };
        let mut open = self.waiting_columns().remove(column).unwrap_or_default();
        if let Some(p) = open.iter().find(|p| p.kind == ProposalKind::Entities) {
            if on {
                return Ok(waiting);
            }
            bail!("\"{}\" waits in Review and reads this column; decide about it there", p.title);
        }
        if self.scheme_of_column(column).is_some() {
            // One list in the place of this column's is another question than its switch.
            open.retain(|p| p.kind == ProposalKind::Unbinding);
        }
        let (removals, additions): (Vec<&Proposal>, Vec<&Proposal>) = open.iter().partition(|p| p.kind == ProposalKind::Unbinding);
        let mapped = self.scheme_of_column(column).is_some();
        let withdraw = if on { &removals } else { &additions };
        if !withdraw.is_empty() {
            for p in withdraw {
                self.decide(&p.id, false, by, Some("Withdrawn with the column's switch".into()), None)?;
            }
            return Ok(done);
        }
        match (on, mapped) {
            (true, true) | (false, false) => return Ok(done),
            (true, false) => match additions.first() {
                // Discovery already suggested it: the switch takes the suggestion over.
                Some(p) if p.status == Status::Pending && p.found() => {
                    self.review.update(&p.id, |p| {
                        p.evidence.push(Evidence { label: "Switched on by".into(), detail: by.to_string(), weight: 1.0 });
                        p.proposed_by = by.to_string();
                        Ok(())
                    })?;
                    self.emit("review");
                }
                Some(_) => {}
                None => {
                    let p = self.automatic_set_proposal(column, things, by).await?;
                    self.submit_column_proposal(p, "Value dictionary switched on")?;
                }
            },
            (false, true) => {
                if removals.is_empty() {
                    self.stop_reading(column, self.scheme_of_column(column), by)?;
                }
            }
        }
        Ok(waiting)
    }

    /// What every observed value of a column means, and why.
    pub fn column_values(&self, column: &str) -> Vec<ValueInfo> {
        let observed = self.observed_values(column);
        let v = self.ks.read();
        observed
            .into_iter()
            .map(|(iri, value, rows)| {
                let entry = v.store.iri(&iri, inv::DENOTES).map(|e| {
                    let l = label_of(v.store, &e);
                    (e, l)
                });
                let how = if v.store.iri(&iri, inv::EXCLUDED_FROM).is_some() {
                    ValueSource::NoMeaning
                } else if entry.is_none() {
                    ValueSource::Open
                } else if v.store.iri(&iri, inv::MATCHED_IN).is_some() {
                    ValueSource::Dictionary
                } else {
                    ValueSource::Exception
                };
                ValueInfo { value, rows, entry, how }
            })
            .collect()
    }

    /// Says what values mean in one column, against or beside its dictionary, for Review: all of
    /// them the same, as one change.
    pub fn set_value_meaning(self: &Arc<Self>, column: &str, values: &[String], meaning: ValueMeaning, by: &str) -> Result<Proposal> {
        let new = self.meaning_of_values(column, values, &meaning, by)?;
        // A newer choice for a value replaces one that still waits. What else that one said stays.
        let (mut older, mut rest) = (vec![], vec![]);
        for o in self.proposals_of(Some(ProposalKind::ValueMapping), None) {
            if !matches!(o.status, Status::Pending | Status::Approved) || o.payload["field"] != column {
                continue;
            }
            let said = values_of(&o);
            let left: Vec<String> = said.iter().filter(|v| !values.contains(v)).cloned().collect();
            if left.len() == said.len() {
                continue;
            }
            if !left.is_empty() {
                rest.push(self.meaning_of_values(column, &left, &serde_json::from_value(o.payload["meaning"].clone())?, &o.proposed_by)?);
            }
            older.push(o.id);
        }
        self.review.supersede(&older, "replaced by a newer choice")?;
        self.review.submit(rest)?;
        self.submit_one(new, "Column exception proposed")
    }

    fn meaning_of_values(&self, column: &str, values: &[String], meaning: &ValueMeaning, by: &str) -> Result<Proposal> {
        let col = semantics::column_ref_from_iri(&self.ks.iris, column).ok_or_else(|| anyhow!("not a source column"))?;
        let Some((scheme, dictionary)) = self.scheme_of_column(column) else { bail!("{} uses no value dictionary", col.display()) };
        let values: Vec<&String> = values.iter().collect::<BTreeSet<_>>().into_iter().collect();
        let observed: HashSet<String> = self.observed_values(column).into_iter().map(|(_, v, _)| v).collect();
        if let Some(v) = values.iter().find(|v| !observed.contains(**v)) {
            bail!("\"{v}\" does not occur in {}", col.display());
        }
        let (named, subject, one) = match values.as_slice() {
            [] => bail!("choose at least one value"),
            [v] => (format!("\"{v}\" in {}", col.column), format!("{} = \"{v}\"", col.display()), true),
            many => (format!("{} values in {}", many.len(), col.column), col.display(), false),
        };
        let (title, object) = match meaning {
            ValueMeaning::Entry(e) => {
                let idx = self.resolver.get();
                let entry = idx.entity(e).filter(|e| e.schemes.contains(&scheme)).ok_or_else(|| anyhow!("that is not an entry of {dictionary}"))?;
                (format!("{named} {} {}", if one { "means" } else { "mean" }, entry.label), e.clone())
            }
            ValueMeaning::Nothing => (format!("{named} {} no meaning", if one { "has" } else { "have" }), String::new()),
            ValueMeaning::Dictionary => (format!("{named} {} {dictionary} again", if one { "follows" } else { "follow" }), scheme.clone()),
        };
        let domain = self.domain_of(&col.table);
        let mut cs = Changeset::default();
        {
            let v = self.ks.read();
            for value in &values {
                cs.extend(semantics::exception_changeset(&self.ks.iris, v.store, &col, value, &scheme, meaning, &domain));
            }
        }
        let mut evidence = vec![
            Evidence { label: "Only in this column".into(), detail: format!("{dictionary} and every other column stay as they are."), weight: 0.0 },
            Evidence { label: "Chosen by".into(), detail: by.to_string(), weight: 1.0 },
        ];
        if !one {
            let mut detail = values.iter().take(NAMED).map(|v| format!("\"{v}\"")).collect::<Vec<_>>().join(", ");
            if values.len() > NAMED {
                detail.push_str(&format!(" and {} more", values.len() - NAMED));
            }
            evidence.push(Evidence { label: "Values".into(), detail, weight: 0.0 });
        }
        let asked = if one { values[0].clone() } else { serde_json::to_string(&values)? };
        let mut p = Proposal::new(ProposalKind::ValueMapping, format!("exception:{}={asked}@{}", col.display(), self.ks.head()), &domain, title, subject, object, 1.0, evidence, &cs);
        p.proposed_by = by.to_string();
        p.payload = serde_json::json!({"field": column, "values": values, "meaning": meaning});
        Ok(p)
    }

    /// Lets the reviewer of a waiting column proposal choose another set, or rename the new one.
    pub async fn change_entity_set(&self, id: &str, choice: SetChoice, by: &str) -> Result<Proposal> {
        let old = self.review.get(id).ok_or_else(|| anyhow!("proposal {id} not found"))?;
        if old.status != Status::Pending || !matches!(old.kind, ProposalKind::CodeListBinding | ProposalKind::EntitySet) {
            bail!("only a waiting column proposal can change its dictionary");
        }
        let column = old.payload["column"].as_str().ok_or_else(|| anyhow!("the proposal names no column"))?;
        let thing = semantics::column_ref_from_iri(&self.ks.iris, column).filter(|_| old.payload["thing"] == true).and_then(|c| Some((c.column.clone(), self.thing_of(&c)?)));
        let new = match (thing, choice) {
            (Some((asked, (t, thing))), SetChoice::New(name)) => {
                if self.set_name_taken(&name, Some(id), &old.payload["replaces"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>()).is_some() {
                    bail!("a value dictionary called {name} already exists; choose another name");
                }
                self.thing_proposal(&t, &thing, &asked, Some(name.trim()), by, Some(id)).await?.ok_or_else(|| anyhow!("the columns no longer hold one code and one name each"))?
            }
            (Some(_), SetChoice::Existing(_)) => bail!("this dictionary holds the codes and names of the table; reject it to choose a dictionary for each column"),
            (None, choice) => self.set_proposal(column, choice, by, Some(id)).await?,
        };
        let p = self.review.update(id, |p| {
            *p = Proposal { id: p.id.clone(), created_at: p.created_at.clone(), ..new };
            Ok(())
        })?;
        self.log("review", format!("Dictionary changed: {}", p.title));
        self.emit("review");
        Ok(p)
    }

    /// The column behind an IRI, if its values may be collected at all.
    fn collectable(&self, column: &str) -> Result<ColumnRef> {
        let col = semantics::column_ref_from_iri(&self.ks.iris, column).ok_or_else(|| anyhow!("not a source column"))?;
        let meta = self.source_meta(&col.table.source).ok_or_else(|| anyhow!("the table is not selected or its source is not connected"))?;
        let table = meta.tables.iter().find(|t| t.table == col.table).ok_or_else(|| anyhow!("the table is not selected"))?;
        let cm = table.column(&col.column).ok_or_else(|| anyhow!("no such column"))?;
        match extraction_decision(table, cm, &self.policy) {
            d if may_be_chosen(&d, cm) => Ok(col),
            ExtractionDecision::Extract => Ok(col),
            ExtractionDecision::SkipSensitive { sensitivity } => bail!("{} is sensitive ({sensitivity:?}); its values are never collected", col.display()),
            ExtractionDecision::SkipHighCardinality { distinct } => bail!("{} has about {distinct} distinct values; it is not a code column", col.display()),
            ExtractionDecision::SkipType { data_type } => bail!("{} has type {data_type}; it is not a code column", col.display()),
            ExtractionDecision::SkipKey => bail!("{} identifies rows; it is not a code column", col.display()),
        }
    }

    /// The search recognised the values of a column as what is in a list.
    pub(crate) fn looks_like(&self, column: &ColumnRef, list: &str) -> bool {
        self.fact(column).and_then(|f| f.list).is_some_and(|l| l.0 == list)
    }

    /// Picks the set by itself: an existing one the values fit, otherwise a new one named
    /// after the table and column. The reviewer can change either choice.
    async fn automatic_set_proposal(&self, column: &str, things: bool, by: &str) -> Result<Proposal> {
        let col = semantics::column_ref_from_iri(&self.ks.iris, column).ok_or_else(|| anyhow!("not a source column"))?;
        let table = self.table_of(&col).ok_or_else(|| anyhow!("the table is not selected or its source is not connected"))?;
        // The code and the name of a thing are read with one dictionary, in one step.
        if let Some((t, thing)) = self.thing_of(&col) {
            if let Some(p) = self.thing_proposal(&t, &thing, &col.column, None, by, None).await? {
                return Ok(p);
            }
            if col.column == thing.key && self.collectable(column).is_err() {
                bail!("{} and {} do not go together as a code and its name: a code has several names, or many codes share one", thing.key, thing.name);
            }
        }
        let points_at = self.points_at(&self.keys(), &table, &col.column);
        if points_at.is_none() {
            self.collectable(column)?;
        }
        let sample = self.all_values(&col).await?;
        let glossary = self.ks.iris.concept_scheme();
        let schemes: Vec<_> = self.schemes().into_iter().filter(|s| s.scheme != glossary.as_str() && points_at.as_ref().is_none_or(|(list, _)| *list == s.scheme)).collect();
        let domain_of = |t: &TableRef| self.domain_of(t);
        let fitting = semantics::binding_proposals(&self.ks.iris, &schemes, std::slice::from_ref(&sample), &domain_of, &|c, list| points_at.is_some() || self.looks_like(c, list)).pop();
        match fitting {
            Some(mut p) => {
                p.evidence.push(Evidence { label: "Switched on by".into(), detail: by.to_string(), weight: 1.0 });
                p.proposed_by = by.to_string();
                let mut cs = p.changeset()?;
                cs.extend(self.collected(std::slice::from_ref(&sample), &p.domain));
                (p.added, p.removed) = cs.to_nquads();
                p.payload["collected"] = serde_json::json!(chrono::Utc::now());
                Ok(p)
            }
            None if points_at.is_some() => bail!("the values of {} are not in {}", col.display(), points_at.unwrap().1),
            // Different in nearly every row of a table about something: it describes that. A person can
            // still say that each of its values is a thing.
            None if !things && things::describes_each(&sample.values) && things::things(&table, &self.policy).iter().any(|x| x.own) => {
                let why = format!(
                    "{} is different in nearly every row of {}. It describes what the row is about and needs no dictionary; questions and queries can use it as it is",
                    col.column, table.table.table
                );
                // Only its values could tell, so the answer is kept and it is not suggested again.
                if !self.declined_columns().contains(column) {
                    let p = self.set_proposal(column, SetChoice::New(self.free_set_name(&col)), "rules", None).await?;
                    let p = self.submit_column_proposal(p, "Value dictionary not needed")?;
                    self.decide(&p.id, false, "rules", Some(why.clone()), None)?;
                }
                bail!(why)
            }
            None => self.set_proposal(column, SetChoice::New(self.free_set_name(&col)), by, None).await,
        }
    }

    /// Whether a set of this name exists or waits to be created. The lists it `replaces` leave
    /// their names to it.
    fn set_name_taken(&self, title: &str, skip: Option<&str>, replaces: &[String]) -> Option<&'static str> {
        let scheme = self.ks.iris.code_list(&slugify(title));
        if !replaces.iter().any(|r| r == scheme.as_str()) && semantics::scheme_titles(self.ks.read().store).contains_key(scheme.as_str()) {
            return Some("exists");
        }
        self.review
            .list()
            .iter()
            .any(|p| Some(p.id.as_str()) != skip && p.kind == ProposalKind::EntitySet && matches!(p.status, Status::Pending | Status::Approved) && p.object == scheme.as_str())
            .then_some("waiting")
    }

    fn free_set_name(&self, col: &ColumnRef) -> String {
        // "Sales by month" and "month name" are "Sales by month name".
        let mut words = [things::table_words(&col.table.table), things::words(&col.column)].concat();
        words.dedup();
        self.free_name(semantics::title_case(&words.join(" ")), &col.table.source, None, &[])
    }

    pub(crate) fn free_name(&self, base: String, source: &str, skip: Option<&str>, replaces: &[String]) -> String {
        let with_source = format!("{base} ({source})");
        [base, with_source.clone()].into_iter().chain((2..).map(|n| format!("{with_source} {n}"))).find(|name| self.set_name_taken(name, skip, replaces).is_none()).unwrap_or(with_source)
    }

    async fn set_proposal(&self, column: &str, choice: SetChoice, by: &str, skip: Option<&str>) -> Result<Proposal> {
        let col = self.collectable(column)?;
        let iris = self.ks.iris.clone();
        let domain = self.domain_of(&col.table);
        let mut p = match choice {
            SetChoice::Existing(scheme) => {
                let schemes = self.schemes();
                let s = schemes.iter().find(|s| s.scheme == scheme).ok_or_else(|| anyhow!("unknown value dictionary"))?;
                let cs = semantics::binding_changeset(&iris, &col, &s.scheme, &domain);
                let mut p = Proposal::new(
                    ProposalKind::CodeListBinding,
                    format!("binding:{}", col.display()),
                    &domain,
                    format!("{} holds {}", col.display(), s.title),
                    col.display(),
                    s.scheme.clone(),
                    1.0,
                    vec![Evidence { label: "Chosen by".into(), detail: by.to_string(), weight: 1.0 }],
                    &cs,
                );
                p.payload = serde_json::json!({"column": column, "scheme": s.scheme, "set_title": s.title});
                p
            }
            SetChoice::New(title) => self.new_set_proposal(&col, &title, &domain, by, skip).await?,
        };
        p.proposed_by = by.to_string();
        Ok(p)
    }

    fn submit_column_proposal(&self, mut p: Proposal, what: &str) -> Result<Proposal> {
        // The column's state was checked, so a published proposal under this key was rolled
        // back. Give the new one its own key, or the queue would silently drop it.
        if self.review.find_key(&p.key).is_some_and(|old| old.status == Status::Published) {
            p.key = format!("{}@{}", p.key, self.ks.head());
        }
        self.submit_one(p, what)
    }

    /// Proposes to forget what the values of a column mean. The dictionary and its entries stay.
    pub(crate) fn stop_reading(&self, column: &str, with: Option<(String, String)>, by: &str) -> Result<Proposal> {
        self.submit_column_proposal(self.unbinding_proposal(column, with, by)?, "Value dictionary switched off")
    }

    fn unbinding_proposal(&self, column: &str, with: Option<(String, String)>, by: &str) -> Result<Proposal> {
        let col = semantics::column_ref_from_iri(&self.ks.iris, column).ok_or_else(|| anyhow!("not a source column"))?;
        let Some((scheme, set)) = with else { bail!("{} uses no value dictionary", col.display()) };
        let cs = Changeset { added: vec![], removed: self.entity_matching_quads(column) };
        let exceptions = self.column_values(column).iter().filter(|v| matches!(v.how, ValueSource::Exception | ValueSource::NoMeaning)).count();
        let mut p = Proposal::new(
            ProposalKind::Unbinding,
            format!("unbind:{}", col.display()),
            &self.domain_of(&col.table),
            format!("Stop reading {} with its dictionary", col.display()),
            col.display(),
            scheme.clone(),
            1.0,
            vec![
                Evidence { label: "Removes".into(), detail: format!("the column's link to {set}, its collected values and {exceptions} exception(s). {set} and its entries stay."), weight: 0.0 },
                Evidence { label: "Switched off by".into(), detail: by.to_string(), weight: 1.0 },
            ],
            &cs,
        );
        p.proposed_by = by.to_string();
        p.payload = serde_json::json!({"column": column, "scheme": scheme, "set_title": set});
        Ok(p)
    }

    pub(crate) fn entity_matching_quads(&self, column: &str) -> Vec<Quad> {
        // Turning matching off leaves the column's properties and relationships as they are.
        let v = self.ks.read();
        let kept: HashSet<Quad> = mapping::column_statements(v.store, column).into_iter().collect();
        drop(v);
        self.column_mapping_quads(column)
            .into_iter()
            .filter(|q| !kept.contains(q))
            .filter(|q| !matches!(&q.subject, NamedOrBlankNode::NamedNode(n) if n.as_str() == column) || matches!(q.predicate.as_ref(), inv::FINGERPRINT | inv::USES_CODE_LIST))
            .collect()
    }

    /// Mappings and observations for a column, including separately authored links
    /// when a caller is relocating or retiring the column itself.
    pub(crate) fn column_mapping_quads(&self, column: &str) -> Vec<Quad> {
        let v = self.ks.read();
        let n = NamedNode::new_unchecked(column.to_string());
        // What the column says about its table goes with it.
        let mut out: Vec<Quad> = v.store.pointing(inv::IDENTIFIED_BY, column).collect();
        for q in v.store.quads_for_pattern(Some(n.as_ref().into()), None, None, None).flatten() {
            if q.predicate.as_ref() == inv::FINGERPRINT || q.graph_name.to_string().contains("/graph/mappings/") {
                out.push(q);
            }
        }
        out.extend(mapping::column_statements(v.store, column).into_iter().filter(|q| q.graph_name.to_string().contains("/graph/mappings/")));
        for fv in v.store.quads_for_pattern(None, Some(inv::FIELD), Some(n.as_ref().into()), None).flatten() {
            out.extend(v.store.quads_for_pattern(Some(fv.subject.as_ref()), None, None, None).flatten());
            for m in v.store.quads_for_pattern(None, Some(rdf::SUBJECT), Some(fv.subject.as_ref().into()), None).flatten() {
                out.extend(v.store.quads_for_pattern(Some(m.subject.as_ref()), None, None, None).flatten());
            }
        }
        out
    }

    async fn all_values(&self, col: &ColumnRef) -> Result<ValueSample> {
        let src = self.engine.source(&col.table.source).ok_or_else(|| anyhow!("source not connected"))?;
        let sample = src.distinct_values(col, invariant_query::limits::values()).await?;
        if sample.truncated {
            bail!("{} has more different values than fit into the memory of this server. An administrator can allow more with INVARIANT_MEMORY_MB, or read it as an entity", col.display());
        }
        if sample.values.is_empty() {
            bail!("{} has no values", col.display());
        }
        Ok(sample)
    }

    pub(crate) async fn new_set_proposal(&self, col: &ColumnRef, title: &str, domain: &str, by: &str, skip: Option<&str>) -> Result<Proposal> {
        let title = title.trim();
        if title.is_empty() {
            bail!("name the dictionary");
        }
        let iris = self.ks.iris.clone();
        let slug = slugify(title);
        let scheme = iris.code_list(&slug);
        match self.set_name_taken(title, skip, &[]) {
            Some("exists") => bail!("a value dictionary called {title} already exists; choose it instead"),
            // Two waiting sets with one name would merge into one when both are published.
            Some(_) => bail!("a value dictionary called {title} is already waiting for review; publish it first to reuse it, or choose another name"),
            None => {}
        }
        let sample = self.all_values(col).await?;
        let mut cs = pages::entity_set_changeset(&iris, &slug, title, &sample.values, domain);
        cs.extend(semantics::binding_changeset(&iris, col, scheme.as_str(), domain));
        // The set is made from exactly these values, so each of them matches its entry.
        cs.extend(self.collected(std::slice::from_ref(&sample), domain));
        let preview = sample.values.iter().take(12).map(|(v, _)| v.as_str()).collect::<Vec<_>>().join(", ");
        let mut p = Proposal::new(
            ProposalKind::EntitySet,
            format!("entity-set:{}", col.display()),
            domain,
            format!("New value dictionary \"{title}\" from {}", col.display()),
            col.display(),
            scheme.as_str().to_string(),
            0.6,
            vec![
                Evidence { label: "Values".into(), detail: format!("{} distinct: {preview}", sample.values.len()), weight: 0.6 },
                Evidence { label: "Proposed by".into(), detail: by.to_string(), weight: 0.0 },
            ],
            &cs,
        );
        p.payload = serde_json::json!({"column": iris.column(col).as_str(), "scheme": scheme.as_str(), "set_title": title, "collected": chrono::Utc::now()});
        Ok(p)
    }

    /// Low-cardinality text columns that match no known code list: candidates for a new set.
    pub(crate) async fn entity_set_candidates(&self, tables: &[TableRef], taken: &std::collections::HashSet<String>) -> Vec<Proposal> {
        let mut out: Vec<Proposal> = vec![];
        for tref in tables {
            let Some(meta) = self.source_meta(&tref.source) else { continue };
            let Some(t) = meta.tables.iter().find(|t| &t.table == tref) else { continue };
            if t.is_computed() {
                continue;
            }
            let Some(src) = self.engine.source(&tref.source) else { continue };
            // Codes and names of one thing are suggested together, where they are shown.
            let parts = things::things(t, &self.policy);
            for c in t.columns.iter().filter(|c| !parts.iter().any(|x| x.key == c.name || x.name == c.name)) {
                let col = t.column_ref(&c.name);
                let ty = c.data_type.to_ascii_lowercase();
                if !(ty.contains("char") || ty.contains("text") || ty.contains("string") || ty.contains("utf8"))
                    || taken.contains(self.ks.iris.column(&col).as_str())
                    || extraction_decision(t, c, &self.policy) != ExtractionDecision::Extract
                {
                    continue;
                }
                let Ok(s) = src.distinct_values(&col, 21).await else { continue };
                if s.truncated || s.values.len() < 2 || s.values.len() > 20 {
                    continue;
                }
                let title = semantics::title_case(&c.name.replace('_', " "));
                if let Ok(p) = self.new_set_proposal(&col, &title, &self.domain_of(tref), "rules", None).await {
                    // Same column name in two tables of this batch: propose the set once.
                    if !out.iter().any(|o| o.payload["scheme"] == p.payload["scheme"]) {
                        out.push(p);
                    }
                }
            }
        }
        out
    }
}

/// How many values a proposal names in words. It holds all of them.
const NAMED: usize = 100;

/// The values that a choice about a column is for. One made before several could be chosen at once
/// names a single value.
fn values_of(p: &Proposal) -> Vec<String> {
    p.payload["values"].as_array().into_iter().flatten().chain(p.payload.get("value")).filter_map(|v| v.as_str().map(str::to_string)).collect()
}
