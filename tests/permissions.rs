//! Whose rights a question has at the source. Needs a PostgreSQL to write into, see
//! `pushdown.rs`: `INVARIANT_TEST_PG_OWNER`.

use invariant_engine::app::App;
use invariant_engine::names::Sees;
use invariant_query::hybrid::{HybridEngine, Params};
use serde_json::json;
use std::sync::Arc;

const SCHEMA: &str = "invariant_permissions";

async fn first(engine: &HybridEngine, sql: &str) -> Result<String, String> {
    engine.sql(sql, &Params::new(), 100, false).await.map(|r| json!(r.rows).to_string()).map_err(|e| format!("{e:#}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_has_the_rights_of_whoever_asks_it() {
    let Some(url) = std::env::var("INVARIANT_TEST_PG_OWNER").ok().filter(|u| !u.is_empty()) else {
        eprintln!("INVARIANT_TEST_PG_OWNER not set: skipping");
        return;
    };
    let (client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(connection);
    // Ada sees the pay of everybody, Ben only the rows of his own team, Eve has no role at all.
    client
        .batch_execute(&format!(
            r#"DROP SCHEMA IF EXISTS {SCHEMA} CASCADE; DROP ROLE IF EXISTS "ada@example.test"; DROP ROLE IF EXISTS "ben@example.test";
        CREATE SCHEMA {SCHEMA};
        CREATE TABLE {SCHEMA}.pay (id integer PRIMARY KEY, team text, amount integer);
        CREATE TABLE {SCHEMA}.teams (name text PRIMARY KEY, floor integer);
        INSERT INTO {SCHEMA}.pay VALUES (1,'red',100),(2,'blue',900);
        INSERT INTO {SCHEMA}.teams VALUES ('red',1),('blue',2);
        CREATE ROLE "ada@example.test"; CREATE ROLE "ben@example.test";
        GRANT USAGE ON SCHEMA {SCHEMA} TO "ada@example.test", "ben@example.test";
        GRANT SELECT ON ALL TABLES IN SCHEMA {SCHEMA} TO "ada@example.test", "ben@example.test";
        ALTER TABLE {SCHEMA}.pay ENABLE ROW LEVEL SECURITY;
        CREATE POLICY ada ON {SCHEMA}.pay TO "ada@example.test" USING (true);
        CREATE POLICY ben ON {SCHEMA}.pay TO "ben@example.test" USING (team = 'red');"#
        ))
        .await
        .unwrap();

    let app: Arc<App> = App::open(None, "https://example.test/").unwrap();
    let source =
        |run_as: &str| serde_json::from_value(json!({"id": "hr", "kind": "postgres", "title": "HR", "domain": "default", "schemas": [SCHEMA], "settings": {"url": url, "run_as": run_as}})).unwrap();
    let status = app.upsert_source(source("user"), Some(Default::default())).await.unwrap();
    assert!(status.connected, "{:?}", status.error);

    let who = |login: Option<&str>| app.engine_for(Sees::All).on_behalf_of(login).reusing();
    let (ada, ben) = (who(Some("ada@example.test")), who(Some("ben@example.test")));
    // One table, the source adding up, and a join the source does: all as the person.
    for sql in [
        format!("SELECT amount FROM hr.{SCHEMA}.pay ORDER BY amount"),
        format!("SELECT SUM(amount) FROM hr.{SCHEMA}.pay"),
        format!("SELECT SUM(p.amount) FROM hr.{SCHEMA}.pay p JOIN hr.{SCHEMA}.teams t ON t.name = p.team"),
    ] {
        // Ada first: what was kept of their answer is not given to Ben.
        let (hers, his) = (first(&ada, &sql).await.unwrap(), first(&ben, &sql).await.unwrap());
        assert!(hers.contains("900") || hers.contains("1000"), "{sql}: {hers}");
        assert!(!his.contains("900") && !his.contains("1000") && his.contains("100"), "{sql}: {his}");
        for nobody in [who(Some("eve@example.test")), who(None)] {
            let refused = first(&nobody, &sql).await.unwrap_err();
            assert!(refused.contains("cannot run this as eve@example.test") || refused.contains("Sign in with an account"), "{refused}");
        }
    }
    let answer = ben.sql(&format!("SELECT id FROM hr.{SCHEMA}.pay"), &Params::new(), 10, false).await.unwrap();
    assert_eq!(answer.source_calls[0].account.as_deref(), Some("role ben@example.test"));
    assert_eq!(answer.receipt.sent[0].account.as_deref(), Some("role ben@example.test"));

    // Without the setting the account of the source reads, and says so.
    app.upsert_source(source("service"), None).await.unwrap();
    let answer = who(Some("ben@example.test")).sql(&format!("SELECT SUM(amount) FROM hr.{SCHEMA}.pay"), &Params::new(), 10, false).await.unwrap();
    assert_eq!((json!(answer.rows), answer.source_calls[0].account.as_deref()), (json!([[1000]]), Some("service account")));

    client.batch_execute(&format!(r#"DROP SCHEMA {SCHEMA} CASCADE; DROP ROLE "ada@example.test"; DROP ROLE "ben@example.test""#)).await.unwrap();
}
