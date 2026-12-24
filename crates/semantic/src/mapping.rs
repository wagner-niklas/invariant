//! How tables are read as RDF, kept as R2RML in the graph. This is what queries are planned from:
//! which columns a table has, which column points at which, and which property a column says.
//!
//! * A table is an `rr:TriplesMap` (`<table>#rows`) over its `rr:tableName`.
//! * A column is a predicate-object map of it (`<column>#map`), with the column as its predicate.
//!   A property that somebody gave the column is one more `rr:predicate` of the same map.
//! * A relationship is a referencing object map: `rr:parentTriplesMap` with one
//!   `rr:joinCondition` for each pair of columns. A source declares it, or it is added later in
//!   the graph of its mappings.
//!
//! Nodes have names, so that a change is a difference of statements like any other.

use crate::store::Changeset;
use invariant_core::graph::Lookup;
use invariant_core::vocab::{dec, enc, inv, rdf, rr, short_hash};
use oxigraph::model::*;
use oxigraph::store::Store;
use std::collections::BTreeSet;

/// `inv:comparedWithout` on a relationship whose two sides differ in zeros at the start.
/// R2RML cannot say this, so it is one of the few things said about a mapping in our own words.
const ZEROS: &str = "leading_zeros";

fn node(iri: String) -> NamedNode {
    NamedNode::new_unchecked(iri)
}

pub fn rows(table: &str) -> NamedNode {
    node(format!("{table}#rows"))
}

/// Where a table says what its rows are.
pub fn subject_map(table: &str) -> NamedNode {
    node(format!("{table}#subject"))
}

pub fn column_map(column: &str) -> NamedNode {
    node(format!("{column}#map"))
}

/// The column of a predicate-object map that stands for one.
pub fn column_of(map: &str) -> Option<&str> {
    map.strip_suffix("#map")
}

fn table_of(column: &str) -> &str {
    column.rsplit_once('/').map_or(column, |x| x.0)
}

fn name_of(column: &str) -> String {
    dec(column.rsplit_once('/').map_or(column, |x| x.1))
}

/// A column as SQL names it, which is how R2RML writes it.
pub fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn unquoted(name: &str) -> String {
    name.strip_prefix('"').and_then(|n| n.strip_suffix('"')).map_or_else(|| name.to_string(), |n| n.replace("\"\"", "\""))
}

fn text(s: &str) -> Term {
    Literal::new_simple_literal(s).into()
}

/// The mapping of one table as its source describes it. `columns` are their IRIs and names.
pub fn table_quads(table: &str, sql_name: &[&str], columns: &[(String, String)], key: &[String], g: &NamedNode) -> Vec<Quad> {
    let mut cs = Changeset::default();
    let (map, logical, subject) = (rows(table), node(format!("{table}#table")), node(format!("{table}#subject")));
    cs.add(map.clone(), rdf::TYPE.into_owned(), rr::TRIPLES_MAP.into_owned(), g);
    cs.add(map.clone(), rr::LOGICAL_TABLE.into_owned(), logical.clone(), g);
    cs.add(logical, rr::TABLE_NAME.into_owned(), text(&sql_name.iter().filter(|p| !p.is_empty()).map(|p| quoted(p)).collect::<Vec<_>>().join(".")), g);
    cs.add(map.clone(), rr::SUBJECT_MAP.into_owned(), subject.clone(), g);
    cs.add(subject.clone(), rr::CLASS.into_owned(), node(table.to_string()), g);
    // A row is named by its key, and without one by all it says.
    let of: Vec<&String> = if key.is_empty() { columns.iter().map(|c| &c.1).collect() } else { key.iter().collect() };
    if !of.is_empty() {
        let fields: Vec<String> = of.iter().map(|c| format!("{}={{{}}}", enc(c), quoted(c).replace('\\', "\\\\").replace('{', "\\{").replace('}', "\\}"))).collect();
        let template = if key.is_empty() { fields.join(";") } else { format!("{table}/{}", fields.join(";")) };
        cs.add(subject.clone(), rr::TEMPLATE.into_owned(), text(&template), g);
        if key.is_empty() {
            cs.add(subject, rr::TERM_TYPE.into_owned(), rr::BLANK_NODE.into_owned(), g);
        }
    }
    for (iri, name) in columns {
        let (column, object) = (column_map(iri), node(format!("{iri}#value")));
        cs.add(map.clone(), rr::PREDICATE_OBJECT_MAP.into_owned(), column.clone(), g);
        cs.add(column.clone(), rr::PREDICATE.into_owned(), node(iri.clone()), g);
        cs.add(column, rr::OBJECT_MAP.into_owned(), object.clone(), g);
        cs.add(object, rr::COLUMN.into_owned(), text(&quoted(name)), g);
    }
    cs.added
}

