use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_engine::app::App;
use invariant_query::sources::SourceConfig;
use invariant_semantic::model::SourceKind;
use std::collections::BTreeMap;

#[tokio::test]
async fn selected_tables_are_registered_and_persisted() {
    let tmp = tempfile::tempdir().unwrap();
    let files = tmp.path().join("files/sales");
    std::fs::create_dir_all(&files).unwrap();
    for name in ["orders", "customers"] {
        std::fs::write(files.join(format!("{name}.csv")), "id,name\n1,Example\n").unwrap();
    }
    let data = tmp.path().join("data");
    let app = App::open(Some(&data), "https://example.test/").unwrap();
    let config = SourceConfig {
        id: "demo".into(),
        kind: SourceKind::Lakehouse,
        title: "Demo".into(),
        domain: "default".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: Some(vec![]),
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), files.parent().unwrap().to_string_lossy().into_owned()), ("catalog".into(), "lake".into())]),
    };
    assert!(app.upsert_source(config.clone(), None).await.unwrap().connected);
    // The graph shows the source at once, and each table as soon as it is selected.
    let source = "https://example.test/source/demo";
    let in_graph = |app: &App, name: &str| app.ks.read().store.known(&format!("{source}/lake/sales/{name}"));
    assert!(app.ks.read().store.known(source) && !in_graph(&app, "orders"));
    let available = app.available_metas();
    assert_eq!(available[0].tables.len(), 2);
    assert!(app.source_meta("demo").unwrap().tables.is_empty());
    let selected = available[0].tables.iter().find(|t| t.table.table == "orders").unwrap().table.clone();
    let mut wrong_source = selected.clone();
    wrong_source.source = "another".into();
    assert!(app.set_table_selection("demo", vec![wrong_source], None).await.is_err());
    assert!(app.set_table_selection("demo", vec![selected.clone()], None).await.unwrap().connected);
    assert!(in_graph(&app, "orders") && in_graph(&app, "orders/name") && !in_graph(&app, "customers"));
    assert_eq!(app.source_meta("demo").unwrap().tables[0].table, selected);
    assert_eq!(app.available_metas()[0].tables.len(), 2);
    assert!(app.engine.sql("SELECT * FROM demo.sales.orders", &BTreeMap::new(), 10, false).await.is_ok());
    assert!(app.engine.sql("SELECT * FROM demo.sales.customers", &BTreeMap::new(), 10, false).await.is_err());
    drop(app);
    let reopened = App::open(Some(&data), "https://example.test/").unwrap();
    assert_eq!(reopened.source_configs()[0].selected_tables, Some(vec![selected]));
    assert_eq!(reopened.sync_history().len(), 2);
    assert!(reopened.connect("demo").await.unwrap().connected);
    assert_eq!(reopened.source_meta("demo").unwrap().tables.len(), 1);
    // Connecting again changes nothing in the graph; deselecting takes the tables out.
    let head = reopened.ks.head();
    assert!(reopened.connect("demo").await.unwrap().graph_error.is_none());
    assert_eq!(reopened.ks.head(), head);
    reopened.set_table_selection("demo", vec![], None).await.unwrap();
    assert!(!in_graph(&reopened, "orders") && reopened.ks.read().store.known(source));
}

#[tokio::test]
async fn a_refused_graph_change_is_reported_and_the_source_stays_connected() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("sales")).unwrap();
    std::fs::write(tmp.path().join("sales/orders.csv"), "id\n1\n").unwrap();
    let app = App::open(None, "https://example.test/").unwrap();
    app.replace_shapes(
        br#"
        @prefix sh: <http://www.w3.org/ns/shacl#> .
        @prefix inv: <https://w3id.org/invariant/ns#> .
        @prefix csvw: <http://www.w3.org/ns/csvw#> .
        <table-shape> a sh:NodeShape ; sh:targetClass csvw:Table ; sh:property [ sh:path <dataOwner> ; sh:minCount 1 ] .
    "#,
        "publisher",
    )
    .unwrap();
    let head = app.ks.head();
    let config = SourceConfig {
        id: "demo".into(),
        kind: SourceKind::Lakehouse,
        title: "Demo".into(),
        domain: "default".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), tmp.path().to_string_lossy().into_owned()), ("catalog".into(), "lake".into())]),
    };
    let status = app.upsert_source(config, None).await.unwrap();
    assert!(status.connected && status.graph_error.is_some());
    assert_eq!((app.ks.head(), app.source_status()[0].graph_error.is_some()), (head, true));
}

