//! Governed views: named datasets defined in SQL over the sources (and the graph, through
//! SPARQL_TABLE), reviewed like every other change and queryable as `views.<name>` once
//! published. A view sits on the Views plane, points at the source tables it reads
//! (`dct:source`) and, optionally, at the business concept it lists (`dct:subject`).

use crate::reference;
use crate::review::{Evidence, Proposal, ProposalKind};
use crate::store::Changeset;
use anyhow::{Result, bail};
use invariant_core::graph::{Lookup, en, lit, subject_of};
use invariant_core::vocab::{Iris, Layer, dct, inv, rdf, rdfs, rr};
use oxigraph::model::*;
use oxigraph::store::Store;
use serde::{Deserialize, Serialize};

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize)]
pub struct ViewColumn {
    pub name: String,
    pub data_type: String,
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize)]
pub struct ViewSpec {
    /// SQL name: `views.<name>`.
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub domain: String,
    /// Business concept the rows of this view are instances of.
    #[serde(default)]
    pub concept: Option<String>,
    pub sql: String,
    /// Filled in by planning the SQL, never by the client.
    #[serde(default)]
    pub columns: Vec<ViewColumn>,
    /// Source tables the plan reads, as IRIs. Filled in by planning.
    #[serde(default)]
    pub based_on: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ViewInfo {
    pub iri: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub domain: String,
    pub concept: Option<String>,
    pub sql: String,
    pub columns: Vec<ViewColumn>,
    pub based_on: Vec<String>,
}

pub fn valid_name(n: &str) -> bool {
    let b = n.as_bytes();
    !b.is_empty() && b.len() <= 63 && b[0].is_ascii_lowercase() && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// Every statement about a view (and its columns) currently in the store.
pub fn existing_quads(store: &Store, iris: &Iris, name: &str) -> Vec<Quad> {
    let v = iris.view(name);
    let mut out = store.about(v.as_str());
    out.extend(store.subjects(dct::IS_PART_OF, v.as_str()).iter().flat_map(|c| store.about(c)));
    out
}

pub fn changeset(iris: &Iris, spec: &ViewSpec) -> Changeset {
    let g = iris.graph(Layer::Data, &spec.domain);
    let mut cs = reference::graph_description(iris, Layer::Data, &spec.domain, &spec.domain, &format!("{} views", crate::semantics::title_case(&spec.domain)));
    let v = iris.view(&spec.name);
    cs.add(v.clone(), rdf::TYPE.into_owned(), rr::R2RML_VIEW.into_owned(), &g);
    cs.add(v.clone(), rdf::TYPE.into_owned(), invariant_core::vocab::dcat::DATASET.into_owned(), &g);
    cs.add(v.clone(), dct::IDENTIFIER.into_owned(), lit(&spec.name), &g);
    cs.add(v.clone(), dct::TITLE.into_owned(), en(&spec.title), &g);
    if !spec.description.trim().is_empty() {
        cs.add(v.clone(), dct::DESCRIPTION.into_owned(), en(spec.description.trim()), &g);
    }
    cs.add(v.clone(), rr::SQL_QUERY.into_owned(), lit(spec.sql.trim()), &g);
    if let Some(c) = &spec.concept {
        cs.add(v.clone(), dct::SUBJECT.into_owned(), NamedNode::new_unchecked(c), &g);
    }
    for t in &spec.based_on {
        cs.add(v.clone(), dct::SOURCE.into_owned(), NamedNode::new_unchecked(t), &g);
    }
    for (i, c) in spec.columns.iter().enumerate() {
        let ci = iris.view_column(&spec.name, &c.name);
        cs.add(ci.clone(), rdf::TYPE.into_owned(), inv::VIEW_COLUMN.into_owned(), &g);
        cs.add(ci.clone(), dct::IS_PART_OF.into_owned(), v.clone(), &g);
        cs.add(ci.clone(), rdfs::LABEL.into_owned(), lit(&c.name), &g);
        cs.add(ci.clone(), inv::DATA_TYPE.into_owned(), lit(&c.data_type), &g);
        cs.add(ci, inv::ORDINAL.into_owned(), Literal::from(i as i64), &g);
    }
    cs
}

/// A view's own statements are in the data layer; links from concept pages are mappings.
fn in_data(iris: &Iris, q: &Quad) -> bool {
    matches!(crate::pages::graph_part(iris, &q.graph_name), Some((Layer::Data, _)))
}

/// A proposal to create or redefine a view. Redefinition replaces the view's own statements.
pub fn proposal(iris: &Iris, store: &Store, spec: &ViewSpec, by: &str) -> Result<Proposal> {
    if !valid_name(&spec.name) {
        bail!("view names use lower-case letters, digits and underscores, starting with a letter");
    }
    if spec.title.trim().is_empty() {
        bail!("a view needs a title");
    }
    if spec.columns.is_empty() {
        bail!("the definition returns no columns");
    }
    let mut cs = changeset(iris, spec);
    let old = existing_quads(store, iris, &spec.name);
    let redefines = !old.is_empty();
    // What others say about the view stays: its notes, and the concept pages held in it or in a
    // column it still has. The notes follow it to another domain.
    let gone: Vec<NamedOrBlankNode> = old.iter().map(|q| &q.subject).filter(|s| !cs.added.iter().any(|q| q.subject == **s)).cloned().collect();
    let home = GraphName::from(iris.graph(Layer::Data, &spec.domain));
    for q in old {
        let own = q.predicate != inv::MARKDOWN && in_data(iris, &q);
        if own || gone.contains(&q.subject) {
            cs.removed.push(q);
        } else if q.predicate == inv::MARKDOWN && q.graph_name != home {
            cs.added.push(Quad { graph_name: home.clone(), ..q.clone() });
            cs.removed.push(q);
        }
    }
    let cs = cs.normalized();
    let mut p = Proposal::new(
        ProposalKind::View,
        format!("view:{}", spec.name),
        &spec.domain,
        format!("{} view views.{}", if redefines { "Redefine" } else { "Add" }, spec.name),
        iris.view(&spec.name).as_str().to_string(),
        spec.title.clone(),
        1.0,
        vec![
            Evidence { label: "Definition".into(), detail: spec.sql.trim().to_string(), weight: 1.0 },
            Evidence { label: "Columns".into(), detail: spec.columns.iter().map(|c| format!("{} {}", c.name, c.data_type)).collect::<Vec<_>>().join(", "), weight: 1.0 },
            Evidence { label: "Reads".into(), detail: if spec.based_on.is_empty() { "No source tables (graph only)".into() } else { spec.based_on.join(", ") }, weight: 1.0 },
        ],
        &cs,
    );
    p.proposed_by = by.to_string();
    p.payload = serde_json::to_value(spec)?;
    Ok(p)
}

/// Does this SQL name `views.<name>`? Views are expanded when they are planned, so what a view
/// is based on does not list the views it reads.
fn reads(sql: &str, name: &str) -> bool {
    let sql = sql.to_ascii_lowercase().replace('"', "");
    let wanted = format!("views.{name}");
    sql.match_indices(&wanted).any(|(at, _)| !sql[at + wanted.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}

pub fn retire_proposal(iris: &Iris, store: &Store, name: &str, by: &str) -> Result<Proposal> {
    let old = existing_quads(store, iris, name);
    if old.is_empty() {
        bail!("there is no published view views.{name}");
    }
    let domain = list(store, iris).into_iter().find(|v| v.name == name).map(|v| v.domain).unwrap_or_else(|| "shared".into());
    let view = iris.view(name).into_string();
    let gone: Vec<String> = std::iter::once(view.clone()).chain(store.subjects(dct::IS_PART_OF, &view)).collect();
    let readers: Vec<String> = list(store, iris).into_iter().filter(|v| v.name != name && reads(&v.sql, name)).map(|v| format!("views.{}", v.name)).collect();
    if !readers.is_empty() {
        bail!("views.{name} cannot be deleted now. It is read by {}. Change or delete that first.", readers.join(", "));
    }
    if let Some(why) = crate::edits::needed_by(store, iris, &gone) {
        bail!("views.{name} cannot be deleted now. {why}");
    }
    let cs = Changeset { added: vec![], removed: crate::edits::everything(store, iris, &gone)? };
    let mut p = Proposal::new(
        ProposalKind::View,
        format!("view-retire:{name}"),
        &domain,
        format!("Delete view views.{name}"),
        iris.view(name).as_str().to_string(),
        String::new(),
        1.0,
        vec![Evidence { label: "Effect".into(), detail: format!("Queries that read views.{name} stop working once this is published."), weight: 1.0 }],
        &cs,
    );
    p.proposed_by = by.to_string();
    Ok(p)
}

/// Published views, in name order.
pub fn list(store: &Store, iris: &Iris) -> Vec<ViewInfo> {
    let mut out = vec![];
    for q in store.quads_for_pattern(None, Some(rdf::TYPE), Some(rr::R2RML_VIEW.into()), None).flatten() {
        let NamedOrBlankNode::NamedNode(v) = &q.subject else { continue };
        let v = v.as_str();
        let Some(name) = store.text(v, dct::IDENTIFIER) else { continue };
        let domain = match &q.graph_name {
            GraphName::NamedNode(g) => g.as_str().rsplit('/').next().map(invariant_core::vocab::dec).unwrap_or_default(),
            _ => String::new(),
        };
        let mut cols: Vec<(i64, ViewColumn)> = vec![];
        for c in store.pointing(dct::IS_PART_OF, v).filter_map(subject_of) {
            let ord = store.text(&c, inv::ORDINAL).and_then(|x| x.parse().ok()).unwrap_or(0);
            cols.push((ord, ViewColumn { name: store.text(&c, rdfs::LABEL).unwrap_or_default(), data_type: store.text(&c, inv::DATA_TYPE).unwrap_or_default() }));
        }
        cols.sort_by_key(|c| c.0);
        out.push(ViewInfo {
            iri: v.to_string(),
            title: store.text(v, dct::TITLE).unwrap_or_else(|| name.clone()),
            description: store.text(v, dct::DESCRIPTION).unwrap_or_default(),
            sql: store.text(v, rr::SQL_QUERY).unwrap_or_default(),
            concept: store.about(v).into_iter().filter(|q| q.predicate == dct::SUBJECT && in_data(iris, q)).find_map(|q| if let Term::NamedNode(c) = q.object { Some(c.into_string()) } else { None }),
            based_on: store.iris(v, dct::SOURCE),
            columns: cols.into_iter().map(|c| c.1).collect(),
            name,
            domain,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}
