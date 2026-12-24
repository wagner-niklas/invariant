//! Snowflake as a source. The account here is a stand-in that speaks the SQL API as
//! Snowflake documents it: it records what it is asked and gives fixed answers, some late,
//! some in several packed parts.

use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_engine::app::App;
use invariant_query::hybrid::Params;
use invariant_query::sources::{SourceConfig, SourceSecrets};
use serde_json::{Value, json};
use std::io::Write;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Clone, Debug)]
struct Request {
    line: String,
    head: String,
    body: Value,
}
type Log = Arc<Mutex<Vec<Request>>>;

struct Reply {
    status: u16,
    body: Value,
    zipped: bool,
}

fn table(columns: &[&str], rows: Value) -> Value {
    let kinds: Vec<Value> = columns.iter().map(|c| json!({"name": c, "type": "text"})).collect();
    json!({"code": "090001", "statementHandle": "h", "resultSetMetaData": {"rowType": kinds, "partitionInfo": [{"rowCount": 1}]}, "data": rows})
}

fn answer(sql: &str) -> Value {
    let key = ["created_on", "database_name", "schema_name", "table_name", "column_name", "key_sequence", "constraint_name"];
    match () {
        _ if sql.contains("INFORMATION_SCHEMA.TABLES") => table(
            &["TABLE_SCHEMA", "TABLE_NAME", "TABLE_TYPE", "ROW_COUNT", "COMMENT", "CLUSTERING_KEY"],
            json!([["SALES", "ORDERS", "BASE TABLE", "12000", "All orders", "LINEAR(DAY)"], ["SALES", "COUNTRY", "BASE TABLE", "3", null, null], ["SALES", "GERMAN", "VIEW", null, "", null]]),
        ),
        _ if sql.contains("INFORMATION_SCHEMA.COLUMNS") => {
            let c = |t: &str, i: usize, name: &str, kind: &str, precision: Value, scale: Value, fraction: Value, collation: Value| {
                json!(["SALES", t, name, i.to_string(), if i == 1 { "NO" } else { "YES" }, kind, null, precision, scale, fraction, collation, null])
            };
            let n = Value::Null;
            table(
                &[
                    "TABLE_SCHEMA",
                    "TABLE_NAME",
                    "COLUMN_NAME",
                    "ORDINAL_POSITION",
                    "IS_NULLABLE",
                    "DATA_TYPE",
                    "CHARACTER_MAXIMUM_LENGTH",
                    "NUMERIC_PRECISION",
                    "NUMERIC_SCALE",
                    "DATETIME_PRECISION",
                    "COLLATION_NAME",
                    "COMMENT",
                ],
                json!([
                    c("COUNTRY", 1, "CODE", "TEXT", n.clone(), n.clone(), n.clone(), n.clone()),
                    c("ORDERS", 1, "ID", "NUMBER", json!("38"), json!("0"), n.clone(), n.clone()),
                    c("ORDERS", 2, "COUNTRY", "TEXT", n.clone(), n.clone(), n.clone(), n.clone()),
                    c("ORDERS", 3, "AMOUNT", "NUMBER", json!("10"), json!("2"), n.clone(), n.clone()),
                    c("ORDERS", 4, "PAID", "BOOLEAN", n.clone(), n.clone(), n.clone(), n.clone()),
                    c("ORDERS", 5, "DAY", "DATE", n.clone(), n.clone(), n.clone(), n.clone()),
                    c("ORDERS", 6, "AT", "TIMESTAMP_NTZ", n.clone(), n.clone(), json!("9"), n.clone()),
                    c("ORDERS", 7, "MOMENT", "TIMESTAMP_TZ", n.clone(), n.clone(), json!("3"), n.clone()),
                    c("ORDERS", 8, "DOC", "VARIANT", n.clone(), n.clone(), n.clone(), n.clone()),
                    c("ORDERS", 9, "lazy", "TEXT", n.clone(), n.clone(), n.clone(), json!("en-ci")),
                    c("GERMAN", 1, "ID", "NUMBER", json!("38"), json!("0"), n.clone(), n)
                ]),
            )
        }
        _ if sql.starts_with("SHOW PRIMARY KEYS") => table(&key, json!([["", "SHOP", "SALES", "ORDERS", "ID", "1", "PK_O"], ["", "SHOP", "SALES", "COUNTRY", "CODE", "1", "PK_C"]])),
        _ if sql.starts_with("SHOW UNIQUE KEYS") => table(&key, json!([])),
        _ if sql.starts_with("SHOW IMPORTED KEYS") => table(
            &["pk_database_name", "pk_schema_name", "pk_table_name", "pk_column_name", "fk_database_name", "fk_schema_name", "fk_table_name", "fk_column_name", "key_sequence", "fk_name"],
            json!([["SHOP", "SALES", "COUNTRY", "CODE", "SHOP", "SALES", "ORDERS", "COUNTRY", "1", "FK_C"]]),
        ),
        _ if sql.contains("INFORMATION_SCHEMA.VIEWS") => {
            table(&["TABLE_SCHEMA", "TABLE_NAME", "VIEW_DEFINITION"], json!([["SALES", "GERMAN", "create view german as select id from orders o join shop.sales.country c on c.code = o.country"]]))
        }
        _ if sql.starts_with("SELECT CURRENT_ROLE") => table(&["ROLE"], json!([["READER"]])),
        _ if sql.starts_with("SHOW GRANTS") => table(
            &["created_on", "privilege", "granted_on", "name"],
            json!([["", "SELECT", "TABLE", "SHOP.SALES.ORDERS"], ["", "INSERT", "TABLE", "SHOP.SALES.COUNTRY"], ["", "USAGE", "ROLE", "OTHER"]]),
        ),
        _ if sql.contains("COUNT(*) AS N") => table(&["V", "N"], json!([["DE", "3"], ["FR", "2"], ["PL", "1"]])),
        _ if sql.contains("\"MOMENT\" AS") => table(
            &["AMOUNT", "PAID", "DAY", "AT", "MOMENT", "DOC"],
            json!([["10.50", "true", "20454", "1767261600.123456789", "1767261600.500000000 1500", "{\"a\":1}"], [null, null, null, null, null, null]]),
        ),
        _ => table(&["ID"], json!([["1"], ["2"]])),
    }
}

