//! What surrounds an entity: the rows that belong to it, also by way of another table, how many
//! there are, and what is not known about it. The towns and orders are one example.

use crate::discovery::connect;
use crate::properties::{TOWNS, agree, column, municipalities};
use crate::review::publish_all;
use invariant_core::identity::Ignore;
use invariant_engine::app::App;
use invariant_engine::discovery::around::Counted;
use invariant_engine::discovery::entity::EntityPage;
use invariant_engine::discovery::properties::{PropertyRole, Spec};
use invariant_engine::names::Sees;
use invariant_semantic::documentation::Change;
use rusqlite::Connection;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

/// Customers of towns, their orders, and contracts that only the region and the number identify.
fn build(dir: &Path) {
    crate::properties::build(dir);
    let c = Connection::open(dir.join("crm.db")).unwrap();
    c.execute_batch(
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), amount REAL);
        CREATE TABLE order_lines (id INTEGER PRIMARY KEY, order_id INTEGER REFERENCES orders(id), pieces INTEGER);
        CREATE TABLE contracts (region TEXT NOT NULL, contract_no INTEGER NOT NULL, ags TEXT, PRIMARY KEY (region, contract_no));
        CREATE TABLE invoices (id INTEGER PRIMARY KEY, region TEXT, contract_no INTEGER, total REAL, FOREIGN KEY (region, contract_no) REFERENCES contracts(region, contract_no))",
    )
    .unwrap();
    for i in 0..300i64 {
        // Some customers have many orders, and one order has none.
        let customer = if i == 5 { None } else { Some(i * i % 60 + 1) };
        c.execute("INSERT INTO orders VALUES (?,?,?)", (i + 1, customer, i as f64)).unwrap();
        c.execute("INSERT INTO order_lines VALUES (?,?,?)", (i + 1, i + 1, 2)).unwrap();
    }
    for i in 0..24i64 {
        // The same number in two regions is two contracts.
        c.execute("INSERT INTO contracts VALUES (?,?,?)", (["north", "south"][i as usize % 2], i / 2, TOWNS[i as usize % 12].0)).unwrap();
        for n in 0..i % 3 {
            c.execute("INSERT INTO invoices VALUES (?,?,?,?)", (i * 10 + n, ["north", "south"][i as usize % 2], i / 2, 10.0)).unwrap();
        }
    }
}

fn truth(dir: &Path, sql: &str, key: &str) -> u64 {
    Connection::open(dir.join("crm.db")).unwrap().query_row(sql, [key], |r| r.get::<_, i64>(0)).unwrap() as u64
}

fn page(app: &App, slug: &str, name: &str, sees: Sees) -> EntityPage {
    let list = app.entity_type(slug).unwrap().list;
    let iri = app.entity_set(&list).into_iter().find(|e| e.label == name).unwrap().iri;
    app.entity_page(&iri, sees).unwrap()
}

