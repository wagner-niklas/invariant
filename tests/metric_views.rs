//! Metric views of a source (Unity Catalog): their measures are calculated by the source for
//! the groups a query asks for, and never read row by row. The warehouse here is a stand-in
//! that records what it is asked and gives fixed answers.

use invariant_engine::app::App;
use invariant_query::hybrid::Params;
use invariant_query::sources::{SourceConfig, SourceSecrets};
use invariant_semantic::metrics::MetricSpec;
use invariant_semantic::model::ExtractionDecision;
use invariant_semantic::views::ViewSpec;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub type Log = Arc<Mutex<Vec<(String, Value)>>>;
type Answer = Arc<dyn Fn(&str) -> Result<Vec<Vec<Value>>, String> + Send + Sync>;

pub fn column(name: &str, kind: &str, i: usize) -> Value {
    json!({"name": name, "type_text": kind, "type_name": kind.to_uppercase(), "position": i, "nullable": true})
}

/// Rows for a statement, by what it asks for. A bare measure or `*` is refused as Databricks does.
fn answer(sql: &str, describe: bool) -> Result<Vec<Vec<Value>>, String> {
    if sql.starts_with("DESCRIBE") {
        if !describe {
            return Err("the warehouse is stopped".into());
        }
        let d = json!({"type": "METRIC_VIEW", "columns": [
            {"name": "region", "type": {"name": "string"}}, {"name": "Order Day", "type": {"name": "date"}},
            {"name": "revenue", "type": {"name": "decimal", "precision": 28, "scale": 2}, "is_measure": true},
            {"name": "orders", "type": {"name": "bigint"}, "is_measure": true}]});
        return Ok(vec![vec![json!(d.to_string())]]);
    }
    let select = sql.split(" FROM ").next().unwrap();
    let bare = |m: &str| sql.replace(&format!("MEASURE(`{m}`)"), "").contains(&format!("`{m}`"));
    if select.contains('*') || bare("revenue") || bare("orders") {
        return Err("[METRIC_VIEW_MISSING_MEASURE_FUNCTION] use MEASURE()".into());
    }
    let mut rows = vec![("DE", "30.5", "3"), ("FR", "12", "1")];
    let rest = sql.split(" FROM ").nth(1).unwrap();
    if rest.contains("`region` = :p1") || rest.contains("`region` IN") {
        rows.truncate(1);
    }
    if !sql.contains("GROUP BY") {
        rows = vec![("", "42.5", "4")];
    }
    Ok(rows
        .into_iter()
        .map(|(region, revenue, orders)| {
            let mut row = vec![];
            for part in select.trim_start_matches("SELECT ").split(", ") {
                row.push(json!(if part.contains("revenue") {
                    revenue
                } else if part.contains("orders") {
                    orders
                } else if part.starts_with("0 AS") {
                    "0"
                } else {
                    region
                }));
            }
            row
        })
        .collect())
}

async fn warehouse(describe: bool) -> (String, Log) {
    let tables = json!([
        {"name": "revenue_by_region", "table_type": "METRIC_VIEW", "table_id": "1", "comment": "Revenue",
         "columns": [column("region", "string", 0), column("Order Day", "date", 1), column("revenue", "decimal(28,2)", 2), column("orders", "bigint", 3)]},
        {"name": "orders", "table_type": "MANAGED", "table_id": "2", "columns": [column("id", "bigint", 0), column("region", "string", 1)]}]);
    stand_in("main", "sales", tables, Arc::new(move |sql| answer(sql, describe))).await
}

/// A workspace with one schema, that answers as it is told and writes down what it was asked.
pub async fn stand_in(catalog: &'static str, schema: &'static str, tables: Value, answer: Answer) -> (String, Log) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let log = Log::default();
    let seen = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else { return };
            let (seen, tables, answer) = (seen.clone(), tables.clone(), answer.clone());
            tokio::spawn(async move {
                let mut got = vec![];
                let (head, body) = loop {
                    let mut buf = [0; 8192];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    got.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&got).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let length = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                    if body.len() >= length {
                        break (head.to_string(), body.to_string());
                    }
                };
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let reply = if path.contains("/catalogs") {
                    json!({"catalogs": [{"name": catalog}]})
                } else if path.contains("/schemas") {
                    json!({"schemas": [{"name": schema}]})
                } else if path.contains("/tables") {
                    json!({"tables": tables})
                } else if path.contains("/sql/statements") {
                    let sent: Value = serde_json::from_str(&body).unwrap();
                    let sql = sent["statement"].as_str().unwrap().to_string();
                    seen.lock().unwrap().push((sql.clone(), sent["parameters"].clone()));
                    match answer(&sql) {
                        Ok(rows) => json!({"statement_id": "1", "status": {"state": "SUCCEEDED"}, "manifest": {"schema": {"columns": []}}, "result": {"data_array": rows}}),
                        Err(e) => json!({"statement_id": "1", "status": {"state": "FAILED", "error": {"message": e}}}),
                    }
                } else {
                    json!({})
                };
                let reply = reply.to_string();
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len()).as_bytes()).await;
            });
        }
    });
    (at, log)
}