/// The parts of the query for `COUNTRY` alone come late, packed, and in three pieces.
fn reply(r: &Request) -> Reply {
    let ok = |body| Reply { status: 200, body, zipped: false };
    let sql = r.body["statement"].as_str().unwrap_or_default();
    if r.line.contains("/oauth") {
        return ok(json!({"access_token": "from-oauth", "expires_in": 600}));
    }
    if r.line.starts_with("POST") && r.line.contains("/cancel") {
        return ok(json!({}));
    }
    if sql.contains("ACCOUNT_USAGE") || sql.contains("\"COUNTRY\" = 'no'") {
        return Reply { status: 422, body: json!({"code": "002003", "message": "Object does not exist or not authorized."}), zipped: false };
    }
    let parts = json!({"code": "090001", "statementHandle": "late", "resultSetMetaData": {"rowType": [{"name": "CODE"}], "partitionInfo": [{"rowCount": 1}, {"rowCount": 1}, {"rowCount": 1}]}, "data": [["DE"]]});
    match () {
        _ if r.line.contains("partition=1") => Reply { status: 200, body: json!({"data": [["FR"]]}), zipped: true },
        _ if r.line.contains("partition=2") => Reply { status: 200, body: json!({"data": [["PL"]]}), zipped: true },
        _ if r.line.starts_with("GET /api/v2/statements/late") => ok(parts),
        _ if r.line.starts_with("GET") => Reply { status: 202, body: json!({"statementHandle": "never"}), zipped: false },
        _ if sql.contains("\"GERMAN\"") => Reply { status: 202, body: json!({"code": "333334", "statementHandle": "never"}), zipped: false },
        _ if sql.starts_with("SELECT \"CODE\"") => Reply { status: 202, body: json!({"code": "333334", "statementHandle": "late"}), zipped: false },
        _ => ok(answer(sql)),
    }
}

async fn account() -> (String, Log) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let log = Log::default();
    let seen = log.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut got = vec![];
                let request = loop {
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
                        break Request { line: head.lines().next().unwrap().to_string(), head: head.to_string(), body: serde_json::from_str(body).unwrap_or(Value::Null) };
                    }
                };
                let r = reply(&request);
                seen.lock().unwrap().push(request);
                let mut body = r.body.to_string().into_bytes();
                if r.zipped {
                    let mut z = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
                    z.write_all(&body).unwrap();
                    body = z.finish().unwrap();
                }
                let zip = if r.zipped { "content-encoding: gzip\r\n" } else { "" };
                let head = format!("HTTP/1.1 {} X\r\ncontent-type: application/json\r\n{zip}content-length: {}\r\nconnection: close\r\n\r\n", r.status, body.len());
                let _ = s.write_all(&[head.into_bytes(), body].concat()).await;
            });
        }
    });
    (at, log)
}

