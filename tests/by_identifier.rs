//! Things that are known here by an identifier only, or whose names nobody wants to send, found
//! outside by that identifier.

use crate::discovery::connect;
use crate::properties::{PLACES, agree, answer, column, property};
use crate::review::{at_rest, publish_all};
use invariant_core::identity::Ignore;
use invariant_engine::app::App;
use invariant_engine::discovery::Chosen;
use invariant_engine::discovery::extraction::As;
use invariant_engine::discovery::properties::{PropertyRole, Spec};
use invariant_engine::linking::{Accept, Choice, Found, Match, Search, State};
use invariant_engine::names::Sees;
use rusqlite::Connection;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The places that have an official key there: with it, as a number, and with a code of letters.
fn build(dir: &Path) {
    let c = Connection::open(dir.join("areas.db")).unwrap();
    c.execute_batch("CREATE TABLE areas (ags TEXT, size REAL); CREATE TABLE figures (ags INTEGER, people INTEGER); CREATE TABLE codes (iso TEXT, zone INTEGER); CREATE TABLE towns (town_no TEXT PRIMARY KEY, town TEXT)").unwrap();
    for i in 0..44usize {
        let p = PLACES[i % 11];
        c.execute("INSERT INTO areas VALUES (?,?)", (p.3, i as f64 * 1.5)).unwrap();
        c.execute("INSERT INTO figures VALUES (?,?)", (p.3.parse::<i64>().unwrap(), i as i64)).unwrap();
        c.execute("INSERT INTO codes VALUES (?,?)", (format!("DE-{}", p.0), i as i64)).unwrap();
        if i < 11 {
            c.execute("INSERT INTO towns VALUES (?,?)", (p.3, format!("Secret {i} Town"))).unwrap();
        }
    }
}

/// Each value of a column is one thing, and what its identifier is called there.
async fn known_as(app: &Arc<App>, name: &str, external: &str, ignore: Vec<Ignore>) -> (String, String) {
    let c = column(app, name);
    app.extract_as(&c, As::Entity, "human:test").await.unwrap();
    at_rest(app).await;
    publish_all(app).await;
    mapped(app, name, external, ignore).await
}

async fn mapped(app: &Arc<App>, name: &str, external: &str, ignore: Vec<Ignore>) -> (String, String) {
    let c = column(app, name);
    let end = c.rsplit_once('/').unwrap().0;
    let t = app.all_types().into_iter().find(|t| t.on().any(|l| l.table == end) || t.named_by.contains(&c)).unwrap();
    let iri = app.properties(&t.slug).unwrap().into_iter().find(|p| p.role == PropertyRole::Identifier && p.columns.iter().any(|x| x.column == c)).map(|p| p.iri);
    let p = app
        .propose_property(
            &t.slug,
            Spec { iri, title: "Official key".into(), role: PropertyRole::Identifier, external: Some(external.into()), ignore: Some(ignore), columns: vec![c], ..Default::default() },
            "human:test",
        )
        .await
        .unwrap();
    agree(app, p).await;
    publish_all(app).await;
    (t.slug.clone(), t.list)
}

async fn found(app: &Arc<App>, list: &str, what: Search) -> Found {
    app.find_links(list, "wikidata", &what, "human:test").unwrap();
    crate::linking::finished(app, list).await.found.unwrap()
}

fn all(app: &App, list: &str) -> Vec<String> {
    app.link_plan(list, "wikidata").unwrap().identifiers.iter().flat_map(|i| i.values.keys().cloned()).collect()
}

fn sure(f: &Found) -> Vec<&Match> {
    f.matches.iter().filter(|m| m.state == State::Sure).collect()
}