async fn demo(describe: bool) -> (Arc<App>, Log) {
    let (host, log) = warehouse(describe).await;
    let app = App::open(None, "https://example.test/").unwrap();
    let cfg: SourceConfig = serde_json::from_value(json!({"id": "dbx", "kind": "databricks", "title": "Databricks", "domain": "sales", "settings": {"host": host, "warehouse_id": "w"}})).unwrap();
    let secrets = SourceSecrets { values: [("token".to_string(), "test".to_string())].into() };
    let st = app.upsert_source(cfg, Some(secrets)).await.unwrap();
    assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    log.lock().unwrap().clear();
    (app, log)
}

async fn run(app: &App, sql: &str) -> Result<Vec<Vec<Value>>, String> {
    app.engine.sql(sql, &Params::new(), 100, false).await.map(|r| r.rows).map_err(|e| format!("{e:#}"))
}

/// The single statement sent for a query, with its parameters' values.
async fn sent(app: &App, log: &Log, sql: &str) -> (String, Vec<Value>, Vec<Vec<Value>>) {
    log.lock().unwrap().clear();
    let rows = run(app, sql).await.unwrap_or_else(|e| panic!("{e}\n{sql}"));
    let mut all = std::mem::take(&mut *log.lock().unwrap());
    assert_eq!(all.len(), 1, "{all:?}");
    let (statement, params) = all.remove(0);
    (statement, params.as_array().unwrap().iter().map(|p| p["value"].clone()).collect(), rows)
}

const VIEW: &str = "dbx.sales.revenue_by_region";
const FROM: &str = "FROM `main`.`sales`.`revenue_by_region`";

#[tokio::test]
async fn measures_are_calculated_by_the_source() {
    let (app, log) = demo(true).await;
    let (sql, params, rows) =
        sent(&app, &log, &format!("SELECT m.region, MEASURE(revenue) AS r FROM {VIEW} m WHERE region = 'DE' AND \"Order Day\" >= '2026-01-01' GROUP BY m.region ORDER BY r DESC")).await;
    assert_eq!(sql, format!("SELECT CAST(`region` AS STRING) AS `region`, MEASURE(`revenue`) AS `measure_0` {FROM} WHERE ((`region` = :p1) AND (`Order Day` >= CAST(:p2 AS DATE))) GROUP BY `region`"));
    assert_eq!(params, ["DE", "2026-01-01"]);
    assert_eq!(rows, [[json!("DE"), json!(30.5)]]);

    // Every group counts, also one that is not shown; HAVING runs on the result.
    let (sql, _, rows) = sent(&app, &log, &format!("SELECT MEASURE(revenue) / MEASURE(orders) FROM {VIEW} GROUP BY region HAVING MEASURE(orders) > 1")).await;
    assert!(sql.ends_with("GROUP BY `region`") && !sql.contains("WHERE"), "{sql}");
    assert_eq!(rows.len(), 1);
    let (sql, _, rows) = sent(&app, &log, &format!("SELECT MEASURE(revenue) FROM {VIEW}")).await;
    assert!(!sql.contains("GROUP BY"), "{sql}");
    assert_eq!(rows, [[json!(42.5)]]);
    let (sql, _, _) = sent(&app, &log, &format!("SELECT region, MEASURE(revenue) FROM {VIEW} GROUP BY ALL")).await;
    assert!(sql.ends_with("GROUP BY `region` LIMIT 101"), "{sql}");

    // Its result joins other data; the columns alone are their distinct combinations.
    let joined = format!("SELECT x.r, k.name FROM (SELECT region, MEASURE(revenue) AS r FROM {VIEW} GROUP BY region) x JOIN (VALUES ('DE', 'Germany')) AS k(code, name) ON x.region = k.code");
    assert_eq!(run(&app, &joined).await.unwrap(), [[json!(30.5), json!("Germany")]]);
    let (sql, _, _) = sent(&app, &log, &format!("SELECT region FROM {VIEW} LIMIT 5")).await;
    assert_eq!(sql, format!("SELECT CAST(`region` AS STRING) AS `region` {FROM} GROUP BY `region` LIMIT 5"));
}

