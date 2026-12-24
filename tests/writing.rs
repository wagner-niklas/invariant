//! Writing queries: SQL with short names, meanings of values, SPARQL over live tables, and
//! errors that say what to do. The expected numbers are counted by hand from the files.

use invariant_engine::app::App;
use invariant_query::hybrid::{Param, Params, QueryResult};
use invariant_query::sources::SourceConfig;
use invariant_query::writing::Problem;
use invariant_semantic::model::SourceKind;
use invariant_semantic::oxigraph::model::{GraphName, Literal, NamedNode, Quad, Term};
use invariant_semantic::oxigraph::sparql::{QueryResults, SparqlEvaluator};
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::store::SparqlOutput;
use invariant_semantic::views::ViewSpec;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

const BASE: &str = "https://example.test/";

async fn shop(root: &Path) -> Arc<App> {
    let dir = root.join("files/sales");
    std::fs::create_dir_all(&dir).unwrap();
    // Germany is written in three ways: 4 of 6 orders, revenue 1300.
    std::fs::write(dir.join("orders.csv"), "id,customerNo,shipCountry,revenue,state,ordered_on\n1,11,DE,100.0,paid,2026-01-05\n2,12,Germany,200.0,paid,2026-02-01\n3,11,FR,300.0,paid,2026-02-03\n4,13,Deutschland,900.0,cancelled,2026-03-01\n5,12,DE,100.0,paid,2026-03-07\n6,,ZZ,50.0,paid,\n").unwrap();
    std::fs::write(dir.join("DimCustomer.csv"), "customerNo,companyName,segment\n11,Alfa,retail\n12,Beta,retail\n13,Gamma,\n").unwrap();
    std::fs::write(dir.join("_meta.json"), r#"{"tables": {"orders": {"primary_key": ["id"]}}}"#).unwrap();
    let app = App::open(Some(&root.join("data")), BASE).unwrap();
    let cfg = SourceConfig {
        id: "shop".into(),
        kind: SourceKind::Lakehouse,
        title: "Shop".into(),
        domain: "sales".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), root.join("files").to_string_lossy().into_owned()), ("catalog".into(), "lake".into())]),
    };
    let st = app.upsert_source(cfg, None).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
    app.discover("shop").await.unwrap();
    app
}

fn iri(app: &App, table: &str, column: &str) -> String {
    let t = app.source_meta("shop").unwrap().tables.iter().find(|t| t.table.table == table).unwrap().clone();
    app.ks.iris.column(&t.column_ref(column)).into_string()
}

/// Three spellings of one country, matched with a dictionary.
async fn countries(app: &Arc<App>) {
    crate::review::switch(app, &iri(app, "orders", "shipCountry"), true).await.unwrap();
}

async fn ask(app: &App, sql: &str) -> QueryResult {
    app.engine.sql(sql, &Params::new(), 100, false).await.unwrap_or_else(|e| panic!("{e:#}\n{sql}"))
}

async fn wrong(app: &App, sql: &str) -> Problem {
    let e = app.engine.sql(sql, &Params::new(), 100, false).await.err().unwrap_or_else(|| panic!("{sql} should fail"));
    e.downcast::<Problem>().unwrap_or_else(|e| panic!("not explained: {e:#}\n{sql}"))
}

fn marked<'a>(sql: &'a str, p: &Problem) -> &'a str {
    &sql[p.range.clone().unwrap_or_else(|| panic!("no place: {p:?}"))]
}