async fn start(dir: &Path) -> (Arc<App>, Arc<Mutex<Vec<String>>>) {
    build(dir);
    let app = connect(dir, &[("areas", "Areas")]).await;
    let (url, sent) = crate::linking::serve(answer).await;
    app.links.use_service(&url);
    (app, sent)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_identifier_is_enough() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, sent) = start(tmp.path()).await;
    let (slug, list) = known_as(&app, "areas.ags", "P439", vec![]).await;
    assert_eq!(property(&app, &slug, "Official key").values, 11);
    let plan = app.link_plan(&list, "wikidata").unwrap();
    assert!(plan.names.is_empty() && plan.numbered.len() == 11 && plan.without_name == 0, "{plan:?}");
    // Nobody agreed to anything, and one agreed to names of which there are none.
    assert!(app.find_links(&list, "wikidata", &Search::default(), "human:test").is_err());
    assert!(app.find_links(&list, "wikidata", &Search { names: all(&app, &list), ..Default::default() }, "human:test").is_err());
    assert!(sent.lock().unwrap().is_empty());

    let numbers = all(&app, &list);
    let f = found(&app, &list, Search { identifiers: true, numbers: numbers[1..].to_vec(), ..Default::default() }).await;
    assert_eq!((f.matches.len(), sure(&f).len()), (10, 10), "{:?}", f.matches);
    assert!(sure(&f).iter().all(|m| PLACES.iter().any(|p| p.3 == m.label && p.0 == m.options[0].id) && m.options[0].why[0].contains("there too")));
    // The one that was left out was not sent.
    let left = plan.numbered.iter().find(|n| n.0 == numbers[0]).unwrap().1.clone();
    assert!(!sent.lock().unwrap().iter().any(|s| s.contains(&left)), "{left}");

    // They get a name from there.
    let links = sure(&f).iter().map(|m| Choice { entry: m.entry.clone(), item: m.options[0].id.clone() }).collect();
    let p = app.accept_links(&Accept { list: list.clone(), links, facts: vec!["P439".into()], names: true }, "human:test").unwrap();
    agree(&app, p).await;
    let plan = app.link_plan(&list, "wikidata").unwrap();
    assert_eq!((plan.known.len(), plan.numbered.len()), (10, 1));
    let (n, wikidata) = (app.totals(Sees::Open), app.providers().into_iter().find(|p| p.id == "wikidata").unwrap());
    assert_eq!((n.linked_entities, wikidata.linked, wikidata.linked_values), (10, 10, 0));
    assert!(n.external_links >= 10 && n.entities >= 11, "{n:?}");
    // Without the column nothing tells about them any more. What was published stays in sight.
    let head = app.ks.head();
    app.extract_as(&column(&app, "areas.ags"), As::Nothing, "human:test").await.unwrap();
    publish_all(&app).await;
    let after = app.totals(Sees::Open);
    assert_eq!((after.entities, after.linked_entities, after.in_data), (n.entities, 10, n.in_data - 11), "{after:?}");
    let t = app.entity_type(&slug).unwrap();
    assert!(t.only_named() && t.named_by.is_empty() && t.entries == 11, "{t:?}");
    assert_eq!(property(&app, &slug, "Official key").values, 11);
    app.rollback(head, "human:test").unwrap();
    assert_eq!(app.totals(Sees::Open).in_data, n.in_data);

    let r = app.engine.sql("SELECT PROPERTY(ags, 'P439') AS there, ags FROM areas WHERE ags = '09162000' LIMIT 1", &Default::default(), 10, false).await.unwrap();
    assert!(r.rows.is_empty() && left == "09162000" || r.rows[0][0] == r.rows[0][1], "{:?}", r.rows);
}

#[tokio::test(flavor = "multi_thread")]
async fn letters_and_lost_zeros() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, sent) = start(tmp.path()).await;
    // Letters in an identifier make no name of it.
    let (_, list) = known_as(&app, "codes.iso", "P300", vec![]).await;
    let plan = app.link_plan(&list, "wikidata").unwrap();
    assert!(plan.names.is_empty() && plan.numbered.len() == 11, "{plan:?}");
    let f = found(&app, &list, Search { identifiers: true, numbers: all(&app, &list), ..Default::default() }).await;
    assert_eq!(sure(&f).len(), 11, "{:?}", f.matches);

    // A table that keeps numbers lost the zeros. That they do not matter is for a person to say.
    let slug = app.new_type("Numbered areas", &[column(&app, "figures.ags")], None).unwrap();
    app.start_entities(vec![slug], Some("human:test".into())).unwrap();
    at_rest(&app).await;
    publish_all(&app).await;
    let (_, list) = mapped(&app, "figures.ags", "P439", vec![]).await;
    let f = found(&app, &list, Search { identifiers: true, numbers: all(&app, &list), ..Default::default() }).await;
    let short = PLACES[..11].iter().filter(|p| p.3.starts_with('0')).count();
    assert!(short > 0 && sure(&f).len() == 11 - short, "{:?}", f.matches);
    assert_eq!(f.matches.iter().filter(|m| m.state == State::None).count(), short);
    assert!(!sent.lock().unwrap().iter().any(|s| s.contains("05315000")), "written as it is here");
    let (_, list) = mapped(&app, "figures.ags", "P439", vec![Ignore::LeadingZeros]).await;
    let f = found(&app, &list, Search { identifiers: true, numbers: all(&app, &list), ..Default::default() }).await;
    assert_eq!(sure(&f).len(), 11, "{:?}", f.matches);
}

/// They have names, and those stay here.
#[tokio::test(flavor = "multi_thread")]
async fn names_can_stay_at_home() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, sent) = start(tmp.path()).await;
    let towns = vec![
        serde_json::from_value(serde_json::json!({"table": column(&app, "towns.town_no").rsplit_once('/').unwrap().0, "on": true, "roles": {"key": "town_no", "name": "town"}, "because": ""}))
            .unwrap(),
    ];
    let slug = app.choose_entity_type(None, Chosen { title: Some("Towns".into()), tables: Some(towns), ..Default::default() }).unwrap();
    app.start_entities(vec![slug], Some("human:test".into())).unwrap();
    at_rest(&app).await;
    publish_all(&app).await;
    let (_, list) = mapped(&app, "towns.town_no", "P439", vec![]).await;
    let plan = app.link_plan(&list, "wikidata").unwrap();
    assert!(plan.names.len() == 11 && plan.numbered.is_empty(), "{plan:?}");
    let f = found(&app, &list, Search { identifiers: true, numbers: all(&app, &list), ..Default::default() }).await;
    assert_eq!(sure(&f).len(), 11, "{:?}", f.matches);
    assert!(sure(&f)[0].label.starts_with("Secret"), "what they are called here");
    assert!(!sent.lock().unwrap().iter().any(|s| s.contains("Secret")), "no name left");
}
