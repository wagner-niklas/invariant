//! Keys of several columns in the graph.
//!
//! A document of an SAP system has a number that starts again in each company code and year, so
//! only the three columns together say which one is meant. Three single relationships would be
//! wrong: each of them alone finds the documents of other companies too. In R2RML this is one
//! referencing object map with a join condition for each pair ([`crate::mapping`]).

use crate::mapping;
use crate::semantics::table_ref_from_iri;
use invariant_core::graph::{Lookup, subject_of};
use invariant_core::vocab::{Iris, TableRef, rr, short_hash};
use oxigraph::model::*;
use oxigraph::store::Store;

#[derive(Clone, Debug, PartialEq)]
pub struct Join {
    pub iri: String,
    pub from: TableRef,
    pub to: TableRef,
    /// The columns that have to be the same, by their names in both tables.
    pub pairs: Vec<(String, String)>,
    /// The source declares it. Otherwise it was added here.
    pub declared: bool,
}

pub fn iri(iris: &Iris, from: &TableRef, to: &TableRef, pairs: &[(String, String)]) -> NamedNode {
    iris.entity("join", &short_hash(&format!("{}\n{}\n{pairs:?}", iris.table(from), iris.table(to))))
}

pub fn quads(iris: &Iris, from: &TableRef, to: &TableRef, pairs: &[(String, String)], g: &NamedNode) -> Vec<Quad> {
    let j = iri(iris, from, to, pairs);
    mapping::key_quads(&j, &j, iris.table(from).as_str(), iris.table(to).as_str(), pairs, false, g)
}

pub fn get(store: &Store, iris: &Iris, iri: &str) -> Option<Join> {
    let key = mapping::read_key(store, iri).filter(|k| k.pairs.len() > 1)?;
    let map = NamedNode::new_unchecked(iri);
    let from = store.quads_for_pattern(None, Some(rr::PREDICATE_OBJECT_MAP), Some(map.as_ref().into()), None).flatten().find_map(subject_of)?;
    let table = |t: &str| table_ref_from_iri(iris, t);
    let declared = store.about(iri).iter().any(|q| !q.graph_name.to_string().contains("/graph/mappings/"));
    Some(Join { iri: iri.into(), from: table(from.strip_suffix("#rows")?)?, to: table(&key.to_table)?, pairs: key.pairs, declared })
}

/// The joins of one table in both directions, or all.
pub fn list(store: &Store, iris: &Iris, table: Option<&TableRef>) -> Vec<Join> {
    let keys_of = |object: &str| store.subjects(rr::OBJECT_MAP, object);
    let mut found: Vec<String> = match table {
        Some(t) => {
            let map = mapping::rows(iris.table(t).as_str());
            let mut all = store.iris(map.as_str(), rr::PREDICATE_OBJECT_MAP);
            all.extend(store.subjects(rr::PARENT_TRIPLES_MAP, map.as_str()).iter().flat_map(|o| keys_of(o)));
            all
        }
        None => store.quads_for_pattern(None, Some(rr::PARENT_TRIPLES_MAP), None, None).flatten().filter_map(subject_of).flat_map(|o| keys_of(&o)).collect(),
    };
    found.sort();
    found.dedup();
    found.iter().filter_map(|j| get(store, iris, j)).collect()
}

/// What has to go to take back a join that was added here.
pub fn removed(store: &Store, j: &Join) -> Vec<Quad> {
    let mut out = mapping::key_statements(store, &j.iri);
    out.retain(|q| q.graph_name.to_string().contains("/graph/mappings/"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use invariant_core::vocab::Layer;

    #[test]
    fn a_key_of_several_columns_stays_together() {
        let (iris, store) = (Iris::new("https://example.test/"), Store::new().unwrap());
        let t = |n: &str| TableRef::new("sap", "c", "s", n);
        let pair = |c: &[&str]| c.iter().map(|c| (c.to_string(), c.to_string())).collect::<Vec<_>>();
        let g = iris.graph(Layer::Mappings, "finance");
        let (a, b) = (pair(&["BUKRS", "BELNR", "GJAHR"]), pair(&["AWTYP", "AWKEY"]));
        for p in [&a, &b] {
            quads(&iris, &t("BSEG"), &t("BKPF"), p, &g).iter().for_each(|q| store.insert(q).unwrap());
        }
        let all = list(&store, &iris, None);
        assert_eq!(all.len(), 2);
        assert_eq!(list(&store, &iris, Some(&t("BKPF"))), all);
        let j = all.iter().find(|j| j.pairs.len() == 3).unwrap();
        assert!(j.pairs == a && !j.declared && j.from == t("BSEG"));
        removed(&store, j).iter().for_each(|q| store.remove(q).unwrap());
        assert_eq!(list(&store, &iris, None).len(), 1);
        let last = list(&store, &iris, None).remove(0);
        removed(&store, &last).iter().for_each(|q| store.remove(q).unwrap());
        assert_eq!(store.len().unwrap(), 0);
    }
}
