//! What a person says about the things of a type, and which columns of which tables say it.
//! The municipalities of the acceptance test are one example. Nothing in the engine knows them.

use crate::discovery::connect;
use crate::review::{at_rest, publish_all};
use invariant_core::identity::Ignore;
use invariant_engine::app::App;
use invariant_engine::discovery::Chosen;
use invariant_engine::discovery::alignment::{Is, Rule, Same, Seek};
use invariant_engine::discovery::properties::{Property, PropertyRole, Spec, Standing};
use invariant_engine::linking::Search;
use invariant_semantic::review::Proposal;
use rusqlite::Connection;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

pub const TOWNS: [(&str, &str, i64); 12] = [
    ("05315000", "Köln", 1_085_664),
    ("05111000", "Düsseldorf", 629_047),
    ("05334002", "Aachen", 249_070),
    ("09162000", "München", 1_512_491),
    ("06412000", "Frankfurt am Main", 773_068),
    ("08111000", "Stuttgart", 632_865),
    ("02000000", "Hamburg", 1_892_122),
    ("03241001", "Hannover", 545_045),
    ("14612000", "Dresden", 563_311),
    ("14713000", "Leipzig", 616_093),
    ("04011000", "Bremen", 577_026),
    ("07315000", "Mainz", 222_889),
];

/// Customers, places and statistics in three systems, each with its own way to write the key.
pub fn build(dir: &Path) {
    let customers = Connection::open(dir.join("crm.db")).unwrap();
    customers.execute_batch("CREATE TABLE customers (id INTEGER PRIMARY KEY, company TEXT NOT NULL, ags TEXT, api_token TEXT)").unwrap();
    for i in 0..60 {
        // One key that nobody knows, and some customers without any.
        let ags = match i {
            7 => Some("99999999"),
            13 | 29 => None,
            _ => Some(TOWNS[i * 5 % 12].0),
        };
        customers.execute("INSERT INTO customers VALUES (?,?,?,?)", (i as i64 + 1, format!("Company {i} GmbH"), ags, format!("office{i}@example.test"))).unwrap();
    }
    let places = Connection::open(dir.join("places.db")).unwrap();
    places.execute_batch("CREATE TABLE locations (gemeindeschluessel TEXT PRIMARY KEY, name TEXT NOT NULL)").unwrap();
    let figures = Connection::open(dir.join("figures.db")).unwrap();
    // A key that lost its zeros, two years in a table of their own, and one value that is none.
    figures.execute_batch("CREATE TABLE statistics (regional_code INTEGER PRIMARY KEY, population TEXT, area REAL); CREATE TABLE yearly (id INTEGER PRIMARY KEY, regional_code INTEGER, year INTEGER, inhabitants INTEGER)").unwrap();
    for (i, (key, name, people)) in TOWNS.iter().enumerate() {
        places.execute("INSERT INTO locations VALUES (?,?)", (key, name)).unwrap();
        let number: i64 = key.parse().unwrap();
        figures.execute("INSERT INTO statistics VALUES (?,?,?)", (number, if i == 11 { "unknown".to_string() } else { people.to_string() }, 100.5 + i as f64)).unwrap();
        for year in 0..2 {
            figures.execute("INSERT INTO yearly VALUES (?,?,?,?)", ((i * 2 + year) as i64, number, 2022 + year as i64, people - 1000 * year as i64)).unwrap();
        }
    }
}

/// A fourth system that comes later.
pub fn build_later(dir: &Path) {
    let grid = Connection::open(dir.join("grid.db")).unwrap();
    grid.execute_batch(
        "CREATE TABLE plants (plant_no TEXT PRIMARY KEY, plant TEXT NOT NULL, gemeindeschluessel TEXT, power REAL); CREATE TABLE regions (gemeindeschluessel TEXT PRIMARY KEY, population INTEGER)",
    )
    .unwrap();
    for i in 0..40 {
        grid.execute("INSERT INTO plants VALUES (?,?,?,?)", (format!("PL-{}", 500 + i), format!("Plant {i}"), TOWNS[i * 7 % 12].0, i as f64 * 1.5)).unwrap();
    }
    for (key, _, people) in TOWNS {
        grid.execute("INSERT INTO regions VALUES (?,?)", (key, people + 5)).unwrap();
    }
}

pub fn column(app: &App, name: &str) -> String {
    app.metas()
        .iter()
        .flat_map(|m| &m.tables)
        .flat_map(|t| t.columns.iter().map(|c| app.ks.iris.column(&t.column_ref(&c.name)).into_string()))
        .find(|c| c.ends_with(&format!("/{}", name.replace('.', "/"))))
        .unwrap_or_else(|| panic!("{name}"))
}

pub fn property(app: &App, slug: &str, title: &str) -> Property {
    let all = app.properties(slug).unwrap();
    all.iter().find(|p| p.title == title).cloned().unwrap_or_else(|| panic!("{title}: {:?}", all.iter().map(|p| &p.title).collect::<Vec<_>>()))
}

/// The keys of the statistics lost their zeros, so somebody says that they do not matter.
fn zeros(role: PropertyRole) -> Option<Vec<Ignore>> {
    (role == PropertyRole::Identifier).then(|| vec![Ignore::LeadingZeros])
}

pub async fn agree(app: &Arc<App>, p: Proposal) {
    app.approve_and_publish(&[p.id], "human:reviewer", None).await.unwrap();
    at_rest(app).await;
}

/// The type of the municipalities, called that by a person.
pub async fn municipalities(app: &Arc<App>) -> String {
    app.find_relations().await.unwrap();
    let locations = column(app, "locations.name").rsplit_once('/').unwrap().0.to_string();
    let found = app.entity_types().into_iter().find(|t| t.tables.iter().any(|l| l.table == locations));
    let mut chosen = Chosen { title: Some("Municipalities".into()), ..Default::default() };
    if !found.as_ref().is_some_and(|t| t.on().any(|l| l.table == locations)) {
        chosen.tables = Some(vec![serde_json::from_value(json!({"table": locations, "on": true, "roles": {"key": "gemeindeschluessel", "name": "name"}, "because": ""})).unwrap()]);
    }
    let slug = app.choose_entity_type(found.map(|t| t.slug).as_deref(), chosen).unwrap();
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(app).await;
    slug
}

