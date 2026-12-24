//! The exported mappings mean what Invariant means. A small R2RML processor that knows only the
//! standard reads the file and the database, and has to find the same triples as SPARQL here.

use crate::discovery::connect;
use invariant_core::graph::Lookup;
use invariant_engine::app::App;
use invariant_query::hybrid::Params;
use invariant_query::uploads::UploadRequest;
use invariant_semantic::export::{ExportRequest, Format, read_any};
use invariant_semantic::oxigraph::model::*;
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::store::SparqlOutput;
use rusqlite::{Connection, types::ValueRef};
use std::collections::{BTreeMap, BTreeSet};

type Row = BTreeMap<String, Option<String>>;

fn rr(local: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("http://www.w3.org/ns/r2rml#{local}"))
}

fn id(t: &Term) -> String {
    match t {
        Term::NamedNode(n) => n.as_str().into(),
        t => t.to_string(),
    }
}

fn unquote(name: &str) -> String {
    name.trim_matches('"').replace("\"\"", "\"")
}

/// R2RML 7.3: placeholders are filled with values that are safe in an IRI.
fn fill(template: &str, row: &Row) -> Option<String> {
    let (mut out, mut chars) = (String::new(), template.chars());
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next()? {
                        '\\' => name.extend(chars.next()),
                        '}' => break,
                        c => name.push(c),
                    }
                }
                for b in row[&unquote(&name)].clone()?.bytes() {
                    if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { out.push(b as char) } else { out.push_str(&format!("%{b:02X}")) }
                }
            }
            c => out.push(c),
        }
    }
    Some(out)
}

/// Subject, predicate and object of all rows, as plain text.
fn process(mapping: &[u8], db: &Connection) -> BTreeSet<[String; 3]> {
    let g = Store::new().unwrap();
    read_any(mapping, "m.ttl").unwrap().iter().for_each(|q| {
        g.insert(q).unwrap();
    });
    let objects = |s: &str, p: &str| -> Vec<Term> { g.quads_for_pattern(None, Some(rr(p).as_ref()), None, None).flatten().filter(|q| id(&q.subject.clone().into()) == s).map(|q| q.object).collect() };
    let one = |s: &str, p: &str| objects(s, p).pop().map(|t| if let Term::Literal(l) = t { l.value().to_string() } else { id(&t) });
    let rows = |map: &str| -> Vec<Row> {
        let mut q = db.prepare(&format!("SELECT * FROM {}", one(&one(map, "logicalTable").unwrap(), "tableName").unwrap())).unwrap();
        let names: Vec<String> = q.column_names().map(|n| n.to_string()).collect();
        let mut rows = q.query([]).unwrap();
        let mut all = vec![];
        while let Some(r) = rows.next().unwrap() {
            all.push(
                names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        (
                            n.clone(),
                            match r.get_ref(i).unwrap() {
                                ValueRef::Null => None,
                                ValueRef::Integer(x) => Some(x.to_string()),
                                ValueRef::Real(x) => Some(x.to_string()),
                                ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into()),
                                ValueRef::Blob(_) => unreachable!(),
                            },
                        )
                    })
                    .collect(),
            );
        }
        all
    };
    let mut out = BTreeSet::new();
    for map in g.subjects(invariant_core::vocab::rdf::TYPE, rr("TriplesMap").as_str()) {
        let subject = one(&map, "subjectMap").unwrap();
        let address = |m: &str, row: &Row| fill(&one(&one(m, "subjectMap").unwrap(), "template").unwrap(), row);
        for row in rows(&map) {
            let Some(s) = address(&map, &row) else { continue };
            for c in objects(&subject, "class") {
                out.insert([s.clone(), "a".into(), id(&c)]);
            }
            for po in objects(&map, "predicateObjectMap") {
                let object = one(&id(&po), "objectMap").unwrap();
                let values: Vec<String> = match one(&object, "parentTriplesMap") {
                    Some(parent) => rows(&parent)
                        .iter()
                        .filter(|p| {
                            objects(&object, "joinCondition").iter().all(|j| {
                                let side = |x: &str, r: &Row| r[&unquote(&one(&id(j), x).unwrap())].clone();
                                side("child", &row).is_some() && side("child", &row) == side("parent", p)
                            })
                        })
                        .filter_map(|p| address(&parent, p))
                        .collect(),
                    None => row[&unquote(&one(&object, "column").unwrap())].clone().into_iter().collect(),
                };
                for p in objects(&id(&po), "predicate") {
                    for v in &values {
                        out.insert([s.clone(), id(&p), v.clone()]);
                    }
                }
            }
        }
    }
    out
}

