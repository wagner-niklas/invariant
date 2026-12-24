//! The published mappings as R2RML, the W3C language for tables as RDF, and as RML for uploaded
//! CSV files. A processor that knows nothing of Invariant makes the same rows from them that
//! SPARQL over live tables finds here: the same addresses, properties and relationships.

use crate::mapping;
use anyhow::Result;
use invariant_core::graph::Lookup;
use invariant_core::graph::{Index, columns_of, sorted};
use invariant_core::vocab::{Iris, csvw, dct, enc, inv, rdf, rdfs};
use oxigraph::io::{RdfFormat, RdfSerializer};
use oxigraph::model::*;
use std::collections::{BTreeMap, BTreeSet};

const RR: &str = "http://www.w3.org/ns/r2rml#";
const RML: &str = "http://semweb.mmlab.be/ns/rml#";
const QL: &str = "http://semweb.mmlab.be/ns/ql#";

pub struct Mapping {
    pub source: String,
    pub csv: bool,
    pub turtle: Vec<u8>,
}

#[derive(Default)]
pub struct Mappings {
    pub files: Vec<Mapping>,
    pub tables: usize,
    /// Relationships that compare numbers without their leading zeros, which R2RML cannot say.
    pub padded: usize,
    /// Relationships into another database.
    pub elsewhere: usize,
    /// Columns whose values are explained by a dictionary.
    pub dictionaries: usize,
}

/// The statements of one file, and how many nodes without a name they have. Numbered in the
/// order they are written, so the same mappings give the same statements every time.
#[derive(Default)]
struct Out(Vec<Triple>, usize);

impl Out {
    fn say(&mut self, s: impl Into<NamedOrBlankNode>, p: &str, o: impl Into<Term>) {
        self.0.push(Triple::new(s, NamedNode::new_unchecked(p), o));
    }
    /// A node of its own, as the object of a statement.
    fn node(&mut self, s: impl Into<NamedOrBlankNode>, p: &str) -> BlankNode {
        self.1 += 1;
        let b = BlankNode::new_unchecked(format!("m{}", self.1));
        self.say(s, p, b.clone());
        b
    }
}