/// One relationship, read from the graph.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    /// Its predicate-object map.
    pub node: String,
    pub to_table: String,
    /// The columns that have to be the same, by their names: here and there.
    pub pairs: Vec<(String, String)>,
    pub padded: bool,
}

/// The statements of one relationship, as predicate-object map `key` with predicate `predicate`.
pub fn key_quads(key: &NamedNode, predicate: &NamedNode, from_table: &str, to_table: &str, pairs: &[(String, String)], padded: bool, g: &NamedNode) -> Vec<Quad> {
    let mut cs = Changeset::default();
    let object = node(format!("{}/to", key.as_str()));
    cs.add(rows(from_table), rr::PREDICATE_OBJECT_MAP.into_owned(), key.clone(), g);
    cs.add(key.clone(), rr::PREDICATE.into_owned(), predicate.clone(), g);
    cs.add(key.clone(), rr::OBJECT_MAP.into_owned(), object.clone(), g);
    cs.add(object.clone(), rr::PARENT_TRIPLES_MAP.into_owned(), rows(to_table), g);
    for (i, (child, parent)) in pairs.iter().enumerate() {
        let condition = node(format!("{}/on/{}", key.as_str(), i + 1));
        cs.add(object.clone(), rr::JOIN_CONDITION.into_owned(), condition.clone(), g);
        cs.add(condition.clone(), rr::CHILD.into_owned(), text(&quoted(child)), g);
        cs.add(condition, rr::PARENT.into_owned(), text(&quoted(parent)), g);
    }
    if padded {
        cs.add(key.clone(), inv::COMPARED_WITHOUT.into_owned(), text(ZEROS), g);
    }
    cs.added
}

fn reference_node(from: &str, to: &str) -> NamedNode {
    node(format!("{from}#key/{}", short_hash(to)))
}

/// One column holds the keys that another one has.
pub fn reference_quads(from: &str, to: &str, padded: bool, g: &NamedNode) -> Vec<Quad> {
    key_quads(&reference_node(from, to), &node(from.to_string()), table_of(from), table_of(to), &[(name_of(from), name_of(to))], padded, g)
}

pub fn read_key(g: &impl Lookup, key: &str) -> Option<Key> {
    let object = g.iri(key, rr::OBJECT_MAP)?;
    let to_table = g.iri(&object, rr::PARENT_TRIPLES_MAP)?.strip_suffix("#rows")?.to_string();
    let mut pairs: Vec<(usize, String, String)> =
        g.iris(&object, rr::JOIN_CONDITION).into_iter().filter_map(|c| Some((c.rsplit('/').next()?.parse().ok()?, unquoted(&g.text(&c, rr::CHILD)?), unquoted(&g.text(&c, rr::PARENT)?)))).collect();
    pairs.sort();
    // The same key can be declared at the source and have been added before.
    pairs.dedup();
    let padded = g.objects(key, inv::COMPARED_WITHOUT).next().is_some();
    (!pairs.is_empty()).then(|| Key { node: key.into(), to_table, pairs: pairs.into_iter().map(|(_, a, b)| (a, b)).collect(), padded })
}

/// The relationships of one column: keys of one column only.
fn of_column(g: &impl Lookup, column: &str) -> Vec<Key> {
    g.subjects(rr::PREDICATE, column).iter().filter(|k| column_of(k) != Some(column)).filter_map(|k| read_key(g, k)).filter(|k| k.pairs.len() == 1).collect()
}

fn target(k: &Key) -> String {
    format!("{}/{}", k.to_table, enc(&k.pairs[0].1))
}

/// The columns whose keys `column` holds.
pub fn targets(g: &impl Lookup, column: &str) -> Vec<String> {
    of_column(g, column).iter().map(target).collect::<BTreeSet<_>>().into_iter().collect()
}

/// Those of them that are only the same without zeros at the start.
pub fn padded_targets(g: &impl Lookup, column: &str) -> Vec<String> {
    of_column(g, column).iter().filter(|k| k.padded).map(target).collect::<BTreeSet<_>>().into_iter().collect()
}

/// The columns that hold the keys of `column`.
pub fn referrers(g: &impl Lookup, column: &str) -> Vec<String> {
    let name = name_of(column);
    let mut out = BTreeSet::new();
    for object in g.subjects(rr::PARENT_TRIPLES_MAP, rows(table_of(column)).as_str()) {
        for key in g.subjects(rr::OBJECT_MAP, &object) {
            if read_key(g, &key).is_some_and(|k| k.pairs.len() == 1 && k.pairs[0].1 == name) {
                out.extend(g.iris(&key, rr::PREDICATE));
            }
        }
    }
    out.into_iter().collect()
}

