//! A sales table with the keys of customers, employees, shippers and products side by side, as
//! every warehouse has one. What is in one row belongs together and is not the same.

use crate::discovery::connect;
use crate::properties::{agree, column, property};
use crate::review::{at_rest, publish_all, switch, waiting};
use invariant_engine::app::App;
use invariant_engine::discovery::Chosen;
use invariant_engine::discovery::directory::EntryFilter;
use invariant_engine::discovery::extraction::As;
use invariant_engine::discovery::properties::{PropertyRole, Spec};
use invariant_engine::effect::What;
use invariant_engine::names::Sees;
use invariant_semantic::export::read_any;
use invariant_semantic::oxigraph::model::NamedNode;
use invariant_semantic::review::{Proposal, ProposalKind, Status};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const CUSTOMERS: usize = 91;

pub fn build(dir: &Path) {
    let c = Connection::open(dir.join("shop.db")).unwrap();
    c.execute_batch(
        "CREATE TABLE dim_customer (customerID TEXT, companyName TEXT, contactTitle TEXT, city TEXT, country TEXT);
        CREATE TABLE dim_employee (employeeID INTEGER, employeeName TEXT, title TEXT, city TEXT, reportsTo INTEGER);
        CREATE TABLE dim_shipper (shipperID INTEGER, companyName TEXT);
        CREATE TABLE dim_product (productID INTEGER, productName TEXT, unitPrice REAL, categoryName TEXT);
        CREATE TABLE fact_sales (orderID INTEGER, customerID TEXT, employeeID INTEGER, shipperID INTEGER, productID INTEGER, quantity INTEGER, unitPrice REAL)",
    )
    .unwrap();
    for i in 0..CUSTOMERS {
        let (key, name) = customer(i);
        c.execute(
            "INSERT INTO dim_customer VALUES (?,?,?,?,?)",
            (key, name, ["Owner", "Sales Agent", "Buyer"][i % 3], ["Lyon", "Bergen", "Turin", "Graz", "Porto"][i % 5], ["France", "Norway", "Italy", "Austria", "Portugal"][i % 5]),
        )
        .unwrap();
    }
    for i in 0..9i64 {
        c.execute("INSERT INTO dim_employee VALUES (?,?,?,?,?)", (i + 1, format!("Person {}", (b'A' + i as u8) as char), "Sales", "Lyon", (i > 0).then_some(i / 4 + 1))).unwrap();
    }
    for (i, n) in ["Fast Freight", "Blue Parcel", "North Line"].iter().enumerate() {
        c.execute("INSERT INTO dim_shipper VALUES (?,?)", (i as i64 + 1, n)).unwrap();
    }
    for i in 0..77i64 {
        c.execute("INSERT INTO dim_product VALUES (?,?,?,?)", (i + 1, format!("Article {i}"), 3.5 + i as f64, ["Drinks", "Fish", "Bread"][i as usize % 3])).unwrap();
    }
    for i in 0..900usize {
        // Two customers never bought anything, and prices change.
        c.execute(
            "INSERT INTO fact_sales VALUES (?,?,?,?,?,?,?)",
            ((10_000 + i / 3) as i64, customer(i * 7 % (CUSTOMERS - 2)).0, (i * 5 % 9 + 1) as i64, (i % 3 + 1) as i64, (i * 11 % 77 + 1) as i64, (i % 9 + 1) as i64, 3.0 + (i % 50) as f64),
        )
        .unwrap();
    }
    // Another system that counts something else in the same way, and calls a number the same.
    let c = Connection::open(dir.join("office.db")).unwrap();
    c.execute_batch("CREATE TABLE rooms (room_no INTEGER PRIMARY KEY, room TEXT); CREATE TABLE tickets (ticket INTEGER PRIMARY KEY, customerID TEXT, room_no INTEGER)").unwrap();
    for i in 0..91i64 {
        c.execute("INSERT INTO rooms VALUES (?,?)", (i + 1, format!("Room {i}"))).unwrap();
        c.execute("INSERT INTO tickets VALUES (?,?,?)", (i + 1, format!("T{:05}", i * 13), i + 1)).unwrap();
    }
}

