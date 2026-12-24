//! The same steps for fields that have nothing to do with each other. Nothing in the engine knows
//! any of them: what differs is only the data and what a person says about it.

use crate::discovery::connect;
use crate::properties::{agree, column, property};
use crate::review::{at_rest, publish_all};
use invariant_core::graph::Lookup;
use invariant_core::identity::Ignore;
use invariant_engine::app::App;
use invariant_engine::discovery::Chosen;
use invariant_engine::discovery::extraction::As;
use invariant_engine::discovery::findings::Action;
use invariant_engine::discovery::properties::{PropertyRole, Spec, Standing};
use invariant_engine::names::Sees;
use invariant_query::uploads::UploadRequest;
use rusqlite::Connection;
use serde_json::json;
use std::sync::Arc;

struct Field {
    sql: &'static str,
    title: &'static str,
    ids: &'static [&'static str],
    label: Option<&'static str>,
    ignore: &'static [Ignore],
    /// How many there are, without and with what somebody said does not matter.
    entities: (usize, usize),
    attribute: (&'static str, &'static str, &'static str),
    /// A raw value in a column, what it is called, and its attribute.
    example: (&'static str, &'static str, &'static str, &'static str),
}

const FIELDS: [Field; 6] = [
    Field {
        sql: "CREATE TABLE permits (id INTEGER PRIMARY KEY, ags TEXT, kind TEXT); INSERT INTO permits (ags, kind) VALUES ('05315000','house'),('05315000','road'),('09162000','house'),('02000000','bridge');
              CREATE TABLE census (ags INTEGER, town TEXT, inhabitants INTEGER); INSERT INTO census VALUES (5315000,'Köln',1085664),(9162000,'München',1512491),(2000000,'Hamburg',1892122);",
        title: "Municipality", ids: &["permits.ags", "census.ags"], label: Some("census.town"), ignore: &[Ignore::LeadingZeros], entities: (6, 3),
        attribute: ("Population", "census.inhabitants", "integer"), example: ("permits.ags", "05315000", "Köln", "1085664"),
    },
    Field {
        sql: "CREATE TABLE downtime (at TEXT, machine_no TEXT, minutes INTEGER); INSERT INTO downtime VALUES ('2026-01-01','PR-100',12),('2026-01-02','PR-100',7),('2026-01-02','ML-7',30);
              CREATE TABLE asset_book (asset TEXT, description TEXT, power_kw REAL); INSERT INTO asset_book VALUES ('pr-100','Hydraulic press',55.5),('ml-7','Milling centre',22.0),('ro-1','Robot arm',4.2);",
        title: "Machine", ids: &["downtime.machine_no", "asset_book.asset"], label: Some("asset_book.description"), ignore: &[Ignore::Case], entities: (5, 3),
        attribute: ("Power", "asset_book.power_kw", "decimal"), example: ("downtime.machine_no", "PR-100", "Hydraulic press", "55.5"),
    },
    Field {
        sql: "CREATE TABLE stock (batch INTEGER PRIMARY KEY, cas_no TEXT, kg REAL); INSERT INTO stock (cas_no, kg) VALUES ('67-64-1',20),('67-64-1',35),('64-17-5',800),('7732-18-5',1000);
              CREATE TABLE safety (cas TEXT, substance TEXT, flash_point REAL); INSERT INTO safety VALUES ('67-64-1','Acetone',-20),('64-17-5','Ethanol',13);",
        title: "Chemical substance", ids: &["stock.cas_no", "safety.cas"], label: Some("safety.substance"), ignore: &[], entities: (3, 3),
        attribute: ("Flash point", "safety.flash_point", "decimal"), example: ("stock.cas_no", "67-64-1", "Acetone", "-20.0"),
    },
    Field {
        // `0080` and `80` are two stations, and so are `FF` and `ff`.
        sql: "CREATE TABLE stops (train TEXT, station_code TEXT, minute INTEGER); INSERT INTO stops VALUES ('RE1','0080',3),('RE1','80',9),('RE2','FF',4),('RE2','ff',20),('RE3','FF',5);
              CREATE TABLE platforms (station TEXT, platforms INTEGER); INSERT INTO platforms VALUES ('0080',4),('80',2),('FF',25),('ff',1);",
        title: "Railway station", ids: &["stops.station_code", "platforms.station"], label: None, ignore: &[], entities: (4, 4),
        attribute: ("Platforms", "platforms.platforms", "integer"), example: ("stops.station_code", "FF", "FF", "25"),
    },
    Field {
        sql: "CREATE TABLE steps (process TEXT, step INTEGER, minutes INTEGER); INSERT INTO steps VALUES ('P 10',1,5),('P 10',2,15),('P 20',1,45);
              CREATE TABLE quality (process_id TEXT, called TEXT, scrap REAL); INSERT INTO quality VALUES ('P-10','Injection moulding',1.5),('P-20','Annealing',0.3);",
        title: "Manufacturing process", ids: &["steps.process", "quality.process_id"], label: Some("quality.called"), ignore: &[Ignore::Separators], entities: (4, 2),
        attribute: ("Scrap rate", "quality.scrap", "decimal"), example: ("steps.process", "P 10", "Injection moulding", "1.5"),
    },
    Field {
        // The same paper with small and large letters, and two papers of the same title.
        sql: "CREATE TABLE citations (id INTEGER PRIMARY KEY, cited_doi TEXT, year INTEGER); INSERT INTO citations (cited_doi, year) VALUES ('10.1000/ABC.1',2021),('10.1000/abc.2',2022),('10.1000/ABC.1',2023);
              CREATE TABLE library (doi TEXT, heading TEXT, pages INTEGER); INSERT INTO library VALUES ('10.1000/abc.1','On the shape of clouds',14),('10.1000/abc.2','Editorial',2),('10.1000/abc.3','Editorial',3);",
        title: "Scientific publication", ids: &["citations.cited_doi", "library.doi"], label: Some("library.heading"), ignore: &[Ignore::Case], entities: (4, 3),
        attribute: ("Pages", "library.pages", "integer"), example: ("citations.cited_doi", "10.1000/ABC.1", "On the shape of clouds", "14"),
    },
];