#[tokio::test(flavor = "multi_thread")]
async fn properties_connect_the_columns_of_several_systems() {
    let tmp = tempfile::tempdir().unwrap();
    build(tmp.path());
    let app = connect(tmp.path(), &[("crm", "CRM"), ("places", "Places"), ("figures", "Figures")]).await;
    let slug = municipalities(&app).await;
    crate::discovery::show(&app);
    for p in app.properties(&slug).unwrap() {
        println!("{p:#?}");
    }

    // The tables say the key and the name. Nobody has to type that.
    let found = app.properties(&slug).unwrap();
    let key = found.iter().find(|p| p.role == PropertyRole::Identifier).unwrap().clone();
    assert!(key.standing == Standing::Found && key.columns.iter().any(|c| c.name == "locations.gemeindeschluessel" && c.lists));
    let head = app.ks.head();

    // A key of one's own words, what it is on Wikidata, and the column of the customers.
    let ags = column(&app, "customers.ags");
    let p = app
        .propose_property(
            &slug,
            Spec {
                title: "Municipality key".into(),
                description: "The official key of a municipality".into(),
                role: PropertyRole::Identifier,
                external: Some("https://www.wikidata.org/wiki/Property:P439".into()),
                columns: vec![ags.clone(), column(&app, "locations.gemeindeschluessel")],
                ignore: Some(vec![Ignore::LeadingZeros]),
                ..Default::default()
            },
            "human:test",
        )
        .await
        .unwrap();
    println!("{} {:#?}", p.title, p.evidence);
    assert_eq!(app.ks.head(), head, "nothing is live before somebody agreed");
    assert_eq!(property(&app, &slug, "Municipality key").standing, Standing::Waiting);
    agree(&app, p).await;
    let key = property(&app, &slug, "Municipality key");
    assert!(key.standing == Standing::Live && key.values == 12 && key.external.as_ref().unwrap().id == "P439", "{key:?}");

    // The population is in a table that nobody has connected yet.
    let people = column(&app, "statistics.population");
    let spec = |columns| Spec { title: "Population".into(), role: PropertyRole::Attribute, datatype: Some("integer".into()), external: Some("P1082".into()), columns, ..Default::default() };
    let p = match app.propose_property(&slug, spec(vec![people.clone()]), "human:test").await {
        Ok(p) => p,
        Err(e) => {
            println!("first: {e:#}");
            let with = |c: &str| Spec {
                iri: Some(key.iri.clone()),
                title: key.title.clone(),
                description: key.description.clone(),
                role: key.role,
                external: Some("P439".into()),
                columns: key.columns.iter().map(|c| c.column.clone()).chain([column(&app, c)]).collect(),
                ..Default::default()
            };
            let p = app.propose_property(&slug, with("statistics.regional_code"), "human:test").await.unwrap();
            agree(&app, p).await;
            app.propose_property(&slug, spec(vec![people.clone()]), "human:test").await.unwrap()
        }
    };
    println!("{} {:#?}", p.title, p.evidence);
    assert!(p.evidence.iter().any(|e| e.detail.contains("1 values are no integer")), "{:?}", p.evidence);
    agree(&app, p).await;
    publish_all(&app).await;
    assert_eq!(property(&app, &slug, "Population").values, 11);

    // The same in SQL and SPARQL, from the raw keys of any of the tables.
    let r = app.engine.sql("SELECT DISTINCT LABEL(ags) AS town FROM crm.main.customers WHERE ags = '05315000'", &Default::default(), 10, false).await.unwrap();
    assert_eq!(r.rows, vec![vec![json!("Köln")]]);
    // A property is a number where it is one, so it can be added up next to live rows.
    let sql = |q: &'static str| {
        let app = app.clone();
        async move { app.engine.sql(q, &Default::default(), 100, false).await.map(|r| r.rows) }
    };
    let rows = sql("SELECT LABEL(ags) AS town, PROPERTY(ags, 'Population') AS people, count(*) AS customers FROM customers WHERE PROPERTY(ags, 'population') > 1500000 GROUP BY 1, 2 ORDER BY 2 DESC")
        .await
        .unwrap();
    assert_eq!(rows, [[json!("Hamburg"), json!(1_892_122), json!(5)], [json!("München"), json!(1_512_491), json!(5)]]);
    assert_eq!(sql("SELECT count(*) FROM customers WHERE PROPERTY(ags, 'Municipality key') = '05315000'").await.unwrap(), [[json!(5)]]);
    // The same with a dot.
    assert_eq!(
        sql("SELECT ags.label AS town, ags.population AS people, count(*) AS customers FROM customers WHERE ags.\"Population\" > 1500000 GROUP BY ALL ORDER BY people DESC").await.unwrap(),
        rows
    );
    assert!(sql("SELECT ags.mayor FROM customers").await.unwrap_err().to_string().contains("There is: "));
    let e = sql("SELECT PROPERTY(ags, 'Mayor') FROM customers").await.unwrap_err().to_string();
    assert!(e.contains("There is: ") && e.contains("Population"), "{e}");
    assert!(sql("SELECT PROPERTY(company, 'Population') FROM customers").await.unwrap_err().to_string().contains("Assign company to an identifier"));
    assert!(sql("SELECT PROPERTY(ags, company) FROM customers").await.unwrap_err().to_string().contains("PROPERTY(column, 'Name')"));
    let town = app.properties(&slug).map(|_| app.entity_set(&app.entity_type(&slug).unwrap().list)).unwrap().into_iter().find(|e| e.label == "Köln").unwrap().iri;
    let page = app.entity_page(&town, invariant_engine::names::Sees::Open).unwrap();
    assert!(page.facts.iter().any(|f| f.title == "Population" && f.value == "1085664"), "{:?}", page.facts);
    let q = format!("SELECT ?n ?v WHERE {{ GRAPH ?g {{ ?m <{}> ?v }} GRAPH ?h {{ ?m skos:prefLabel ?n }} FILTER(?v > 1500000) }} ORDER BY ?v", property(&app, &slug, "Population").iri);
    let r = app.engine.sparql(&q, &Default::default()).await.unwrap().0;
    println!("{r:?}");

    // Another system. Its columns are suggested, and nothing else changes.
    build_later(tmp.path());
    let config = serde_json::from_value(json!({"id": "grid", "kind": "sqlite", "title": "Grid", "domain": "grid", "settings": {"path": tmp.path().join("grid.db")}})).unwrap();
    app.upsert_source(config, None).await.unwrap();
    app.find_relations().await.unwrap();
    let (key, population) = (property(&app, &slug, "Municipality key"), property(&app, &slug, "Population"));
    println!("{:#?}\n{:#?}", key.fits, population.fits);
    assert!(key.fits.iter().any(|f| f.name == "plants.gemeindeschluessel" && f.likely), "{:?}", key.fits);
    assert!(population.fits.iter().any(|f| f.name == "regions.population" && f.likely), "{:?}", population.fits);
    // The page of the new table says it as well, and so does the first page.
    let code = column(&app, "plants.gemeindeschluessel");
    let (all, of) = app.column_properties(&[code.clone(), ags.clone()]);
    assert!(all.iter().any(|c| c.title == "Population") && of[&code].iter().any(|c| c.title == "Municipality key" && c.likely && !c.assigned) && of[&ags].iter().any(|c| c.assigned), "{of:#?}");
    let page = app.discover_page(invariant_engine::names::Sees::Open);
    assert!(page.findings.iter().any(|f| f.kind == "property"), "{:?}", page.findings.iter().map(|f| &f.title).collect::<Vec<_>>());
    // What a person says no to is not offered again.
    app.decline_property(&key.iri, &code).unwrap();
    assert!(!property(&app, &slug, "Municipality key").fits.iter().any(|f| f.column == code));
    // More about the same municipalities is no second list of them.
    let people = property(&app, &slug, "Population");
    let spec = Spec {
        iri: Some(people.iri.clone()),
        title: people.title.clone(),
        role: people.role,
        datatype: Some("integer".into()),
        external: Some("P1082".into()),
        columns: people.columns.iter().map(|c| c.column.clone()).chain([column(&app, "regions.population")]).collect(),
        ..Default::default()
    };
    let p = app.propose_property(&slug, spec, "human:test").await.unwrap();
    println!("SECOND {:#?}", p.evidence);
    assert!(p.evidence.iter().any(|e| e.label == "Not decided" && e.detail.contains("11 municipalities have different values")), "two sources that disagree are told");
    agree(&app, p).await;
    publish_all(&app).await;
    // Neither of them wins by itself. Both stay with their source until somebody decides.
    let open = property(&app, &slug, "Population");
    assert_eq!((open.values, open.differing, open.differ[0].said.len()), (1, 11, 2), "{:?}", open.differ);
    let spec = Spec {
        iri: Some(open.iri.clone()),
        title: open.title.clone(),
        role: open.role,
        datatype: Some("integer".into()),
        external: Some("P1082".into()),
        columns: open.columns.iter().map(|c| c.column.clone()).collect(),
        preferred: Some(column(&app, "statistics.population")),
        ..Default::default()
    };
    let p = app.propose_property(&slug, spec, "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    let t = app.entity_type(&slug).unwrap();
    assert_eq!(t.entries, 12, "{:#?}", t.tables);
    assert_eq!(property(&app, &slug, "Population").values, 12, "one source fills what the other does not know");
    assert!(key.columns.iter().any(|c| c.column == ags) && population.columns.len() == 1, "what somebody agreed to stays");
}

