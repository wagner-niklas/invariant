//! What a business is about, found without knowing the business; see `world`.

use crate::world;
use invariant_engine::app::App;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

pub async fn connect(dir: &Path, systems: &[(&str, &str)]) -> Arc<App> {
    connect_in(None, dir, systems).await
}

/// The same with its knowledge on disk, as the program has it.
pub async fn connect_in(data: Option<&Path>, dir: &Path, systems: &[(&str, &str)]) -> Arc<App> {
    let app = App::open(data, "https://example.test/").unwrap();
    for (id, title) in systems {
        let config = serde_json::from_value(json!({"id": id, "kind": "sqlite", "title": title, "domain": id, "settings": {"path": dir.join(format!("{id}.db"))}})).unwrap();
        let st = app.upsert_source(config, None).await.unwrap();
        assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    }
    app
}

pub fn show(app: &App) {
    for t in app.entity_types() {
        println!("{} ({:?}{})", t.title, t.strategy, t.refused.as_ref().map(|r| format!(", {r}")).unwrap_or_default());
        for l in &t.tables {
            println!(
                "    {} {}: {} = {}{} {:?}\n        {}",
                if l.on { "+" } else { "-" },
                l.table.split("/source/").last().unwrap(),
                l.roles.key,
                l.roles.names_in.as_ref().map(|n| format!("{} . ", n.table.rsplit('/').next().unwrap())).unwrap_or_default(),
                l.roles.name,
                l.roles.traits,
                l.because
            );
        }
    }
    for l in app.named_lists(&app.entity_types()) {
        println!("list {} {}", l.title, l.entries);
    }
}

