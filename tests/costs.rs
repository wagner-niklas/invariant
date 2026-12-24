//! What Invariant may cost. Databricks and Snowflake are paid for as long as their warehouse
//! works, so this counts every statement that stand-ins for them get.

use invariant_engine::app::App;
use invariant_query::hybrid::{Params, QueryResult};
use invariant_query::sources::{SourceConfig, SourceSecrets};
use invariant_state::State;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type Log = Arc<Mutex<Vec<(String, String)>>>;

/// A server that notes the request line and the statement it gets. `reply` says what to answer,
/// and how late; HOST in it is this server. After the line stands whether the answer may be files,
/// and whether the request says who asks.
async fn server(reply: impl Fn(&str, &str) -> (Duration, u16, Value) + Send + Sync + 'static) -> (String, Log) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let (log, reply, own) = (Log::default(), Arc::new(reply), at.clone());
    let seen = log.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (seen, reply, own) = (seen.clone(), reply.clone(), own.clone());
            tokio::spawn(async move {
                let mut got = vec![];
                let (line, sql) = loop {
                    let mut buf = [0; 16384];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    got.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&got);
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let length = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                    if body.len() >= length {
                        let sent: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                        let files = if sent["disposition"] == "EXTERNAL_LINKS" { " FILES" } else { "" };
                        let known = if head.to_lowercase().contains("\nauthorization:") { " KNOWN" } else { "" };
                        break (format!("{}{files}{known}", head.lines().next().unwrap()), sent["statement"].as_str().unwrap_or_default().to_string());
                    }
                };
                let (late, status, body) = reply(&line, &sql);
                seen.lock().unwrap().push((line, sql));
                tokio::time::sleep(late).await;
                let body = body.to_string().replace("HOST", &own);
                let _ = s.write_all(format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            });
        }
    });
    (at, log)
}

/// The statements since the last time.
fn statements(log: &Log) -> Vec<String> {
    std::mem::take(&mut *log.lock().unwrap()).into_iter().map(|r| r.1).filter(|s| !s.is_empty()).collect()
}