fn customer(i: usize) -> (String, String) {
    let letter = |n: usize| (b'A' + (n % 26) as u8) as char;
    let key: String = [i * 7, i / 3 + 4, i * 11 + 2, i / 26 + i, i * 3 + 1].into_iter().map(letter).collect();
    (key.clone(), format!("{}{} Trading", key[..1].to_uppercase(), key[1..].to_lowercase()))
}

/// What somebody imported or a model wrote: a column that belongs to a whole table.
pub fn point_at_table(app: &Arc<App>, from: &str, table: &str) {
    // In R2RML: a referencing object map to the table, with no join condition.
    let (column, table) = (column(app, from), column(app, table).rsplit_once('/').unwrap().0.to_string());
    let (key, g) = (format!("{column}#key/table"), "<https://example.test/graph/mappings/default>");
    let rr = "http://www.w3.org/ns/r2rml#";
    let text = format!("<{key}> <{rr}predicate> <{column}> {g} .\n<{key}> <{rr}objectMap> <{key}/to> {g} .\n<{key}/to> <{rr}parentTriplesMap> <{table}#rows> {g} .\n");
    app.import_rdf_as(read_any(text.as_bytes(), "x.nq").unwrap(), "human:test", "It belongs to a table", Sees::All).unwrap();
}

/// The type that a table lists, published.
pub async fn listed(app: &Arc<App>, table: &str) -> String {
    let end = format!("/{table}");
    let t = app.entity_types().into_iter().find(|t| t.on().any(|l| l.table.ends_with(&end))).unwrap_or_else(|| panic!("nothing lists {table}"));
    app.start_entities(vec![t.slug.clone()], Some("human:test".into())).unwrap();
    publish_all(app).await;
    t.slug
}

pub async fn shop(dir: &Path) -> Arc<App> {
    build(dir);
    let app = connect(dir, &[("shop", "Shop"), ("office", "Office")]).await;
    app.find_relations().await.unwrap();
    let ids: Vec<String> = app.waiting_relations(None).into_iter().map(|p| p.id).collect();
    app.accept_relations(&ids, "human:test").await.unwrap();
    app
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_in_one_row_is_not_the_same() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    for from in ["dim_customer.customerID", "dim_employee.employeeID", "dim_shipper.shipperID"] {
        point_at_table(&app, from, "fact_sales.orderID");
    }
    let mut wrong = vec![];
    for (table, key, right) in [("dim_customer", "customerID", "fact_sales.customerID"), ("dim_shipper", "shipperID", "fact_sales.shipperID"), ("dim_product", "productID", "fact_sales.productID")] {
        let slug = listed(&app, table).await;
        let all = app.properties(&slug).unwrap();
        let id = all.iter().find(|p| p.role == PropertyRole::Identifier && p.columns.iter().any(|c| c.name == format!("{table}.{key}"))).unwrap();
        for p in &all {
            for f in &p.fits {
                println!("{slug} {} {} {} {} {}", p.title, f.name, f.score, f.likely, f.because);
            }
        }
        let good = id.fits.iter().find(|f| f.name == right).unwrap_or_else(|| panic!("{right}: {:?}", id.fits));
        assert!(good.likely && good.because.contains("compared values"), "it says what was compared: {good:?}");
        wrong.extend(id.fits.iter().filter(|f| f.name != right).map(|f| format!("{slug}: {} ({})", f.name, f.because)));
        // The price in a sale is that of the day, and a shipper is not called like a customer.
        wrong.extend(all.iter().filter(|p| p.role != PropertyRole::Identifier).flat_map(|p| p.fits.iter().filter(|f| f.likely).map(|f| format!("{slug} {}: {}", p.title, f.name))));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // Somebody may still say so, and it is kept when everything is looked for again.
    let slug = app.entity_types().into_iter().find(|t| t.on().any(|l| l.table.ends_with("/dim_customer"))).unwrap().slug;
    let columns = vec![column(&app, "dim_customer.customerID"), column(&app, "fact_sales.customerID")];
    let p = app.propose_property(&slug, Spec { title: "Customer number".into(), role: PropertyRole::Identifier, columns, ..Default::default() }, "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    app.find_relations().await.unwrap();
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(&app).await;
    let mine = property(&app, &slug, "Customer number");
    assert!(mine.columns.len() == 2 && mine.fits.is_empty(), "{mine:?}");
}

fn waits(app: &App, key: &str) -> Option<Proposal> {
    app.review.list().into_iter().find(|p| p.key == key && p.status == Status::Pending)
}

fn relations(app: &App) -> usize {
    let g = NamedNode::new("https://example.test/graph/entities/relationships").unwrap();
    app.ks.read().store.quads_for_pattern(None, None, None, Some(g.as_ref().into())).flatten().filter(|q| q.subject.to_string().contains("/entity/")).count()
}

fn addresses(app: &App, slug: &str) -> BTreeSet<String> {
    app.entity_set(&app.entity_type(slug).unwrap().list).into_iter().map(|e| e.iri).collect()
}

/// Reads everything again and does not agree to anything.
async fn again(app: &Arc<App>) {
    app.start_building(false, "human:test").unwrap();
    at_rest(app).await;
}

/// Customers with their cities, countries and titles, published.
async fn with_relations(dir: &Path) -> (Arc<App>, String) {
    let app = shop(dir).await;
    for c in ["dim_customer.city", "dim_customer.country", "dim_customer.contactTitle"] {
        switch(&app, &column(&app, c), true).await.unwrap();
    }
    let slug = listed(&app, "dim_customer").await;
    publish_all(&app).await;
    again(&app).await;
    publish_all(&app).await;
    assert!(relations(&app) >= 2 * CUSTOMERS, "{} relationships", relations(&app));
    (app, slug)
}

/// Nothing changed in the sources, so nobody is asked anything, however often it is looked at.
#[tokio::test(flavor = "multi_thread")]
async fn looking_again_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, _) = with_relations(tmp.path()).await;
    let head = app.ks.head();
    for _ in 0..2 {
        again(&app).await;
        let waiting: Vec<String> = waiting(&app).into_iter().map(|p| format!("{}: {:?}", p.title, app.effect(&app.review.whole(&p).unwrap().changeset().unwrap()))).collect();
        assert!(waiting.is_empty(), "{waiting:#?}");
    }
    assert_eq!(app.ks.head(), head);
}