async fn asked(app: &App, q: &str) -> Vec<Vec<String>> {
    let SparqlOutput::Table(t) = app.engine.sparql(q, &Params::new()).await.unwrap_or_else(|e| panic!("{e:#}\n{q}")).0 else { panic!("no table") };
    t.rows
        .into_iter()
        .map(|r| {
            r.into_iter()
                .map(|v| match v.unwrap() {
                    Term::NamedNode(n) => n.into_string(),
                    Term::Literal(l) => l.value().into(),
                    t => t.to_string(),
                })
                .collect()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_standard_processor_finds_the_same_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let db = Connection::open(tmp.path().join("shop.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE clients (nr TEXT PRIMARY KEY, name TEXT, boss TEXT REFERENCES clients(nr));
        INSERT INTO clients VALUES ('A 1','Añil & Söhne',NULL),('B/2','O''Brien \"Ltd\"','A 1'),('C;3',NULL,'B/2');
        CREATE TABLE sales (year INTEGER, no INTEGER, client TEXT REFERENCES clients(nr), \"net {sum}\" INTEGER, PRIMARY KEY (year, no));
        INSERT INTO sales VALUES (2025,1,'A 1',10),(2026,1,'B/2',20),(2026,2,NULL,NULL);",
    )
    .unwrap();
    let app = connect(tmp.path(), &[("shop", "Shop")]).await;
    let out = app.export(&ExportRequest { include_dependencies: true, format: Some(Format::R2rml), ..Default::default() }).unwrap();
    assert!(out.validation.ok, "{:?}", out.validation);
    assert_eq!(out.files.len(), 1);
    let theirs = process(&out.files[0].bytes, &db);

    let base = "https://example.test/source/shop/shop/main";
    let mut ours = BTreeSet::new();
    for (table, columns) in [("clients", ["nr", "name", "boss"].as_slice()), ("sales", &["year", "no", "client", "net%20%7Bsum%7D"])] {
        for r in asked(&app, &format!("SELECT ?r {{ ?r a <{base}/{table}> }}")).await {
            ours.insert([r[0].clone(), "a".into(), format!("{base}/{table}")]);
        }
        for c in columns {
            let p = format!("{base}/{table}/{c}");
            // Where a column refers to a table, its object is a row there.
            let row = if ["boss", "client"].contains(c) { format!(" . ?v a <{base}/clients>") } else { String::new() };
            for r in asked(&app, &format!("SELECT ?r ?v {{ ?r <{p}> ?v{row} }}")).await {
                ours.insert([r[0].clone(), p.clone(), r[1].clone()]);
            }
        }
    }
    assert!(ours.len() > 20);
    assert_eq!(theirs, ours);
}

#[tokio::test(flavor = "multi_thread")]
async fn uploaded_files_are_mapped_with_rml() {
    let tmp = tempfile::tempdir().unwrap();
    let app = App::open(Some(tmp.path()), "https://example.test/").unwrap();
    app.upsert_source(serde_json::from_value(serde_json::json!({"id": "files", "kind": "csv", "title": "Files", "domain": "default", "selected_tables": []})).unwrap(), None).await.unwrap();
    app.upload_csv("files", b"town,people\nOslo,5\n".to_vec(), UploadRequest { name: "towns.csv", replace: None, sheet: None, accept: false, who: "x" }).await.unwrap();
    let out = app.export(&ExportRequest { include_dependencies: true, format: Some(Format::R2rml), ..Default::default() }).unwrap();
    assert!(out.files[0].name.ends_with("files.rml.ttl"));
    let text = String::from_utf8(out.files[0].bytes.clone()).unwrap();
    for part in ["rml:logicalSource", "\"towns.csv\"", "ql:CSV", "rml:reference \"people\""] {
        assert!(text.contains(part), "{part}\n{text}");
    }
}