#[tokio::test]
async fn deselected_columns_are_left_out_everywhere() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("sales")).unwrap();
    std::fs::write(tmp.path().join("sales/people.csv"), "id,name,salary,country\n1,Ada,900,DE\n2,Bo,100,FR\n").unwrap();
    std::fs::write(tmp.path().join("sales/orders.csv"), "id,person\n7,2\n").unwrap();
    std::fs::write(
        tmp.path().join("sales/_meta.json"),
        r#"{"tables":{"people":{"primary_key":["id"]},"orders":{"foreign_keys":[{"name":"fk","columns":["person"],"references":"sales.people","referenced_columns":["id"]}]}}}"#,
    )
    .unwrap();
    let app = App::open(None, "https://example.test/").unwrap();
    let config = SourceConfig {
        id: "demo".into(),
        kind: SourceKind::Lakehouse,
        title: "Demo".into(),
        domain: "default".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: Some(vec![]),
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), tmp.path().to_string_lossy().into_owned()), ("catalog".into(), "lake".into())]),
    };
    app.upsert_source(config, None).await.unwrap();
    let tables: Vec<TableRef> = app.available_metas()[0].tables.iter().map(|t| t.table.clone()).collect();
    let people = tables.iter().find(|t| t.table == "people").unwrap().clone();
    let column = |name: &str| ColumnRef::new(people.clone(), name);
    let known = |name: &str| app.ks.read().store.known(&format!("https://example.test/source/demo/lake/sales/people/{name}"));

    // Selecting a table brings all of its columns.
    app.set_table_selection("demo", tables.clone(), None).await.unwrap();
    assert!(known("salary") && known("id"));
    let meta = app.source_meta("demo").unwrap();
    assert!(meta.tables.iter().any(|t| t.primary_key == ["id"]) && meta.tables.iter().any(|t| t.foreign_keys.len() == 1));

    let st = app.set_table_selection("demo", tables.clone(), Some(vec![column("salary"), column("id")])).await.unwrap();
    assert!(st.connected && st.graph_error.is_none());
    assert!(known("name") && !known("salary") && !known("id"));
    let meta = app.source_meta("demo").unwrap();
    let t = meta.tables.iter().find(|t| t.table == people).unwrap();
    assert_eq!(t.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["name", "country"]);
    assert!(t.primary_key.is_empty() && meta.tables.iter().all(|t| t.foreign_keys.is_empty()));

    // SQL: `*`, filters, aggregates and other columns work; an excluded one cannot be read in any way.
    let sql = async |q: &str| app.engine.sql(q, &BTreeMap::new(), 10, false).await;
    let all = sql("SELECT * FROM demo.sales.people ORDER BY name").await.unwrap();
    assert_eq!(all.columns.iter().map(|c| c.as_str()).collect::<Vec<_>>(), ["name", "country"]);
    assert_eq!(serde_json::to_value(&all.rows).unwrap(), serde_json::json!([["Ada", "DE"], ["Bo", "FR"]]));
    assert_eq!(serde_json::to_value(&sql("SELECT country FROM demo.sales.people WHERE name = 'Bo'").await.unwrap().rows).unwrap(), serde_json::json!([["FR"]]));
    assert_eq!(serde_json::to_value(&sql("SELECT count(*) FROM demo.sales.people").await.unwrap().rows).unwrap(), serde_json::json!([[2]]));
    for q in ["SELECT salary FROM demo.sales.people", "SELECT name FROM demo.sales.people WHERE salary > 500", "SELECT name FROM demo.sales.people ORDER BY salary"] {
        assert!(sql(q).await.is_err(), "{q}");
    }

    // A table without columns is not a selection, and nothing is saved.
    let none = ["id", "name", "salary", "country"].map(column).to_vec();
    assert!(app.set_table_selection("demo", tables.clone(), Some(none)).await.is_err());
    assert_eq!(app.source_configs()[0].excluded_columns.len(), 2);
    // Without a word about columns they stay as they are; leaving out the table forgets them.
    app.set_table_selection("demo", tables.clone(), None).await.unwrap();
    assert!(!known("salary"));
    app.set_table_selection("demo", vec![], None).await.unwrap();
    app.set_table_selection("demo", tables, None).await.unwrap();
    assert!(known("salary"));
}

