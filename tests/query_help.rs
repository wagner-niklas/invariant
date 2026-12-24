//! Explain and fix: the model gets the query with what it touches, and never a row or a plain
//! parameter value.
use invariant_engine::app::App;
use invariant_engine::query_help::{HelpRequest, HelpTask, prepare};
use invariant_query::hybrid::{Param, Params};
use invariant_query::sources::SourceConfig;
use invariant_semantic::metrics::MetricSpec;
use invariant_semantic::model::SourceKind;
use std::collections::BTreeMap;

fn ask(task: HelpTask, language: &str, query: &str, error: &str) -> HelpRequest {
    HelpRequest { task, language: language.into(), query: query.into(), params: Params::new(), error: error.into() }
}

#[tokio::test]
async fn sends_context_but_no_rows_or_values() {
    let dir = tempfile::tempdir().unwrap();
    let files = dir.path().join("files/sales");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("orders.csv"), "id,country,revenue,cost\n1,Atlantis,100.0,90.0\n").unwrap();
    std::fs::write(files.join("contacts.csv"), "customer,email\na,secret@example.com\n").unwrap();
    let app = App::open(Some(&dir.path().join("data")), "https://example.test/").unwrap();
    let cfg = SourceConfig {
        id: "demo".into(),
        kind: SourceKind::Lakehouse,
        title: "Demo".into(),
        domain: "sales".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), dir.path().join("files").to_string_lossy().into_owned()), ("catalog".into(), "lake".into())]),
    };
    app.upsert_source(cfg, None).await.unwrap();
    app.discover("demo").await.unwrap();
    let spec = MetricSpec {
        title: "Margin".into(),
        definition: "What is left of revenue after cost.".into(),
        domain: "sales".into(),
        sql: "SELECT SUM(revenue - cost) / SUM(revenue) FROM demo.sales.orders".into(),
        ..Default::default()
    };
    let p = app.propose_metric(spec, "human:author").await.unwrap();
    app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();

    let mut r = ask(HelpTask::Explain, "sql", "SELECT METRIC(margin) FROM \"demo\".\"sales\".\"orders\" WHERE country = $where", "");
    r.params.insert("where".into(), Param::Text("Lemuria".into()));
    let sent = prepare(&app, &r).unwrap();
    for part in ["demo.sales.orders", "- revenue ", "What is left of revenue after cost.", "METRIC(margin)", "- where: text"] {
        assert!(sent.user.contains(part), "{part} is missing:\n{}", sent.user);
    }
    for part in ["Lemuria", "Atlantis", "secret@example.com", "contacts"] {
        assert!(!sent.user.contains(part), "{part} must not be sent:\n{}", sent.user);
    }
    assert!(sent.withheld.iter().any(|w| w.contains("parameter where")));

    // A misspelt table: the one that was meant is described.
    let sent = prepare(&app, &ask(HelpTask::Fix, "sql", "SELECT revenue FROM demo.sales.order", "table not found")).unwrap();
    assert!(sent.user.contains("table not found") && sent.user.contains("demo.sales.orders\n") && sent.user.contains("- revenue "), "{}", sent.user);
    // A misspelt column: only its own table is described, others are named.
    let sent = prepare(&app, &ask(HelpTask::Fix, "sql", "SELECT revenu FROM demo.sales.orders", "no field")).unwrap();
    assert!(sent.user.contains("- revenue ") && !sent.user.contains("- email ") && sent.user.contains("demo.sales.contacts"), "{}", sent.user);
    let sent = prepare(&app, &ask(HelpTask::Fix, "sparql", "SELECT ?s { ?s a }", "error at 19:5")).unwrap();
    assert!(sent.user.contains("lines of prefixes") && !sent.user.contains("demo.sales"), "a query over the graph alone gets no tables:\n{}", sent.user);
    let concept = &app.metrics()[0].iri;
    let sent = prepare(&app, &ask(HelpTask::Explain, "sparql", &format!("SELECT ?p {{ GRAPH ?g {{ <{concept}> ?p ?o }} }}"), "")).unwrap();
    assert!(sent.user.contains("is the concept Margin"), "{}", sent.user);
    assert!(prepare(&app, &ask(HelpTask::Fix, "sql", "SELECT 1", " ")).is_err());
    assert!(prepare(&app, &ask(HelpTask::Explain, "sql", " ", "")).is_err());
}
