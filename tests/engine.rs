//! What everybody expects of the engine, whatever the data is about: accidents are told from
//! meaning, the order of things changes nothing, and what people said stays.

use crate::discovery::connect;
use crate::review::{at_rest, publish_all};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{inv, skos};
use invariant_engine::app::App;
use invariant_semantic::oxigraph::model::Term;
use invariant_semantic::store::{Changeset, RevisionKind};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

fn write(dir: &Path, source: &str, sql: &str) {
    Connection::open(dir.join(format!("{source}.db"))).unwrap().execute_batch(sql).unwrap();
}

/// The published statements, as text and in order.
fn everything(app: &App) -> BTreeSet<String> {
    app.ks.read().store.quads_for_pattern(None, None, None, None).flatten().map(|q| q.to_string()).collect()
}

/// Everything found, read, looked at and agreed to.
async fn build(app: &Arc<App>) {
    app.find_relations().await.unwrap();
    at_rest(app).await;
    let ids: Vec<String> = app.waiting_relations(None).into_iter().map(|p| p.id).collect();
    if !ids.is_empty() {
        app.accept_relations(&ids, "human:test").await.unwrap();
    }
    app.start_building(false, "human:test").unwrap();
    publish_all(app).await;
}

/// Tables that count their rows from one have the same numbers and nothing in common, and who
/// somebody talks to is no property of a customer.
#[tokio::test(flavor = "multi_thread")]
async fn counting_from_one_is_no_connection() {
    let tmp = tempfile::tempdir().unwrap();
    let mut sql = String::from("CREATE TABLE customers (customerID INTEGER PRIMARY KEY, companyName TEXT, contactName TEXT, region TEXT); CREATE TABLE employees (employeeID INTEGER PRIMARY KEY, employeeName TEXT, region TEXT);
        CREATE TABLE shippers (shipperID INTEGER PRIMARY KEY, companyName TEXT); CREATE TABLE orders (orderID INTEGER PRIMARY KEY, customerID INTEGER, employeeID INTEGER, shipVia INTEGER, amount REAL);");
    let part = ["Alder", "Birke", "Cedar", "Dahlie", "Esche", "Falken", "Ginster", "Holm", "Iris", "Kiefer"];
    let kind = ["Foods", "Tools", "Bikes", "Papers", "Optics", "Travel", "Toys", "Books", "Lamps", "Textiles"];
    for i in 1..=90 {
        sql += &format!("INSERT INTO customers VALUES ({i}, '{} {}', 'Jo {}mann', '{}');", part[i % 10], kind[i / 10 % 10], part[i / 10 % 10], ["North", "South", "East"][i % 3]);
    }
    for (i, name) in part.iter().enumerate().skip(1).take(9) {
        sql += &format!("INSERT INTO employees VALUES ({i}, 'Kim {name}berg', '{}');", ["North", "South", "East"][i % 3]);
    }
    for (i, name) in part.iter().enumerate().skip(1).take(3) {
        sql += &format!("INSERT INTO shippers VALUES ({i}, '{name} Freight');");
    }
    for i in 1..=400 {
        sql += &format!("INSERT INTO orders VALUES ({i}, {}, {}, {}, {}.5);", i * 7 % 90 + 1, i % 9 + 1, i % 3 + 1, i * 3);
    }
    write(tmp.path(), "shop", &sql);
    let app = connect(tmp.path(), &[("shop", "Shop")]).await;
    build(&app).await;
    let t = app.entity_types().into_iter().find(|t| t.slug == "customers").unwrap();
    assert_eq!(t.entries, 90, "{t:?}");
    let all = app.properties("customers").unwrap();
    for p in &all {
        println!("{} {:?} {:?}", p.title, p.role, p.fits.iter().map(|f| (&f.name, f.score, &f.because)).collect::<Vec<_>>());
    }
    let fits: BTreeSet<String> = all.iter().flat_map(|p| p.fits.iter().map(|f| f.name.clone())).collect();
    assert!(!fits.iter().any(|f| f.starts_with("employees.") || f.starts_with("shippers.") || f.ends_with(".employeeID") || f.ends_with(".shipVia")), "{fits:?}");
    assert!(!all.iter().any(|p| p.title.to_lowercase().contains("contact")) && !t.strategy.traits.keys().any(|k| k.contains("contact")), "{:?}", t.strategy);
}

const SHOP: &str = "CREATE TABLE customers (customer_no TEXT PRIMARY KEY, customer_name TEXT, town TEXT, vat_no TEXT);";
const CRM: &str = "CREATE TABLE customers (crm_id INTEGER PRIMARY KEY, customer TEXT, town TEXT, vat_no TEXT);";
const BOOKS: &str = "CREATE TABLE debtors (debtor TEXT PRIMARY KEY, debtor_name TEXT, town TEXT, vat_no TEXT); CREATE TABLE invoices (invoice INTEGER PRIMARY KEY, debtor TEXT REFERENCES debtors (debtor), amount REAL);";

/// Three systems that know mostly the same customers, each in its own way.
fn three(dir: &Path) {
    let (mut shop, mut crm, mut books) = (SHOP.to_string(), CRM.to_string(), BOOKS.to_string());
    let first = ["Alder", "Birke", "Cedar", "Dahlie", "Esche", "Falken", "Ginster", "Holm"];
    let second = ["Foods", "Tools", "Bikes", "Papers", "Optics"];
    let town = ["Leeds", "Porto", "Graz", "Malmö", "Cork", "Ghent", "Turku", "Basel", "Parma", "Brno", "Lyon", "Aarhus", "Vigo"];
    for i in 0..40usize {
        let (name, at, vat) = (format!("{} {}", first[i % 8], second[i / 8]), town[i % 13], format!("X{:07}", i * 7919 + 1_000_003));
        if i % 4 != 0 {
            shop += &format!("INSERT INTO customers VALUES ('S-{i:03}','{name}','{at}','{vat}');");
        }
        if i % 5 != 0 {
            crm += &format!("INSERT INTO customers VALUES ({},'{}','{at}',{});", i + 100, name.to_uppercase(), if i % 3 == 0 { "NULL".into() } else { format!("'{vat}'") });
        }
        if i % 6 != 0 {
            books += &format!("INSERT INTO debtors VALUES ('D{i}','{name} Ltd','{at}','{vat}');");
            for n in 0..i % 3 {
                books += &format!("INSERT INTO invoices VALUES ({},'D{i}',{}.25);", i * 10 + n, i * 3 + n);
            }
        }
    }
    for (source, sql) in [("shop", shop), ("crm", crm), ("books", books)] {
        write(dir, source, &sql);
    }
}

const TOGETHER: [&str; 3] = ["shop/shop/main/customers", "crm/crm/main/customers", "books/books/main/debtors"];

/// Which records are one thing, by where they are and their number.
fn grouped(app: &App, slug: &str) -> BTreeSet<BTreeSet<String>> {
    app.entity_groups(slug, "", false, 0, usize::MAX)
        .unwrap()
        .0
        .into_iter()
        .map(|g| g.records.iter().map(|r| format!("{} {}", r.table_iri.split("/source/").last().unwrap(), r.key)).collect())
        .collect()
}

/// One type for the three tables, whatever the search made of them.
async fn one_type(app: &Arc<App>) -> String {
    let t = app.entity_types().into_iter().filter(|t| t.on().count() > 0).max_by_key(|t| t.on().count()).unwrap();
    assert_eq!(t.on().map(|l| l.table.split("/source/").last().unwrap().to_string()).collect::<BTreeSet<_>>(), TOGETHER.map(String::from).into(), "{:?}", app.entity_types());
    t.slug
}

/// In which order the sources come changes nothing, and neither does doing everything again.
#[tokio::test(flavor = "multi_thread")]
async fn no_order_and_no_repetition_changes_the_result() {
    let tmp = tempfile::tempdir().unwrap();
    three(tmp.path());
    let mut all = vec![];
    for order in [["shop", "crm", "books"], ["books", "shop", "crm"], ["crm", "books", "shop"]] {
        let app = connect(tmp.path(), &order.map(|s| (s, s))).await;
        build(&app).await;
        let slug = one_type(&app).await;
        let t = app.entity_type(&slug).unwrap();
        println!("{order:?}: {slug} {} {:?}", t.entries, t.strategy.traits);
        let mut relationships: Vec<(String, usize)> = app.relationship_types().into_iter().map(|r| (r.title, r.published)).collect();
        relationships.sort();
        all.push((slug.clone(), t.entries, grouped(&app, &slug), relationships));

        // Everything again: nothing waits, and no statement is different.
        let (before, head) = (everything(&app), app.ks.head());
        build(&app).await;
        let after = everything(&app);
        assert!(before == after, "new: {:#?}, gone: {:#?}", after.difference(&before).take(10).collect::<Vec<_>>(), before.difference(&after).take(10).collect::<Vec<_>>());
        assert_eq!(app.ks.head(), head, "and no revision says so");
    }
    assert!(all[0].2.iter().filter(|g| g.len() == 3).count() >= 15, "{:?}", all[0].2);
    assert_eq!(all[0], all[1]);
    assert_eq!(all[0], all[2]);
}

/// The record in a table with this key, as the search shows it.
fn record(app: &App, slug: &str, table: &str, key: &str) -> (String, String) {
    let all = app.entity_groups(slug, "", false, 0, usize::MAX).unwrap().0;
    let r = all.iter().flat_map(|g| &g.records).find(|r| r.key == key && r.table_iri.ends_with(table)).unwrap_or_else(|| panic!("{table} {key}"));
    (r.table_iri.clone(), r.key.clone())
}

/// The published entity that a value in a column denotes, with its name.
fn denotes(app: &App, table: &str, column: &str, value: &str) -> Option<(String, String)> {
    let v = app.ks.read();
    let value = format!("https://example.test/source/{}/{table}/{column}/value/{value}", table.split('/').next()?);
    let e = v.store.iri(&value, inv::DENOTES)?;
    let label = v.store.text(&e, skos::PREF_LABEL)?;
    Some((e, label))
}

/// Everything that the published graph points at in its own entities is there.
fn nothing_dangles(app: &App) {
    let v = app.ks.read();
    let own = format!("{}entity/", "https://example.test/");
    let lost: Vec<String> = v
        .store
        .quads_for_pattern(None, None, None, None)
        .flatten()
        .filter(|q| matches!(&q.object, Term::NamedNode(o) if o.as_str().starts_with(&own) && v.store.about(o.as_str()).is_empty()))
        .map(|q| q.to_string())
        .take(5)
        .collect();
    assert!(lost.is_empty(), "{lost:#?}");
}

/// Data changes: what it touches changes, what somebody decided stays, and the rest is left alone.
#[tokio::test(flavor = "multi_thread")]
async fn changes_in_the_data_touch_what_they_concern() {
    let tmp = tempfile::tempdir().unwrap();
    three(tmp.path());
    // Two customers of one name in one system are two, also when another system has only one of them.
    write(tmp.path(), "shop", "INSERT INTO customers VALUES ('S-900','Iris Lamps','Leeds','X9000001'),('S-901','Iris Lamps','Porto','X9000002'),('S-902','Kiefer Toys','Graz',NULL);");
    write(tmp.path(), "crm", "INSERT INTO customers VALUES (900,'Iris Lamps','Porto','X9000002'),(902,'K. T. Trading','Graz',NULL);");
    let app = connect(tmp.path(), &["shop", "crm", "books"].map(|s| (s, s))).await;
    build(&app).await;
    let slug = one_type(&app).await;
    let (leeds, porto) = (denotes(&app, "shop/main/customers", "customer_no", "S-900").unwrap(), denotes(&app, "shop/main/customers", "customer_no", "S-901").unwrap());
    assert_ne!(leeds.0, porto.0, "one name, two things");
    assert_ne!(leeds.1, porto.1, "and each is told apart by its name");
    assert_eq!(denotes(&app, "crm/main/customers", "crm_id", "900").unwrap().0, porto.0, "the number says which one");

    // Two decisions that no rule would make: these are one, and those are two.
    let at = |t: &str, k: &str| record(&app, &slug, t, k);
    app.decide_entities(&slug, &[(at("shop/main/customers", "S-902"), at("crm/main/customers", "902"))], true, "human:test").await.unwrap();
    app.decide_entities(&slug, &[(at("shop/main/customers", "S-001"), at("crm/main/customers", "101"))], false, "human:test").await.unwrap();
    crate::review::publish_entities(&app, &slug).await.unwrap();
    let one = denotes(&app, "shop/main/customers", "customer_no", "S-902").unwrap().0;
    let kept = |app: &App| {
        assert_eq!(denotes(app, "crm/main/customers", "crm_id", "902").unwrap().0, one, "somebody said that they are one");
        assert_ne!(denotes(app, "shop/main/customers", "customer_no", "S-001").unwrap().0, denotes(app, "crm/main/customers", "crm_id", "101").unwrap().0, "somebody said that they are two");
    };
    kept(&app);
    nothing_dangles(&app);

    // Each group says why its records are one.
    for g in app.entity_groups(&slug, "", true, 0, usize::MAX).unwrap().0 {
        assert_eq!(g.because.len(), g.records.len() - 1, "{g:?}");
        assert!(g.because.iter().all(|b| !b.why.is_empty() && b.why.as_ref() != "Published as one"), "{:?}", g.because);
    }
    let said = app.entity_groups(&slug, "K. T. Trading", true, 0, 1).unwrap().0.remove(0);
    assert_eq!(said.because[0].why.as_ref(), "A person said so");

    // One is called differently, one is new, and one is gone with its invoices.
    let (renamed, gone) = (denotes(&app, "shop/main/customers", "customer_no", "S-002").unwrap(), denotes(&app, "books/main/debtors", "debtor", "D5").unwrap());
    let before = everything(&app);
    write(
        tmp.path(),
        "shop",
        "UPDATE customers SET customer_name = 'Cedar Garden Foods' WHERE customer_no = 'S-002'; INSERT INTO customers VALUES ('S-950','Lerche Kites','Vigo','X9500000'); DELETE FROM customers WHERE customer_no = 'S-005';",
    );
    write(tmp.path(), "crm", "UPDATE customers SET customer = 'CEDAR GARDEN FOODS' WHERE crm_id = 102; DELETE FROM customers WHERE crm_id = 105;");
    write(tmp.path(), "books", "UPDATE debtors SET debtor_name = 'Cedar Garden Foods Ltd' WHERE debtor = 'D2'; DELETE FROM invoices WHERE debtor = 'D5'; DELETE FROM debtors WHERE debtor = 'D5';");
    build(&app).await;
    let after = everything(&app);
    let now = denotes(&app, "shop/main/customers", "customer_no", "S-002").unwrap();
    assert_eq!(now.0, renamed.0, "it keeps its address");
    assert!(now.1.to_lowercase().contains("garden"), "{now:?}");
    assert_eq!(denotes(&app, "shop/main/customers", "customer_no", "S-950").unwrap().1, "Lerche Kites");
    assert!(app.ks.read().store.about(&gone.0).is_empty() && denotes(&app, "books/main/debtors", "debtor", "D5").is_none(), "nobody lists it any more");
    kept(&app);
    nothing_dangles(&app);
    // Nothing was said again or differently about the others.
    let fresh = denotes(&app, "shop/main/customers", "customer_no", "S-950").unwrap().0;
    let elsewhere = |q: &&String| ![&renamed.0, &gone.0, &fresh].iter().any(|e| q.contains(e.as_str())) && !["/S-005", "/105", "/D5", "/S-950", "graph/system/"].iter().any(|k| q.contains(k));
    let (new, lost): (Vec<&String>, Vec<&String>) = (after.difference(&before).filter(elsewhere).collect(), before.difference(&after).filter(elsewhere).collect());
    println!("{} statements before, {} new, {} gone", before.len(), after.difference(&before).count(), before.difference(&after).count());
    assert!(new.is_empty() && lost.is_empty(), "{new:#?} {lost:#?}");

    // A name that a person gave stays, whatever the tables say from now on.
    let named: String = format!("<{}> <{}> \"Our cedar friends\" <https://example.test/graph/entities/{slug}> .\n", renamed.0, skos::PREF_LABEL.as_str());
    let old = after.iter().find(|q| q.contains(&renamed.0) && q.contains("prefLabel")).unwrap();
    app.ks.publish(Changeset::from_nquads(&named, &format!("{old} .\n")).unwrap(), RevisionKind::Publish, "human:test", "A better name", vec![]).unwrap();
    write(tmp.path(), "shop", "UPDATE customers SET customer_name = 'Cedar Garden Food' WHERE customer_no = 'S-002';");
    build(&app).await;
    assert_eq!(denotes(&app, "shop/main/customers", "customer_no", "S-002").unwrap(), (renamed.0.clone(), "Our cedar friends".to_string()));

    // A source that is taken away leaves what the others say.
    app.remove_source("crm").await.unwrap();
    assert!(denotes(&app, "shop/main/customers", "customer_no", "S-002").is_some());
    assert!(app.engine.sql("SELECT count(*) FROM shop.main.customers", &Default::default(), 1, false).await.is_ok());
}