#[tokio::test]
async fn what_a_metric_view_cannot_answer_is_explained_before_it_is_sent() {
    let (app, log) = demo(true).await;
    for (sql, why) in [
        (format!("SELECT * FROM {VIEW}"), "Write MEASURE(revenue)"),
        (format!("SELECT revenue FROM {VIEW}"), "Write MEASURE(revenue)"),
        (format!("SELECT SUM(revenue) FROM {VIEW}"), "is a metric view"),
        (format!("SELECT COUNT(*) FROM {VIEW}"), "has no rows"),
        (format!("SELECT region, MEASURE(revenue) FROM {VIEW} WHERE revenue > 5 GROUP BY region"), "HAVING"),
        (format!("SELECT MEASURE(region) FROM {VIEW}"), "not a measure"),
        (format!("SELECT MEASURE(revenue), COUNT(*) FROM {VIEW}"), "cannot stand next to MEASURE"),
        (format!("SELECT upper(region), MEASURE(revenue) FROM {VIEW} GROUP BY upper(region)"), "own columns"),
        (format!("SELECT MEASURE(revenue) FROM {VIEW} WHERE upper(region) = 'DE'"), "cannot be filtered"),
        (format!("SELECT MEASURE(v.revenue) FROM {VIEW} v JOIN dbx.sales.orders o ON o.region = v.region"), "reads a metric view directly"),
        ("SELECT MEASURE(id) FROM dbx.sales.orders".into(), "is not a metric view"),
    ] {
        let e = run(&app, &sql).await.expect_err(&sql);
        assert!(e.contains(why), "{sql}\n{e}");
    }
    assert!(log.lock().unwrap().is_empty(), "{log:?}");
}

#[tokio::test]
async fn a_measure_becomes_a_metric_and_part_of_a_view() {
    let (app, log) = demo(true).await;
    // Measures hold no codes; the other columns do.
    let columns = app.columns();
    let of = |name: &str| columns.iter().find(|c| c.table == VIEW && c.column == name).unwrap();
    assert_eq!(of("revenue").decision, ExtractionDecision::SkipType { data_type: "decimal(28,2) measure".into() });
    assert_eq!(of("region").decision, ExtractionDecision::Extract);
    crate::review::switch(&app, &of("region").iri.clone(), true).await.unwrap();
    let values: Vec<_> = app.column_values(&of("region").iri).into_iter().map(|v| (v.value, v.rows)).collect();
    assert_eq!(values, [("DE".to_string(), 0), ("FR".to_string(), 0)]);
    assert!(log.lock().unwrap().iter().all(|(s, _)| !s.contains("count(*)")), "{log:?}");

    let spec = MetricSpec {
        title: "Revenue".into(),
        definition: "What customers paid.".into(),
        domain: "sales".into(),
        sql: format!("SELECT MEASURE(revenue) FROM {VIEW} WHERE region = 'DE'"),
        ..Default::default()
    };
    let p = app.propose_metric(spec, "human:a").await.unwrap();
    app.publish_now(&p.id, "human:a").await.unwrap();
    let (sql, _, _) = sent(&app, &log, &format!("SELECT region, METRIC(revenue) FROM {VIEW} GROUP BY region")).await;
    assert_eq!(sql, format!("SELECT CAST(`region` AS STRING) AS `region`, MEASURE(`revenue`) FILTER (WHERE (`region` = :p1)) AS `measure_0` {FROM} GROUP BY `region` LIMIT 101"));

    // Ask sends the values themselves, because nothing can be joined to a metric view.
    let r = app.ask(&app.engine, "revenue by region", true).await.unwrap();
    assert_eq!(r.result.as_ref().map(|r| r.rows.len()), Some(2), "{:?} {:?}", r.plan, r.note);
    let r = app.ask(&app.engine, "what is the revenue for DE", true).await.unwrap();
    assert!(r.plan.as_ref().unwrap().query.contains("IN ('DE')"), "{:?} {:?}", r.plan, r.note);
    assert!(r.result.is_some(), "{:?}", r.note);

    let view = ViewSpec {
        name: "by_region".into(),
        title: "By region".into(),
        description: String::new(),
        domain: "sales".into(),
        concept: None,
        sql: format!("SELECT region, MEASURE(revenue) AS revenue FROM {VIEW} GROUP BY region"),
        columns: vec![],
        based_on: vec![],
    };
    let p = app.propose_view(view.clone(), "human:a").await.unwrap();
    app.publish_now(&p.id, "human:a").await.unwrap();
    assert_eq!(run(&app, "SELECT SUM(revenue) FROM views.by_region").await.unwrap(), [[json!(42.5)]]);
    assert_eq!(app.views()[0].based_on.len(), 1);
    // A view that could never run is refused when it is written.
    let e = app.propose_view(ViewSpec { name: "all_of_it".into(), sql: format!("SELECT * FROM {VIEW}"), ..view }, "human:a").await.unwrap_err();
    assert!(e.to_string().contains("MEASURE(revenue)"), "{e}");
}

#[tokio::test]
async fn an_undescribed_metric_view_still_connects_and_calculates() {
    let (app, log) = demo(false).await;
    let (sql, _, _) = sent(&app, &log, &format!("SELECT MEASURE(revenue) FROM {VIEW}")).await;
    assert!(sql.contains("MEASURE(`revenue`)"), "{sql}");
}
