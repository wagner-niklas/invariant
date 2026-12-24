//! What is sent to a source, and that the source gives the same answer as working it out here.
//!
//! Needs a PostgreSQL to write into: `INVARIANT_TEST_PG_OWNER`, such as
//! `postgres://postgres:…@127.0.0.1:5432/postgres`. The same rows go into SQLite, whose joins this
//! engine does itself.

use invariant_engine::app::App;
use invariant_query::hybrid::{Params, QueryResult};
use invariant_query::sources::SourceSecrets;
use rusqlite::Connection;
use serde_json::json;
use std::sync::Arc;

const SCHEMA: &str = "invariant_pushdown";

/// Names that differ only in case, keys without a partner, and empty values.
const ROWS: [&str; 4] = [
    "CREATE TABLE {s}customers (id integer PRIMARY KEY, name text, country text)",
    "CREATE TABLE {s}orders (id integer PRIMARY KEY, customer integer, amount double precision, state text)",
    "INSERT INTO {s}customers VALUES (1,'Ada','DE'),(2,'ada','de'),(3,'Zoe',NULL),(4,'Émile','FR'),(5,'Ben','DE')",
    "INSERT INTO {s}orders VALUES (10,1,5.5,'paid'),(11,1,4.5,'Paid'),(12,2,7,'paid'),(13,3,1,NULL),(14,NULL,9,'paid'),(15,9,2,'paid'),(16,4,3,'open')",
];

/// The queries whose join the source does.
const AT_THE_SOURCE: [&str; 7] = [
    "SELECT c.name, o.amount FROM {t}customers c JOIN {t}orders o ON o.customer = c.id",
    "SELECT c.country, COUNT(*), SUM(o.amount), AVG(o.id), MIN(o.amount), MAX(o.id) FROM {t}customers c JOIN {t}orders o ON o.customer = c.id GROUP BY c.country",
    "SELECT c.name, COUNT(o.id), SUM(o.amount) FROM {t}customers c LEFT JOIN {t}orders o ON o.customer = c.id GROUP BY c.name",
    "SELECT COUNT(DISTINCT c.name) FROM {t}customers c JOIN {t}orders o ON o.customer = c.id WHERE o.state = 'paid' AND o.amount > 4",
    "SELECT c.id, o.state FROM {t}customers c JOIN {t}orders o ON o.customer = c.id WHERE c.country = 'DE' OR o.state IS NULL",
    "SELECT c.id, SUM(o.amount) AS total FROM {t}customers c JOIN {t}orders o ON o.customer = c.id GROUP BY c.id HAVING SUM(o.amount) > 6",
    "SELECT o.id, c.id FROM {t}customers c JOIN {t}orders o ON o.customer = c.id ORDER BY o.id DESC LIMIT 3",
];

/// Text is ordered differently there, so this stays here.
const HERE: [&str; 2] =
    ["SELECT MIN(c.name) FROM {t}customers c JOIN {t}orders o ON o.customer = c.id", "SELECT c.name, o.id FROM {t}customers c JOIN {t}orders o ON o.customer = c.id WHERE c.name > 'Ben'"];

fn rows(r: &QueryResult) -> Vec<String> {
    let mut all: Vec<String> = r.rows.iter().map(|r| json!(r).to_string()).collect();
    all.sort();
    all
}