/// The key column was switched off, so no row says which customer it is. What is known about the
/// customers stays, and they are the same ones when the column is read again.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_read_is_not_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, slug) = with_relations(tmp.path()).await;
    let (before, had) = (addresses(&app, &slug), relations(&app));
    let key = column(&app, "dim_customer.customerID");
    let head = app.ks.head();
    app.extract_as(&key, As::Nothing, "human:test").await.unwrap();
    let p = waiting(&app).into_iter().find(|p| p.kind == ProposalKind::Unbinding).unwrap();
    let effect = app.effect(&app.review.whole(&p).unwrap().changeset().unwrap());
    println!("OFF {effect:#?}");
    assert!(effect.warnings.iter().any(|w| w.contains("91 of 91 values of dim_customer.customerID no longer name an entity")), "{effect:?}");
    app.approve_and_publish(&[p.id], "human:reviewer", None).await.unwrap();
    at_rest(&app).await;
    again(&app).await;
    if let Some(p) = waits(&app, "entity-relations") {
        panic!("{} {:?}", p.title, p.evidence)
    }
    assert_eq!(relations(&app), had);

    // Read again they get their rows back, and not another address.
    let e = app.extract_of(&key).unwrap();
    println!("OPTIONS {:?} {:?} {}", e.now, e.options, e.why);
    app.extract_as(&key, *e.options.iter().find(|o| **o != As::Nothing).unwrap(), "human:test").await.unwrap();
    at_rest(&app).await;
    let slug = app.entity_types().into_iter().find(|t| t.on().any(|l| l.table.ends_with("/dim_customer"))).unwrap().slug;
    if let Some(p) = waits(&app, &format!("entities:{slug}")) {
        let cs = app.review.whole(&p).unwrap().changeset().unwrap();
        println!("AGAIN {} {:#?} {:#?}", p.title, p.evidence, app.effect(&cs));
        assert!(cs.removed.is_empty(), "{:?}", &cs.removed[..3]);
    }
    publish_all(&app).await;
    assert_eq!(addresses(&app, &slug), before);
    assert_eq!(relations(&app), had);

    // Back to before all that, and everything is there.
    app.rollback(head, "human:test").unwrap();
    assert_eq!((addresses(&app, &slug), relations(&app)), (before, had));
}