async fn until(log: &Log, what: &str) {
    let start = Instant::now();
    while !log.lock().unwrap().iter().any(|r| r.0.contains(what)) {
        assert!(start.elapsed() < Duration::from_secs(5), "no {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A workspace with this many tables and one metric view. Statements about `slow` never end.
async fn databricks(tables: usize) -> (String, Log) {
    let column = |name: &str, kind: &str, at: usize| json!({"name": name, "type_text": kind, "type_name": kind.to_uppercase(), "position": at});
    let mut all: Vec<Value> = (0..tables)
        .map(|i| {
            let name = if i == 0 { "slow".to_string() } else { format!("t{i}") };
            let columns = [("id", "bigint"), ("code", "string"), ("name", "string"), ("status", "string"), ("price", "double")];
            json!({"name": name, "table_type": "MANAGED", "table_id": i.to_string(), "columns": columns.iter().enumerate().map(|(n, c)| column(c.0, c.1, n)).collect::<Vec<_>>()})
        })
        .collect();
    all.push(json!({"name": "revenue", "table_type": "METRIC_VIEW", "table_id": "mv", "columns": [column("region", "string", 0), column("total", "double", 1)]}));
    let all = json!({"tables": all});
    server(move |line, sql| {
        let done = |rows: Value| json!({"statement_id": "1", "status": {"state": "SUCCEEDED"}, "manifest": {"schema": {"columns": []}}, "result": {"data_array": rows}});
        let body = match () {
            _ if line.contains("/unity-catalog/catalogs") => json!({"catalogs": [{"name": "main"}]}),
            _ if line.contains("/unity-catalog/schemas") => json!({"schemas": [{"name": "s"}]}),
            _ if line.contains("/unity-catalog/tables") => all.clone(),
            _ if line.contains("/cancel") => json!({}),
            _ if sql.contains("`slow`") => return (Duration::from_millis(300), 200, json!({"statement_id": "late", "status": {"state": "RUNNING"}})),
            _ if line.contains("/sql/statements/late") => json!({"statement_id": "late", "status": {"state": "RUNNING"}}),
            _ if sql.starts_with("DESCRIBE") => done(json!([[json!({"columns": [{"name": "region", "type": {"name": "string"}}, {"name": "total", "type": {"name": "double"}, "is_measure": true}]}).to_string()]])),
            _ if sql.contains("MD5") => done(json!([["0", "", "2"], ["1", "00000000000000aa", "1"], ["1", "00000000000000ab", "1"]])),
            _ if sql.contains("COUNT(*)") && !sql.contains("GROUP BY") => done(json!([["7000000"]])),
            _ if sql.contains("SUM(") => done(json!([["42"]])),
            // It arrives in three parts, more than a million rows.
            _ if sql.contains("`t2`") || line.contains("/result/chunks/") => {
                let part = line.split("/result/chunks/").nth(1).and_then(|p| p[..1].parse::<usize>().ok()).unwrap_or(0);
                let mut chunk = json!({"data_array": vec![["1"]; 400_000]});
                if part < 2 { chunk["next_chunk_internal_link"] = json!(format!("/api/2.0/sql/statements/1/result/chunks/{}", part + 1)); }
                if part > 0 { chunk } else { let mut first = done(Value::Null); first["result"] = chunk; first }
            }
            // And this one only as files.
            _ if line.contains("/file/") => json!(vec![["7"]; 10]),
            _ if sql.contains("`t3`") && !line.contains("FILES") => json!({"statement_id": "1", "status": {"state": "FAILED", "error": {"error_code": "BAD_REQUEST", "message": "Inline byte limit exceeded. Please execute the statement with disposition=EXTERNAL_LINKS if you want to download the full result."}}}),
            _ if sql.contains("`t3`") || line.contains("/result/parts/") => {
                let last = line.contains("/result/parts/");
                let mut link = json!({"external_link": format!("HOST/file/{}?signed=yes", u8::from(last))});
                if !last { link["next_chunk_internal_link"] = json!("/api/2.0/sql/statements/1/result/parts/1"); }
                if last { json!({"external_links": [link]}) } else { let mut first = done(Value::Null); first["result"] = json!({"external_links": [link]}); first }
            }
            _ => done(json!([["1"], ["2"], ["3"]])),
        };
        (Duration::ZERO, 200, body)
    }).await
}

async fn snowflake() -> (String, Log) {
    server(|line, sql| {
        let table = |columns: &[&str], rows: Value| {
            let kinds: Vec<Value> = columns.iter().map(|c| json!({"name": c, "type": "text"})).collect();
            json!({"code": "090001", "statementHandle": "h", "resultSetMetaData": {"rowType": kinds, "partitionInfo": [{"rowCount": 1}]}, "data": rows})
        };
        let running = json!({"code": "333334", "statementHandle": "late"});
        let body = match () {
            _ if line.contains("/cancel") => json!({}),
            _ if sql.contains("\"SLOW\"") => return (Duration::from_millis(300), 202, running),
            _ if line.starts_with("GET") => return (Duration::ZERO, 202, running),
            _ if sql.contains("INFORMATION_SCHEMA.TABLES") => {
                table(&["TABLE_SCHEMA", "TABLE_NAME", "TABLE_TYPE", "ROW_COUNT"], json!([["S", "SLOW", "BASE TABLE", "9"], ["S", "T1", "BASE TABLE", "9"]]))
            }
            _ if sql.contains("INFORMATION_SCHEMA.COLUMNS") => table(
                &["TABLE_SCHEMA", "TABLE_NAME", "COLUMN_NAME", "ORDINAL_POSITION", "IS_NULLABLE", "DATA_TYPE", "NUMERIC_PRECISION", "NUMERIC_SCALE"],
                json!([["S", "SLOW", "ID", "1", "NO", "NUMBER", "38", "0"], ["S", "T1", "ID", "1", "NO", "NUMBER", "38", "0"], ["S", "T1", "STATUS", "2", "NO", "TEXT", null, null]]),
            ),
            _ if sql.starts_with("SELECT CURRENT_") => table(&["ROLE"], json!([["READER"]])),
            _ if sql.contains("COUNT(*)") && !sql.contains("GROUP BY") => table(&["N"], json!([["7000000"]])),
            _ if sql.starts_with("SELECT \"ID\"") => table(&["ID"], json!([["1"], ["2"], ["3"]])),
            _ => table(&["X"], json!([])),
        };
        (Duration::ZERO, 200, body)
    })
    .await
}

fn config(kind: &str, host: &str, minutes: &str) -> SourceConfig {
    let mut settings = if kind == "databricks" { json!({"host": host, "warehouse_id": "w"}) } else { json!({"account": host, "database": "D", "warehouse": "W"}) };
    settings["daily_minutes"] = json!(minutes);
    serde_json::from_value(json!({"id": "dwh", "kind": kind, "title": "dwh", "domain": "dwh", "settings": settings})).unwrap()
}

async fn connected(dir: Option<&Path>, cfg: SourceConfig) -> Arc<App> {
    let app = App::open(dir, "https://example.test/").unwrap();
    let st = app.upsert_source(cfg, Some(SourceSecrets { values: [("token".to_string(), "test".to_string())].into() })).await.unwrap();
    assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    app
}

async fn restarted(dir: &Path) -> Arc<App> {
    let app = App::open(Some(dir), "https://example.test/").unwrap();
    app.connect_all().await;
    let st = app.source_status().remove(0);
    assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    app
}

async fn ask(app: &App, sql: &str) -> anyhow::Result<QueryResult> {
    app.engine.sql(sql, &Params::new(), 2, false).await
}

/// As if the source had worked this long today.
fn worked(dir: &Path, millis: u64) {
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    State::open(dir).unwrap().write("source-usage.json", &json!({"dwh": {"date": today, "millis": millis, "queries": 5}})).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_read_unasked() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, log) = databricks(400).await;
    let app = connected(Some(tmp.path()), config("databricks", &host, "")).await;
    // Only which columns of a metric view are measures, and that once.
    let first = statements(&log);
    assert!(first.len() == 1 && first[0].starts_with("DESCRIBE"), "{first:?}");
    let all: Vec<_> = app.metas()[0].tables.iter().map(|t| t.table.clone()).collect();
    assert!(app.set_table_selection("dwh", all, None).await.unwrap().connected);
    assert_eq!(statements(&log), Vec::<String>::new());
    drop(app);
    let app = restarted(tmp.path()).await;
    app.start_relations(true);
    assert!(app.metas()[0].tables.iter().any(|t| t.columns.iter().any(|c| c.is_measure())));
    // The server starts many times a day, and then asks for nothing at all.
    assert!(log.lock().unwrap().is_empty(), "{log:?}");
    let st = app.source_status().remove(0);
    assert!(st.tables == 401 && st.discovered_at.is_some());
    // A query reads its rows, and not the catalog first.
    assert_eq!(ask(&app, "SELECT id FROM dwh.s.t1").await.unwrap().rows.len(), 2);
    assert_eq!(std::mem::take(&mut *log.lock().unwrap()).len(), 1);
    // Whoever connects it again sees what is new there.
    assert!(app.connect("dwh").await.unwrap().permissions.is_some());
    assert!(log.lock().unwrap().iter().any(|r| r.0.contains("/unity-catalog/tables")));
    statements(&log);
    // Looking for dictionaries would read each of 2,000 columns.
    app.discover("dwh").await.unwrap();
    app.maintain().await.unwrap();
    assert!(statements(&log).iter().all(|s| s.starts_with("DESCRIBE")));

    let (host, log) = snowflake().await;
    let tmp = tempfile::tempdir().unwrap();
    let app = connected(Some(tmp.path()), config("snowflake", &host, "")).await;
    let used = app.source_status()[0].today.clone().unwrap();
    assert!(used.queries > 0 && used.limit.is_none());
    drop(app);
    statements(&log);
    let app = restarted(tmp.path()).await;
    assert!(log.lock().unwrap().is_empty(), "{log:?}");
    assert_eq!((app.metas()[0].tables.len(), app.source_status()[0].today.clone().unwrap().queries), (2, used.queries));
}

/// A source sends no more than is shown, counts itself, and never sends a whole large table.
#[tokio::test(flavor = "multi_thread")]
async fn a_query_fetches_little() {
    let (host, log) = databricks(4).await;
    let app = connected(None, config("databricks", &host, "")).await;
    statements(&log);
    let r = ask(&app, "SELECT id FROM dwh.s.t1").await.unwrap();
    assert_eq!((r.rows.len(), r.row_count, r.truncated), (2, 2, true));
    assert!(statements(&log)[0].ends_with(" LIMIT 3"));
    let r = ask(&app, "SELECT COUNT(*) FROM dwh.s.t1 WHERE status = 'open'").await.unwrap();
    assert_eq!(r.rows, vec![vec![json!(7_000_000)]]);
    assert!(statements(&log)[0].contains("COUNT(*)"));
    // It adds up itself, for groups too.
    let r = ask(&app, "SELECT SUM(id) AS all_of_them FROM dwh.s.t2 WHERE status = 'open'").await.unwrap();
    assert_eq!((r.rows, r.columns), (vec![vec![json!(42)]], vec!["all_of_them".to_string()]));
    let asked = statements(&log);
    assert!(asked.len() == 1 && asked[0].starts_with("SELECT SUM(`id`) AS `a0` FROM `main`.`s`.`t2` WHERE"), "{asked:?}");
    ask(&app, "SELECT status, COUNT(*) AS n, AVG(price) FROM dwh.s.t1 GROUP BY status").await.ok();
    let asked = statements(&log);
    assert_eq!(asked, ["SELECT CAST(`status` AS STRING) AS `g0`, COUNT(*) AS `a0`, AVG(CAST(`price` AS DOUBLE)) AS `a1` FROM `main`.`s`.`t1` GROUP BY CAST(`status` AS STRING) LIMIT 3"]);

    let (host, log) = snowflake().await;
    let app = connected(None, config("snowflake", &host, "")).await;
    statements(&log);
    assert!(ask(&app, "SELECT id FROM dwh.s.t1").await.unwrap().truncated);
    assert!(statements(&log)[0].ends_with(" LIMIT 3"));
    assert_eq!(ask(&app, "SELECT COUNT(*) FROM dwh.s.t1").await.unwrap().rows, vec![vec![json!(7_000_000)]]);
    statements(&log);
    ask(&app, "SELECT status, COUNT(*) AS n FROM dwh.s.t1 GROUP BY status").await.unwrap();
    assert_eq!(statements(&log), ["SELECT \"STATUS\" AS \"g0\", COUNT(*) AS \"a0\" FROM \"D\".\"S\".\"T1\" GROUP BY \"STATUS\" LIMIT 3"]);
}

/// More than a million rows, and an answer that Databricks only gives as files. The files lie
/// elsewhere, so nobody says there who asks.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_answer_arrives_in_parts() {
    let (host, log) = databricks(4).await;
    let app = connected(None, config("databricks", &host, "")).await;
    log.lock().unwrap().clear();
    let r = ask(&app, "SELECT COUNT(DISTINCT id % 7), COUNT(id % 7) FROM dwh.s.t2").await.unwrap();
    assert_eq!(r.rows, vec![vec![json!(1), json!(1_200_000)]]);
    assert_eq!((log.lock().unwrap().len(), r.source_calls[0].rows), (3, 1_200_000));
    log.lock().unwrap().clear();
    let r = app.engine.sql("SELECT id FROM dwh.s.t3", &Params::new(), 100, false).await.unwrap();
    assert_eq!((r.rows.len(), r.truncated), (20, false));
    let lines: Vec<String> = log.lock().unwrap().iter().map(|l| l.0.clone()).collect();
    let files: Vec<&String> = lines.iter().filter(|l| l.contains("/file/")).collect();
    assert!(files.len() == 2 && files.iter().all(|l| !l.contains("KNOWN")) && lines.iter().filter(|l| l.contains("/api/")).all(|l| l.contains("KNOWN")), "{lines:?}");
    // An answer that does not fit into the memory ends with an error, not with a part of it.
    app.engine.allow_memory(1 << 20);
    let e = app.engine.sql("SELECT id FROM dwh.s.t2", &Params::new(), 2_000_000, false).await.unwrap_err();
    assert!(format!("{e:#}").contains("INVARIANT_MEMORY_MB"), "{e:#}");
}

/// Without a daily limit the work is counted and nothing is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_is_only_there_if_somebody_set_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, log) = databricks(4).await;
    drop(connected(Some(tmp.path()), config("databricks", &host, "")).await);
    worked(tmp.path(), 20 * 3_600_000);
    let app = restarted(tmp.path()).await;
    statements(&log);
    assert_eq!(ask(&app, "SELECT id FROM dwh.s.t1").await.unwrap().rows.len(), 2);
    let today = app.source_status()[0].today.clone().unwrap();
    assert!(today.limit.is_none() && today.minutes >= 1200.0 && today.queries == 6);
    // What was only made to be limited is still not started by itself.
    app.start_relations(true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(statements(&log).len() == 1 && app.relation_plan().unwrap().minutes.is_none());
}

/// Someone closes the page: before the warehouse has said how the statement is called, or later.
#[tokio::test(flavor = "multi_thread")]
async fn what_nobody_waits_for_is_cancelled() {
    for (kind, (host, log)) in [("databricks", databricks(2).await), ("snowflake", snowflake().await)] {
        let app = connected(None, config(kind, &host, "")).await;
        for wait in [100, 900] {
            log.lock().unwrap().clear();
            assert!(tokio::time::timeout(Duration::from_millis(wait), ask(&app, "SELECT id FROM dwh.s.slow")).await.is_err());
            until(&log, "/statements/late/cancel").await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_day_has_a_limit() {
    for (kind, (host, log)) in [("databricks", databricks(40).await), ("snowflake", snowflake().await)] {
        let tmp = tempfile::tempdir().unwrap();
        drop(connected(Some(tmp.path()), config(kind, &host, "1")).await);
        // It is reached while a statement runs: that is stopped.
        worked(tmp.path(), 59_000);
        let app = restarted(tmp.path()).await;
        log.lock().unwrap().clear();
        let e = tokio::time::timeout(Duration::from_secs(8), ask(&app, "SELECT id FROM dwh.s.slow")).await.unwrap().unwrap_err();
        assert!(format!("{e:#}").contains("daily limit"), "{e:#}");
        until(&log, "/statements/late/cancel").await;
        // Then nothing is asked any more, by nobody, also after a restart.
        drop(app);
        let app = restarted(tmp.path()).await;
        statements(&log);
        assert!(ask(&app, "SELECT id FROM dwh.s.t1").await.is_err() && ask(&app, "SELECT COUNT(*) FROM dwh.s.t1").await.is_err());
        let r = app.find_relations().await.unwrap();
        // What Snowflake answers without a warehouse is still asked.
        let asked: Vec<String> = statements(&log).into_iter().filter(|s| !s.starts_with("SELECT CURRENT_")).collect();
        assert_eq!((asked, r.found), (vec![], 0));
        assert!(app.source_status()[0].today.as_ref().unwrap().minutes >= 1.0);
        // Unless an administrator allows more.
        assert!(app.upsert_source(config(kind, &host, "lots"), None).await.is_err());
        assert!(app.upsert_source(config(kind, &host, "2"), None).await.unwrap().connected);
        assert_eq!(ask(&app, "SELECT id FROM dwh.s.t1").await.unwrap().rows.len(), 2);
    }
}

/// A warehouse that is stopped or on its way is waited for. A statement that is wrong fails at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_warehouse_that_is_not_ready_is_waited_for() {
    let sent = Arc::new(Mutex::new(0));
    let count = sent.clone();
    let (host, _) = server(move |line, sql| {
        let refused = |status, code: &str| (Duration::ZERO, status, json!({"error_code": code, "message": "not now"}));
        let body = match () {
            _ if line.contains("/unity-catalog/catalogs") => json!({"catalogs": [{"name": "main"}]}),
            _ if line.contains("/unity-catalog/schemas") => json!({"schemas": [{"name": "s"}]}),
            _ if line.contains("/unity-catalog/tables") => json!({"tables": [{"name": "t1", "table_type": "MANAGED", "table_id": "1", "columns": [{"name": "id", "type_text": "bigint", "type_name": "LONG", "position": 0}, {"name": "bad", "type_text": "bigint", "type_name": "LONG", "position": 1}]}]}),
            _ if line.contains("/sql/warehouses/w") => json!({"state": if *count.lock().unwrap() < 9 { "STARTING" } else { "RUNNING" }}),
            _ if line.starts_with("GET") && line.contains("/sql/statements/1") => json!({"statement_id": "1", "status": {"state": "SUCCEEDED"}, "result": {"data_array": [["1"], ["2"]]}}),
            _ if sql.contains("`bad`") => { *count.lock().unwrap() = 9; return refused(400, "BAD_REQUEST") }
            _ if sql.contains("`id`") => {
                let mut n = count.lock().unwrap();
                *n += 1;
                match *n {
                    1 => return (Duration::ZERO, 503, Value::Null),
                    2 => return refused(400, "INVALID_STATE"),
                    3 => json!({"statement_id": "0", "status": {"state": "FAILED", "error": {"error_code": "TEMPORARILY_UNAVAILABLE", "message": "not now"}}}),
                    _ => json!({"statement_id": "1", "status": {"state": "PENDING"}}),
                }
            }
            _ => json!({}),
        };
        (Duration::ZERO, 200, body)
    }).await;
    let app = connected(None, config("databricks", &host, "")).await;
    assert_eq!(ask(&app, "SELECT id FROM dwh.s.t1").await.unwrap().rows.len(), 2);
    assert_eq!(*sent.lock().unwrap(), 4);
    let start = Instant::now();
    assert!(format!("{:#}", ask(&app, "SELECT bad FROM dwh.s.t1").await.unwrap_err()).contains("not now"));
    assert!(start.elapsed() < Duration::from_millis(400), "{:?}", start.elapsed());

    // The same for a source that is still being connected, by its name or that of its table.
    app.ready_for("SELECT 1").await.unwrap();
    for sql in ["SELECT id FROM dwh.s.t1", "SELECT id FROM t1"] {
        app.engine.unregister("dwh");
        let turn = app.connecting("dwh");
        let early = tokio::spawn({
            let app = app.clone();
            async move {
                app.ready_for(sql).await?;
                ask(&app, sql).await
            }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!early.is_finished());
        drop(turn);
        assert_eq!(early.await.unwrap().unwrap().rows.len(), 2);
    }
}

/// The page of a thing says which tables of a paid source are about it. It counts their rows only
/// when somebody asks for that number, and then the source counts.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_counts_nothing_that_costs() {
    use invariant_engine::discovery::around::Counted;
    use invariant_engine::names::Sees;
    let (host, log) = databricks(4).await;
    let app = connected(None, config("databricks", &host, "")).await;
    let column = |table: &str, column: &str| {
        let t = app.metas()[0].tables.iter().find(|t| t.table.table == table).unwrap().clone();
        app.ks.iris.column(&t.column_ref(column)).into_string()
    };
    let (scheme, open, core, ns) = ("https://example.test/codelist/status", "https://example.test/entity/status/open", "http://www.w3.org/2004/02/skos/core#", "https://w3id.org/invariant/ns#");
    let (value, g) = ("https://example.test/value/1", "<https://example.test/graph/mappings/by-hand> .");
    let quads = format!(
        "<{scheme}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{core}ConceptScheme> {g}\n<{scheme}> <http://purl.org/dc/terms/title> \"Status\" {g}\n<{open}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{core}Concept> {g}\n<{open}> <{core}inScheme> <{scheme}> {g}\n<{open}> <{core}prefLabel> \"Open\"@en {g}\n\
        <{value}> <{ns}field> <{0}> {g}\n<{value}> <{ns}value> \"open\" {g}\n<{value}> <{ns}denotes> <{open}> {g}\n<{0}> <{ns}usesCodeList> <{scheme}> {g}\n",
        column("t1", "status")
    );
    let by_hand = invariant_core::vocab::nn("https://example.test/graph/mappings/by-hand");
    let points = invariant_semantic::mapping::reference_quads(&column("t3", "code"), &column("t1", "id"), false, &by_hand);
    app.import_rdf([invariant_semantic::store::parse_nquads(&quads).unwrap(), points].concat(), "human:test", "By hand").unwrap();
    statements(&log);
    let page = app.entity_page(open, Sees::All).unwrap();
    assert!(page.held.len() == 1 && page.held[0].paid && page.beyond.len() == 1 && page.beyond[0].paid, "{:?} {:?}", page.held, page.beyond);
    for h in page.held.iter().chain(&page.beyond) {
        assert_eq!(app.entity_count(&app.engine, Sees::All, open, &h.id, false).await.unwrap(), Counted::Paid);
    }
    assert_eq!(statements(&log), Vec::<String>::new());
    assert_eq!(app.entity_count(&app.engine, Sees::All, open, &page.held[0].id, true).await.unwrap(), Counted::Rows { rows: 7_000_000 });
    let asked = statements(&log);
    assert!(asked.len() == 1 && asked[0].contains("COUNT(*)") && asked[0].contains("status"), "{asked:?}");
}

/// Ten people look at one dashboard. The warehouse works once.
#[tokio::test(flavor = "multi_thread")]
async fn the_same_question_is_answered_once() {
    use futures::StreamExt;
    use invariant_engine::names::Sees;
    let (host, log) = databricks(4).await;
    let app = connected(None, config("databricks", &host, "")).await;
    statements(&log);
    let none = Params::new();
    let sql = "SELECT SUM(id) AS total FROM dwh.s.t1 WHERE status = 'open'";
    let ask = async |sees: Sees, sql: &str| app.engine_for(sees).reusing().sql(sql, &none, 100, false).await.unwrap();
    // All at the same time.
    let all = futures::future::join_all((0..10).map(|_| ask(Sees::All, sql))).await;
    assert_eq!(statements(&log).len(), 1);
    assert!(all.iter().all(|r| r.rows == all[0].rows) && all.iter().filter(|r| r.read_at.is_none()).count() == 1);
    // It says that it is not new, and how old it is.
    let r = ask(Sees::All, sql).await;
    assert!(r.read_at.is_some() && r.source_calls.len() == 1 && r.source_calls[0].read_at == r.read_at);
    assert_eq!(statements(&log), Vec::<String>::new());
    // Somebody who may read less, other values and other limits are other questions.
    ask(Sees::Open, sql).await;
    ask(Sees::Open, sql).await;
    assert_eq!(statements(&log).len(), 1);
    app.engine.reusing().sql(sql, &none, 1, false).await.unwrap();
    ask(Sees::All, &sql.replace("open", "paid")).await;
    assert_eq!(statements(&log).len(), 2);
    // Whoever wants it new gets it new, and the next one has that.
    assert!(app.engine.renewing().sql(sql, &none, 100, false).await.unwrap().read_at.is_none());
    assert_eq!(statements(&log).len(), 1);
    ask(Sees::All, sql).await;
    // What is by chance is never kept, and nobody else is told about it.
    for _ in 0..2 {
        ask(Sees::All, "SELECT id, random() AS r FROM dwh.s.t1").await;
    }
    for _ in 0..2 {
        app.engine.sql(sql, &none, 100, false).await.unwrap();
    }
    assert_eq!(statements(&log).len(), 4);
    // Power BI reads rows as they come.
    let read = async || app.engine.reusing().sql_stream("SELECT id FROM dwh.s.t1", &none).await.unwrap().map(|b| b.unwrap().num_rows()).fold(0, |a, b| async move { a + b }).await;
    assert_eq!((read().await, read().await, statements(&log).len()), (3, 3, 1));
    // Nobody read this to the end, so it is not an answer.
    drop(app.engine.reusing().sql_stream("SELECT id FROM dwh.s.t2", &none).await.unwrap().next().await);
    statements(&log);
    let all = app.engine.reusing().sql_stream("SELECT id FROM dwh.s.t2", &none).await.unwrap().map(|b| b.unwrap().num_rows()).fold(0, |a, b| async move { a + b }).await;
    assert_eq!((all, statements(&log).len()), (1_200_000, 1));
    // From SPARQL too, where an old answer in a new one stays old.
    let sparql = format!("SELECT ?total WHERE {{ SQL_TABLE(\"{sql}\") }}");
    statements(&log);
    let first = app.engine.reusing().sparql_answer(&sparql, &none).await.unwrap();
    assert!(first.source_calls[0].read_at.is_none());
    let old = app.engine.reusing().sparql_answer(&sparql, &none).await.unwrap().source_calls[0].read_at;
    let within = ask(Sees::All, &format!("SELECT * FROM SPARQL_TABLE('{}')", sparql.replace('\'', "''"))).await;
    assert!(old.is_some() && within.read_at == old, "{old:?} {:?}", within.read_at);
    assert_eq!(statements(&log).len(), 1);
    // A source that was connected again, or whose answers are not to be kept, is asked.
    let mut cfg = config("databricks", &host, "");
    cfg.settings.insert("cache_seconds".into(), "0".into());
    cfg.selected_tables = app.source_status()[0].config.selected_tables.clone();
    assert!(app.upsert_source(cfg.clone(), None).await.unwrap().connected);
    statements(&log);
    for _ in 0..2 {
        ask(Sees::All, sql).await;
    }
    assert_eq!(statements(&log).len(), 2);
    cfg.settings.insert("cache_seconds".into(), "soon".into());
    assert!(app.upsert_source(cfg, None).await.unwrap_err().to_string().contains("whole number of seconds"));
}

/// A source that keeps earlier states is asked for them, and nobody pulls a warehouse over here.
#[tokio::test(flavor = "multi_thread")]
async fn earlier_states_come_from_the_source_and_never_too_many_rows() {
    let (host, log) = databricks(4).await;
    let app = connected(None, config("databricks", &host, "")).await;
    statements(&log);
    ask(&app, "SELECT id FROM dwh.s.t1 VERSION AS OF 12").await.unwrap();
    ask(&app, "SELECT SUM(t.id) FROM T1 FOR TIMESTAMP AS OF '2026-12-01 08:00+02:00' AS t WHERE t.status = 'open'").await.unwrap();
    let asked = statements(&log);
    assert!(asked[0].ends_with("FROM `main`.`s`.`t1` VERSION AS OF 12 LIMIT 3"), "{asked:?}");
    assert!(asked[1].contains("SUM(`id`)") && asked[1].contains("`t1` TIMESTAMP AS OF '2026-12-01T06:00:00.000000Z' WHERE"), "{asked:?}");
    assert!(ask(&app, "SELECT region FROM dwh.s.revenue VERSION AS OF 1").await.unwrap_err().to_string().contains("metric view"));

    // 1.2 million rows are too many for a question here, and none for a download.
    let mut cfg = config("databricks", &host, "");
    cfg.settings.insert("most_rows".into(), "1000000".into());
    cfg.selected_tables = app.source_status()[0].config.selected_tables.clone();
    app.upsert_source(cfg, None).await.unwrap();
    statements(&log);
    let many = "SELECT COUNT(DISTINCT id % 7) FROM dwh.s.t2";
    let e = app.engine.reusing().sql(many, &Params::new(), 10, false).await.unwrap_err().to_string();
    assert!(e.contains("more than 1000000 rows") && e.contains("limit at the source"), "{e}");
    assert!(statements(&log)[0].ends_with(" LIMIT 1000001"));
    assert_eq!(ask(&app, many).await.unwrap().rows, vec![vec![json!(1)]]);
    assert!(app.engine.reusing().sql("SELECT COUNT(*) FROM dwh.s.t2", &Params::new(), 10, false).await.unwrap().rows == vec![vec![json!(7_000_000)]]);

    let (host, log) = snowflake().await;
    let app = connected(None, config("snowflake", &host, "")).await;
    statements(&log);
    ask(&app, "SELECT id FROM dwh.s.t1 TIMESTAMP AS OF '2026-12-01'").await.unwrap();
    assert_eq!(statements(&log), ["SELECT \"ID\" AS \"ID\" FROM \"D\".\"S\".\"T1\" AT(TIMESTAMP => '2026-12-01 00:00:00.000000 +00:00'::TIMESTAMP_TZ) LIMIT 3"]);
    assert!(ask(&app, "SELECT id FROM dwh.s.t1 VERSION AS OF 3").await.unwrap_err().to_string().contains("Ask for a time"));
}