fn text(s: &str) -> Literal {
    Literal::new_simple_literal(s)
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A name inside of a template. Its braces and backslashes are not those of the template.
fn placeholder(name: &str) -> String {
    format!("{{{}}}", name.replace('\\', "\\\\").replace('{', "\\{").replace('}', "\\}"))
}

/// The columns that tell one row from another: the primary key, or the one that others refer to.
fn key(g: &Index, columns: &[String]) -> Vec<String> {
    let primary: Vec<String> = columns.iter().filter(|c| g.text(c, inv::PRIMARY_KEY).as_deref() == Some("true")).cloned().collect();
    if !primary.is_empty() {
        return primary;
    }
    columns.iter().find(|c| !mapping::referrers(g, c).is_empty()).cloned().into_iter().collect()
}

pub fn write(iris: &Iris, quads: &[Quad]) -> Result<Mappings> {
    let g = Index::new(quads);
    let mut done = Mappings::default();
    let mut by_source: BTreeMap<String, Vec<(String, invariant_core::vocab::TableRef)>> = BTreeMap::new();
    for t in sorted(g.subjects(rdf::TYPE, csvw::TABLE.as_str())) {
        if let Some(r) = crate::semantics::table_ref_from_iri(iris, &t) {
            by_source.entry(r.source.clone()).or_default().push((t, r));
        }
    }
    let here = |t: &str| NamedNode::new_unchecked(format!("{t}#rows"));
    for (source, tables) in by_source {
        let csv = g.text(iris.source(&source).as_str(), dct::TYPE).as_deref() == Some("csv");
        let known: BTreeSet<&str> = tables.iter().map(|t| t.0.as_str()).collect();
        let name = |c: &str| g.text(c, rdfs::LABEL).unwrap_or_default();
        let sql = |c: &str| if csv { name(c) } else { quoted(&name(c)) };
        let (reads, refers) = if csv { (format!("{RML}reference"), RML) } else { (format!("{RR}column"), RR) };
        let mut out = Out::default();
        for (t, r) in &tables {
            let map = here(t);
            let columns = columns_of(&g, t);
            out.say(map.clone(), rdf::TYPE.as_str(), NamedNode::new_unchecked(format!("{RR}TriplesMap")));
            let logical = out.node(map.clone(), &format!("{refers}{}", if csv { "logicalSource" } else { "logicalTable" }));
            if csv {
                out.say(logical.clone(), &format!("{RML}source"), text(&format!("{}.csv", r.table)));
                out.say(logical, &format!("{RML}referenceFormulation"), NamedNode::new_unchecked(format!("{QL}CSV")));
            } else {
                // A source without schemas or catalogs repeats its own name there.
                let parts: Vec<String> = [&r.catalog, &r.schema, &r.table].into_iter().enumerate().filter(|(i, p)| !p.is_empty() && (*i > 0 || **p != r.source)).map(|(_, p)| quoted(p)).collect();
                out.say(logical, &format!("{RR}tableName"), text(&parts.join(".")));
            }
            let subject = out.node(map.clone(), &format!("{RR}subjectMap"));
            let key = key(&g, &columns);
            if !columns.is_empty() {
                // Without a key the rows have no address, as in the Direct Mapping.
                let of = if key.is_empty() { &columns } else { &key };
                let row: Vec<String> = of.iter().map(|c| format!("{}={}", enc(&name(c)).replace('\\', "\\\\"), placeholder(&sql(c)))).collect();
                let template = if key.is_empty() { row.join(";") } else { format!("{t}/{}", row.join(";")) };
                out.say(subject.clone(), &format!("{RR}template"), text(&template));
                if key.is_empty() {
                    out.say(subject.clone(), &format!("{RR}termType"), NamedNode::new_unchecked(format!("{RR}BlankNode")));
                }
            }
            out.say(subject.clone(), &format!("{RR}class"), NamedNode::new_unchecked(t));
            // What the rows are, where the table is a list of things.
            for class in g.iris(t, inv::IDENTIFIED_BY).iter().flat_map(|c| g.iris(c, inv::USES_CODE_LIST)).flat_map(|l| g.iris(&l, inv::ENTITY_CLASS)).collect::<BTreeSet<_>>() {
                out.say(subject.clone(), &format!("{RR}class"), NamedNode::new_unchecked(class));
            }
            for c in &columns {
                done.dictionaries += usize::from(g.iri(c, inv::USES_CODE_LIST).is_some());
                let mut to: Vec<(String, Vec<(String, String)>)> = vec![];
                let padded = mapping::padded_targets(&g, c);
                for target in mapping::targets(&g, c).into_iter().filter(|t| !padded.contains(t)) {
                    match g.iri(&target, dct::IS_PART_OF).filter(|tt| known.contains(tt.as_str())) {
                        Some(tt) => to.push((tt, vec![(sql(c), sql(&target))])),
                        None => done.elsewhere += 1,
                    }
                }
                done.padded += padded.len();
                let value = |out: &mut Out, predicates: &[String]| {
                    let po = out.node(map.clone(), &format!("{RR}predicateObjectMap"));
                    predicates.iter().for_each(|p| out.say(po.clone(), &format!("{RR}predicate"), NamedNode::new_unchecked(p)));
                    let object = out.node(po, &format!("{RR}objectMap"));
                    out.say(object, &reads, text(&sql(c)));
                };
                let properties = sorted(mapping::properties(&g, c));
                if to.is_empty() {
                    value(&mut out, &[vec![c.clone()], properties].concat());
                } else if !properties.is_empty() {
                    value(&mut out, &properties);
                }
                for (table, pairs) in to {
                    relation(&mut out, &map, c, &here(&table), &pairs);
                }
            }
            // Keys of several columns, which only say something together.
            for key in mapping::joins_of(&g, t) {
                if !known.contains(key.to_table.as_str()) {
                    done.elsewhere += 1;
                    continue;
                }
                let named = |n: &str| if csv { n.to_string() } else { quoted(n) };
                let pairs: Vec<(String, String)> = key.pairs.iter().map(|(a, b)| (named(a), named(b))).collect();
                relation(&mut out, &map, &key.node, &here(&key.to_table), &pairs);
            }
            done.tables += 1;
        }
        let mut turtle = RdfSerializer::from_format(RdfFormat::Turtle).with_prefix("rr", RR)?.with_prefix("rml", RML)?.with_prefix("ql", QL)?.for_writer(Vec::new());
        for t in &out.0 {
            turtle.serialize_triple(t)?;
        }
        done.files.push(Mapping { source, csv, turtle: turtle.finish()? });
    }
    Ok(done)
}

fn relation(out: &mut Out, map: &NamedNode, predicate: &str, to: &NamedNode, pairs: &[(String, String)]) {
    let po = out.node(map.clone(), &format!("{RR}predicateObjectMap"));
    out.say(po.clone(), &format!("{RR}predicate"), NamedNode::new_unchecked(predicate));
    let object = out.node(po, &format!("{RR}objectMap"));
    out.say(object.clone(), &format!("{RR}parentTriplesMap"), to.clone());
    for (child, parent) in pairs {
        let join = out.node(object.clone(), &format!("{RR}joinCondition"));
        out.say(join.clone(), &format!("{RR}child"), text(child));
        out.say(join, &format!("{RR}parent"), text(parent));
    }
}