/// A source that fails takes nothing away, and rows that are really gone are said to be.
#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_fails_takes_nothing_away() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, slug) = with_relations(tmp.path()).await;
    let db = Connection::open(tmp.path().join("shop.db")).unwrap();
    db.execute_batch("ALTER TABLE dim_customer RENAME TO away").unwrap();
    app.start_building(false, "human:test").unwrap();
    while app.entity_progress().running {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    println!("{:?}", app.entity_progress().errors);
    assert!(waiting(&app).is_empty(), "{:?}", waiting(&app).iter().map(|p| &p.title).collect::<Vec<_>>());

    db.execute_batch("ALTER TABLE away RENAME TO dim_customer; DELETE FROM dim_customer WHERE rowid <= 3; UPDATE dim_customer SET city = 'Lyon' WHERE rowid = 5; DELETE FROM fact_sales WHERE customerID NOT IN (SELECT customerID FROM dim_customer)").unwrap();
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    at_rest(&app).await;
    let p = waits(&app, &format!("entities:{slug}")).unwrap();
    let effect = app.effect(&app.review.whole(&p).unwrap().changeset().unwrap());
    println!("{} {:#?} {effect:#?}", p.title, p.evidence);
    let line = effect.lines.iter().find(|l| l.what == What::Entities).unwrap();
    assert!((line.added, line.removed) == (0, 3) && line.examples.len() == 3 && effect.warnings.is_empty(), "{effect:?}");
    assert!(p.evidence.iter().any(|e| e.detail == "3 are no longer in dim_customer.customerID"), "{:?}", p.evidence);
    agree(&app, p).await;
    let p = waits(&app, "entity-relations").unwrap();
    println!("{} {:#?}", p.title, p.evidence);
    assert!(p.title.contains("1 changed") && p.title.contains("taken away"), "{}", p.title);
    let had = relations(&app);
    agree(&app, p).await;
    assert!(relations(&app) < had && relations(&app) >= 2 * (CUSTOMERS - 3), "{} of {had}", relations(&app));
}

/// As many as a list of entities has.
fn listed_as(app: &App, sees: Sees, state: &str, list: Option<&str>) -> usize {
    let l = app.entities(&EntryFilter { state: state.into(), list: list.map(String::from), limit: Some(100_000), ..Default::default() }, sees);
    assert_eq!(l.entries.len(), l.total);
    // Dictionaries are listed with them, and counted as no things.
    let codes: usize = l.entries.iter().filter(|e| list.is_none() && l.dictionaries.contains(&e.kind.list)).count();
    if list.is_none() {
        assert_eq!(l.kinds.iter().map(|k| k.1).sum::<usize>(), l.total, "{state}");
    }
    l.total - codes
}

