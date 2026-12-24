//! Every answer has one record, and an old number can be calculated again from it.

use invariant_engine::app::App;
use invariant_engine::names::Sees;
use invariant_query::hybrid::Params;
use invariant_query::uploads::UploadRequest;
use invariant_semantic::metrics::MetricSpec;
use serde_json::json;
use std::sync::Arc;

const ASK: &str = "SELECT METRIC(turnover) FROM sheets.files.sales";

async fn upload(app: &Arc<App>, csv: &str, replace: Option<&str>) {
    let r = UploadRequest { name: "sales.csv", replace, who: "human:ana", ..Default::default() };
    app.upload_csv("sheets", csv.as_bytes().to_vec(), r).await.unwrap();
}

async fn define(app: &Arc<App>, sql: &str) {
    let concept = app.metrics().first().map(|m| m.iri.clone()).unwrap_or_default();
    let spec = MetricSpec { concept, name: "turnover".into(), title: "Turnover".into(), definition: format!("Calculated as {sql}"), domain: "default".into(), sql: sql.into(), ..Default::default() };
    let p = app.propose_metric(spec, "human:ana").await.unwrap();
    app.approve_and_publish(&[p.id], "human:ben", None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_number_is_calculated_again_from_its_definitions_and_data() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    let config = serde_json::from_value(json!({"id": "sheets", "kind": "csv", "title": "Sheets", "domain": "default", "selected_tables": []})).unwrap();
    app.upsert_source(config, None).await.unwrap();
    upload(&app, "id,amount\n1,10\n2,20\n", None).await;
    define(&app, "SELECT SUM(amount) FROM sheets.files.sales").await;

    let saved = app.save_result("March", "", ASK, &Params::new(), json!({}), "human:ana", Sees::All).await.unwrap();
    assert_eq!(saved.rows, [[json!(30)]]);
    // What it was calculated from, by whom, and what was sent.
    let receipt = saved.receipt.clone().unwrap();
    assert_eq!((receipt.user.as_deref(), receipt.query.as_str(), receipt.revision), (Some("human:ana"), ASK, app.ks.head()));
    assert_eq!(receipt.sent[0].data_version.as_deref(), Some("delta:1"));
    let version = |part: &str| receipt.definitions.iter().find(|u| u.iri.contains(part)).and_then(|u| u.version.clone()).unwrap_or_else(|| panic!("no {part} in {:?}", receipt.definitions));
    let metric = version("metric");
    assert!(app.ks.ledger.has_graph(&metric));
    assert_eq!(app.engine.audit().find(&receipt.id), Some(receipt.clone()));

    // Both the data and the definition change.
    upload(&app, "id,amount\n1,11\n2,22\n3,5\n", Some("sales")).await;
    define(&app, "SELECT SUM(amount) FROM sheets.files.sales WHERE id > 1").await;
    let asked = app.engine.asked_by("human:cara").sql(ASK, &Params::new(), 10, false).await.unwrap();
    assert_eq!(asked.rows, [[json!(27)]]);
    assert!(!asked.receipt.definitions.iter().any(|u| u.version.as_deref() == Some(metric.as_str())));

    let again = app.reproduce_result(&saved.id, |_| Ok(Params::new()), Sees::All).await.unwrap();
    assert!(again.same && again.not_held.is_empty(), "{again:?}");
    assert_eq!(again.now.rows, saved.rows);

    // A question that gets no answer is on record too, and what the server asks itself is not.
    let before = app.engine.audit().recent(1000).len();
    assert!(app.engine.asked_by("human:cara").sql("SELECT nothing FROM sheets.files.sales", &Params::new(), 1, false).await.is_err());
    app.engine.sql(ASK, &Params::new(), 1, false).await.unwrap();
    let all = app.engine.audit().recent(1000);
    assert_eq!(all.len(), before + 1);
    assert!(all[0].error.is_some() && all[0].user.as_deref() == Some("human:cara"));

    // An answer that is used again names the run that read the data.
    let reusing = app.engine.reusing().asked_by("human:dan");
    let first = reusing.sql(ASK, &Params::new(), 10, false).await.unwrap();
    let second = reusing.sql(ASK, &Params::new(), 10, false).await.unwrap();
    assert_eq!(second.receipt.answered_from.as_deref(), Some(first.receipt.id.as_str()));
    assert_eq!((&second.receipt.sent, second.receipt.revision), (&first.receipt.sent, first.receipt.revision));

    // The log is still there after a restart.
    drop((reusing, app));
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    assert_eq!(app.engine.audit().find(&receipt.id), Some(receipt));
}