fn config(host: &str, more: Value) -> SourceConfig {
    let mut settings = json!({"account": host, "database": "shop", "warehouse": "small", "role": "reader"});
    settings.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    serde_json::from_value(json!({"id": "snow", "kind": "snowflake", "title": "Snow", "domain": "sales", "settings": settings})).unwrap()
}

fn secrets(v: &[(&str, &str)]) -> Option<SourceSecrets> {
    Some(SourceSecrets { values: v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() })
}

async fn demo() -> (Arc<App>, Log) {
    let (host, log) = account().await;
    let app = App::open(None, "https://example.test/").unwrap();
    let st = app.upsert_source(config(&host, json!({})), secrets(&[("token", "test")])).await.unwrap();
    assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    (app, log)
}

/// The one statement a query sends, its bindings, and the rows it gives.
async fn sent(app: &App, log: &Log, sql: &str) -> (String, Value, Vec<Vec<Value>>) {
    log.lock().unwrap().clear();
    let r = app.engine.sql(sql, &Params::new(), 100, false).await.unwrap_or_else(|e| panic!("{e:#}\n{sql}"));
    let all = log.lock().unwrap().clone();
    let first = all.iter().find(|r| r.line.starts_with("POST")).unwrap();
    (first.body["statement"].as_str().unwrap().to_string(), first.body["bindings"].clone(), r.rows)
}

#[tokio::test]
async fn snowflake_is_described() {
    let (app, log) = demo().await;
    let first = log.lock().unwrap()[0].clone();
    assert!(first.line.starts_with("POST /api/v2/statements?requestId="), "{}", first.line);
    let head = first.head.to_lowercase();
    assert!(head.contains("authorization: bearer test") && head.contains("x-snowflake-authorization-token-type: programmatic_access_token") && head.contains("user-agent: invariant/"));
    assert_eq!((&first.body["warehouse"], &first.body["role"], &first.body["database"]), (&json!("SMALL"), &json!("READER"), &json!("SHOP")));
    let meta = app.source_meta("snow").unwrap();
    let orders = meta.tables.iter().find(|t| t.table.table == "ORDERS").unwrap();
    assert_eq!((orders.row_estimate, orders.comment.as_deref(), orders.primary_key.as_slice()), (Some(12000), Some("All orders"), &["ID".to_string()][..]));
    assert_eq!((orders.foreign_keys[0].references.table.as_str(), orders.foreign_keys[0].referenced_columns.as_slice()), ("COUNTRY", &["CODE".to_string()][..]));
    let types: Vec<&str> = orders.columns.iter().map(|c| c.data_type.as_str()).collect();
    assert_eq!(types, ["NUMBER(38,0)", "VARCHAR", "NUMBER(10,2)", "BOOLEAN", "DATE", "TIMESTAMP_NTZ(9)", "TIMESTAMP_TZ(3)", "VARIANT", "VARCHAR"]);
    let mut read: Vec<&str> = meta.lineage.iter().map(|e| e.upstream.table.as_str()).collect();
    read.sort();
    assert_eq!(read, ["COUNTRY", "ORDERS"]);
    let source = app.engine.source("snow").unwrap();
    let p = source.permissions().await.unwrap();
    assert!(!p.read_only_enforced && p.warnings.len() == 2 && p.warnings[0].contains("SHOP.SALES.COUNTRY") && p.warnings[1].contains("OTHER"), "{:?}", p.warnings);
    let v = source.distinct_values(&ColumnRef::new(TableRef::new("snow", "SHOP", "SALES", "ORDERS"), "COUNTRY"), 2).await.unwrap();
    assert_eq!((v.values, v.truncated), (vec![("DE".into(), 3), ("FR".into(), 2)], true));
}