/// Accepts what points where, builds every type that may be built, and says what came out.
pub async fn build_all(app: &Arc<App>) {
    app.find_relations().await.unwrap();
    let ids: Vec<String> = app.waiting_relations(None).into_iter().map(|p| p.id).collect();
    app.accept_relations(&ids, "human:test").await.unwrap();
    let slugs: Vec<String> = app.entity_types().into_iter().filter(|t| t.refused.is_none()).map(|t| t.slug).collect();
    app.start_entities(slugs, Some("human:test".into())).unwrap();
    crate::review::publish_all(app).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_of_every_world() {
    let worlds = [(world::build as fn(&Path) -> world::Truth, &world::SYSTEMS[..]), (world::works::build, &world::works::SYSTEMS[..]), (world::freight::build, &world::freight::SYSTEMS[..])];
    // The worlds have nothing to do with each other.
    futures::future::join_all(worlds.map(|(build, systems)| async move {
        let tmp = tempfile::tempdir().unwrap();
        build(tmp.path());
        let app = connect(tmp.path(), systems).await;
        build_all(&app).await;
        println!("\n================ {systems:?}");
        show(&app);
        for t in app.entity_types() {
            println!("{}: {} {:?}", t.title, t.entries, app.entity_counts(&t.slug));
            // What is known already is not published again.
            if t.refused.is_none() {
                app.find_entities(&t.slug).await.unwrap();
                assert!(app.propose_entities(&t.slug, "human:test").is_err(), "{} changed without a reason", t.title);
            }
        }
        for r in app.relationship_types() {
            println!("{} -> {} -> {} ({}, {}) {:?}", r.from_title, r.title, r.to_title, r.kind, r.published, r.columns);
        }
    }))
    .await;
}

/// A warehouse with a list of customers and one of employees, and their countries.
async fn lakehouse() -> (Arc<App>, crate::metric_views::Log) {
    use crate::metric_views::{column, stand_in};
    let tables = json!([
        {"name": "dim_customer", "table_type": "MANAGED", "table_id": "1", "columns": [column("customerID", "string", 0), column("companyName", "string", 1), column("city", "string", 2), column("country", "string", 3)]},
        {"name": "dim_employee", "table_type": "MANAGED", "table_id": "2", "columns": [column("employeeID", "int", 0), column("employeeName", "string", 1), column("city", "string", 2), column("country", "string", 3)]}]);
    let customers = [
        ["ALFKI", "Alfreds Futterkiste", "Berlin", "Germany"],
        ["AROUT", "Around the Horn", "London", "UK"],
        ["BERGS", "Berglunds snabbköp", "Luleå", "Sweden"],
        ["BLAUS", "Blauer See Delikatessen", "Mannheim", "Germany"],
    ];
    let employees = [["1", "Nancy Davolio", "Seattle", "USA"], ["2", "Steven Buchanan", "London", "UK"]];
    let answer = move |sql: &str| -> Result<Vec<Vec<serde_json::Value>>, String> {
        // As the real one: a limit is a whole number, names are quoted with backticks.
        if sql.contains('"') || !sql.contains("`databricks`.`03_gold`.") {
            return Err(format!("[PARSE_SYNTAX_ERROR] {sql}"));
        }
        let rows: Vec<[&str; 4]> = if sql.contains("dim_employee") { employees.to_vec() } else { customers.to_vec() };
        let names = if sql.contains("dim_employee") { ["employeeID", "employeeName", "city", "country"] } else { ["customerID", "companyName", "city", "country"] };
        let select = sql.split(" FROM ").next().unwrap().trim_start_matches("SELECT ");
        let mut out: Vec<Vec<serde_json::Value>> = rows
            .iter()
            .map(|r| {
                select
                    .split(", ")
                    .map(|part| {
                        let at = names.iter().position(|n| part.contains(&format!("`{n}`")));
                        at.map_or(json!("0"), |i| json!(r[i]))
                    })
                    .collect()
            })
            .collect();
        if sql.contains("GROUP BY") || sql.contains("DISTINCT") {
            let mut seen = std::collections::HashSet::new();
            out.retain(|r| seen.insert(format!("{r:?}")));
        }
        Ok(out)
    };
    let (host, log) = stand_in("databricks", "03_gold", tables, Arc::new(answer)).await;
    let app = App::open(None, "https://example.test/").unwrap();
    let cfg = serde_json::from_value(json!({"id": "databricks", "kind": "databricks", "title": "Databricks", "domain": "sales", "settings": {"host": host, "warehouse_id": "w"}})).unwrap();
    let st = app.upsert_source(cfg, Some(invariant_query::sources::SourceSecrets { values: [("token".to_string(), "test".to_string())].into() })).await.unwrap();
    assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    log.lock().unwrap().clear();
    (app, log)
}

/// Customers and employees of a warehouse that is paid by use.
#[tokio::test(flavor = "multi_thread")]
async fn a_warehouse_is_compared() {
    let (app, log) = lakehouse().await;
    show(&app);
    let types = app.entity_types();
    assert!(log.lock().unwrap().is_empty(), "looking costs nothing");
    let of = |slug: &str| types.iter().find(|t| t.slug == slug).unwrap_or_else(|| panic!("{slug} is missing"));
    // Employees are people. They are no companies.
    assert_eq!(of("customers").tables.len(), 1);
    assert!(of("customers").paid && of("employees").refused.is_none());
    let counts = app.find_entities("customers").await;
    for l in log.lock().unwrap().iter() {
        println!("{l:?}");
    }
    println!("{counts:?}");
    assert_eq!(counts.unwrap().entities, 4);
    crate::review::publish_entities(&app, "customers").await.unwrap();
    // After a restart the tables are known before the source is back. It is waited for, or
    // connected again, and nobody reads that a table was not found.
    app.engine.unregister("databricks");
    app.find_entities("customers").await.unwrap();
    app.engine.unregister("databricks");
    let turn = app.connecting("databricks");
    let early = tokio::spawn({
        let app = app.clone();
        async move { app.find_entities("customers").await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!early.is_finished());
    drop(turn);
    early.await.unwrap().unwrap();
}