/// Every number is as long as the list it leads to, whoever counts.
fn counts_agree(app: &Arc<App>) {
    for sees in [Sees::All, Sees::Open] {
        let (n, page) = (app.totals(sees), app.discover_page(sees));
        assert_eq!(n, page.counts);
        assert_eq!((n.entities, n.linked_entities, n.entities - n.in_data), (listed_as(app, sees, "", None), listed_as(app, sees, "linked", None), listed_as(app, sees, "absent", None)));
        assert_eq!(page.tiles.iter().map(|t| t.entries).sum::<usize>(), n.entities);
        for t in &page.tiles {
            assert_eq!((t.entries, t.entries - t.in_data), (listed_as(app, sees, "", Some(&t.list)), listed_as(app, sees, "absent", Some(&t.list))), "{}", t.title);
        }
    }
    let n = app.totals(Sees::Open);
    assert_eq!(n.relationships, relations(app), "as many statements as the graph has");
    assert_eq!(app.relationship_types().iter().map(|r| r.published).sum::<usize>(), n.relationships);
    assert_eq!(n.table_relationships, app.relations().len());
    let said = |id: &str| app.discovery_stages().into_iter().find(|s| s.id == id).unwrap().found;
    assert!(
        said("entities").starts_with(&format!("{} entities", n.entities)) && said("relationships").starts_with(&format!("{} between", n.relationships)),
        "{} {}",
        said("entities"),
        said("relationships")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn every_count_is_the_same_everywhere() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, _) = with_relations(tmp.path()).await;
    counts_agree(&app);
    let before = app.totals(Sees::Open);
    assert!(before.entities >= CUSTOMERS && before.in_data == before.entities, "{before:?}");
    // A column that belongs to a table is no key of it.
    point_at_table(&app, "dim_shipper.shipperID", "fact_sales.orderID");
    assert_eq!(app.totals(Sees::Open).table_relationships, before.table_relationships);

    // Published and not in the data at the moment are still published, and said to be so.
    app.extract_as(&column(&app, "dim_customer.customerID"), As::Nothing, "human:test").await.unwrap();
    publish_all(&app).await;
    let after = app.totals(Sees::Open);
    println!("{before:?}\n{after:?}");
    assert_eq!((after.entities, after.relationships), (before.entities, before.relationships));
    assert!(after.in_data < before.in_data, "{after:?}");
    counts_agree(&app);
}

/// What somebody said by hand is there after everything was found again, also where the
/// discovery would never have come to it.
#[tokio::test(flavor = "multi_thread")]
async fn what_somebody_said_survives() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, slug) = with_relations(tmp.path()).await;
    let key = app.properties(&slug).unwrap().into_iter().find(|p| p.role == PropertyRole::Identifier).unwrap();
    let mut columns: Vec<String> = key.columns.iter().map(|c| c.column.clone()).chain([column(&app, "fact_sales.customerID")]).collect();
    columns.dedup();
    let p = app.propose_property(&slug, Spec { iri: Some(key.iri.clone()), title: "Customer key".into(), role: PropertyRole::Identifier, columns, ..Default::default() }, "human:test").await.unwrap();
    agree(&app, p).await;
    let p = app.propose_property(&slug, Spec { title: "Handled as".into(), columns: vec![column(&app, "dim_customer.contactTitle")], ..Default::default() }, "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    let known = |app: &App| {
        let mut all: Vec<(String, usize, Vec<String>)> = app.properties(&slug).unwrap().into_iter().map(|p| (p.title, p.values, p.columns.into_iter().map(|c| c.column).collect())).collect();
        all.iter_mut().for_each(|p| p.2.sort());
        all.sort();
        (all, addresses(app, &slug), relations(app))
    };
    let before = known(&app);
    assert!(before.0.iter().any(|p| p.0 == "Customer key" && p.2.contains(&column(&app, "fact_sales.customerID"))) && before.0.iter().any(|p| p.0 == "Handled as" && p.1 > 0), "{:?}", before.0);
    for _ in 0..2 {
        again(&app).await;
        publish_all(&app).await;
        assert_eq!(known(&app), before);
    }
    counts_agree(&app);
}

/// What somebody chooses is there at once, also while the types are being worked out, and two
/// people who choose at the same time do not undo each other.
#[tokio::test(flavor = "multi_thread")]
async fn a_choice_is_never_overtaken() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    let slugs: Vec<String> = app.entity_types().into_iter().filter(|t| !t.off).map(|t| t.slug).take(2).collect();
    assert_eq!(slugs.len(), 2);
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    app.entity_types();
                    app.totals(Sees::Open);
                }
            });
        }
        let people: Vec<_> = slugs
            .iter()
            .map(|slug| {
                s.spawn(|| {
                    (0..60)
                        .filter(|i| {
                            let off = i % 2 == 0;
                            app.choose_entity_type(Some(slug), Chosen { off, ..Default::default() }).unwrap();
                            app.entity_type(slug).is_ok_and(|t| t.off == off)
                        })
                        .count()
                })
            })
            .collect();
        let seen: Vec<usize> = people.into_iter().map(|p| p.join().unwrap_or_default()).collect();
        done.store(true, Ordering::Relaxed);
        assert_eq!(seen, [60, 60]);
    });
}
