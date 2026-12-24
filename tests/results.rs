//! A result that is saved stays what it was, whatever happens to the source and the definitions.

use crate::discovery::connect_in;
use invariant_engine::app::App;
use invariant_engine::names::Sees;
use invariant_engine::owners::Owners;
use invariant_query::hybrid::Params;
use invariant_query::person::{Person, acting};
use invariant_semantic::documentation::Change;
use invariant_semantic::metrics::MetricSpec;
use invariant_state::State;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

const ASK: &str = "SELECT region, METRIC(turnover) AS t FROM shop.main.sales GROUP BY region ORDER BY region";

fn none(_: &Value) -> anyhow::Result<Params> {
    Ok(Params::new())
}

async fn shop(dir: &Path) -> Arc<App> {
    Connection::open(dir.join("shop.db"))
        .unwrap()
        .execute_batch("CREATE TABLE sales (id INTEGER PRIMARY KEY, amount REAL, region TEXT, email TEXT); INSERT INTO sales VALUES (1,10,'N','a@x.org'),(2,20,'S','b@x.org'),(3,5,'S','c@x.org');")
        .unwrap();
    let app = connect_in(Some(&dir.join("data")), dir, &[("shop", "Shop")]).await;
    let spec = MetricSpec {
        title: "Turnover".into(),
        definition: "All that was sold.".into(),
        domain: "default".into(),
        owner: "Finance".into(),
        sql: "SELECT SUM(amount) FROM shop.main.sales".into(),
        ..Default::default()
    };
    let p = app.propose_metric(spec, "human:x").await.unwrap();
    app.approve_and_publish(&[p.id], "human:x", None).await.unwrap();
    app
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_result_outlives_its_source() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    let save = |title: &'static str, sql: &'static str| {
        let app = app.clone();
        async move { app.save_result(title, "For the board", sql, &Params::new(), json!({}), "human:ana", Sees::All).await }
    };
    let r = save("March", ASK).await.unwrap();
    assert_eq!((r.rows.clone(), r.revision, r.metrics[0].name.as_str(), r.level), (vec![vec![json!("N"), json!(10.0)], vec![json!("S"), json!(25.0)]], app.ks.head(), "turnover", 0));
    assert!(r.asked.iter().any(|a| a.source == "shop" && !a.statement.is_empty()));
    let c = app.compare_result(&r.id, none, Sees::Open).await.unwrap();
    assert!(c.same && c.redefined.is_empty());

    // The data and the definition change; the result does not, and says what is different.
    Connection::open(tmp.path().join("shop.db")).unwrap().execute_batch("UPDATE sales SET amount = 11 WHERE id = 1; INSERT INTO sales VALUES (4,1,'W',NULL);").unwrap();
    let concept = app.metrics().remove(0).iri;
    let p = app
        .propose_metric(
            MetricSpec {
                concept,
                name: "turnover".into(),
                title: "Turnover".into(),
                definition: "All that was sold.".into(),
                domain: "default".into(),
                sql: "SELECT SUM(amount) FROM shop.main.sales WHERE id > 0".into(),
                ..Default::default()
            },
            "human:x",
        )
        .await
        .unwrap();
    app.approve_and_publish(&[p.id], "human:x", None).await.unwrap();
    let c = app.compare_result(&r.id, none, Sees::All).await.unwrap();
    assert_eq!((c.same, c.gone, c.new, c.redefined.as_slice()), (false, 1, 2, ["turnover".to_string()].as_slice()));
    assert_eq!(app.result(&r.id, Sees::Open).unwrap().rows, r.rows);
    std::fs::remove_file(tmp.path().join("shop.db")).unwrap();
    assert_eq!(app.result_for(&r.id, none, Sees::Open).await.unwrap().rows, r.rows);

    // The owner of the metric vouches for it, once.
    app.set_owners(Owners { people: [("Finance".to_string(), vec!["ana@x.org".to_string()])].into(), ..Default::default() }).unwrap();
    let by = |email: &str| Person { email: Some(email.into()), admin: false };
    assert!(acting(by("eve@x.org"), async { app.approve_result(&r.id, "human:eve", Sees::Open) }).await.unwrap_err().to_string().contains("Finance owns this"));
    acting(by("ana@x.org"), async { app.approve_result(&r.id, "human:ana", Sees::Open) }).await.unwrap();
    assert!(app.approve_result(&r.id, "human:x", Sees::All).is_err());
    let listed = app.results(Sees::Open);
    assert_eq!((listed.len(), listed[0].approved_by.as_deref(), listed[0].rows.len(), listed[0].row_count), (1, Some("human:ana"), 0, 2));

    // It goes along to another server, and a result that somebody changed does not count.
    let (mut from, _) = app.archive().await.unwrap();
    let zip = tmp.path().join("all.zip");
    std::io::copy(&mut from, &mut std::fs::File::create(&zip).unwrap()).unwrap();
    invariant_semantic::archive::restore(&zip, &tmp.path().join("there")).unwrap();
    let there = App::open(Some(&tmp.path().join("there")), "https://example.test/").unwrap();
    assert_eq!(json!(there.result(&r.id, Sees::Open).unwrap()), json!(app.result(&r.id, Sees::Open).unwrap()));
    assert_eq!(there.owners(), app.owners());
    let state = State::open(&tmp.path().join("there")).unwrap();
    let name = format!("results/{}.json", r.id);
    let text = String::from_utf8(state.get(&name).unwrap().unwrap()).unwrap();
    state.put(&name, text.replace("25.0", "26.0").as_bytes()).unwrap();
    assert!(there.result(&r.id, Sees::Open).unwrap_err().to_string().contains("changed outside"));
    for id in ["../sources", "nothing", "00000000-0000-0000-0000-000000000000"] {
        assert!(app.result(id, Sees::All).is_err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn saved_rows_do_not_show_what_somebody_may_not_read() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    let email = app.ks.iris.column(&invariant_core::vocab::ColumnRef::new(invariant_core::vocab::TableRef::new("shop", "shop", "main", "sales"), "email")).into_string();
    let set = |s: &str| vec![serde_json::from_value::<Change>(json!({"iri": email, "sensitivity": s})).unwrap()];
    app.write_names(&set("secret"), "human:x").await.unwrap();
    let save = |sql: &'static str| {
        let app = app.clone();
        async move { app.save_result("Rows", "", sql, &Params::new(), json!({}), "human:x", Sees::All).await.unwrap() }
    };
    let (all, some) = (save("SELECT * FROM shop.main.sales").await, save("SELECT region FROM shop.main.sales").await);
    assert_eq!((all.level, some.level), (2, 0));
    assert!(app.result(&all.id, Sees::Open).is_err() && app.result(&all.id, Sees::All).is_ok());
    assert_eq!(app.results(Sees::Open).len(), 1);
    // Protected only after it was saved.
    let region = email.replace("/email", "/region");
    app.write_names(&[serde_json::from_value(json!({"iri": region, "sensitivity": "secret"})).unwrap()], "human:x").await.unwrap();
    assert!(app.result_for(&some.id, none, Sees::Open).await.is_err());
    assert!(app.result_for(&some.id, none, Sees::All).await.is_ok());
}