async fn world(sql: &str) -> (tempfile::TempDir, Arc<App>) {
    let tmp = tempfile::tempdir().unwrap();
    Connection::open(tmp.path().join("data.db")).unwrap().execute_batch(sql).unwrap();
    let app = connect(tmp.path(), &[("data", "Data")]).await;
    (tmp, app)
}

/// A new type, read and agreed to.
async fn made(app: &Arc<App>, title: &str, ids: &[&str], label: Option<&str>) -> String {
    let ids: Vec<String> = ids.iter().map(|c| column(app, c)).collect();
    let slug = app.new_type(title, &ids, label.map(|l| column(app, l)).as_deref()).unwrap();
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(app).await;
    slug
}

fn names(app: &App, slug: &str) -> Vec<String> {
    let mut out: Vec<String> = app.entity_set(&app.entity_type(slug).unwrap().list).into_iter().map(|e| e.label).collect();
    out.sort();
    out
}

fn called(app: &App, slug: &str, name: &str) -> String {
    app.entity_set(&app.entity_type(slug).unwrap().list).into_iter().find(|e| e.label == name).unwrap_or_else(|| panic!("{name}: {:?}", names(app, slug))).iri
}

fn attribute(title: &str, datatype: &str, columns: Vec<String>) -> Spec {
    Spec { title: title.into(), role: PropertyRole::Attribute, datatype: Some(datatype.into()), columns, ..Default::default() }
}

async fn works_for(f: &Field) {
    let (_tmp, app) = world(f.sql).await;
    let slug = made(&app, f.title, f.ids, f.label).await;
    assert_eq!(app.entity_type(&slug).unwrap().entries, f.entities.0, "{}: exactly as written: {:?}", f.title, names(&app, &slug));

    // What identifies them is a property like any other. How it is compared is said there.
    let columns: Vec<String> = f.ids.iter().map(|c| column(&app, c)).collect();
    let key = Spec { title: format!("{} number", f.title), role: PropertyRole::Identifier, columns, ignore: Some(f.ignore.to_vec()), ..Default::default() };
    let p = app.propose_property(&slug, key, "human:test").await.unwrap();
    agree(&app, p).await;
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(&app).await;
    assert_eq!(app.entity_type(&slug).unwrap().entries, f.entities.1, "{}: as somebody said: {:?}", f.title, names(&app, &slug));

    let (title, from, datatype) = f.attribute;
    let p = app.propose_property(&slug, attribute(title, datatype, vec![column(&app, from)]), "human:test").await.unwrap();
    println!("{} {:#?}", f.title, p.evidence);
    agree(&app, p).await;
    publish_all(&app).await;
    assert_eq!(property(&app, &slug, title).standing, Standing::Live);

    // The same in SQL, in SPARQL and on its page, from a raw value of another table.
    let (at, raw, name, value) = f.example;
    let (table, col) = at.split_once('.').unwrap();
    let r = app
        .engine
        .sql(&format!("SELECT DISTINCT LABEL({col}) AS name, CAST(PROPERTY({col}, '{title}') AS TEXT) AS value FROM {table} WHERE {col} = '{raw}'"), &Default::default(), 10, false)
        .await
        .unwrap();
    assert_eq!(r.rows.len(), 1, "{}: {:?}", f.title, r.rows);
    assert_eq!(r.rows[0][0], json!(name), "{}", f.title);
    assert_eq!(r.rows[0][1].as_str().unwrap().parse::<f64>().unwrap(), value.parse::<f64>().unwrap(), "{}", f.title);
    let q = format!("SELECT ?v WHERE {{ GRAPH ?g {{ <{}> <{}> ?v }} }}", called(&app, &slug, name), property(&app, &slug, title).iri);
    assert!(format!("{:?}", app.engine.sparql(&q, &Default::default()).await.unwrap().0).contains(value.trim_end_matches(".0")), "{}", f.title);
    let page = app.entity_page(&called(&app, &slug, name), Sees::Open).unwrap();
    assert!(page.held.iter().any(|h| h.table.ends_with(table)), "{}: {:?}", f.title, page.held);
    let fact = page.facts.iter().find(|x| x.title == title).unwrap();
    assert_eq!(fact.from.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), [from], "{}: it says where it is from", f.title);
}

