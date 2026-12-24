//! What another program sees of the tables and views: names, types, keys and relationships, as
//! much of it as somebody may read. The PostgreSQL endpoint tells this to Power BI and others.

use crate::app::App;
use crate::names::Sees;
use datafusion::arrow::datatypes::{Field, SchemaRef};
use futures::StreamExt;
use invariant_core::graph::Lookup;
use invariant_core::vocab::TableRef;
use invariant_query::hybrid::Params;
use invariant_query::writing::Known;
use invariant_semantic::mapping;
use invariant_semantic::model::MEASURE;
use invariant_semantic::semantics::column_ref_from_iri;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Outlined {
    /// Empty for a view, which can read several sources.
    pub source: String,
    pub schema: String,
    pub name: String,
    /// The full name in a query.
    pub sql: String,
    pub view: bool,
    pub about: Option<String>,
    pub columns: Vec<OutlinedColumn>,
    pub key: Vec<String>,
    pub refers: Vec<Refers>,
}

#[derive(Clone, Debug)]
pub struct OutlinedColumn {
    pub field: Arc<Field>,
    pub about: Option<String>,
}

/// These columns name a row of another table.
#[derive(Clone, Debug)]
pub struct Refers {
    pub to: String,
    pub pairs: Vec<(String, String)>,
}

impl App {
    /// The tables of one source, or of all, and the published views.
    pub async fn outline(&self, sees: Sees, source: Option<&str>) -> Vec<Outlined> {
        let engine = self.engine_for(sees);
        let known: Vec<Known> = engine
            .known()
            .into_iter()
            .filter(|k| match k {
                Known::Table(t) => source.is_none_or(|s| t.source == s),
                Known::View(_) => true,
            })
            .collect();
        // A source that is away, or a view that reads something closed, is not offered.
        let read: Vec<(Known, SchemaRef)> = futures::stream::iter(known)
            .map(|k| {
                let engine = &engine;
                async move {
                    let schema = match &k {
                        Known::Table(t) => engine.fields(t).await,
                        Known::View(_) => engine.shape(&format!("SELECT * FROM {}", k.sql()), &Params::new()).await,
                    };
                    schema.ok().map(|s| (k, s))
                }
            })
            .buffered(8)
            .filter_map(|r| async { r })
            .collect()
            .await;

        let tables: HashSet<TableRef> = read.iter().filter_map(|(k, _)| if let Known::Table(t) = k { Some(t.clone()) } else { None }).collect();
        let metas = self.tables_named(&tables);
        let v = self.ks.read();
        let mut joins: HashMap<TableRef, Vec<Refers>> = HashMap::new();
        for j in invariant_semantic::joins::list(v.store, &self.ks.iris, None) {
            joins.entry(j.from).or_default().push(Refers { to: Known::Table(j.to).sql(), pairs: j.pairs });
        }
        read.into_iter()
            .map(|(k, schema)| {
                // A measure has no value in a row, so a program that reads rows cannot use it.
                let columns: Vec<OutlinedColumn> = schema
                    .fields()
                    .iter()
                    .filter(|f| !f.metadata().contains_key(MEASURE))
                    .map(|f| OutlinedColumn { field: f.clone(), about: v.store.description(&engine.column_iri(&k, f.name())) })
                    .collect();
                let has = |c: &String| columns.iter().any(|x| x.field.name() == c);
                let (mut key, mut refers) = (vec![], vec![]);
                if let Known::Table(t) = &k {
                    key = metas.get(t).map(|m| m.primary_key.clone()).unwrap_or_default();
                    for c in &columns {
                        let to = mapping::targets(v.store, &engine.column_iri(&k, c.field.name()));
                        refers.extend(
                            to.iter().filter_map(|i| column_ref_from_iri(&self.ks.iris, i)).map(|to| Refers { to: Known::Table(to.table).sql(), pairs: vec![(c.field.name().clone(), to.column)] }),
                        );
                    }
                    refers.extend(joins.remove(t).unwrap_or_default());
                }
                if !key.iter().all(has) {
                    key.clear();
                }
                refers.retain(|r| r.pairs.iter().all(|(c, _)| has(c)));
                let (source, schema) = match &k {
                    Known::Table(t) => (t.source.clone(), t.schema.clone()),
                    Known::View(_) => (String::new(), "views".into()),
                };
                Outlined { source, schema, name: k.name().into(), sql: k.sql(), view: matches!(k, Known::View(_)), about: v.store.description(&engine.known_iri(&k)), columns, key, refers }
            })
            .collect()
    }
}