#[tokio::test(flavor = "multi_thread")]
async fn names_as_people_write_them() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    for sql in [
        "SELECT companyName FROM DimCustomer WHERE customerNo = 11",
        "select COMPANYNAME from dimcustomer where CUSTOMERNO = 11",
        "SELECT DimCustomer.companyName FROM lake.sales.dimcustomer WHERE dimCustomer.customerno = 11",
        "SELECT c.companyName FROM sales.DimCustomer c WHERE c.customerNo = 11 ORDER BY c.companyname",
        "SELECT companyName FROM orders JOIN DimCustomer USING (customerNo) WHERE id = 1",
        "WITH x AS (SELECT companyName AS Name, customerNo FROM DimCustomer) SELECT Name FROM x WHERE customerNo = 11",
        "SELECT x.companyName FROM (SELECT * FROM DimCustomer) x WHERE x.customerNo = 11",
        "SELECT MAX(companyName) FROM DimCustomer d WHERE EXISTS (SELECT 1 FROM orders o WHERE o.customerNo = d.customerNo AND o.shipCountry = 'FR')",
        "SELECT companyName, COUNT(*) FROM DimCustomer WHERE customerNo = 11 GROUP BY ALL",
    ] {
        let r = ask(&app, sql).await;
        assert_eq!(r.rows[0][0], json!("Alfa"), "{sql}");
        assert!(r.read_as.unwrap().contains("shop.sales"));
    }
    // An exact query is left as it is.
    let exact = "SELECT \"companyName\" FROM shop.sales.\"DimCustomer\" ORDER BY 1";
    let r = ask(&app, exact).await;
    assert_eq!((r.row_count, r.read_as), (3, None));

    // A view keeps the full names, so that a second table called orders changes nothing.
    let p = app
        .propose_view(
            ViewSpec {
                name: "by_company".into(),
                title: "By company".into(),
                description: "Orders of each company.".into(),
                sql: "SELECT companyName, COUNT(*) AS n FROM orders JOIN DimCustomer USING (customerNo) GROUP BY companyName".into(),
                domain: "sales".into(),
                concept: None,
                based_on: vec![],
                columns: vec![],
            },
            "human:test",
        )
        .await
        .unwrap();
    app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
    assert!(app.views()[0].sql.contains("shop.sales.orders"), "{}", app.views()[0].sql);
    assert_eq!(ask(&app, "SELECT n FROM by_company WHERE CompanyName = 'Beta'").await.rows, vec![vec![json!(2)]]);

    std::fs::create_dir_all(tmp.path().join("files/archive")).unwrap();
    std::fs::write(tmp.path().join("files/archive/orders.csv"), "id\n1\n").unwrap();
    app.discover("shop").await.unwrap();
    let sql = "SELECT id FROM orders";
    let p = wrong(&app, sql).await;
    assert_eq!((marked(sql, &p), p.fixes.len()), ("orders", 2), "{p:?}");
    assert_eq!(ask(&app, "SELECT n FROM by_company WHERE CompanyName = 'Beta'").await.rows, vec![vec![json!(2)]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_say_where_and_what_to_do() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    // What is wrong, the part it is about, and what the first correction makes of the query.
    for (sql, part, right) in [
        ("SELECT id FROM ordrs", "ordrs", "SELECT id FROM shop.sales.orders"),
        ("SELECT id, revenu\nFROM orders", "revenu", "SELECT id, revenue\nFROM orders"),
        ("SELECT o.revenu FROM orders o", "o.revenu", "SELECT o.revenue FROM orders o"),
        ("SELECT id FROM orders WHERE state = \"paid\"", "\"paid\"", "SELECT id FROM orders WHERE state = 'paid'"),
        ("SELECT state, SUM(revenue) FROM orders ORDER BY 2", "state", "SELECT state, SUM(revenue) FROM orders\nGROUP BY ALL ORDER BY 2"),
        ("SELECT state, shipCountry, SUM(revenue) FROM orders GROUP BY state", "shipCountry", "SELECT state, shipCountry, SUM(revenue) FROM orders GROUP BY ALL"),
        ("SELECT LEN(state) FROM orders", "LEN", "SELECT LENGTH(state) FROM orders"),
        ("SELECT id FROM orders ORDER id", "ORDER", "SELECT id FROM orders ORDER BY id"),
        ("SELECT customerNo FROM orders o JOIN DimCustomer c ON o.customerNo = c.customerNo", "customerNo", "SELECT o.\"customerNo\" FROM orders o JOIN DimCustomer c ON o.customerNo = c.customerNo"),
    ] {
        let p = wrong(&app, sql).await;
        assert_eq!(marked(sql, &p), part, "{sql}: {p:?}");
        assert_eq!(p.fixes.first().map_or("", |f| f.query.as_str()), right, "{sql}: {p:?}");
        ask(&app, right).await;
    }
    assert!(wrong(&app, "SELECT id FROM orders WHERE state = $state").await.message.contains("$state has no value"));

    // A column of a related table is offered with its join.
    let (from, to) = (iri(&app, "orders", "customerNo"), iri(&app, "DimCustomer", "customerNo"));
    let p = app.propose_relation(&from, &to, &vec![], "human:test").unwrap();
    app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
    let p = wrong(&app, "SELECT id, companyName FROM orders WHERE id = 1").await;
    let fix = p.fixes.iter().find(|f| f.title.starts_with("Join")).unwrap_or_else(|| panic!("{p:?}"));
    assert_eq!(ask(&app, &fix.query).await.rows, vec![vec![json!(1), json!("Alfa")]], "{}", fix.query);

    assert_eq!(p.fixes[0].query, "SELECT id, \"customerNo\".\"companyName\" FROM orders WHERE id = 1");
    assert_eq!(ask(&app, &p.fixes[0].query).await.rows, vec![vec![json!(1), json!("Alfa")]]);

    // Checking answers with the columns and asks no source.
    assert_eq!(app.engine.check("SELECT id, companyName n FROM by_x, orders", &Params::new()).await.err().unwrap().downcast::<Problem>().unwrap().message, "There is no table or view called by_x.");
    let columns = app.engine.check("SELECT id, SUM(revenue) AS total FROM orders GROUP BY id", &Params::new()).await.unwrap();
    assert_eq!(columns.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["id", "total"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn labels_read_what_a_value_means() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    let e = app.engine.sql("SELECT LABEL(shipCountry) FROM orders", &Params::new(), 10, false).await.err().unwrap();
    assert!(format!("{e:#}").contains("no value dictionary"), "{e:#}");
    countries(&app).await;
    let germany = app
        .columns()
        .into_iter()
        .find(|c| c.column == "shipCountry")
        .and_then(|c| c.scheme)
        .map(|(scheme, _)| app.entity_set(&scheme).into_iter().find(|e| e.label == "Germany").unwrap().iri)
        .unwrap();
    let by_country = vec![vec![json!("Germany"), json!(4), json!(1300.0)], vec![json!("France"), json!(1), json!(300.0)], vec![Value::Null, json!(1), json!(50.0)]];
    for sql in [
        "SELECT LABEL(shipCountry) AS country, COUNT(*) AS n, SUM(revenue) AS total FROM orders GROUP BY LABEL(shipCountry) ORDER BY n DESC, country",
        "SELECT label(o.shipCountry) AS country, COUNT(*) AS n, SUM(revenue) AS total FROM orders o GROUP BY ALL ORDER BY 2 DESC, 1",
        "WITH x AS (SELECT shipCountry, revenue FROM orders) SELECT LABEL(shipCountry), COUNT(*), SUM(revenue) FROM x GROUP BY 1 ORDER BY 2 DESC, 1",
    ] {
        assert_eq!(ask(&app, sql).await.rows, by_country, "{sql}");
    }
    // The condition is sent as raw values; the same without a label is left out either way.
    let r = ask(&app, "SELECT id FROM orders WHERE LABEL(shipCountry) = 'Germany' AND state = 'paid' ORDER BY id").await;
    assert_eq!(r.rows, vec![vec![json!(1)], vec![json!(2)], vec![json!(5)]]);
    assert!(r.source_calls[0].pushed_filters.iter().any(|f| f.contains("Deutschland")), "{:?}", r.source_calls);
    for (sql, n) in [
        ("LABEL(shipCountry) IN ('Germany', 'France')", 5),
        ("LABEL(shipCountry) = 'Atlantis'", 0),
        ("NOT LABEL(shipCountry) = 'Germany'", 1),
        ("LABEL(shipCountry) <> 'Germany' OR id = 1", 2),
        ("LABEL(shipCountry) LIKE 'Ger%'", 4),
    ] {
        assert_eq!(ask(&app, &format!("SELECT id FROM orders WHERE {sql}")).await.row_count, n, "{sql}");
    }
    assert_eq!(ask(&app, &format!("SELECT COUNT(*) FROM orders WHERE ENTITY(shipCountry) = '{germany}'")).await.rows[0][0], json!(4));
}

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// The graph with every row of both tables written out as statements, which is what the
/// queries mean. A column that is read as a row or as an entry has a second property for it.
async fn written_out(app: &App) -> Store {
    let store = Store::new().unwrap();
    let nn = |s: &str| NamedNode::new(s).unwrap();
    for q in app.ks.read().store.iter() {
        let q = q.unwrap();
        store.insert(&Quad { graph_name: GraphName::DefaultGraph, ..q }).unwrap();
    }
    for (table, key) in [("orders", "id"), ("DimCustomer", "customerNo")] {
        let r = ask(app, &format!("SELECT * FROM {table}")).await;
        let base = iri(app, table, &r.columns[0]).rsplit_once('/').unwrap().0.to_string();
        let labels = if table == "orders" { ask(app, "SELECT id, ENTITY(shipCountry) FROM orders").await.rows } else { vec![] };
        for row in &r.rows {
            let id = &row[r.columns.iter().position(|c| c == key).unwrap()];
            let subject = nn(&format!("{base}/{key}={}", id.as_str().map_or(id.to_string(), str::to_string)));
            let add = |p: &str, o: Term| {
                store.insert(&Quad::new(subject.clone(), nn(p), o, GraphName::DefaultGraph)).unwrap();
            };
            add("http://www.w3.org/1999/02/22-rdf-syntax-ns#type", nn(&base).into());
            for ((c, kind), v) in r.columns.iter().zip(&r.types).zip(row) {
                let typed = |t: &str| Literal::new_typed_literal(v.as_str().map_or(v.to_string(), str::to_string), nn(&format!("{XSD}{t}")));
                let value = match (v, kind.as_str()) {
                    (Value::Null, _) => continue,
                    (_, "Int64") => typed("integer"),
                    (_, "Float64") => typed("double"),
                    (_, "Date32") => typed("date"),
                    _ => Literal::new_simple_literal(v.as_str().unwrap()),
                };
                add(&format!("{base}/{c}"), value.into());
                if table == "orders" && c == "customerNo" {
                    let to = iri(app, "DimCustomer", "customerNo");
                    add(&format!("{base}/{c}_row"), nn(&format!("{}/customerNo={v}", to.rsplit_once('/').unwrap().0)).into());
                }
            }
            if let Some(e) = labels.iter().find(|l| l[0] == *id).and_then(|l| l[1].as_str()) {
                add(&format!("{base}/shipCountry_entry"), nn(e).into());
            }
        }
    }
    store
}

/// Rows as text, sorted unless the query orders them. Numbers compare by value.
fn comparable(rows: Vec<Vec<Option<Term>>>, sort: bool) -> Vec<Vec<String>> {
    let cell = |t: Option<Term>| match t {
        Some(Term::Literal(l)) => l.value().parse::<f64>().map_or_else(|_| l.to_string(), |n| format!("{n:.6}")),
        Some(t) => t.to_string(),
        None => "-".into(),
    };
    let mut rows: Vec<Vec<String>> = rows.into_iter().map(|r| r.into_iter().map(cell).collect()).collect();
    if sort {
        rows.sort();
    }
    rows
}

#[tokio::test(flavor = "multi_thread")]
async fn sparql_reads_live_tables() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    countries(&app).await;
    let (from, to) = (iri(&app, "orders", "customerNo"), iri(&app, "DimCustomer", "customerNo"));
    let p = app.propose_relation(&from, &to, &vec![], "human:test").unwrap();
    app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
    let store = written_out(&app).await;
    let mut parser = String::new();
    for (p, table, c) in [("orders", "orders", "id"), ("DimCustomer", "DimCustomer", "customerNo")] {
        parser += &format!("PREFIX {p}: <{}/>\n", iri(&app, table, c).rsplit_once('/').unwrap().0);
    }
    parser += "PREFIX skos: <http://www.w3.org/2004/02/skos/core#> PREFIX inv: <https://w3id.org/invariant/ns#> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n";

    // `~row` and `~entry` mark how a variable is read; Invariant finds that out by itself. The
    // number is how many queries the sources get.
    let queries: &[(&str, usize)] = &[
        ("SELECT ?id ?r { ?s orders:id ?id ; orders:revenue ?r }", 1),
        ("SELECT * { ?s orders:id ?id . ?s orders:state 'paid' }", 1),
        ("SELECT ?id ?c { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo ?c } }", 1),
        ("SELECT ?id ?c { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo ?c } ?s orders:state 'paid' }", 1),
        ("SELECT ?id ?c ?d { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo ?c ; orders:ordered_on ?d } }", 1),
        ("SELECT ?id ?c ?d ?r { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo ?c } OPTIONAL { ?s orders:ordered_on ?d } OPTIONAL { ?s orders:revenue ?r } }", 1),
        ("SELECT ?id ?n ?g { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo~row ?c . ?c DimCustomer:companyName ?n } OPTIONAL { ?c DimCustomer:segment ?g } }", 2),
        ("SELECT ?st (SUM(?c) AS ?t) { ?s orders:state ?st . OPTIONAL { ?s orders:customerNo ?c } } GROUP BY ?st", 1),
        ("SELECT ?id ?c { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo ?c . FILTER(?c > 11) } }", 2),
        ("SELECT ?id { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo ?c } FILTER(!BOUND(?c)) }", 1),
        ("SELECT ?id ?n { ?s orders:id ?id ; orders:customerNo~row/DimCustomer:companyName ?n }", 1),
        ("SELECT ?id ?n ?g { ?s orders:id ?id ; orders:customerNo~row ?c . ?c DimCustomer:companyName ?n . OPTIONAL { ?c DimCustomer:segment ?g } }", 1),
        ("SELECT ?id ?n { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo~row/DimCustomer:companyName ?n } }", 1),
        ("SELECT ?id ?g ?r { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo~row ?c . ?c DimCustomer:segment ?g . ?s orders:revenue ?r } }", 1),
        ("SELECT ?id ?n { ?s orders:id ?id ; orders:customerNo~row ?c . OPTIONAL { ?c DimCustomer:segment ?n } }", 1),
        ("SELECT ?id ?n { ?s orders:id ?id ; orders:customerNo ?no . ?c DimCustomer:customerNo ?no ; DimCustomer:companyName ?n }", 1),
        ("SELECT ?n { ?c DimCustomer:companyName ?n . FILTER NOT EXISTS { ?o orders:customerNo~row ?c ; orders:state 'cancelled' } }", 2),
        ("SELECT ?n { ?c DimCustomer:companyName ?n . MINUS { ?o orders:customerNo~row ?c ; orders:state 'cancelled' } }", 2),
        ("SELECT ?id ?name { ?s orders:id ?id ; orders:shipCountry~entry/skos:prefLabel ?name }", 1),
        ("SELECT ?id { ?s orders:id ?id ; orders:shipCountry~entry ?c . ?c skos:prefLabel ?name . FILTER(CONTAINS(STR(?name), 'Germ')) }", 1),
        ("SELECT ?name (COUNT(?s) AS ?n) (SUM(?r) AS ?total) (AVG(?r) AS ?mean) (MAX(?r) AS ?most) { ?s orders:revenue ?r ; orders:shipCountry~entry ?c . ?c skos:prefLabel ?name } GROUP BY ?name", 1),
        ("SELECT ?st (COUNT(*) AS ?n) (SUM(?r) AS ?total) (AVG(?r) AS ?mean) (MIN(?r) AS ?least) { ?s orders:state ?st ; orders:revenue ?r } GROUP BY ?st HAVING(COUNT(*) > 1)", 1),
        ("SELECT (COUNT(*) AS ?n) (SUM(?r) AS ?t) (AVG(?r) AS ?a) (MIN(?r) AS ?m) { ?s orders:revenue ?r . FILTER(?r > 5000) }", 1),
        ("SELECT (COUNT(?c) AS ?n) (COUNT(DISTINCT ?c) AS ?d) { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo ?c } }", 1),
        ("SELECT ?y (COUNT(DISTINCT ?c) AS ?d) { ?s orders:ordered_on ?day ; orders:customerNo ?c . BIND(MONTH(?day) AS ?y) } GROUP BY ?y", 1),
        ("SELECT ?st (SUM(?r * 2) AS ?t) (SUM(?r) / COUNT(?s) AS ?m) { ?s orders:state ?st ; orders:revenue ?r } GROUP BY ?st", 1),
        ("SELECT ?st (GROUP_CONCAT(?x; separator=',') AS ?all) { SELECT ?st ?x { ?s orders:state ?st ; orders:shipCountry ?x } ORDER BY ?x } GROUP BY ?st", 1),
        ("SELECT DISTINCT ?st { ?s orders:state ?st }", 1),
        ("SELECT ?id ?r { ?s orders:id ?id ; orders:revenue ?r } ORDER BY DESC(?r) ?id LIMIT 3", 1),
        ("SELECT ?id ?c { ?s orders:id ?id . OPTIONAL { ?s orders:customerNo ?c } } ORDER BY ?c ?id LIMIT 2 OFFSET 1", 1),
        ("SELECT ?id { ?s orders:id ?id ; orders:ordered_on ?d . FILTER(?d >= '2026-02-01'^^xsd:date && ?d < '2026-03-01'^^xsd:date) }", 1),
        ("SELECT ?id { ?s orders:id ?id ; orders:shipCountry ?x . FILTER(?x IN ('DE', 'FR') || STRSTARTS(LCASE(?x), 'z')) }", 1),
        ("SELECT ?id ?x { { ?s orders:id ?id ; orders:shipCountry 'FR' } UNION { ?s orders:id ?id ; orders:shipCountry 'ZZ' } ?s orders:shipCountry ?x }", 3),
        ("SELECT ?id ?x { VALUES ?x { 'DE' 'FR' } ?s orders:id ?id ; orders:shipCountry ?x }", 1),
        ("SELECT ?n ?t { ?c DimCustomer:companyName ?n . { SELECT ?c (SUM(?r) AS ?t) { ?o orders:customerNo~row ?c ; orders:revenue ?r } GROUP BY ?c } }", 2),
        ("SELECT ?a ?b { ?x orders:id ?a ; orders:revenue ?r . ?y orders:id ?b ; orders:revenue ?r . FILTER(?a < ?b) }", 1),
        ("SELECT ?s ?t { ?s a orders: ; orders:id ?id . BIND(?id * 10 AS ?t) }", 1),
        ("SELECT ?c (COUNT(?s) AS ?n) { ?s orders:customerNo ?c } GROUP BY ?c", 1),
        ("ASK { ?s orders:state 'lost' }", 1),
        ("ASK { ?s orders:state 'paid' }", 1),
        ("SELECT ?id { ?s orders:id ?id ; orders:shipCountry~entry ?c . ?v inv:denotes ?c ; inv:value 'Deutschland' }", 1),
    ];
    for (query, sources) in queries {
        let plain = query.replace("~row", "").replace("~entry", "");
        let a = app.engine.sparql_answer(&plain, &Params::new()).await.unwrap_or_else(|e| panic!("{e:#}\n{plain}"));
        let marked = query.replace("~row", "_row").replace("~entry", "_entry").replace("a orders:", &format!("a <{}>", from.rsplit_once('/').unwrap().0));
        let sort = !plain.contains("LIMIT");
        let expected = SparqlEvaluator::new().parse_query(&format!("{parser}{marked}")).unwrap_or_else(|e| panic!("{e}\n{marked}")).on_store(&store).execute().unwrap();
        let sql = a.sql.join("\n");
        match (a.out, expected) {
            (SparqlOutput::Table(t), QueryResults::Solutions(all)) => {
                // The columns of SELECT * may come in another order.
                let names: Vec<String> = all.variables().iter().map(|v| v.as_str().to_string()).collect();
                let rows = t.rows.into_iter().map(|r| names.iter().map(|n| r[t.variables.iter().position(|v| v == n).unwrap()].clone()).collect()).collect();
                let expected = comparable(all.map(|s| s.unwrap().values().to_vec()).collect(), sort);
                assert!(!expected.is_empty(), "nothing to compare: {plain}");
                assert_eq!(comparable(rows, sort), expected, "{plain}\n{sql}");
            }
            (SparqlOutput::Boolean { value }, QueryResults::Boolean(expected)) => assert_eq!(value, expected, "{plain}\n{sql}"),
            _ => panic!("{plain}"),
        }
        assert_eq!(a.sql.len(), *sources, "{plain}\n{sql}");
        assert_eq!(app.engine.check_sparql(&plain, &Params::new()).await.unwrap().len(), *sources, "{plain}");
    }

    // Conditions and parameters reach the source.
    let q = "SELECT ?id { ?s orders:id ?id ; orders:state $state ; orders:shipCountry/skos:prefLabel ?n . FILTER(?n = \"Germany\"@en || ?n = 'Germany') }";
    let a = app.engine.sparql_answer(q, &Params::from([("state".into(), Param::Text("paid".into()))])).await.unwrap();
    assert_eq!(a.out.table().unwrap().rows.len(), 3);
    let sent = format!("{:?}", a.source_calls);
    assert!(sent.contains("paid"), "{sent}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sparql_errors_say_what_to_do() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    for (q, part, right) in [
        ("SELECT ?x {\n  ?s order:state ?x }", "order:state", "SELECT ?x {\n  ?s orders:state ?x }"),
        ("SELECT ?x { ?s orders:stat ?x }", "orders:stat", "SELECT ?x { ?s orders:state ?x }"),
        ("SELECT ?x { ?s orders:id 5 ; orders:state ?x . FILTER(?x = 7) }", "7", "SELECT ?x { ?s orders:id 5 ; orders:state ?x . FILTER(?x = \"7\") }"),
        ("SELECT ?x { ?s orders:ordered_on ?x . FILTER(?x > \"2026-02-01\") }", "\"2026-02-01\"", "SELECT ?x { ?s orders:ordered_on ?x . FILTER(?x > \"2026-02-01\"^^xsd:date) }"),
        ("SELECT ?x { ?s orders:id \"5\" ; orders:state ?x }", "\"5\"", "SELECT ?x { ?s orders:id 5 ; orders:state ?x }"),
        ("SELECT ?x { ?s orders:state ?x", "x", "SELECT ?x { ?s orders:state ?x\n}"),
        ("SELECT ?x WHERE { ?s orders:state ?x } LIMTI 5", "LIMTI", "SELECT ?x WHERE { ?s orders:state ?x } LIMIT 5"),
        ("SELECT ?x { ?s orders:state ?x . FITLER(?x = 'paid') }", "FITLER", "SELECT ?x { ?s orders:state ?x . FILTER(?x = 'paid') }"),
    ] {
        let e = app.engine.sparql(q, &Params::new()).await.err().unwrap_or_else(|| panic!("{q} should fail"));
        let p = e.downcast::<Problem>().unwrap_or_else(|e| panic!("not explained: {e:#}\n{q}"));
        assert_eq!(marked(q, &p), part, "{q}: {p:?}");
        assert_eq!(p.fixes.first().map_or("", |f| f.query.as_str()), right, "{q}: {p:?}");
        app.engine.sparql(right, &Params::new()).await.unwrap_or_else(|e| panic!("{e:#}\n{right}"));
    }
    for (q, message) in [
        ("SELECT * { ?s orders:state ?x ; DimCustomer:segment ?y }", "Use a second variable"),
        ("SELECT * { ?s orders:state ?x ; skos:prefLabel ?y }", "not one of its columns"),
        ("SELECT * { ?s orders:state ?x . ?s ?p ?o }", "Name the column"),
        ("SELECT * { ?s orders:customerNo/DimCustomer:segment ?x }", "not linked"),
        ("SELECT * { GRAPH ?g { ?s orders:state ?x } }", "outside GRAPH"),
        ("SELECT * { ?s orders:state+ ?x }", "only / and ^"),
        ("SELECT * { ?s orders:shipCountry/skos:prefLabel ?x }", "no value dictionary"),
    ] {
        let e = app.engine.sparql(q, &Params::new()).await.err().unwrap_or_else(|| panic!("{q} should fail"));
        assert!(format!("{e:#}").contains(message), "{q}: {e:#}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn hints_names_and_examples() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    countries(&app).await;
    let none = Params::new();

    // Other spellings of the same value are easy to miss.
    for (q, part, right, n) in [
        ("SELECT id FROM orders WHERE shipCountry = 'DE'", "shipCountry = 'DE'", "SELECT id FROM orders WHERE LABEL(shipCountry) = 'Germany'", 4),
        (
            "SELECT id FROM orders o WHERE o.shipCountry IN ('France', 'Germany') AND id < 4",
            "o.shipCountry IN ('France', 'Germany'",
            "SELECT id FROM orders o WHERE LABEL(o.shipCountry) IN ('France', 'Germany') AND id < 4",
            3,
        ),
    ] {
        let c = app.check_query(&app.engine, "sql", q, &none).await.unwrap();
        assert!(c.problem.is_none(), "{c:?}");
        assert_eq!((marked(q, &c.notes[0]), c.notes[0].fixes[0].query.as_str()), (part, right), "{c:?}");
        assert_eq!(ask(&app, q).await.notes.len(), 1);
        let r = ask(&app, right).await;
        assert_eq!((r.row_count, r.notes.len()), (n, 0));
    }
    for q in ["SELECT id FROM orders WHERE shipCountry = 'FR'", "SELECT id FROM orders WHERE state = 'paid'"] {
        assert_eq!(app.check_query(&app.engine, "sql", q, &none).await.unwrap().notes.len(), 0, "{q}");
    }
    let q = "SELECT ?id { ?s orders:id ?id ; orders:shipCountry \"DE\" }";
    let c = app.check_query(&app.engine, "sparql", q, &none).await.unwrap();
    assert_eq!(marked(q, &c.notes[0]), "\"DE\"");
    assert_eq!(app.engine.sparql(&c.notes[0].fixes[0].query, &none).await.unwrap().0.table().unwrap().rows.len(), 4);
    let q = "SELECT ?x { ?x skos:preflabel ?y }";
    let c = app.check_query(&app.engine, "sparql", q, &none).await.unwrap();
    assert_eq!((marked(q, &c.notes[0]), c.notes[0].fixes[0].query.as_str()), ("skos:preflabel", "SELECT ?x { ?x skos:prefLabel ?y }"));

    // Parameters are found and need no value yet.
    let c = app.check_query(&app.engine, "sql", "SELECT id FROM orders WHERE state = $state -- $no '$no'", &none).await.unwrap();
    assert!(c.problem.is_none() && c.params == ["state"], "{c:?}");
    let c = app.check_query(&app.engine, "sparql", "SELECT * { ?s orders:state $state ; orders:id $id . FILTER(?id > 1) }", &none).await.unwrap();
    assert!(c.problem.is_none() && c.params == ["state"], "{c:?}");

    // A query that goes on is not wrong yet, but running it is.
    for (language, q) in [("sql", "SELECT id FROM orders WHERE"), ("sql", "SELECT id FROM orders WHERE state = 'pa"), ("sparql", "SELECT ?x { ?x a")] {
        assert!(app.check_query(&app.engine, language, q, &none).await.unwrap().problem.is_none(), "{q}");
    }
    let q = "SELECT id FROM orders WHERE state = 'paid";
    assert_eq!(wrong(&app, q).await.fixes[0].query, format!("{q}'"));
    // Writing a query sends nothing elsewhere: asked, this address would be refused.
    let outside = "SELECT * FROM SPARQL_TABLE('SELECT ?x { SERVICE <http://127.0.0.1:1/> { ?x ?p ?o } }')";
    assert!(app.check_query(&app.engine, "sql", outside, &none).await.unwrap().problem.is_none());
    let c = app.check_query(&app.engine, "sql", "SELECT * FROM SPARQL_TABLE('SELECT ?x { ?x skos:notation $code }')", &none).await.unwrap();
    assert_eq!(c.params, ["code"], "{c:?}");

    let v = app.vocabulary();
    let orders = v.tables.iter().find(|t| t.name == "orders").unwrap();
    assert_eq!((orders.short.as_str(), orders.prefix.as_str(), orders.sql.as_str()), ("orders", "orders", "shop.sales.orders"));
    let columns = app.named_table(&orders.iri).unwrap().columns;
    assert_eq!(columns.len(), 6);
    assert!(columns.iter().any(|c| c.name == "shipCountry" && c.values.is_some()));
    assert!(v.terms.properties.iter().any(|t| t.term == "skos:prefLabel" && t.uses > 0));
    assert_eq!(app.values_like(&iri(&app, "orders", "shipCountry"), true, "ger"), ["Germany"]);

    let (from, to) = (iri(&app, "orders", "customerNo"), iri(&app, "DimCustomer", "customerNo"));
    let p = app.propose_relation(&from, &to, &vec![], "human:test").unwrap();
    app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
    let customers = app.named_table(&iri(&app, "DimCustomer", "x").replace("/x", "")).unwrap();
    assert_eq!(customers.used_by.iter().map(|u| u.0.as_str()).collect::<Vec<_>>(), ["orders"]);
    let found = app.columns_like("CUSTOMERNO");
    assert!(found.len() == 2 && found.iter().all(|t| t.columns.len() == 1), "{found:?}");
    assert!(found.iter().any(|t| t.columns[0].to.is_some()));
    let e = app.examples().await;
    assert_eq!((e["sql"].len(), e["sparql"].len()), (5, 5), "{e:#?}");
    for x in e["sql"].iter().filter(|x| !x.query.contains(" = $")) {
        assert!(ask(&app, &x.query).await.row_count > 0, "{}", x.query);
    }
    for x in &e["sparql"] {
        assert!(!app.engine.sparql(&x.query, &none).await.unwrap().0.table().unwrap().rows.is_empty(), "{}", x.query);
    }
}