async fn world(dir: &Path) -> (Arc<App>, String) {
    build(dir);
    let app = connect(dir, &[("crm", "CRM"), ("places", "Places"), ("figures", "Figures")]).await;
    let slug = municipalities(&app).await;
    for (title, role, datatype, columns) in [
        ("Municipality key", PropertyRole::Identifier, None, vec!["locations.gemeindeschluessel", "customers.ags", "contracts.ags"]),
        ("Population", PropertyRole::Attribute, Some("integer".to_string()), vec!["statistics.population"]),
    ] {
        let ignore = (role == PropertyRole::Identifier).then(|| vec![Ignore::LeadingZeros]);
        let external = Some(if role == PropertyRole::Identifier { "P439" } else { "P1082" }.to_string());
        let p = app
            .propose_property(
                &slug,
                Spec { title: title.into(), role, datatype, ignore, external, columns: columns.into_iter().map(|c| column(&app, c)).collect(), ..Default::default() },
                "human:test",
            )
            .await
            .unwrap();
        agree(&app, p).await;
    }
    publish_all(&app).await;
    (app, slug)
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_that_belong_to_a_thing_are_counted_by_their_source() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, slug) = world(tmp.path()).await;
    let engine = app.engine_for(Sees::Open);
    for (key, name, _) in &TOWNS[..4] {
        let p = page(&app, &slug, name, Sees::Open);
        let tables: Vec<(&str, &str)> = p.beyond.iter().map(|h| (h.table_title.as_str(), h.way.as_ref().unwrap().title.as_str())).collect();
        println!("{name}: {:?} {tables:?}", p.held.iter().map(|h| (&h.table, &h.column, h.record)).collect::<Vec<_>>());
        for (table, sql) in [
            ("customers", "SELECT count(*) FROM customers WHERE ags = ?1"),
            ("contracts", "SELECT count(*) FROM contracts WHERE ags = ?1"),
            ("orders", "SELECT count(*) FROM orders WHERE customer_id IN (SELECT id FROM customers WHERE ags = ?1)"),
            ("invoices", "SELECT count(*) FROM invoices i WHERE EXISTS (SELECT 1 FROM contracts c WHERE c.region = i.region AND c.contract_no = i.contract_no AND c.ags = ?1)"),
        ] {
            let h = p.held.iter().chain(&p.beyond).find(|h| h.table_title == table).unwrap_or_else(|| panic!("no {table}"));
            let rows = truth(tmp.path(), sql, key);
            assert_eq!(app.entity_count(&engine, Sees::Open, &p.iri, &h.id, false).await.unwrap(), Counted::Rows { rows }, "{table} of {name}");
            let (sql, shown) = app.entity_rows(&engine, Sees::Open, &p.iri, &h.id, 1000).await.unwrap();
            assert_eq!(shown.row_count as u64, rows, "{sql}");
        }
        // Two steps away says little about a town.
        assert!(!p.beyond.iter().any(|h| h.table_title == "order_lines"));
        assert!(app.entity_count(&engine, Sees::Open, &p.iri, "https://example.test/else", false).await.is_err());
        for q in p.questions.iter().filter(|q| q.language == "sql") {
            let r = app.engine.sql(&q.query, &Default::default(), 100, false).await.unwrap_or_else(|e| panic!("{}: {e:#}\n{}", q.title, q.query));
            if q.title.starts_with("How many rows belong") {
                println!("{}\n{:?}", q.query, r.rows);
                assert!(r.row_count >= 4);
            }
        }
    }
    // The source counts. What comes here is a number, and the few keys that join two tables.
    let p = page(&app, &slug, "Köln", Sees::Open);
    let ready = |title: &str| p.questions.iter().find(|q| q.title.starts_with(title)).unwrap().query.replace("SELECT *", "SELECT COUNT(*)");
    let r = app.engine.sql(&ready("orders by way of"), &Default::default(), 10, false).await.unwrap();
    for c in &r.source_calls {
        println!("{} {:?} {} rows, {:?}", c.statement, c.params, c.rows, c.join_filter);
    }
    assert!(r.source_calls.iter().map(|c| c.rows).sum::<usize>() < 60, "{:?}", r.source_calls);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_most_others_have_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, slug) = world(tmp.path()).await;
    // The value of Mainz is no number, so nothing is known.
    let mainz = page(&app, &slug, "Mainz", Sees::Open);
    println!("{:?}", mainz.missing);
    let m = mainz.missing.iter().find(|m| m.title == "Population").unwrap();
    assert!((m.have, m.of) == (11, 12) && m.from.iter().any(|o| o.name == "statistics.population"), "{m:?}");
    assert!(page(&app, &slug, "Köln", Sees::Open).missing.is_empty());

    // Another source of knowledge knows it, and is right about one and wrong about the other.
    let (wd, wdt, g) = ("http://www.wikidata.org/entity/", "http://www.wikidata.org/prop/direct/", "<https://example.test/graph/entities/wikidata> .");
    let mut quads = format!("<{wdt}P1082> <http://www.w3.org/2000/01/rdf-schema#label> \"population\"@en {g}\n");
    for (name, id, people) in
        [("Mainz", "Q1720", "222889"), ("Köln", "Q365", "1090000"), ("Aachen", "Q1017", "9000000"), ("Bremen", "Q24879", "577026"), ("Dresden", "Q1731", "563311"), ("Leipzig", "Q2079", "616093")]
    {
        quads += &format!(
            "<{}> <http://www.w3.org/2004/02/skos/core#exactMatch> <{wd}{id}> <https://example.test/graph/links/by-hand> .\n<{wd}{id}> <{wdt}P1082> \"{people}\"^^<http://www.w3.org/2001/XMLSchema#decimal> {g}\n",
            page(&app, &slug, name, Sees::Open).iri
        );
    }
    app.import_rdf(invariant_semantic::store::parse_nquads(&quads).unwrap(), "human:test", "Linked by hand").unwrap();
    let there = |name: &str| {
        let p = page(&app, &slug, name, Sees::Open);
        let f = p.elsewhere[0].facts.iter().find(|f| f.title == "Population").unwrap().clone();
        (p, f)
    };
    let (mainz, fact) = there("Mainz");
    assert!(mainz.missing.is_empty() && fact.own.is_some() && fact.agrees.is_none(), "{:?} {fact:?}", mainz.missing);
    let (koeln, fact) = there("Köln");
    assert!(fact.agrees == Some(true) && koeln.facts.iter().any(|f| Some(&f.property) == fact.own.as_ref()), "{fact:?}");
    assert_eq!(there("Aachen").1.agrees, Some(false));
    // Half of them are linked, so the others could be.
    let hamburg = page(&app, &slug, "Hamburg", Sees::Open);
    assert!(hamburg.missing.iter().any(|m| m.property.is_none() && (m.have, m.of) == (6, 12)), "{:?}", hamburg.missing);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_somebody_may_not_read_leads_nowhere() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, slug) = world(tmp.path()).await;
    let orders = |sees| page(&app, &slug, "Köln", sees).beyond.into_iter().find(|h| h.table_title == "orders");
    let id = orders(Sees::Open).unwrap().id;
    app.write_names(&[Change { iri: column(&app, "orders.customer_id"), sensitivity: Some("secret".into()), ..Default::default() }], "human:admin").await.unwrap();
    let p = page(&app, &slug, "Köln", Sees::Open);
    assert!(orders(Sees::Open).is_none() && !json!(p).to_string().contains("orders"), "neither the table nor a query");
    assert!(app.entity_count(&app.engine_for(Sees::Open), Sees::Open, &p.iri, &id, true).await.is_err());
    // Trying out a view or a number, and looking a query over, are ordinary questions too.
    let hidden = "SELECT customer_id FROM crm.main.orders";
    let open = app.engine_for(Sees::Open);
    assert!(app.preview_view(&open, hidden).await.is_err());
    assert!(app.preview_metric(&open, "SELECT COUNT(customer_id) FROM crm.main.orders", None).await.is_err());
    assert!(app.check_query(&open, "sql", hidden, &Default::default()).await.unwrap().problem.is_some());
    assert!(app.preview_view(&app.engine_for(Sees::All), hidden).await.is_ok());
    assert!(orders(Sees::All).is_some());
    assert!(matches!(app.entity_count(&app.engine_for(Sees::All), Sees::All, &p.iri, &id, false).await.unwrap(), Counted::Rows { .. }));
}
