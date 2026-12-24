//! Whoever leaves takes everything along: an archive in an empty folder is the same knowledge with
//! the same history, reviews and numbers. Only credentials have to be entered again.

use crate::discovery::connect_in;
use invariant_engine::app::App;
use invariant_query::hybrid::Params;
use invariant_query::sources::SourceSecrets;
use invariant_query::uploads::UploadRequest;
use invariant_semantic::archive::restore;
use invariant_semantic::export::{self, ExportRequest, Format};
use invariant_semantic::metrics::MetricSpec;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const BASE: &str = "https://example.test/";
const TURNOVER: &str = "SELECT METRIC(turnover) FROM shop.main.sales";
const TOWNS: &str = "SELECT COUNT(*), SUM(people) FROM files.files.towns";

/// A company with a source, an uploaded file, and decisions of every kind.
async fn company(dir: &Path) -> Arc<App> {
    Connection::open(dir.join("shop.db"))
        .unwrap()
        .execute_batch("CREATE TABLE sales (id INTEGER PRIMARY KEY, amount REAL, state TEXT); INSERT INTO sales VALUES (1,10,'paid'),(2,20,'paid'),(3,12,'lost');")
        .unwrap();
    let app = connect_in(Some(&dir.join("data")), dir, &[("shop", "Shop")]).await;
    let mut shop = app.source_configs().remove(0);
    shop.settings.insert("note".into(), "https://ana:hunter2@shop.test/x".into());
    let secret = SourceSecrets { values: [("password".to_string(), "correct horse".to_string())].into() };
    app.upsert_source(shop, Some(secret)).await.unwrap();
    app.upsert_source(serde_json::from_value(json!({"id": "files", "kind": "csv", "title": "Files", "domain": "default", "selected_tables": []})).unwrap(), None).await.unwrap();
    app.upload_csv("files", b"town,people\nKoeln,7\nOslo,5\n".to_vec(), UploadRequest { name: "towns.csv", replace: None, sheet: None, accept: false, who: "human:ana" }).await.unwrap();

    let all = MetricSpec {
        title: "Turnover".into(),
        definition: "All that was sold.".into(),
        domain: "default".into(),
        owner: "Finance".into(),
        sql: "SELECT SUM(amount) FROM shop.main.sales".into(),
        ..Default::default()
    };
    let p = app.propose_metric(all.clone(), "human:ana").await.unwrap();
    app.decide(&p.id, true, "human:ben", Some("Agreed with Finance".into()), None).unwrap();
    app.publish("human:ben", Some("Turnover".into())).await.unwrap();
    // The definition changes, one idea is turned down and one still waits.
    let concept = app.metrics().remove(0).iri;
    let paid = MetricSpec { concept, name: "turnover".into(), sql: "SELECT SUM(amount) FROM shop.main.sales WHERE state = 'paid'".into(), ..all.clone() };
    let p = app.propose_metric(paid, "human:ana").await.unwrap();
    app.decide(&p.id, true, "human:ben", None, None).unwrap();
    app.publish("human:ben", Some("Only what was paid".into())).await.unwrap();
    let count = |title: &str| MetricSpec { title: title.into(), sql: "SELECT COUNT(*) FROM shop.main.sales".into(), ..all.clone() };
    let p = app.propose_metric(count("Rows"), "human:ana").await.unwrap();
    app.decide(&p.id, false, "human:ben", Some("No business term".into()), None).unwrap();
    app.propose_metric(count("Sales"), "human:ana").await.unwrap();
    app
}

async fn ask(app: &App, sql: &str) -> Vec<Vec<Value>> {
    app.engine.sql(sql, &Params::new(), 100, false).await.unwrap_or_else(|e| panic!("{e:#}\n{sql}")).rows
}

/// All that is published at a revision.
fn published(app: &App, revision: u64) -> BTreeSet<String> {
    app.ks.dataset_at(revision).unwrap().iter().map(|q| q.unwrap().to_string()).filter(|q| !q.contains("/graph/system/")).collect()
}