#[tokio::test(flavor = "multi_thread")]
async fn it_works_for_municipalities() {
    works_for(&FIELDS[0]).await
}
#[tokio::test(flavor = "multi_thread")]
async fn it_works_for_machines() {
    works_for(&FIELDS[1]).await
}
#[tokio::test(flavor = "multi_thread")]
async fn it_works_for_chemical_substances() {
    works_for(&FIELDS[2]).await
}
#[tokio::test(flavor = "multi_thread")]
async fn it_works_for_railway_stations() {
    works_for(&FIELDS[3]).await
}
#[tokio::test(flavor = "multi_thread")]
async fn it_works_for_manufacturing_processes() {
    works_for(&FIELDS[4]).await
}
#[tokio::test(flavor = "multi_thread")]
async fn it_works_for_scientific_publications() {
    works_for(&FIELDS[5]).await
}

/// One file of measurements: no table lists the sensors, and none has a name.
#[tokio::test(flavor = "multi_thread")]
async fn a_type_needs_one_column() {
    let (_tmp, app) = world("CREATE TABLE measurements (timestamp TEXT, sensor_id TEXT, temperature REAL); INSERT INTO measurements VALUES ('2026-01-01','S-001',23.4),('2026-01-02','S-001',24.1),('2026-01-02','S-002',19.8);").await;
    let sensor = column(&app, "measurements.sensor_id");
    assert!(app.new_type("Sensor", &[], None).is_err());
    let slug = made(&app, "Sensor", &["measurements.sensor_id"], None).await;
    assert_eq!(names(&app, &slug), ["S-001", "S-002"]);
    let page = app.entity_page(&called(&app, &slug, "S-001"), Sees::Open).unwrap();
    assert!(page.held.iter().any(|h| h.column_iri == sensor && !h.record), "the rows are about it, and none of them is it: {:?}", page.held);
    // The same things are not a second type.
    assert!(app.new_type("Sensors", std::slice::from_ref(&sensor), None).unwrap_err().to_string().contains("already"));
    assert!(app.new_type("Device", &[sensor], None).unwrap_err().to_string().contains("identifies"));
    assert!(app.all_types().iter().any(|t| t.slug == slug));
}

/// Names in other scripts and names that look alike in an address stay apart.
#[tokio::test(flavor = "multi_thread")]
async fn a_type_can_be_called_anything() {
    let (_tmp, app) = world("CREATE TABLE a (x TEXT, y TEXT, z TEXT, n INTEGER); INSERT INTO a VALUES ('a1','b1','c1',1),('a2','b2','c2',2),('a1','b2','c1',3);").await;
    let slugs = [made(&app, "Mühle", &["a.x"], None).await, made(&app, "Mohle", &["a.y"], None).await, made(&app, "機械", &["a.z"], None).await];
    assert_eq!(slugs.iter().collect::<std::collections::HashSet<_>>().len(), 3, "{slugs:?}");
    for (slug, title) in slugs.iter().zip(["Mühle", "Mohle", "機械"]) {
        let t = app.entity_type(slug).unwrap();
        assert_eq!((t.title.as_str(), t.entries), (title, 2));
    }
}

const ORDERS: &str = "CREATE TABLE towns (ags TEXT PRIMARY KEY, town TEXT NOT NULL); INSERT INTO towns VALUES ('05315000','Köln'),('09162000','München'),('02000000','Hamburg');
    CREATE TABLE orders (order_no INTEGER PRIMARY KEY, billing_ags TEXT, shipping_ags TEXT, billing_mayor TEXT, shipping_mayor TEXT, mayor TEXT);
    INSERT INTO orders VALUES (1,'05315000','09162000','Anna','Bert','x'),(2,'09162000','02000000','Bert','Cleo','x'),(3,'02000000','05315000','Cleo','Anna','x'),(4,'05315000','02000000','Anna','Cleo','x');";

