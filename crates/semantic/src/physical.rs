//! Layer 1: physical metadata as RDF (DCAT for datasets, `inv:` for structure).

use crate::model::*;
use crate::store::Changeset;
use invariant_core::graph::lit;
use invariant_core::vocab::{Iris, Layer, csvw, dcat, dct, inv, prov, rdf, rdfs};
use oxigraph::model::*;

fn int(i: i64) -> Term {
    Literal::from(i).into()
}
fn boolean(b: bool) -> Term {
    Literal::from(b).into()
}

/// Builds the complete physical graph for one source. Maintenance diffs this against the
/// published graph, so only changed quads become part of a revision.
pub fn physical_quads(iris: &Iris, src: &SourceMeta) -> Changeset {
    let g = iris.graph(Layer::Sources, &src.id);
    let mut cs = Changeset::default();
    let s = iris.source(&src.id);
    cs.add(s.clone(), rdf::TYPE.into_owned(), dcat::CATALOG.into_owned(), &g);
    cs.add(s.clone(), dct::TITLE.into_owned(), lit(&src.title), &g);
    cs.add(s.clone(), dct::TYPE.into_owned(), lit(src.kind.slug()), &g);
    cs.add(s.clone(), dct::IDENTIFIER.into_owned(), lit(&src.id), &g);
    if let Some(d) = &src.description {
        cs.add(s.clone(), dct::DESCRIPTION.into_owned(), lit(d), &g);
    }
    let mut schemas = std::collections::BTreeSet::new();
    for t in &src.tables {
        let tr = &t.table;
        let cat = iris.catalog(&tr.source, &tr.catalog);
        let sch = iris.schema(&tr.source, &tr.catalog, &tr.schema);
        if schemas.insert((tr.catalog.clone(), tr.schema.clone())) {
            cs.add(cat.clone(), rdf::TYPE.into_owned(), csvw::TABLE_GROUP.into_owned(), &g);
            cs.add(cat.clone(), rdfs::LABEL.into_owned(), lit(&tr.catalog), &g);
            cs.add(cat.clone(), dct::IS_PART_OF.into_owned(), s.clone(), &g);
            cs.add(sch.clone(), rdf::TYPE.into_owned(), csvw::TABLE_GROUP.into_owned(), &g);
            cs.add(sch.clone(), rdfs::LABEL.into_owned(), lit(&tr.schema), &g);
            cs.add(sch.clone(), dct::IS_PART_OF.into_owned(), cat, &g);
        }
        let ti = iris.table(tr);
        cs.add(ti.clone(), rdf::TYPE.into_owned(), csvw::TABLE.into_owned(), &g);
        cs.add(ti.clone(), rdf::TYPE.into_owned(), dcat::DATASET.into_owned(), &g);
        cs.add(ti.clone(), rdfs::LABEL.into_owned(), lit(&tr.table), &g);
        cs.add(ti.clone(), dct::IS_PART_OF.into_owned(), sch, &g);
        cs.add(ti.clone(), dct::IDENTIFIER.into_owned(), lit(&t.native_id), &g);
        cs.add(ti.clone(), dct::TYPE.into_owned(), lit(&t.kind), &g);
        cs.add(s.clone(), dcat::HAS_DATASET.into_owned(), ti.clone(), &g);
        if let Some(c) = &t.comment {
            cs.add(ti.clone(), dct::DESCRIPTION.into_owned(), lit(c), &g);
        }
        if let Some(r) = t.row_estimate {
            cs.add(ti.clone(), inv::ROW_ESTIMATE.into_owned(), int(r), &g);
        }
        for tag in &t.tags {
            cs.add(ti.clone(), dcat::KEYWORD.into_owned(), lit(tag), &g);
        }
        for c in &t.constraints {
            cs.add(ti.clone(), inv::CONSTRAINT.into_owned(), lit(c), &g);
        }
        for c in &t.columns {
            let ci = iris.column(&t.column_ref(&c.name));
            cs.add(ci.clone(), rdf::TYPE.into_owned(), csvw::COLUMN.into_owned(), &g);
            if c.is_measure() {
                cs.add(ci.clone(), rdf::TYPE.into_owned(), inv::MEASURE.into_owned(), &g);
            }
            cs.add(ci.clone(), rdfs::LABEL.into_owned(), lit(&c.name), &g);
            cs.add(ci.clone(), dct::IS_PART_OF.into_owned(), ti.clone(), &g);
            cs.add(ci.clone(), inv::DATA_TYPE.into_owned(), lit(&c.data_type), &g);
            cs.add(ci.clone(), csvw::REQUIRED.into_owned(), boolean(!c.nullable), &g);
            cs.add(ci.clone(), inv::ORDINAL.into_owned(), int(c.ordinal as i64), &g);
            if let Some(d) = &c.comment {
                cs.add(ci.clone(), dct::DESCRIPTION.into_owned(), lit(d), &g);
            }
            if let Some(d) = c.distinct_estimate {
                cs.add(ci.clone(), inv::DISTINCT_ESTIMATE.into_owned(), int(d), &g);
            }
            let sens = classify_sensitivity(c);
            cs.add(ci.clone(), inv::SENSITIVITY.into_owned(), lit(&format!("{sens:?}").to_lowercase()), &g);
            let decision = extraction_decision(t, c, &ExtractionPolicy::default());
            let d = match decision {
                ExtractionDecision::Extract => "eligible".to_string(),
                ExtractionDecision::SkipSensitive { .. } => "skipped:sensitive".into(),
                ExtractionDecision::SkipHighCardinality { .. } => "skipped:high-cardinality".into(),
                ExtractionDecision::SkipType { .. } => "skipped:type".into(),
                ExtractionDecision::SkipKey => "skipped:row-key".into(),
            };
            cs.add(ci.clone(), inv::EXTRACTION.into_owned(), lit(&d), &g);
            if t.primary_key.contains(&c.name) {
                cs.add(ci.clone(), inv::PRIMARY_KEY.into_owned(), boolean(true), &g);
            }
            for tag in c.tags.iter().filter(|t| !t.starts_with("sensitivity:")) {
                cs.add(ci.clone(), dcat::KEYWORD.into_owned(), lit(tag), &g);
            }
        }
        let columns: Vec<(String, String)> = t.columns.iter().map(|c| (iris.column(&t.column_ref(&c.name)).into_string(), c.name.clone())).collect();
        let key: Vec<String> = t.columns.iter().map(|c| c.name.clone()).filter(|c| t.primary_key.contains(c)).collect();
        cs.added.extend(crate::mapping::table_quads(ti.as_str(), &[&tr.catalog, &tr.schema, &tr.table], &columns, &key, &g));
        for fk in &t.foreign_keys {
            if fk.columns.len() > 1 {
                let pairs: Vec<_> = fk.columns.iter().cloned().zip(fk.referenced_columns.iter().cloned()).collect();
                cs.added.extend(crate::joins::quads(iris, tr, &fk.references, &pairs, &g));
                continue;
            }
            for (a, b) in fk.columns.iter().zip(&fk.referenced_columns) {
                let from = iris.column(&t.column_ref(a));
                let to = iris.column(&invariant_core::vocab::ColumnRef::new(fk.references.clone(), b));
                cs.added.extend(crate::mapping::reference_quads(from.as_str(), to.as_str(), false, &g));
            }
        }
    }
    for e in &src.lineage {
        cs.add(iris.table(&e.downstream), prov::WAS_DERIVED_FROM.into_owned(), iris.table(&e.upstream), &g);
    }
    cs
}