/// Every statement of the record of versions and approvals.
fn record(app: &App) -> BTreeSet<String> {
    app.ks.ledger.store().iter().map(|q| q.unwrap().to_string()).collect()
}

async fn archived(app: &Arc<App>, to: PathBuf) -> PathBuf {
    let (mut from, head) = app.archive().await.unwrap();
    assert_eq!(head, app.ks.head());
    std::io::copy(&mut from, &mut File::create(&to).unwrap()).unwrap();
    to
}

/// The archive again, with every file as `change` wants it.
fn changed(archive: &Path, to: PathBuf, change: impl Fn(&str, Vec<u8>) -> Vec<u8>, more: &[(&str, &str)]) -> PathBuf {
    let mut files: Vec<_> = export::unzip(&std::fs::read(archive).unwrap())
        .unwrap()
        .into_iter()
        .map(|(n, b)| {
            let b = change(&n, b);
            (n, b)
        })
        .collect();
    files.extend(more.iter().map(|(n, b)| (n.to_string(), b.as_bytes().to_vec())));
    std::fs::write(&to, export::zip(&files).unwrap()).unwrap();
    to
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archive_is_the_same_knowledge_somewhere_else() {
    let tmp = tempfile::tempdir().unwrap();
    let app = company(tmp.path()).await;
    let (turnover, towns) = (ask(&app, TURNOVER).await, ask(&app, TOWNS).await);
    assert_eq!((turnover[0][0].as_f64(), &towns[0]), (Some(30.0), &vec![json!(2), json!(12)]));
    let file = archived(&app, tmp.path().join("all.zip")).await;

    // No secret is in it, and other tools can read the knowledge.
    let files = export::unzip(&std::fs::read(&file).unwrap()).unwrap();
    for (name, bytes) in &files {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("correct horse") && !text.contains("hunter2"), "{name} has a secret");
    }
    let dataset = &files.iter().find(|f| f.0 == "dataset.nq").unwrap().1;
    assert_eq!(export::read_any(dataset, "dataset.nq").unwrap().len(), published(&app, app.ks.head()).len());

    let there = tmp.path().join("there");
    let m = restore(&file, &there).unwrap();
    assert_eq!((m.revision, m.credentials["shop"].as_slice()), (app.ks.head(), ["password".to_string()].as_slice()));
    // Reviews and sources are in the database, not beside it.
    let beside: Vec<String> =
        std::fs::read_dir(&there).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.contains(".json") || n == "waiting-changes" || n == "results").collect();
    assert!(beside.is_empty(), "{beside:?}");
    let new = App::open(Some(&there), BASE).unwrap();

    // The same definitions now and at every revision, by the same people at the same time.
    assert_eq!(json!(new.ks.revisions()), json!(app.ks.revisions()));
    for n in 1..=app.ks.head() {
        assert_eq!(published(&new, n), published(&app, n), "revision {n}");
    }
    assert_eq!(json!(new.metrics()), json!(app.metrics()));
    // Who decided what and why, and what still waits.
    assert_eq!(json!(new.review.list()), json!(app.review.list()));
    assert_eq!(new.review.counts().pending, app.review.counts().pending);
    assert!(new.review.list().iter().any(|p| p.note.as_deref() == Some("No business term")));
    // The record of versions and approvals is the same statement by statement, and intact.
    assert_eq!(record(&new), record(&app));
    assert!(new.ks.ledger.verify(&new.ks.iris).unwrap().is_empty());

    // The sources are there without their credentials, and give the same numbers.
    assert_eq!(new.source_configs().len(), 2);
    assert!(new.source_status().iter().all(|s| s.secrets_set.is_empty()));
    for c in new.source_configs() {
        let s = new.connect(&c.id).await.unwrap();
        assert!(s.connected && s.graph_error.is_none(), "{:?} {:?}", s.error, s.graph_error);
    }
    assert_eq!((ask(&new, TURNOVER).await, ask(&new, TOWNS).await), (turnover, towns));

    // Work goes on, back to before the move as well.
    let first = app.ks.revisions().iter().find(|r| r.message == "Turnover").unwrap().number;
    new.rollback(first, "human:cleo").unwrap();
    assert_eq!(ask(&new, TURNOVER).await[0][0].as_f64(), Some(42.0));
    // And from there somewhere else again.
    let again = archived(&new, tmp.path().join("again.zip")).await;
    assert_eq!(restore(&again, &tmp.path().join("third")).unwrap().revision, new.ks.head());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_archive_leaves_the_folder_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let app = company(tmp.path()).await;
    let file = archived(&app, tmp.path().join("all.zip")).await;
    let to = tmp.path().join("to");
    let same = |_: &str, b: Vec<u8>| b;
    let last = format!("revisions/{:08}.add.nq", app.ks.head());
    let mut half = vec![];
    File::open(&file).unwrap().take(5000).read_to_end(&mut half).unwrap();
    File::create(tmp.path().join("half.zip")).unwrap().write_all(&half).unwrap();
    for (archive, why) in [
        (tmp.path().join("half.zip"), "no zip file"),
        (changed(&file, tmp.path().join("1.zip"), |n, b| if n == last { vec![] } else { b }, &[]), "damaged"),
        (changed(&file, tmp.path().join("2.zip"), |n, b| if n == last { String::from_utf8(b).unwrap().replace("'paid'", "'lost'").into_bytes() } else { b }, &[]), "damaged"),
        (changed(&file, tmp.path().join("3.zip"), same, &[("tokens.json", "[]")]), "does not belong"),
        (changed(&file, tmp.path().join("4.zip"), same, &[("uploads/../../x", "")]), "outside"),
        (
            changed(&file, tmp.path().join("5.zip"), |n, b| if n == "manifest.json" { String::from_utf8(b).unwrap().replace("\"version\": 1", "\"version\": 2").into_bytes() } else { b }, &[]),
            "newer version",
        ),
    ] {
        let e = format!("{:#}", restore(&archive, &to).unwrap_err());
        assert!(e.contains(why), "{why}: {e}");
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0, "{why}");
    }
    assert!(format!("{:#}", restore(&file, &tmp.path().join("data")).unwrap_err()).contains("not empty"));
    // The addresses of the knowledge stay what they were.
    restore(&file, &to).unwrap();
    assert!(format!("{:#}", App::open(Some(&to), "https://other.test/").err().unwrap()).contains("--base-iri https://example.test/"));
    // Import is for statements, and says so.
    assert!(export::read_any(&std::fs::read(&file).unwrap(), "all.zip").unwrap_err().to_string().contains("invariant restore"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_export_can_be_imported_by_a_fresh_server() {
    let tmp = tempfile::tempdir().unwrap();
    let app = company(tmp.path()).await;
    let shapes = |app: &App| published(app, app.ks.head()).iter().filter(|q| q.contains("graph/rules/shapes>")).count();
    for format in [Format::NQuads, Format::Trig, Format::JsonLd, Format::YamlLd, Format::TurtlePerGraph] {
        let out = app.export(&ExportRequest { include_dependencies: true, format: Some(format), ..Default::default() }).unwrap();
        let quads = export::read_any(&out.files[0].bytes, &out.files[0].name).unwrap();
        let fresh = App::open(None, BASE).unwrap();
        let before = shapes(&fresh);
        fresh.import_rdf(quads.clone(), "human:cleo", "Move").unwrap_or_else(|e| panic!("{format:?}: {e:#}"));
        assert_eq!((json!(fresh.metrics()[0].definition), shapes(&fresh)), (json!(app.metrics()[0].definition), before), "{format:?}");

        // Checks that are not the same stay out.
        let mut other = quads;
        let q = other.iter_mut().find(|q| q.graph_name.to_string().contains("rules/shapes>") && q.subject.to_string().starts_with("_:")).unwrap();
        q.object = invariant_semantic::oxigraph::model::Literal::from("something else").into();
        assert!(App::open(None, BASE).unwrap().import_rdf(other, "human:cleo", "Move").unwrap_err().to_string().contains("other checks"), "{format:?}");
    }
}