/// A column that holds the keys of another one.
#[derive(Clone, Debug)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub padded: bool,
    /// The source declares it. Otherwise it was added here.
    pub declared: bool,
}

fn added_here(g: &GraphName) -> bool {
    matches!(g, GraphName::NamedNode(g) if g.as_str().contains("/graph/mappings/"))
}

fn key_edges(store: &Store, key: &str) -> Vec<Edge> {
    let Some(k) = read_key(store, key).filter(|k| k.pairs.len() == 1) else { return vec![] };
    let map = node(key.to_string());
    store
        .quads_for_pattern(Some(map.as_ref().into()), Some(rr::PREDICATE), None, None)
        .flatten()
        .filter_map(|q| match q.object {
            Term::NamedNode(from) => Some(Edge { from: from.into_string(), to: target(&k), padded: k.padded, declared: !added_here(&q.graph_name) }),
            _ => None,
        })
        .collect()
}

/// Every relationship of one column to another, once for each graph that states it.
pub fn edges(store: &Store) -> Vec<Edge> {
    let keys: BTreeSet<String> = store
        .quads_for_pattern(None, Some(rr::PARENT_TRIPLES_MAP), None, None)
        .flatten()
        .filter_map(|q| match q.subject {
            NamedOrBlankNode::NamedNode(o) => Some(o),
            _ => None,
        })
        .flat_map(|o| store.subjects(rr::OBJECT_MAP, o.as_str()))
        .collect();
    keys.iter().flat_map(|k| key_edges(store, k)).collect()
}

/// The same for one column, in both directions, without looking at all the others.
pub fn edges_of(store: &Store, column: &str) -> Vec<Edge> {
    let mut keys: BTreeSet<String> = store.subjects(rr::PREDICATE, column).into_iter().filter(|k| column_of(k) != Some(column)).collect();
    keys.extend(store.subjects(rr::PARENT_TRIPLES_MAP, rows(table_of(column)).as_str()).iter().flat_map(|o| store.subjects(rr::OBJECT_MAP, o)));
    keys.iter().flat_map(|k| key_edges(store, k)).filter(|e| e.from == column || e.to == column).collect()
}

/// Everything that is said of one relationship, wherever it is said.
pub fn key_statements(store: &Store, key: &str) -> Vec<Quad> {
    let mut out = store.about(key);
    for object in store.iris(key, rr::OBJECT_MAP) {
        out.extend(store.about(&object));
        out.extend(store.iris(&object, rr::JOIN_CONDITION).iter().flat_map(|c| store.about(c)));
    }
    out.extend(store.quads_for_pattern(None, Some(rr::PREDICATE_OBJECT_MAP), Some(node(key.to_string()).as_ref().into()), None).flatten());
    out
}

/// What has to go to take back a relationship of two columns that was added here.
pub fn reference_statements(store: &Store, from: &str, to: &str) -> Vec<Quad> {
    let mut out: Vec<Quad> = store
        .subjects(rr::PREDICATE, from)
        .iter()
        .filter(|k| read_key(store, k).is_some_and(|k| k.pairs.len() == 1 && target(&k) == to))
        .flat_map(|k| key_statements(store, k))
        .filter(|q| added_here(&q.graph_name))
        .collect();
    out.sort_by_key(|q| q.to_string());
    out.dedup();
    out
}

/// The statements of the relationships that a column has to others.
pub fn references_of(store: &Store, column: &str) -> Vec<Quad> {
    store.subjects(rr::PREDICATE, column).iter().filter(|k| column_of(k) != Some(column)).flat_map(|k| key_statements(store, k)).collect()
}

/// The relationships of several columns that start at a table.
pub fn joins_of(g: &impl Lookup, table: &str) -> Vec<Key> {
    let mut keys = g.iris(rows(table).as_str(), rr::PREDICATE_OBJECT_MAP);
    keys.sort();
    keys.dedup();
    keys.iter().filter_map(|k| read_key(g, k)).filter(|k| k.pairs.len() > 1).collect()
}