#[tokio::test(flavor = "multi_thread")]
async fn properties_change_and_go_without_a_trace() {
    let tmp = tempfile::tempdir().unwrap();
    build(tmp.path());
    let app = connect(tmp.path(), &[("crm", "CRM"), ("places", "Places"), ("figures", "Figures")]).await;
    let slug = municipalities(&app).await;
    let (key, ags, code) = (column(&app, "locations.gemeindeschluessel"), column(&app, "customers.ags"), column(&app, "statistics.regional_code"));
    let before = app.ks.read().store.len().unwrap();
    let spec = |title: &str, role, columns: &[&String]| Spec { title: title.into(), role, columns: columns.iter().map(|c| c.to_string()).collect(), ignore: zeros(role), ..Default::default() };

    // What makes no sense is refused with a reason, and nothing waits.
    let waits = crate::review::waiting(&app).len();
    for (spec, why) in [
        (spec(" ", PropertyRole::Attribute, &[]), "short name"),
        (spec("Mail", PropertyRole::Attribute, &[&column(&app, "customers.api_token")]), "marked as secret"),
        (spec("Area", PropertyRole::Attribute, &[&"https://example.test/source/x/y/z/a/b".to_string()]), "not a column"),
        (Spec { external: Some("Q365".into()), ..spec("Area", PropertyRole::Attribute, &[]) }, "address"),
        (Spec { datatype: Some("http://example.test/no such type".into()), ..spec("Area", PropertyRole::Attribute, &[]) }, ""),
        (spec("Region", PropertyRole::Relationship, &[]), "choose what"),
    ] {
        let e = app.propose_property(&slug, spec, "human:test").await.unwrap_err().to_string();
        assert!(e.contains(why), "{why}: {e}");
    }
    assert_eq!(crate::review::waiting(&app).len(), waits);

    // One that nobody agreed to is withdrawn.
    app.propose_property(&slug, spec("Motto", PropertyRole::Attribute, &[]), "human:test").await.unwrap();
    let motto = property(&app, &slug, "Motto");
    assert!(app.propose_no_property(&slug, &motto.iri, "human:test").unwrap().is_none());
    assert!(!app.properties(&slug).unwrap().iter().any(|p| p.title == "Motto"));

    let p = app.propose_property(&slug, spec("Municipality key", PropertyRole::Identifier, &[&key, &ags, &code]), "human:test").await.unwrap();
    agree(&app, p).await;
    let p = app.propose_property(&slug, Spec { datatype: Some("decimal".into()), ..spec("Area", PropertyRole::Attribute, &[&column(&app, "statistics.area")]) }, "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    let area = property(&app, &slug, "Area");
    assert_eq!((area.values, area.standing), (12, Standing::Live));
    // One column says one thing about a municipality.
    assert!(app.propose_property(&slug, spec("Size", PropertyRole::Attribute, &[&column(&app, "statistics.area")]), "human:test").await.unwrap_err().to_string().contains("already"));

    // A new name and another datatype keep the address, so queries still work.
    let p = app
        .propose_property(&slug, Spec { iri: Some(area.iri.clone()), datatype: Some("double".into()), ..spec("Surface", PropertyRole::Attribute, &[&column(&app, "statistics.area")]) }, "human:test")
        .await
        .unwrap();
    agree(&app, p).await;
    let surface = property(&app, &slug, "Surface");
    assert_eq!((&surface.iri, surface.values), (&area.iri, 12));

    // The type gets another name: what is known about the things goes with it.
    app.choose_entity_type(Some(&slug), Chosen { title: Some("Communes".into()), ..Default::default() }).unwrap();
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(&app).await;
    assert_eq!(app.entity_type(&slug).unwrap().title, "Communes");
    assert_eq!(property(&app, &slug, "Surface").values, 12);

    // The columns of a source that is away stay with their property.
    let columns = property(&app, &slug, "Municipality key").columns.len();
    assert_eq!(columns, 3);

    // A column that does not say it any more names nothing any more.
    let r = |c: &'static str| {
        let app = app.clone();
        async move { app.engine.sql(&format!("SELECT count(*) FROM crm.main.customers WHERE {c}(ags) = 'Köln'"), &Default::default(), 10, false).await.map(|r| r.rows[0][0].clone()) }
    };
    assert_eq!(r("LABEL").await.unwrap(), json!(5));
    let k = property(&app, &slug, "Municipality key");
    let p = app.assign_column(&slug, &k.iri, &ags, false, None, false, "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    assert!(r("LABEL").await.unwrap_err().to_string().contains("no value dictionary"));

    for title in ["Surface", "Municipality key"] {
        let p = app.propose_no_property(&slug, &property(&app, &slug, title).iri, "human:test").unwrap().unwrap();
        agree(&app, p).await;
    }
    publish_all(&app).await;
    let left = app.ks.read().store.len().unwrap();
    println!("{before} -> {left}");
    let q = "SELECT (COUNT(*) AS ?n) WHERE { GRAPH ?g { ?m rr:predicate ?p } FILTER(STRENDS(STR(?m), '#map') && STR(?m) != CONCAT(STR(?p), '#map')) }";
    assert!(format!("{:?}", app.engine.sparql(q, &Default::default()).await.unwrap().0).contains("\"0\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn properties_need_no_order() {
    // The same definitions at once, agreed to together, give the same graph.
    let tmp = tempfile::tempdir().unwrap();
    build(tmp.path());
    let app = connect(tmp.path(), &[("crm", "CRM"), ("places", "Places"), ("figures", "Figures")]).await;
    let slug = municipalities(&app).await;
    let mut ids = vec![];
    for (title, role, columns) in [
        ("Population", PropertyRole::Attribute, vec!["statistics.population"]),
        ("Municipality key", PropertyRole::Identifier, vec!["locations.gemeindeschluessel", "customers.ags"]),
        ("Name", PropertyRole::Label, vec!["locations.name"]),
    ] {
        ids.push(
            app.propose_property(&slug, Spec { title: title.into(), role, ignore: zeros(role), columns: columns.into_iter().map(|c| column(&app, c)).collect(), ..Default::default() }, "human:test")
                .await
                .unwrap()
                .id,
        );
    }
    assert_eq!(app.properties(&slug).unwrap().iter().filter(|p| p.standing == Standing::Waiting).count(), 3);
    app.approve_and_publish(&ids, "human:reviewer", None).await.unwrap();
    publish_all(&app).await;
    let n: Vec<(String, usize)> = app.properties(&slug).unwrap().into_iter().map(|p| (p.title, p.values)).collect();
    for want in [("Municipality key", 12), ("Name", 12), ("Population", 12)] {
        assert!(n.contains(&(want.0.to_string(), want.1)), "{n:?}");
    }
    // Once more changes nothing.
    assert!(
        app.propose_property(
            &slug,
            Spec { iri: Some(property(&app, &slug, "Name").iri), title: "Name".into(), role: PropertyRole::Label, columns: vec![column(&app, "locations.name")], ..Default::default() },
            "human:test"
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("nothing changed")
    );
}

/// (item, English name, other name, key, inhabitants)
pub const PLACES: [(&str, &str, &str, &str, f64); 14] = [
    ("Q365", "Cologne", "Köln", "05315000", 1_085_664.0),
    ("Q1718", "Düsseldorf", "Düsseldorf", "05111000", 629_047.0),
    ("Q1017", "Aachen", "Aachen", "05334002", 249_070.0),
    ("Q1726", "Munich", "München", "09162000", 1_512_491.0),
    ("Q1794", "Frankfurt am Main", "Frankfurt", "06412000", 773_068.0),
    ("Q1022", "Stuttgart", "Stuttgart", "08111000", 632_865.0),
    ("Q1055", "Hamburg", "Hamburg", "02000000", 1_892_122.0),
    ("Q1715", "Hanover", "Hannover", "03241001", 700_000.0),
    ("Q1731", "Dresden", "Dresden", "14612000", 563_311.0),
    ("Q2079", "Leipzig", "Leipzig", "14713000", 616_093.0),
    ("Q24879", "Bremen", "Bremen", "04011000", 577_026.0),
    // Mainz has another key there, and two more places are called like others.
    ("Q1720", "Mainz", "Mainz", "00000001", 222_889.0),
    ("Q5000", "Hamburg", "Hamburg", "99000001", 1_000.0),
    ("Q5001", "Dresden", "Dresden", "", 900.0),
];

/// Answers like the page of Wikidata that describes classes and properties.
fn described(args: &std::collections::BTreeMap<String, String>) -> serde_json::Value {
    let value = |v: serde_json::Value| json!([{"snaktype": "value", "datavalue": {"value": v}}]);
    let rule = |id: &str, more: serde_json::Value| json!({"rank": "normal", "mainsnak": {"datavalue": {"value": {"id": id}}}, "qualifiers": more});
    let all = json!({
        "Q262166": {"labels": {"en": {"value": "municipality of Germany"}}, "descriptions": {"en": {"value": "lowest level"}}, "claims": {"P279": [{}]}},
        "Q1": {"labels": {"en": {"value": "The Municipality"}}, "descriptions": {"en": {"value": "a painting"}}, "claims": {}},
        "P439": {"labels": {"en": {"value": "German municipality key"}}, "descriptions": {"en": {"value": "identifier for municipalities"}}, "datatype": "external-id", "claims": {"P2302": [
            rule("Q21502404", json!({"P1793": value(json!("\\d{8}"))})), rule("Q21502410", json!({})), rule("Q19474404", json!({"P4155": value(json!({"id": "P585"}))})), rule("Q21503250", json!({"P2308": value(json!({"id": "Q262166"}))}))]}},
        "P1082": {"labels": {"en": {"value": "population"}}, "descriptions": {"en": {"value": "number of people"}}, "datatype": "quantity", "claims": {"P2302": [rule("Q21510860", json!({"P2313": value(json!({"amount": "+0"})), "P2312": value(json!({"amount": "+1000000"}))}))]}},
    });
    if args["action"] == "wbsearchentities" {
        let ids = all
            .as_object()
            .unwrap()
            .iter()
            .filter(|(id, v)| (args["type"] == "property") == id.starts_with('P') && v["labels"]["en"]["value"].as_str().unwrap().to_lowercase().contains(&args["search"].to_lowercase()));
        return json!({"search": ids.map(|(id, _)| json!({"id": id})).collect::<Vec<_>>()});
    }
    json!({"entities": args["ids"].split('|').map(|i| (i.to_string(), all[i].clone())).collect::<serde_json::Map<_, _>>()})
}

/// Answers like the matching service, for things with a key.
pub fn answer(path: &str, args: &std::collections::BTreeMap<String, String>) -> serde_json::Value {
    let item = |p: &(&str, &str, &str, &str, f64)| json!({"id": p.0, "name": p.1, "description": "municipality", "score": 100.0, "match": false});
    let named = |n: &str| PLACES.iter().filter(|p| p.1 == n || p.2 == n).map(item).collect::<Vec<_>>();
    if path.ends_with("/w/api.php") {
        return described(args);
    }
    if path.ends_with("/suggest/entity") {
        return json!({"result": named(&args["prefix"])});
    }
    if path.ends_with("/propose_properties") {
        return json!({"properties": [{"id": "P1082", "name": "population"}]});
    }
    if let Some(q) = args.get("queries") {
        let q: serde_json::Value = serde_json::from_str(q).unwrap();
        return q
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, q)| {
                let asked = &q["properties"][0]["v"];
                let values: Vec<&str> = asked.as_str().into_iter().chain(asked.as_array().into_iter().flatten().filter_map(|v| v.as_str())).collect();
                // What the service finds by number it mixes with what it finds by name.
                let has = |p: &&(&str, &str, &str, &str, f64)| values.iter().any(|v| if q["properties"][0]["pid"] == "P300" { *v == format!("DE-{}", p.0) } else { p.3 == *v });
                let found: Vec<_> = PLACES.iter().filter(has).map(item).chain(named(q["query"].as_str().unwrap())).collect();
                (k.clone(), json!({"result": found}))
            })
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    let q: serde_json::Value = serde_json::from_str(&args["extend"]).unwrap();
    let ids = |v: &serde_json::Value| v.as_array().unwrap().iter().map(|x| x.as_str().or(x["id"].as_str()).unwrap().to_string()).collect::<Vec<_>>();
    let value = |id: &str, p: &str| match (PLACES.iter().find(|x| x.0 == id), p) {
        (_, "P279") => json!([]),
        (Some(_), "P31") => json!([{"id": "Q262166", "name": "municipality"}]),
        (Some(x), "P439") if !x.3.is_empty() => json!([{"str": x.3}]),
        (Some(x), "P300") => json!([{"str": format!("DE-{}", x.0)}]),
        (Some(x), "P1082") => json!([{"float": x.4}]),
        (Some(x), "Len") => json!([{"str": x.1}]),
        (Some(x), "Lde") => json!([{"str": x.2}]),
        _ => json!([]),
    };
    let name = |p: &str| {
        match p {
            "P439" => "German municipality key",
            "P1082" => "population",
            _ => "",
        }
        .to_string()
    };
    json!({
        "meta": ids(&q["properties"]).iter().map(|p| json!({"id": p, "name": name(p)})).collect::<Vec<_>>(),
        "rows": ids(&q["ids"]).iter().map(|i| (i.clone(), ids(&q["properties"]).iter().map(|p| (p.clone(), value(i, p))).collect::<serde_json::Map<_, _>>().into())).collect::<serde_json::Map<String, serde_json::Value>>(),
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn properties_find_the_same_things_elsewhere() {
    let tmp = tempfile::tempdir().unwrap();
    build(tmp.path());
    let app = connect(tmp.path(), &[("crm", "CRM"), ("places", "Places"), ("figures", "Figures")]).await;
    let (url, sent) = crate::linking::serve(answer).await;
    app.links.use_service(&url);
    let slug = municipalities(&app).await;
    let list = app.entity_type(&slug).unwrap().list;
    assert!(app.link_plan(&list, "wikidata").unwrap().identifiers.is_empty());
    for (title, role, external, datatype, columns) in [
        ("Municipality key", PropertyRole::Identifier, "P439", None, vec!["locations.gemeindeschluessel", "customers.ags"]),
        ("Population", PropertyRole::Attribute, "P1082", Some("integer".to_string()), vec!["statistics.population"]),
    ] {
        let p = app
            .propose_property(
                &slug,
                Spec {
                    title: title.into(),
                    role,
                    datatype,
                    ignore: zeros(role),
                    external: Some(external.into()),
                    columns: columns.into_iter().map(|c| column(&app, c)).collect(),
                    ..Default::default()
                },
                "human:test",
            )
            .await
            .unwrap();
        agree(&app, p).await;
    }
    publish_all(&app).await;

    // Everything that would leave can be seen before, and nothing left until now.
    let plan = app.link_plan(&list, "wikidata").unwrap();
    let key = &plan.identifiers[0];
    assert_eq!((key.title.as_str(), key.id.as_str(), key.values.len(), plan.identifiers.len()), ("Municipality key", "P439", 12, 1));
    assert!(sent.lock().unwrap().is_empty(), "nobody agreed yet");
    let names: Vec<String> = plan.names.iter().map(|n| n.0.clone()).collect();

    // With the names alone no number leaves.
    app.find_links(&list, "wikidata", &Search { names: names.clone(), ..Default::default() }, "human:test").unwrap();
    let alone = crate::linking::finished(&app, &list).await.found.unwrap();
    // Two places are called Hamburg. How many people live there is known here, and stays here.
    let hamburg = alone.matches.iter().find(|m| m.label == "Hamburg").unwrap();
    assert!(hamburg.state == invariant_engine::linking::State::Sure && hamburg.options[0].id == "Q1055", "{hamburg:?}");
    assert!(!sent.lock().unwrap().iter().any(|s| s.contains("05315000")), "the numbers were not agreed to");

    let mut events = app.events.subscribe();
    app.find_links(&list, "wikidata", &Search { names, identifiers: true, ..Default::default() }, "human:test").unwrap();
    let found = crate::linking::finished(&app, &list).await.found.unwrap();
    let of = |name: &str| found.matches.iter().find(|m| m.label == name).unwrap();
    use invariant_engine::linking::{Accept, Choice, State};
    for (name, item) in [("Köln", "Q365"), ("Hamburg", "Q1055"), ("Dresden", "Q1731")] {
        let m = of(name);
        assert!(m.state == State::Sure && m.options.len() == 1 && m.options[0].id == item, "{m:?}");
        assert!(m.options[0].why[0].contains("Municipality key is"), "{:?}", m.options[0].why);
    }
    // The name alone would do, but the numbers differ: a person decides.
    let mainz = of("Mainz");
    assert!(mainz.state == State::Choose && mainz.options[0].why.iter().any(|w| w.contains("your data says 07315000")), "{mainz:?}");
    assert!(found.facts.iter().any(|f| f.id == "P1082" && f.suggested) && found.facts.iter().any(|f| f.id == "P439"), "{:?}", found.facts);
    let mut log = vec![];
    while let Ok(e) = events.try_recv() {
        if e["activity"]["kind"] == "disclosure" {
            log.push(e["activity"]["message"].as_str().unwrap().to_string());
        }
    }
    assert!(log.iter().any(|l| l.contains("12 value(s) of \"Municipality key\"")), "{log:?}");

    let links = found.matches.iter().filter(|m| m.state == State::Sure).map(|m| Choice { entry: m.entry.clone(), item: m.options[0].id.clone() }).collect();
    let p = app.accept_links(&Accept { list: list.clone(), links, facts: vec!["P439".into(), "P1082".into()], names: false }, "human:test").unwrap();
    agree(&app, p).await;
    // What is said there is compared with what is said here, without asking again.
    let n = sent.lock().unwrap().len();
    let c = property(&app, &slug, "Population").compared.unwrap();
    assert_eq!((c.same, c.different, c.only_there), (10, 1, 0), "{c:?}");
    assert_eq!(c.examples, [("Hannover".to_string(), "545045".to_string(), "700000".to_string())]);
    assert_eq!(property(&app, &slug, "Municipality key").compared.unwrap().same, 11);
    assert_eq!(sent.lock().unwrap().len(), n);
    let r = app
        .engine
        .sql("SELECT PROPERTY(ags, 'Population') AS here, PROPERTY(ags, 'P1082') AS there FROM customers WHERE LABEL(ags) = 'Hannover' LIMIT 1", &Default::default(), 10, false)
        .await
        .unwrap();
    let dot = app.engine.sql("SELECT ags.population AS here, ags.P1082 AS there FROM customers WHERE ags.label = 'Hannover' LIMIT 1", &Default::default(), 10, false).await.unwrap();
    assert_eq!((&dot.rows, &dot.types), (&r.rows, &r.types));
    assert_eq!(r.rows, [[json!(545_045), json!(700_000.0)]], "each says its own");
}

/// A type nobody described before gets its class and properties from
/// other vocabularies. The graph is asked first, and others only with the words of a person.
#[tokio::test(flavor = "multi_thread")]
async fn a_type_gets_its_meaning_from_other_vocabularies() {
    let tmp = tempfile::tempdir().unwrap();
    build(tmp.path());
    let app = connect(tmp.path(), &[("crm", "CRM"), ("places", "Places"), ("figures", "Figures")]).await;
    let (url, sent) = crate::linking::serve(answer).await;
    app.links.use_service(&url);
    let slug = municipalities(&app).await;
    let list = app.entity_type(&slug).unwrap().list;
    for (title, role, columns) in
        [("Municipality key", PropertyRole::Identifier, vec!["locations.gemeindeschluessel", "customers.ags"]), ("Population", PropertyRole::Attribute, vec!["statistics.population"])]
    {
        let p = app
            .propose_property(
                &slug,
                Spec {
                    title: title.into(),
                    role,
                    datatype: (role == PropertyRole::Attribute).then(|| "integer".to_string()),
                    ignore: zeros(role),
                    columns: columns.into_iter().map(|c| column(&app, c)).collect(),
                    ..Default::default()
                },
                "human:test",
            )
            .await
            .unwrap();
        agree(&app, p).await;
    }
    publish_all(&app).await;
    let (key, people) = (property(&app, &slug, "Municipality key").iri, property(&app, &slug, "Population").iri);

    // A vocabulary of the company, in the graph.
    let voc = r#"
        <http://company.example/voc#Municipality> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> <https://example.test/graph/concepts/company> .
        <http://company.example/voc#Municipality> <http://www.w3.org/2000/01/rdf-schema#label> "Municipality"@en <https://example.test/graph/concepts/company> .
        <http://company.example/voc#population> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#DatatypeProperty> <https://example.test/graph/concepts/company> .
        <http://company.example/voc#population> <http://www.w3.org/2000/01/rdf-schema#label> "Population"@en <https://example.test/graph/concepts/company> .
        <http://company.example/voc#population> <http://www.w3.org/2000/01/rdf-schema#range> <http://www.w3.org/2001/XMLSchema#boolean> <https://example.test/graph/concepts/company> .
    "#;
    app.import_rdf(invariant_semantic::store::parse_nquads(&voc.replace("        ", "")).unwrap(), "human:test", "The vocabulary of the company").unwrap();
    let a = app.alignment(&slug).unwrap();
    assert!(a.class.is_none() && a.classes.iter().any(|c| c.meaning.iri == "http://company.example/voc#Municipality"), "{a:?}");
    let own = a.properties[&people].iter().find(|s| s.meaning.iri == "http://company.example/voc#population").unwrap();
    assert!(own.misfits.iter().any(|m| m == "Its values are yes or no there, and a number here"), "{own:?}");
    assert!(a.ask.iter().any(|x| x.provider == "wikidata" && x.tells && x.host.as_deref() == Some("127.0.0.1")), "{:?}", a.ask);
    app.decline_property(&people, "http://company.example/voc#population").unwrap();
    assert!(!app.alignment(&slug).unwrap().properties.contains_key(&people), "it is not suggested again");
    assert!(sent.lock().unwrap().is_empty(), "nobody was asked");

    // Wikidata gets the words, and nothing about the data.
    let mut events = app.events.subscribe();
    let seek = |is, words: &str, property: Option<&String>| Seek { provider: "wikidata".into(), is, words: words.into(), property: property.cloned(), ..Default::default() };
    let classes = app.find_meanings(&slug, &seek(Is::Class, "municipality", None), "human:test").await.unwrap();
    assert_eq!(classes.iter().map(|c| c.meaning.id.as_str()).collect::<Vec<_>>(), ["Q262166"], "a painting is no class");
    let keys = app.find_meanings(&slug, &seek(Is::Property, "municipality key", Some(&key)), "human:test").await.unwrap();
    let m = &keys[0].meaning;
    assert!(m.id == "P439" && m.datatype.as_deref() == Some("http://www.w3.org/2001/XMLSchema#string") && !m.description.is_empty(), "{m:?}");
    assert!(m.rules.contains(&Rule::Pattern { pattern: "\\d{8}".into() }) && m.rules.contains(&Rule::Unique) && !m.rules.contains(&Rule::Once), "one for each date is no single value: {m:?}");
    assert!(m.rules.iter().any(|r| matches!(r, Rule::About { classes } if classes[0].label == "municipality of Germany")), "{m:?}");
    let numbers = app.find_meanings(&slug, &Seek { iri: "P1082".into(), words: String::new(), ..seek(Is::Property, "", Some(&people)) }, "human:test").await.unwrap();
    assert!(numbers[0].misfits.iter().any(|m| m.contains("are outside the range it allows")), "{numbers:?}");
    let all = sent.lock().unwrap().join("\n");
    for no in ["05315000", "K\u{f6}ln", "gemeindeschluessel", "customers"] {
        assert!(!all.contains(no), "{no} was sent");
    }
    let mut log = vec![];
    while let Ok(e) = events.try_recv() {
        if e["activity"]["kind"] == "disclosure" {
            log.push(e["activity"]["message"].as_str().unwrap().to_string());
        }
    }
    assert!(log.len() == 3 && log[0].contains("sent \"municipality\" to 127.0.0.1"), "{log:?}");

    // One change says both. It reads no table, and waits until somebody agrees.
    assert!(app.propose_meaning(&slug, Same { class: Some("P31".into()), ..Default::default() }, "human:test").is_err());
    app.propose_meaning(&slug, Same { class: Some("Q262166".into()), ..Default::default() }, "human:test").unwrap();
    let p = app.propose_meaning(&slug, Same { properties: [(key.clone(), "P439".to_string())].into(), ..Default::default() }, "human:test").unwrap();
    assert!(app.alignment(&slug).unwrap().waiting.as_deref() == Some(p.id.as_str()) && app.alignment(&slug).unwrap().class.is_none());
    println!("{:#?}", p.evidence);
    agree(&app, p).await;
    let a = app.alignment(&slug).unwrap();
    assert_eq!(a.class.as_ref().map(|c| (c.iri.as_str(), c.label.as_str())), Some(("http://www.wikidata.org/entity/Q262166", "Municipality of Germany")));
    assert!(a.waiting.is_none() && a.classes.is_empty());
    let now = property(&app, &slug, "Municipality key");
    assert!(now.external.is_some_and(|e| e.id == "P439") && now.columns.len() == 2 && now.values == 12, "the property is as it was");
    let plan = app.link_plan(&list, "wikidata").unwrap();
    assert_eq!((plan.class.as_ref().map(|c| c.0.as_str()), plan.identifiers.len(), plan.compared.clone()), (Some("Q262166"), 1, vec!["Municipality key".to_string()]));

    // Once things are linked, what they say there shows which property it is.
    app.find_links(&list, "wikidata", &Search { names: plan.names.iter().map(|n| n.0.clone()).collect(), identifiers: true, ..Default::default() }, "human:test").unwrap();
    let found = crate::linking::finished(&app, &list).await.found.unwrap();
    assert_eq!(found.kind.as_ref().map(|k| k.0.as_str()), Some("Q262166"));
    use invariant_engine::linking::{Accept, Choice, State};
    let links = found.matches.iter().filter(|m| m.state == State::Sure).map(|m| Choice { entry: m.entry.clone(), item: m.options[0].id.clone() }).collect();
    let p = app.accept_links(&Accept { list: list.clone(), links, facts: vec!["P1082".into()], names: false }, "human:test").unwrap();
    agree(&app, p).await;
    let a = app.alignment(&slug).unwrap();
    assert!(a.properties[&people][0].meaning.id == "P1082" && a.properties[&people][0].because == "Says the same for 10 of 11 linked ones", "{a:?}");

    // It can be taken back.
    let p = app.propose_meaning(&slug, Same { class: Some(String::new()), ..Default::default() }, "human:test").unwrap();
    agree(&app, p).await;
    let a = app.alignment(&slug).unwrap();
    assert!(a.class.is_none() && a.classes[0].meaning.id == "Q262166" && a.classes[0].because == "11 of 11 linked ones are this there", "{a:?}");
}

/// Two columns with the same numbers that both point at a third one, and not at each other.
#[tokio::test(flavor = "multi_thread")]
async fn properties_are_suggested_through_a_third_table() {
    let tmp = tempfile::tempdir().unwrap();
    build(tmp.path());
    let admin = Connection::open(tmp.path().join("admin.db")).unwrap();
    admin.execute_batch("CREATE TABLE states (state_code TEXT PRIMARY KEY, state_name TEXT NOT NULL); CREATE TABLE town_states (gemeindeschluessel TEXT PRIMARY KEY, state_code TEXT NOT NULL REFERENCES states(state_code))").unwrap();
    for (key, name, _) in TOWNS {
        let state = format!("DE-{}", &key[..2]);
        admin.execute("INSERT OR IGNORE INTO states VALUES (?,?)", (&state, format!("Land of {name}"))).unwrap();
        admin.execute("INSERT INTO town_states VALUES (?,?)", (key, &state)).unwrap();
    }
    let app = connect(tmp.path(), &[("crm", "CRM"), ("places", "Places"), ("figures", "Figures"), ("admin", "Admin")]).await;
    let slug = municipalities(&app).await;
    let spec = Spec {
        title: "Municipality key".into(),
        role: PropertyRole::Identifier,
        ignore: zeros(PropertyRole::Identifier),
        columns: vec![column(&app, "locations.gemeindeschluessel"), column(&app, "customers.ags")],
        ..Default::default()
    };
    let p = app.propose_property(&slug, spec, "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    let fits = property(&app, &slug, "Municipality key").fits;
    println!("{fits:#?}");
    for name in ["statistics.regional_code", "town_states.gemeindeschluessel"] {
        assert!(fits.iter().any(|f| f.column == column(&app, name) && f.likely), "{name}: {fits:#?}");
    }
    // What a municipality belongs to is no number of its own.
    assert!(!fits.iter().any(|f| f.column.ends_with("/state_code")), "{fits:#?}");

    // What somebody takes away is not suggested again, until somebody assigns it.
    let (key, ags) = (property(&app, &slug, "Municipality key").iri, column(&app, "customers.ags"));
    let says = |app: &App| app.column_properties(std::slice::from_ref(&ags)).1.get(&ags).is_some_and(|all| all.iter().any(|c| c.iri == key));
    let p = app.assign_column(&slug, &key, &ags, false, None, false, "human:test").await.unwrap();
    assert!(!says(&app), "it was just taken away");
    agree(&app, p).await;
    publish_all(&app).await;
    assert!(!says(&app) && !property(&app, &slug, "Municipality key").columns.iter().any(|c| c.column == ags));
    let p = app.assign_column(&slug, &key, &ags, true, None, false, "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    assert!(says(&app));
    // Nobody is asked to choose a column that is refused.
    let mail = column(&app, "customers.api_token");
    assert!(app.closed_columns(&[mail.clone(), ags.clone()]).iter().all(|(c, types)| *c == mail && types.contains(&slug)) && !app.closed_columns(&[mail]).is_empty());

    // The states are another kind of thing. Another table says which municipality is in which.
    let states = app.entity_types().into_iter().find(|t| t.on().any(|l| l.table.ends_with("/states"))).unwrap();
    app.start_entities(vec![states.slug.clone()], Some("human:test".into())).unwrap();
    publish_all(&app).await;
    let spec = Spec { title: "Federal state".into(), role: PropertyRole::Relationship, to: Some(states.list.clone()), columns: vec![column(&app, "town_states.state_code")], ..Default::default() };
    let p = app.propose_property(&slug, spec, "human:test").await.unwrap();
    println!("STATE {:#?}", p.evidence);
    assert!(p.evidence.iter().any(|e| e.detail.starts_with("Links 12 municipalities")), "{:#?}", p.evidence);
    agree(&app, p).await;
    publish_all(&app).await;
    let state = property(&app, &slug, "Federal state");
    assert_eq!((state.values, state.standing), (12, Standing::Live));
    // Each is said once: no second relationship is found in the same table.
    let same: Vec<_> = app.relationship_types().into_iter().filter(|r| r.columns.iter().any(|c| c.column.contains("/town_states/"))).map(|r| (r.title, r.iri)).collect();
    assert!(same.iter().all(|r| r.1 == state.iri), "{same:?}");
}
