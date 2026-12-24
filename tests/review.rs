//! Nothing is live before a person agreed to it: what a reviewer does, for all tests, and what
//! happens when they say no or when the graph changed meanwhile.

use crate::discovery::connect;
use crate::world;
use invariant_engine::app::App;
use invariant_engine::catalog::Matching;
use invariant_engine::discovery::extraction::{As, ExtractFilter, State};
use invariant_engine::domains::{DomainChange, Place};
use invariant_semantic::review::{Proposal, ProposalKind, Status};
use std::sync::Arc;
use std::time::Duration;

/// Waits until everything that was started is done.
pub async fn at_rest(app: &App) {
    while app.entity_progress().running {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let p = app.entity_progress();
    assert!(p.errors.is_empty(), "{:?}", p.errors);
}

/// What somebody asked for and what was found in the tables. Not the suggestions for single
/// columns, and no questions.
pub fn waiting(app: &App) -> Vec<Proposal> {
    app.review.list().into_iter().filter(|p| p.status == Status::Pending && p.kind != ProposalKind::Ambiguity && !p.found()).collect()
}

/// Agrees to everything that waits, and to what follows from it.
pub async fn publish_all(app: &Arc<App>) -> usize {
    let mut done = 0;
    for _ in 0..12 {
        at_rest(app).await;
        let ids: Vec<String> = waiting(app).into_iter().map(|p| p.id).collect();
        if ids.is_empty() {
            return done;
        }
        done += ids.len();
        app.approve_and_publish(&ids, "human:reviewer", None).await.unwrap();
    }
    panic!("it never ends: {:?}", waiting(app).iter().map(|p| &p.title).collect::<Vec<_>>());
}

/// Switches a column on or off and agrees to it, like a person who may do both.
pub async fn switch(app: &Arc<App>, column: &str, on: bool) -> anyhow::Result<()> {
    if app.set_matching(column, on, "human:test").await?.applied {
        return Ok(());
    }
    let of = |p: &Proposal| p.payload["column"] == column || p.payload["key"] == column || p.payload["columns"].as_array().is_some_and(|c| c.iter().any(|c| c == column));
    let ids: Vec<String> = app.review.list().into_iter().filter(|p| p.status == Status::Pending && p.kind != ProposalKind::Ambiguity && of(p)).map(|p| p.id).collect();
    app.approve_and_publish(&ids, "human:test", None).await.map(drop)
}

/// Puts the last search of a type into Review and agrees to it.
pub async fn publish_entities(app: &Arc<App>, slug: &str) -> anyhow::Result<()> {
    let p = app.propose_entities(slug, "human:test")?;
    app.approve_and_publish(&[p.id], "human:reviewer", None).await?;
    publish_all(app).await;
    Ok(())
}

async fn chemicals(dir: &std::path::Path) -> Arc<App> {
    world::build(dir);
    connect(dir, &world::SYSTEMS).await
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_live_before_somebody_agreed() {
    let tmp = tempfile::tempdir().unwrap();
    let app = chemicals(tmp.path()).await;
    let head = app.ks.head();
    app.start_building(false, "human:test").unwrap();
    at_rest(&app).await;
    assert_eq!(app.ks.head(), head, "reading tables publishes nothing");
    assert!(app.entity_types().iter().all(|t| t.entries == 0));
    let found = waiting(&app);
    for p in &found {
        println!("{:?} {} {:?} {:?}", p.kind, p.title, p.size(), p.evidence.iter().map(|e| format!("{}: {}", e.label, e.detail)).collect::<Vec<_>>());
    }
    let customers = found.iter().find(|p| p.key == "entities:customers").expect("customers wait");
    assert!(customers.evidence.iter().any(|e| e.label == "Read from") && found.iter().any(|p| p.evidence.iter().any(|e| e.label == "For example")), "it says why and from where");
    // A large one is kept apart from the queue and is complete when it is asked for.
    assert!(customers.aside.is_some() && customers.added.is_empty() && customers.size().0 > 1_000);
    assert_eq!(app.review.whole(customers).unwrap().changeset().unwrap().added.len(), customers.size().0);
    // Looking again does not ask twice.
    app.start_building(false, "human:test").unwrap();
    at_rest(&app).await;
    assert_eq!(waiting(&app).iter().filter(|p| p.key == customers.key).count(), 1);

    // The columns say that they wait.
    let columns = || app.extraction(&ExtractFilter::default()).0;
    assert!(columns().iter().any(|e| e.state == State::Waiting && e.of.as_ref().is_some_and(|o| o.slug.as_deref() == Some("customers"))));

    // No means no: what was read is not proposed again by itself, only when somebody asks.
    let now = app.review.find_key(&customers.key).unwrap();
    app.decide(&now.id, false, "human:reviewer", None, None).unwrap();
    app.start_building(false, "human:test").unwrap();
    at_rest(&app).await;
    assert!(!waiting(&app).iter().any(|p| p.key == customers.key), "it was rejected");
    let again = app.propose_entities("customers", "human:test").unwrap();
    assert_eq!(again.status, Status::Pending);

    // Yes: it is live, and what follows from it waits in its turn.
    app.approve_and_publish(std::slice::from_ref(&again.id), "human:reviewer", None).await.unwrap();
    assert!(app.published_entities("customers").0 > 0);
    assert_eq!(app.review.get(&again.id).unwrap().status, Status::Published);
    assert!(app.ks.revisions().last().unwrap().author.contains("reviewer"));
    publish_all(&app).await;
    assert!(app.relationship_types().iter().any(|r| r.published > 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_choice_is_taken_back_and_old_answers_are_not_published() {
    let tmp = tempfile::tempdir().unwrap();
    let app = chemicals(tmp.path()).await;
    app.start_building(false, "human:test").unwrap();
    publish_all(&app).await;

    // A table is left out of its type. Until somebody agrees everything is as it was.
    let several = app.entity_types().into_iter().filter(|t| t.entries > 0).max_by_key(|t| t.on().count()).unwrap().slug;
    let (slug, key) = (several.as_str(), format!("entities:{several}"));
    let (tables, before) = (|| app.entity_types().into_iter().find(|t| t.slug == slug).unwrap().on().count(), app.published_entities(slug));
    let n = tables();
    let column = app.extraction(&ExtractFilter::default()).0.into_iter().find(|e| e.now == As::Entity && e.of.as_ref().is_some_and(|o| o.slug.as_deref() == Some(slug))).unwrap();
    assert!(!app.extract_as(&column.iri, As::Nothing, "human:test").await.unwrap().applied);
    assert_eq!((tables(), app.published_entities(slug)), (n - 1, before));
    let p = app.review.find_key(&key).unwrap();
    app.decide(&p.id, false, "human:reviewer", Some("It belongs there".into()), None).unwrap();
    assert_eq!(tables(), n, "the choice is as it was");

    // Another thing is published after it was written: it is worked out for the graph of now.
    app.extract_as(&column.iri, As::Nothing, "human:test").await.unwrap();
    let p = app.review.find_key(&key).unwrap();
    app.create_domain("Elsewhere", "", None, "human:test").await.unwrap();
    app.approve_and_publish(&[p.id], "human:reviewer", None).await.unwrap();
    assert!(app.published_entities(slug).1 < before.1);
    publish_all(&app).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn domains_wait_too() {
    let tmp = tempfile::tempdir().unwrap();
    let app = chemicals(tmp.path()).await;
    let slugs = || app.domains().into_iter().map(|d| d.slug).collect::<Vec<_>>();
    let table = app.ks.iris.table(&app.metas()[0].tables[0].table).into_string();
    let new = app.propose_domain(DomainChange::Create { title: "Trade ".into(), description: "Who buys.".into(), parent: None }, "human:test").unwrap();
    assert!(!slugs().contains(&"trade".into()) && app.waiting_domains()[0].slug == "trade");
    assert!(app.propose_domain(DomainChange::Create { title: "Trade".into(), description: String::new(), parent: None }, "human:test").is_err(), "it waits already");
    // Both can be prepared before there is a domain.
    let place = |home: &str| DomainChange::Place { iri: table.clone(), to: Place { home: home.into(), also: vec![] } };
    let first = app.propose_domain(place("trade"), "human:test").unwrap();
    let put = app.propose_domain(place("trade"), "human:test").unwrap();
    assert_eq!(app.review.get(&first.id).unwrap().status, Status::Superseded, "the last word counts");
    assert!(app.propose_domain(place("nowhere"), "human:test").is_err());
    assert!(app.approve_and_publish(std::slice::from_ref(&put.id), "human:reviewer", None).await.is_err(), "there is no such domain yet");
    assert_eq!(app.review.get(&put.id).unwrap().status, Status::Pending, "it still waits");
    app.approve_and_publish(&[put.id.clone(), new.id], "human:reviewer", None).await.unwrap();
    assert!(slugs().contains(&"trade".into()) && app.waiting_domains().is_empty());
    assert_eq!(app.review.get(&put.id).unwrap().status, Status::Published);
    assert!(app.domains().iter().find(|d| d.slug == "trade").unwrap().tables.iter().any(|m| m.iri == table));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switch_waits() {
    let tmp = tempfile::tempdir().unwrap();
    let app = chemicals(tmp.path()).await;
    let column = app.extraction(&ExtractFilter::default()).0.into_iter().find(|e| e.state == State::Suggested && e.suggested == As::Dictionary).unwrap().iri;
    let state = || app.columns().into_iter().find(|c| c.iri == column).unwrap().state;
    let head = app.ks.head();
    assert!(!app.set_matching(&column, true, "human:test").await.unwrap().applied);
    assert_eq!((state(), app.ks.head()), (Matching::WaitingOn, head));
    assert!(app.set_matching(&column, false, "human:test").await.unwrap().applied, "withdrawn before anybody agreed");
    switch(&app, &column, true).await.unwrap();
    assert_eq!(state(), Matching::On);
}