/// Two references to the same type in one table: a column belongs to one of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_table_can_name_a_thing_twice() {
    let (_tmp, app) = world(ORDERS).await;
    let slug = made(&app, "Municipality", &["towns.ags", "orders.billing_ags", "orders.shipping_ags"], Some("towns.town")).await;
    assert_eq!(names(&app, &slug), ["Hamburg", "Köln", "München"]);
    let c = |n: &str| column(&app, &format!("orders.{n}"));

    // The names say which one it is, and it can be read what was taken.
    let p = app.propose_property(&slug, attribute("Mayor", "string", vec![c("shipping_mayor")]), "human:test").await.unwrap();
    assert!(p.evidence.iter().any(|e| e.label == "Belongs to" && e.detail.contains("shipping_ags")), "{:?}", p.evidence);
    agree(&app, p).await;
    publish_all(&app).await;
    let said = |name: &str| {
        let page = app.entity_page(&called(&app, &slug, name), Sees::Open).unwrap();
        page.facts.iter().filter(|f| f.title == "Mayor").map(|f| f.value.clone()).collect::<Vec<_>>()
    };
    assert_eq!([said("Köln"), said("München"), said("Hamburg")], [["Anna"], ["Bert"], ["Cleo"]]);

    // Where they do not say it, nobody guesses.
    let mayor = property(&app, &slug, "Mayor");
    let both = |about: Option<&str>| Spec {
        iri: Some(mayor.iri.clone()),
        about: about.map(|a| (c("mayor"), c(a))).into_iter().collect(),
        ..attribute("Mayor", "string", vec![c("shipping_mayor"), c("mayor")])
    };
    let e = app.propose_property(&slug, both(None), "human:test").await.unwrap_err().to_string();
    assert!(e.contains("billing_ags and shipping_ags") && e.contains("mayor"), "{e}");
    let ways = app.column_ways(&slug, &[c("mayor"), c("billing_mayor")]).unwrap();
    assert!(ways[&c("mayor")].iter().all(|w| !w.on) && ways[&c("mayor")].len() == 2 && ways[&c("billing_mayor")].iter().find(|w| w.on).unwrap().name == "billing_ags", "{ways:?}");
    let p = app.propose_property(&slug, both(Some("billing_ags")), "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    let now = property(&app, &slug, "Mayor");
    assert_eq!(now.columns.iter().find(|x| x.column == c("mayor")).unwrap().ways.iter().find(|w| w.on).unwrap().name, "billing_ags", "it stays as it was said");
}

/// Two sources that disagree: both are kept with where they are from, and a person decides.
#[tokio::test(flavor = "multi_thread")]
async fn values_that_differ_are_all_kept() {
    let (_tmp, app) = world(
        "CREATE TABLE statistical_office (city_no TEXT, city TEXT, population INTEGER); INSERT INTO statistical_office VALUES ('B','Berlin',3685000),('H','Hamburg',1892122);
        CREATE TABLE crm (city_no TEXT, population TEXT); INSERT INTO crm VALUES ('B','3520000'),('H','1892122.0');",
    )
    .await;
    let slug = made(&app, "Town", &["statistical_office.city_no", "crm.city_no"], Some("statistical_office.city")).await;
    let (office, crm) = (column(&app, "statistical_office.population"), column(&app, "crm.population"));
    let p = app.propose_property(&slug, attribute("Population", "decimal", vec![crm.clone(), office.clone()]), "human:test").await.unwrap();
    assert!(p.evidence.iter().any(|e| e.label == "Not decided" && e.detail.starts_with("1 town has")), "{:?}", p.evidence);
    agree(&app, p).await;
    publish_all(&app).await;
    let page = |name: &str| app.entity_page(&called(&app, &slug, name), Sees::Open).unwrap();
    let berlin = page("Berlin");
    assert!(!berlin.facts.iter().any(|f| f.title == "Population"), "none counts before somebody decides: {:?}", berlin.facts);
    let mut said: Vec<(&str, &str, bool)> = berlin.differing[0].said.iter().map(|o| (o.name.as_str(), o.value.as_str(), o.counts)).collect();
    said.sort();
    assert_eq!(said, [("crm.population", "3520000", false), ("statistical_office.population", "3685000", false)]);
    let hamburg = page("Hamburg");
    assert!(hamburg.differing.is_empty() && hamburg.facts.iter().any(|f| f.title == "Population"), "{:?} {:?} the same number is no conflict, however it is written", hamburg.differing, hamburg.facts);

    // The decision is one that can be seen, changed and taken back.
    let p = property(&app, &slug, "Population");
    assert_eq!((p.differing, p.preferred), (1, None));
    let with = |preferred: Option<&String>| Spec { iri: Some(p.iri.clone()), preferred: preferred.cloned(), ..attribute("Population", "decimal", vec![crm.clone(), office.clone()]) };
    for (column, value) in [(&office, "3685000"), (&crm, "3520000")] {
        let change = app.propose_property(&slug, with(Some(column)), "human:test").await.unwrap();
        agree(&app, change).await;
        publish_all(&app).await;
        let berlin = page("Berlin");
        assert_eq!(berlin.facts.iter().filter(|f| f.title == "Population").map(|f| f.value.as_str()).collect::<Vec<_>>(), [value]);
        assert_eq!((berlin.differing[0].said.len(), berlin.differing[0].said.iter().filter(|o| o.counts).map(|o| &o.column).collect::<Vec<_>>()), (2, vec![column]));
    }
    // Without the property nothing of it is left.
    let gone = app.propose_no_property(&slug, &p.iri, "human:test").unwrap().unwrap();
    agree(&app, gone).await;
    publish_all(&app).await;
    let q = format!("ASK {{ GRAPH ?g {{ ?s rdf:predicate <{}> }} }}", p.iri);
    assert!(format!("{:?}", app.engine.sparql(&q, &Default::default()).await.unwrap().0).contains("false"));
}