#[tokio::test]
async fn snowflake_gets_filters_with_bound_values() {
    let (app, log) = demo().await;
    let from = "snow.\"SALES\".\"ORDERS\"";
    let (sql, bound, rows) = sent(&app, &log, &format!("SELECT \"ID\" FROM {from} WHERE \"COUNTRY\" = 'O''Neil' AND \"AMOUNT\" > 10.5 AND \"DAY\" >= '2026-01-01' LIMIT 2")).await;
    assert_eq!(sql, "SELECT \"ID\" AS \"ID\" FROM \"SHOP\".\"SALES\".\"ORDERS\" WHERE (\"COUNTRY\" = ?) AND (\"AMOUNT\"::FLOAT > ?) AND (\"DAY\" >= CAST(? AS DATE)) LIMIT 2");
    assert_eq!(bound, json!({"1": {"type": "TEXT", "value": "O'Neil"}, "2": {"type": "REAL", "value": "10.5"}, "3": {"type": "TEXT", "value": "2026-01-01"}}));
    assert_eq!(rows, [[json!(1)], [json!(2)]]);
    let (sql, bound, _) =
        sent(&app, &log, &format!("SELECT \"ID\" FROM {from} WHERE \"AT\" = '2026-01-01 10:00:00.123456' AND \"MOMENT\" < '2026-01-01T10:00:00Z' AND \"lazy\" = 'x' AND \"PAID\"")).await;
    assert!(
        sql.ends_with(
            "WHERE (DATE_TRUNC('MICROSECOND', \"AT\") = CAST(? AS TIMESTAMP_NTZ)) AND (\"MOMENT\" < CAST(? AS TIMESTAMP_TZ)) AND (COLLATE(\"lazy\", '') = ?) AND (\"PAID\" = TRUE) LIMIT 101"
        ),
        "{sql}"
    );
    assert_eq!((&bound["1"]["value"], &bound["2"]["value"]), (&json!("2026-01-01 10:00:00.123456"), &json!("2026-01-01 10:00:00.000000 +00:00")));
    let (_, _, rows) = sent(&app, &log, &format!("SELECT \"DAY\", \"AT\", \"MOMENT\", \"PAID\", \"AMOUNT\", \"DOC\" FROM {from}")).await;
    assert_eq!(rows[0], [json!("2026-01-01"), json!("2026-01-01T10:00:00.123456"), json!("2026-01-01T10:00:00.500Z"), json!(true), json!(10.5), json!("{\"a\":1}")]);
    assert!(rows[1].iter().all(Value::is_null));
    let (sql, bound, _) = sent(&app, &log, &format!("SELECT o.\"ID\" FROM (VALUES (1), (7)) AS k(n) JOIN {from} o ON o.\"ID\" = k.n")).await;
    assert!(sql.contains("\"ID\" IN (?, ?)"), "{sql}");
    assert_eq!(bound["1"]["type"], "FIXED");
}

#[tokio::test]
async fn snowflake_answers_late_and_in_parts() {
    let (app, log) = demo().await;
    let (_, _, rows) = sent(&app, &log, "SELECT \"CODE\" FROM snow.\"SALES\".\"COUNTRY\"").await;
    assert_eq!(rows, [[json!("DE")], [json!("FR")], [json!("PL")]]);
    assert!(!log.lock().unwrap().iter().any(|r| r.line.contains("/cancel")));
}

#[tokio::test]
async fn snowflake_statements_nobody_waits_for_are_cancelled() {
    let (app, log) = demo().await;
    let params = Params::new();
    let query = app.engine.sql("SELECT \"ID\" FROM snow.\"SALES\".\"GERMAN\"", &params, 10, false);
    assert!(tokio::time::timeout(std::time::Duration::from_millis(900), query).await.is_err());
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(log.lock().unwrap().iter().any(|r| r.line.starts_with("POST /api/v2/statements/never/cancel")));
}

#[tokio::test]
async fn snowflake_signs_in_with_oauth() {
    let (host, log) = account().await;
    let app = App::open(None, "https://example.test/").unwrap();
    let more = json!({"oauth_token_url": format!("{host}/oauth/token"), "oauth_scope": "session:role:READER"});
    let st = app.upsert_source(config(&host, more), secrets(&[("client_id", "me"), ("client_secret", "test")])).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
    let log = log.lock().unwrap();
    assert_eq!(log.iter().filter(|r| r.line.contains("/oauth")).count(), 1);
    let head = log[1].head.to_lowercase();
    assert!(head.contains("bearer from-oauth") && head.contains("token-type: oauth"));
}

#[tokio::test]
async fn what_is_missing_is_said() {
    for (settings, given, why) in [
        (json!({}), vec![], "needs a private key"),
        (json!({}), vec![("private_key", "nonsense")], "needs the user"),
        (json!({"user": "me"}), vec![("private_key", "nonsense")], "not in PEM form"),
        (json!({"database": ""}), vec![("token", "t")], "database is required"),
        (json!({"account": "a b/c"}), vec![("token", "t")], "organization-account"),
        (json!({}), vec![("client_id", "a"), ("client_secret", "b")], "token URL"),
    ] {
        let app = App::open(None, "https://example.test/").unwrap();
        let st = app.upsert_source(config("org-acc", settings), secrets(&given)).await.unwrap();
        assert!(!st.connected && st.error.as_deref().is_some_and(|e| e.contains(why)), "{why}: {:?}", st.error);
    }
}