#[tokio::test]
async fn a_mapped_column_leaves_with_its_mapping_only_when_a_person_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("sales")).unwrap();
    let file = tmp.path().join("sales/orders.csv");
    let rows = |with: bool| (0..40).map(|i| if with { format!("{i},{}\n", ["open", "paid"][i % 2]) } else { format!("{i}\n") }).collect::<String>();
    let full = format!("id,state\n{}", rows(true));
    std::fs::write(&file, &full).unwrap();
    let app = App::open(None, "https://example.test/").unwrap();
    let config = SourceConfig {
        id: "demo".into(),
        kind: SourceKind::Lakehouse,
        title: "Demo".into(),
        domain: "default".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), tmp.path().to_string_lossy().into_owned()), ("catalog".into(), "lake".into())]),
    };
    app.upsert_source(config, None).await.unwrap();
    let table = app.available_metas()[0].tables[0].table.clone();
    let state = "https://example.test/source/demo/lake/sales/orders/state";
    let known = || app.ks.read().store.known(state);
    crate::review::switch(&app, state, true).await.unwrap();
    assert_eq!((app.bound_columns(), app.column_values(state).len()), (vec![state.to_string()], 2));

    // Gone at the source: nothing is lost, the rest of the change arrives, and a person decides.
    std::fs::write(&file, format!("number\n{}", rows(false))).unwrap();
    for _ in 0..2 {
        assert_eq!(app.connect("demo").await.unwrap().graph_error, None);
        assert!(known() && app.ks.read().store.known("https://example.test/source/demo/lake/sales/orders/number"));
        assert_eq!((app.column_values(state).len(), app.review.counts().pending), (2, 1));
    }
    // The whole table is gone: it stays for its mapped column.
    std::fs::rename(&file, tmp.path().join("sales/other.csv")).unwrap();
    assert_eq!(app.connect("demo").await.unwrap().graph_error, None);
    assert_eq!((known(), app.column_values(state).len(), app.review.counts().pending), (true, 2, 1));
    // Back again: the question is settled.
    std::fs::rename(tmp.path().join("sales/other.csv"), &file).unwrap();
    std::fs::write(&file, &full).unwrap();
    assert_eq!(app.connect("demo").await.unwrap().graph_error, None);
    assert_eq!((known(), app.column_values(state).len(), app.review.counts().pending), (true, 2, 0));

    // Deselected: a person said so, and it goes with its values. The other columns stay.
    let st = app.set_table_selection("demo", vec![table.clone()], Some(vec![ColumnRef::new(table.clone(), "state")])).await.unwrap();
    assert_eq!(st.graph_error, None);
    assert!(!known() && app.bound_columns().is_empty() && app.column_values(state).is_empty() && app.review.counts().pending == 0);
    // The same for a whole table.
    app.set_table_selection("demo", vec![table.clone()], Some(vec![])).await.unwrap();
    crate::review::switch(&app, state, true).await.unwrap();
    assert_eq!(app.set_table_selection("demo", vec![], None).await.unwrap().graph_error, None);
    assert!(!known() && app.bound_columns().is_empty());
}

/// A warehouse that is still starting takes the call and answers late: that is no failure yet.
#[tokio::test]
async fn a_source_that_has_not_answered_yet_is_connecting() {
    let warehouse = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app = App::open(None, "https://example.test/").unwrap();
    let config = SourceConfig {
        id: "slow".into(),
        kind: SourceKind::Databricks,
        title: "Slow".into(),
        domain: "default".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("host".into(), format!("http://{}", warehouse.local_addr().unwrap())), ("warehouse_id".into(), "w".into()), ("catalog".into(), "main".into())]),
    };
    let secrets = invariant_query::sources::SourceSecrets { values: BTreeMap::from([("token".into(), "test".into())]) };
    let state = |app: &App| {
        let s = app.source_status().remove(0);
        (s.connected, s.connecting, s.error.is_some())
    };
    let trying = tokio::spawn({
        let (app, config, secrets) = (app.clone(), config.clone(), secrets.clone());
        async move { app.upsert_source(config, Some(secrets)).await }
    });
    let (call, _) = warehouse.accept().await.unwrap();
    assert_eq!(state(&app), (false, true, false));
    // It hangs up: now the attempt has failed.
    drop((call, warehouse));
    assert!(!trying.await.unwrap().unwrap().connected);
    assert_eq!(state(&app), (false, false, true));

    // Nobody waits for the answer any more: the attempt is over, too. It is another address, so
    // the token is needed again.
    let warehouse = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = SourceConfig {
        settings: BTreeMap::from([("host".into(), format!("http://{}", warehouse.local_addr().unwrap())), ("warehouse_id".into(), "w".into()), ("catalog".into(), "main".into())]),
        ..config
    };
    let trying = tokio::spawn({
        let app = app.clone();
        async move { app.upsert_source(config, Some(secrets)).await }
    });
    let _call = warehouse.accept().await.unwrap();
    assert!(state(&app).1);
    trying.abort();
    let _ = trying.await;
    assert!(!state(&app).1);
}