/// Things that only have a name in some column are a type like the others.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_only_named_is_a_type_too() {
    let (_tmp, app) = world("CREATE TABLE shops (shop_no INTEGER PRIMARY KEY, city TEXT, city_code TEXT, inhabitants INTEGER); INSERT INTO shops VALUES (1,'Berlin','B',3685000),(2,'Hamburg','HH',1892122),(3,'Berlin','B',3685000),(4,'Köln','K',1085664);
        CREATE TABLE visits (id INTEGER PRIMARY KEY, town_code TEXT); INSERT INTO visits VALUES (1,'B'),(2,'K'),(3,'B');").await;
    app.extract_as(&column(&app, "shops.city"), As::Entity, "human:test").await.unwrap();
    publish_all(&app).await;
    let t = app.all_types().into_iter().find(|t| !t.named_by.is_empty()).expect("cities are a type");
    assert!(t.entries == 3 && t.named_by.contains(&column(&app, "shops.city")), "{t:?}");
    assert!(app.new_type(&t.title, &[column(&app, "visits.town_code")], None).unwrap_err().to_string().contains("already"), "not a second one of the same name");
    let page = app.entity_page(&called(&app, &t.slug, "Berlin"), Sees::Open).unwrap();
    assert_eq!(page.kinds[0].slug.as_ref(), Some(&t.slug), "it leads to its type");

    // Properties work the same, also an identifier that other tables use.
    let p = app.propose_property(&t.slug, attribute("Inhabitants", "integer", vec![column(&app, "shops.inhabitants")]), "human:test").await.unwrap();
    agree(&app, p).await;
    let key = Spec { title: "City code".into(), role: PropertyRole::Identifier, columns: vec![column(&app, "shops.city_code"), column(&app, "visits.town_code")], ..Default::default() };
    let p = app.propose_property(&t.slug, key, "human:test").await.unwrap();
    println!("{:#?}", p.evidence);
    agree(&app, p).await;
    publish_all(&app).await;
    let r = app
        .engine
        .sql("SELECT LABEL(town_code) AS city, PROPERTY(town_code, 'Inhabitants') AS people, count(*) AS n FROM visits GROUP BY 1, 2 ORDER BY 3 DESC", &Default::default(), 10, false)
        .await
        .unwrap();
    assert_eq!(r.rows, [[json!("Berlin"), json!(3_685_000), json!(2)], [json!("Köln"), json!(1_085_664), json!(1)]]);
}

/// Two tables that are about different things become one type only if somebody says so, and what
/// somebody calls it opens nothing: names go to a service one by one, never by themselves.
#[tokio::test(flavor = "multi_thread")]
async fn a_type_of_ones_own_is_like_any_other() {
    let mut sql = String::from(
        "CREATE TABLE customers (customer_no TEXT PRIMARY KEY, name TEXT, city TEXT, vat_no TEXT); CREATE TABLE suppliers (supplier_no TEXT PRIMARY KEY, name TEXT, city TEXT, vat_no TEXT);",
    );
    for i in 0..20 {
        for (t, k) in [("customers", "C"), ("suppliers", "S")] {
            sql += &format!(
                "INSERT INTO {t} VALUES ('{k}{i}','{} {k}{i} GmbH','Köln','DE{}{:08}');",
                ["Alder", "Birke", "Cedar", "Dahlie", "Esche"][i % 5],
                if k == "C" { 1 } else { 2 },
                i * 7919 + 1234567
            );
        }
    }
    let (_tmp, app) = world(&sql).await;
    let found: Vec<String> = app.entity_types().into_iter().map(|t| t.title).collect();
    assert_eq!(found, ["Customers", "Suppliers"], "nothing they share says that they are one kind");
    let slug = made(&app, "Partner", &["suppliers.supplier_no", "customers.customer_no"], Some("suppliers.name")).await;
    let t = app.entity_type(&slug).unwrap();
    assert_eq!((t.entries, t.on().count(), t.strategy.people), (40, 2, false));
    assert!(app.entity_types().iter().all(|o| o.slug == slug || o.on().count() == 0), "a table lists one kind of things: {:#?}", app.entity_types());
    let class = app.ks.read().store.iris(&t.list, invariant_core::vocab::inv::ENTITY_CLASS);
    assert!(class[0].ends_with("Partner"), "{class:?}");
    let plan = app.link_plan(&t.list, "wikidata").unwrap();
    assert!(plan.refused.is_none() && plan.own_things.is_some(), "somebody has to tick each of them: {plan:?}");
}