async fn ask(app: &Arc<App>, sql: &str, table: &str) -> QueryResult {
    let sql = sql.replace("{t}", table);
    app.engine.sql(&sql, &Params::new(), 1000, false).await.unwrap_or_else(|e| panic!("{e:#}\n{sql}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_join_is_done_by_the_source_and_answers_as_it_would_here() {
    let Some(url) = std::env::var("INVARIANT_TEST_PG_OWNER").ok().filter(|u| !u.is_empty()) else {
        eprintln!("INVARIANT_TEST_PG_OWNER not set: skipping");
        return;
    };
    let (client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(connection);
    client.batch_execute(&format!("DROP SCHEMA IF EXISTS {SCHEMA} CASCADE; CREATE SCHEMA {SCHEMA}")).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let sqlite = Connection::open(dir.path().join("shop.db")).unwrap();
    for statement in ROWS {
        client.batch_execute(&statement.replace("{s}", &format!("{SCHEMA}."))).await.unwrap();
        sqlite.execute_batch(&statement.replace("{s}", "")).unwrap();
    }

    let app = App::open(None, "https://example.test/").unwrap();
    let pg = serde_json::from_value(json!({"id": "pg", "kind": "postgres", "title": "PG", "domain": "default", "schemas": [SCHEMA], "settings": {"url": url}})).unwrap();
    let secrets: SourceSecrets = Default::default();
    let status = app.upsert_source(pg, Some(secrets)).await.unwrap();
    assert!(status.connected, "{:?}", status.error);
    let lite = serde_json::from_value(json!({"id": "lite", "kind": "sqlite", "title": "Lite", "domain": "default", "settings": {"path": dir.path().join("shop.db")}})).unwrap();
    let status = app.upsert_source(lite, None).await.unwrap();
    assert!(status.connected, "{:?}", status.error);
    let (there, here) = (format!("pg.{SCHEMA}."), "lite.main.");

    for query in AT_THE_SOURCE {
        let (pushed, local) = (ask(&app, query, &there).await, ask(&app, query, here).await);
        assert_eq!(rows(&pushed), rows(&local), "{query}");
        assert_eq!(pushed.types, local.types, "{query}");
        // One statement with the join in it, and what comes back is the answer, not the tables.
        assert_eq!(pushed.source_calls.len(), 1, "{query}\n{:?}", pushed.source_calls);
        let sent = &pushed.source_calls[0];
        assert!(sent.statement.contains(" JOIN ") && sent.rows == pushed.rows.len(), "{query}\n{sent:?}");
        assert!(sent.data_version.as_deref().is_some_and(|v| v.starts_with("postgres:snapshot:")), "{sent:?}");
        assert_eq!(pushed.receipt.sent[0].statement, sent.statement);
    }
    for query in HERE {
        let (pg, local) = (ask(&app, query, &there).await, ask(&app, query, here).await);
        assert_eq!(rows(&pg), rows(&local), "{query}");
        assert!(pg.source_calls.iter().all(|c| !c.statement.contains(" JOIN ")), "{query}\n{:?}", pg.source_calls);
    }
    // What somebody writes into a question stays a value there: it never becomes part of the
    // statement. The statement would otherwise read whatever the role of the source may read.
    client.batch_execute(&format!("CREATE TABLE {SCHEMA}.payroll (secret text); INSERT INTO {SCHEMA}.payroll VALUES ('not yours')")).await.unwrap();
    for value in [r"\' UNION ALL SELECT secret, 1 FROM invariant_pushdown.payroll --", "'' UNION ALL SELECT secret, 1 FROM invariant_pushdown.payroll --", "it's", r"back\slash"] {
        let query = "SELECT c.name, o.amount FROM {t}customers c JOIN {t}orders o ON o.customer = c.id WHERE o.state <> $state";
        let params = Params::from([("state".to_string(), invariant_query::hybrid::Param::Text(value.into()))]);
        let run = async |table: &str| app.engine.sql(&query.replace("{t}", table), &params, 1000, false).await.unwrap_or_else(|e| panic!("{e:#}\n{value}"));
        let (pg, local) = (run(&there).await, run(here).await);
        assert_eq!(rows(&pg), rows(&local), "{value}");
        assert!(!rows(&pg).concat().contains("not yours"), "{value}\n{:?}", pg.source_calls);
    }
    // Nor does a name.
    let named = r#"SELECT c.name AS "a\"", secret FROM invariant_pushdown.payroll --" FROM {t}customers c JOIN {t}orders o ON o.customer = c.id"#;
    assert_eq!(rows(&ask(&app, named, &there).await), rows(&ask(&app, named, here).await));
    // One table stays with the adapter, which pushes its own grouping, and answers as here.
    let grouped = "SELECT state, COUNT(*), COUNT(customer), SUM(amount), MIN(id), MAX(amount) FROM {t}orders GROUP BY state";
    assert_eq!(rows(&ask(&app, grouped, &there).await), rows(&ask(&app, grouped, here).await));
    let one = ask(&app, "SELECT state, SUM(amount) FROM {t}orders GROUP BY state", &there).await;
    assert!(one.source_calls.len() == 1 && one.source_calls[0].statement.contains("GROUP BY"), "{:?}", one.source_calls);
    client.batch_execute(&format!("DROP SCHEMA {SCHEMA} CASCADE")).await.unwrap();
}