/// The mapping statements that belong to a table or a column, for those who take its
/// description elsewhere.
pub fn statements_of(store: &Store, iri: &str) -> Vec<Quad> {
    let mut out: Vec<Quad> = ["rows", "table", "subject", "map", "value"].iter().flat_map(|f| store.about(&format!("{iri}#{f}"))).collect();
    out.extend(references_of(store, iri));
    for k in store.iris(rows(iri).as_str(), rr::PREDICATE_OBJECT_MAP).iter().filter(|k| is_mapping_node(k) && column_of(k).is_none() && k.contains("/entity/join/")) {
        out.extend(key_statements(store, k));
    }
    out
}

/// The table or column that a node of a mapping belongs to.
pub fn owner(iri: &str) -> &str {
    iri.split_once('#').map_or(iri, |x| x.0)
}

/// The properties somebody gave a column.
pub fn properties(g: &impl Lookup, column: &str) -> Vec<String> {
    g.iris(column_map(column).as_str(), rr::PREDICATE).into_iter().filter(|p| p != column).collect()
}

/// The columns that say a property.
pub fn columns_saying(g: &impl Lookup, property: &str) -> Vec<String> {
    g.subjects(rr::PREDICATE, property).iter().filter_map(|m| column_of(m)).filter(|c| *c != property).map(str::to_string).collect()
}

pub fn property_quad(column: &str, property: NamedNode, g: &NamedNode) -> Quad {
    Quad::new(column_map(column), rr::PREDICATE.into_owned(), property, g.clone())
}

/// The statements that give a column its properties.
pub fn property_statements(store: &Store, column: &str) -> Vec<Quad> {
    store.about(column_map(column).as_str()).into_iter().filter(|q| q.predicate == rr::PREDICATE && !matches!(&q.object, Term::NamedNode(o) if o.as_str() == column)).collect()
}

/// The statements that give some column the property.
pub fn saying(store: &Store, property: &str) -> Vec<Quad> {
    store
        .quads_for_pattern(None, Some(rr::PREDICATE), Some(node(property.to_string()).as_ref().into()), None)
        .flatten()
        .filter(|q| matches!(&q.subject, NamedOrBlankNode::NamedNode(s) if column_of(s.as_str()).is_some_and(|c| c != property)))
        .collect()
}

/// Whether a statement assigns a property to a column.
pub fn assigns(q: &Quad) -> bool {
    q.predicate == rr::PREDICATE && matches!((&q.subject, &q.object), (NamedOrBlankNode::NamedNode(s), Term::NamedNode(o)) if column_of(s.as_str()).is_some_and(|c| c != o.as_str()))
}

/// What is said of one column's mapping: the properties it was given and the keys it holds.
/// The source's own description of the column is not part of it.
pub fn column_statements(store: &Store, column: &str) -> Vec<Quad> {
    let mut out = property_statements(store, column);
    out.extend(references_of(store, column));
    out
}

/// The nodes that only carry a mapping: nothing a person looks for.
pub fn is_mapping_node(iri: &str) -> bool {
    iri.rsplit_once('#').is_some_and(|(_, f)| ["rows", "table", "subject", "map", "value"].contains(&f) || f.starts_with("key/")) || iri.contains("/entity/join/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relationship_is_read_back_from_its_r2rml() {
        let store = Store::new().unwrap();
        let g = node("https://kg.test/graph/mappings/shop".into());
        let (a, b) = ("https://kg.test/source/s/c/x/orders/Customer%20No", "https://kg.test/source/s/c/x/customers/No");
        reference_quads(a, b, true, &g).iter().for_each(|q| store.insert(q).unwrap());
        assert_eq!(targets(&store, a), [b]);
        assert_eq!(padded_targets(&store, a), [b]);
        assert_eq!(referrers(&store, b), [a]);
        let e = edges(&store);
        assert!(e.len() == 1 && e[0].padded && !e[0].declared);
        reference_statements(&store, a, b).iter().for_each(|q| store.remove(q).unwrap());
        assert_eq!(store.len().unwrap(), 0);
    }

    #[test]
    fn a_property_is_one_more_predicate_of_the_column() {
        let store = Store::new().unwrap();
        let g = node("https://kg.test/graph/sources/s".into());
        let column = "https://kg.test/source/s/c/x/orders/id".to_string();
        table_quads("https://kg.test/source/s/c/x/orders", &["x", "orders"], &[(column.clone(), "id".into())], &["id".into()], &g).iter().for_each(|q| store.insert(q).unwrap());
        assert!(properties(&store, &column).is_empty());
        let p = "https://kg.test/ontology/orderNumber";
        store.insert(&property_quad(&column, node(p.into()), &g)).unwrap();
        assert_eq!((properties(&store, &column), columns_saying(&store, p)), (vec![p.to_string()], vec![column.clone()]));
        assert_eq!(saying(&store, p).len(), 1);
    }
}