/// A source that is connected to a type later stays connected, and nothing goes round in circles.
#[tokio::test(flavor = "multi_thread")]
async fn a_later_column_stays() {
    let (_tmp, app) = world("CREATE TABLE office (ags TEXT PRIMARY KEY, town TEXT NOT NULL, people INTEGER); INSERT INTO office VALUES ('05315000','Köln',1085664),('09162000','München',1512491),('11000000','Berlin',3685000);
        CREATE TABLE crm (regional_code INTEGER PRIMARY KEY, people INTEGER); INSERT INTO crm VALUES (5315000,1085664),(9162000,1512491),(11000000,3520000);").await;
    let slug = made(&app, "Municipality", &["office.ags"], Some("office.town")).await;
    let office = column(&app, "office.people");
    let p = app.propose_property(&slug, attribute("Population", "integer", vec![office.clone()]), "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    let key = Spec {
        title: "Official key".into(),
        role: PropertyRole::Identifier,
        columns: vec![column(&app, "office.ags"), column(&app, "crm.regional_code")],
        ignore: Some(vec![Ignore::LeadingZeros]),
        ..Default::default()
    };
    let p = app.propose_property(&slug, key, "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    let people = property(&app, &slug, "Population");
    let p = app.propose_property(&slug, Spec { iri: Some(people.iri), ..attribute("Population", "integer", vec![office.clone(), column(&app, "crm.people")]) }, "human:test").await.unwrap();
    agree(&app, p).await;
    for _ in 0..2 {
        app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
        publish_all(&app).await;
    }
    let t = app.entity_type(&slug).unwrap();
    assert!(t.tables.iter().any(|l| l.on && l.table.ends_with("/crm")), "{:?}", t.tables);
    let r = app.engine.sql("SELECT LABEL(regional_code) AS town, PROPERTY(regional_code, 'Population') AS people FROM crm ORDER BY regional_code", &Default::default(), 10, false).await.unwrap();
    assert_eq!(r.rows, [[json!("Köln"), json!(1_085_664)], [json!("München"), json!(1_512_491)], [json!("Berlin"), json!(null)]]);
}

/// Things can have numbers of several systems. A table with only one of them leads to the same
/// thing, and the same digits in two systems mean nothing.
#[tokio::test(flavor = "multi_thread")]
async fn two_systems_of_numbers() {
    let (_tmp, app) = world(
        "CREATE TABLE registry (asset_no TEXT, tag TEXT, called TEXT); INSERT INTO registry VALUES ('1001','2002','Press'),('2002','3003','Oven'),('4004','5005','Mixer');
        CREATE TABLE bookings (id INTEGER PRIMARY KEY, asset_no TEXT); INSERT INTO bookings (asset_no) VALUES ('1001'),('2002'),('2002');
        CREATE TABLE sensors (tag TEXT, watts INTEGER); INSERT INTO sensors VALUES ('2002',50),('3003',900),('9009',7);",
    )
    .await;
    let slug = made(&app, "Asset", &["registry.asset_no", "bookings.asset_no"], Some("registry.called")).await;
    let tag = Spec { title: "Tag".into(), role: PropertyRole::Identifier, columns: vec![column(&app, "registry.tag"), column(&app, "sensors.tag")], ..Default::default() };
    let p = app.propose_property(&slug, tag, "human:test").await.unwrap();
    agree(&app, p).await;
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(&app).await;
    println!("{:?} {:#?}", names(&app, &slug), app.properties(&slug).unwrap());
    let p = app.propose_property(&slug, attribute("Power", "integer", vec![column(&app, "sensors.watts")]), "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    // 2002 is the oven as an asset number and the press as a tag.
    let r = app.engine.sql("SELECT asset_no, LABEL(asset_no) AS name, PROPERTY(asset_no, 'Power') AS watts FROM bookings GROUP BY 1, 2, 3 ORDER BY 1", &Default::default(), 10, false).await.unwrap();
    assert_eq!(r.rows, [[json!("1001"), json!("Press"), json!(50)], [json!("2002"), json!("Oven"), json!(900)]]);
    let r = app.engine.sql("SELECT tag, LABEL(tag) AS name FROM sensors ORDER BY 1", &Default::default(), 10, false).await.unwrap();
    assert_eq!(r.rows[..2], [[json!("2002"), json!("Press")], [json!("3003"), json!("Oven")]]);
    let head = app.ks.head();
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(&app).await;
    assert_eq!(app.ks.head(), head, "nothing goes round in circles");
}

/// A row can name two things, one by each of its numbers. That does not make them one.
#[tokio::test(flavor = "multi_thread")]
async fn two_numbers_in_a_row_can_be_two_things() {
    let (_tmp, app) = world(
        "CREATE TABLE registry (asset_no TEXT PRIMARY KEY, tag TEXT, called TEXT); INSERT INTO registry VALUES ('A1','T1','Press'),('A2','T2','Oven'),('A3','T3','Mixer');
        CREATE TABLE moves (id INTEGER PRIMARY KEY, from_no TEXT, to_tag TEXT); INSERT INTO moves (from_no, to_tag) VALUES ('A1','T2'),('A1','T2'),('A2','T3');",
    )
    .await;
    let slug = made(&app, "Asset", &["registry.asset_no", "moves.from_no"], Some("registry.called")).await;
    let tag = Spec { title: "Tag".into(), role: PropertyRole::Identifier, columns: vec![column(&app, "registry.tag"), column(&app, "moves.to_tag")], ..Default::default() };
    let p = app.propose_property(&slug, tag, "human:test").await.unwrap();
    assert!(!p.evidence.iter().any(|e| e.label == "Contradictions"), "{:#?}", p.evidence);
    agree(&app, p).await;
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(&app).await;
    let r = app.engine.sql("SELECT DISTINCT LABEL(from_no) AS a, LABEL(to_tag) AS b FROM moves ORDER BY 1", &Default::default(), 10, false).await.unwrap();
    assert_eq!(r.rows, [[json!("Oven"), json!("Mixer")], [json!("Press"), json!("Oven")]]);
    assert_eq!(app.entity_type(&slug).unwrap().entries, 3);
}

/// Two numbers that say different things are a question for a person, never a merge.
#[tokio::test(flavor = "multi_thread")]
async fn numbers_that_contradict_each_other() {
    let (_tmp, app) = world(
        "CREATE TABLE plan (asset_no TEXT, tag TEXT, called TEXT); INSERT INTO plan VALUES ('A1','T1','Press'),('A2','T2','Oven'),('A3','T3','Mixer');
        CREATE TABLE audit (asset_no TEXT, tag TEXT, seen TEXT); INSERT INTO audit VALUES ('A1','T1','yes'),('A2','T3','yes');",
    )
    .await;
    let slug = made(&app, "Asset", &["plan.asset_no", "audit.asset_no"], Some("plan.called")).await;
    let tag = Spec { title: "Tag".into(), role: PropertyRole::Identifier, columns: vec![column(&app, "plan.tag"), column(&app, "audit.tag")], ..Default::default() };
    let p = app.propose_property(&slug, tag, "human:test").await.unwrap();
    let said = p.evidence.iter().find(|e| e.label == "Contradictions").expect("the reviewer sees it");
    assert_eq!(said.detail, "1 names different assets in different places, and so none: T3");
    agree(&app, p).await;
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(&app).await;
    let r = app.engine.sql("SELECT tag, LABEL(tag) AS name FROM plan ORDER BY 1", &Default::default(), 10, false).await.unwrap();
    assert_eq!(r.rows[0][1], json!("Press"));
    assert_ne!(r.rows[2][1], json!("Oven"), "{:?}", r.rows);
    let r = app.engine.sql("SELECT asset_no, LABEL(asset_no) AS name FROM plan ORDER BY 1", &Default::default(), 10, false).await.unwrap();
    assert_eq!(r.rows, [[json!("A1"), json!("Press")], [json!("A2"), json!("Oven")], [json!("A3"), json!("Mixer")]], "the oven and the mixer stay two");
    assert!(app.entity_type(&slug).unwrap().entries >= 3);
}

/// What somebody said no to stays away, until a table says something new.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_counts_until_the_evidence_changes() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    let source = async |id: &str, table: &str, csv: String| {
        if !app.source_configs().iter().any(|c| c.id == id) {
            app.upsert_source(serde_json::from_value(json!({"id": id, "kind": "csv", "title": id, "domain": "general", "selected_tables": []})).unwrap(), None).await.unwrap();
        }
        assert!(app.upload_csv(id, csv.into_bytes(), UploadRequest { name: &format!("{table}.csv"), replace: None, sheet: None, accept: false, who: "test" }).await.unwrap().applied);
        at_rest(&app).await;
        app.find_relations().await.unwrap();
    };
    let rows = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>().join("\n");
    source("mill", "runs", format!("run_no,pump_id,litres\n{}\n", rows(120, &|i| format!("{},PU-{:03},{}", 5000 + i, 100 + i % 24 * 3, i * 7 % 91)))).await;
    source("depot", "repairs", format!("repair_no,pump,hours\n{}\n", rows(60, &|i| format!("R{},PU-{:03},{}", 700 + i, 100 + i % 20 * 3, i % 8)))).await;
    let pumps = || app.entity_types().into_iter().find(|t| t.title == "Pumps").unwrap();
    let t = pumps();
    assert!(!t.off && t.on().count() == 2 && t.on().all(|l| l.because.contains("the same as in")), "{t:#?}");
    let page = app.discover_page(Sees::Open);
    let f = page.findings.iter().find(|f| f.id == "new:pumps").unwrap();
    assert!(f.detail.contains("no table lists them") && f.evidence.len() == 2, "{f:#?}");

    let no = || app.choose_entity_type(Some("pumps"), Chosen { off: true, ..Default::default() }).unwrap();
    no();
    assert!(pumps().off);
    assert!(!app.discover_page(Sees::Open).findings.iter().any(|f| f.id.ends_with(":pumps")));
    // The same search again is nothing new.
    app.find_relations().await.unwrap();
    assert!(pumps().off);
    // A third table is, and says so.
    source("lab", "tests", format!("test_no,pump_id,passed\n{}\n", rows(70, &|i| format!("T{},PU-{:03},yes", 900 + i, 100 + i % 24 * 3)))).await;
    let t = pumps();
    assert!(!t.off && t.on().count() == 3 && t.on().any(|l| l.because.contains("You left them out before")), "{t:#?}");
    no();
    assert!(pumps().off, "the second no counts as well");

    // A table that lists them, with what it says about each.
    source(
        "plant",
        "tanks",
        format!(
            "tank_no,tank,volume_m3,tank_material,site,loaded_at\n{}\n",
            rows(40, &|i| format!("TK{:03},{} tank {},{},{},Main,2025-01-01", 300 + i * 3, ["North", "South", "Tall", "Old"][i % 4], i, 10 + i * 3, ["steel", "concrete"][i % 2]))
        ),
    )
    .await;
    let of = |p: Vec<invariant_engine::discovery::properties::Property>| p.into_iter().filter(|p| !p.because.is_empty()).map(|p| (p.title.clone(), p)).collect::<std::collections::BTreeMap<_, _>>();
    let found = of(app.properties("tanks").unwrap());
    // The same site in every row says nothing, and when a row was loaded is not about the tank.
    assert_eq!(found.keys().collect::<Vec<_>>(), ["Material", "Volume m3"]);
    assert!(found.values().all(|p| p.fits.iter().all(|f| !p.columns.iter().any(|c| c.column == f.column))), "its own column is no other one");
    let p = &found["Material"];
    app.decline_property(&p.iri, &p.columns[0].column).unwrap();
    assert_eq!(of(app.properties("tanks").unwrap()).into_keys().collect::<Vec<_>>(), ["Volume m3"]);
    let f = app.discover_page(Sees::Open).findings.iter().find(|f| f.id == "new:tanks").cloned().unwrap();
    assert!(f.detail.contains("They also say: Volume m3"), "{f:#?}");

    // What was read leads to its approval. A no there counts too.
    let read = async || {
        app.start_entities(vec!["tanks".into()], Some("human:test".into())).unwrap();
        while app.entity_progress().running {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    read().await;
    let page = app.discover_page(Sees::Open);
    let f = page.findings.iter().find(|f| f.id == "new:tanks").unwrap();
    let Action::Review { id } = &f.action else { panic!("{f:#?}") };
    assert!(f.kind == "found" && f.title.contains("40 entities"), "{f:#?}");
    app.decide(id, false, "human:test", None, None).unwrap();
    assert!(!app.discover_page(Sees::Open).findings.iter().any(|f| f.id == "new:tanks"));
    read().await;

    // Confirmed, it is like any other property.
    publish_all(&app).await;
    let p = &found["Volume m3"];
    let made = app
        .propose_property("tanks", Spec { iri: Some(p.iri.clone()), title: p.title.clone(), role: p.role, columns: vec![p.columns[0].column.clone()], ..Default::default() }, "human:test")
        .await
        .unwrap();
    agree(&app, made).await;
    publish_all(&app).await;
    let now = property(&app, "tanks", "Volume m3");
    assert_eq!((now.values, now.because.as_str()), (40, ""));
    assert!(!app.discover_page(Sees::Open).findings.iter().any(|f| f.id == "describe:tanks"));
}
