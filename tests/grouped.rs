//! Adding up at the source must give what adding up here gives. The source is a stand-in for
//! Databricks that really answers the statements it gets, and a PostgreSQL server where
//! INVARIANT_TEST_PG_OWNER names one. The judge has the same rows and reads all of them.

use datafusion::arrow::array::{Array, ArrayRef, Date32Array, Float64Array, Int32Array, Int64Array, StringArray, TimestampMicrosecondArray};
use datafusion::arrow::compute::cast;
use datafusion::arrow::datatypes::DataType;
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::arrow::util::display::array_value_to_string;
use datafusion::logical_expr::{ColumnarValue, Volatility, create_udf};
use datafusion::prelude::{SessionConfig, SessionContext};
use invariant_engine::app::App;
use invariant_query::hybrid::QueryResult;
use invariant_query::sources::{SourceConfig, SourceSecrets};
use invariant_query::uploads::UploadRequest;
use invariant_semantic::metrics::MetricSpec;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const SALES: usize = 4000;

/// Sales with gaps, customers that are missing, there twice or without a number, and products.
fn tables() -> Vec<(&'static str, RecordBatch)> {
    let mut seed = 7u64;
    let mut next = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let mut some = |n: u64, gaps: u64| -> Vec<Option<u64>> {
        (0..SALES)
            .map(|_| {
                let x = next(n);
                (next(100) >= gaps).then_some(x)
            })
            .collect()
    };
    let ints = |v: Vec<Option<u64>>| Arc::new(Int64Array::from_iter(v.into_iter().map(|x| x.map(|x| x as i64 - 3)))) as ArrayRef;
    let words = |v: Vec<Option<u64>>, w: &[&str]| Arc::new(StringArray::from_iter(v.into_iter().map(|x| x.map(|x| w[x as usize].to_string())))) as ArrayRef;
    let text = |v: &[Option<&str>]| Arc::new(StringArray::from(v.to_vec())) as ArrayRef;
    let sales = RecordBatch::try_from_iter_with_nullable(vec![
        ("id", Arc::new(Int64Array::from_iter_values(0..SALES as i64)) as ArrayRef, true),
        ("customer", ints(some(40, 5)), true),
        ("product", words(some(4, 5), &["a", "A", "b ", "ü"]), true),
        ("status", words(some(3, 10), &["open", "paid", "it's"]), true),
        ("price", Arc::new(Float64Array::from_iter(some(4000, 10).into_iter().map(|x| x.map(|x| x as f64 / 8.0)))), true),
        ("pieces", ints(some(20, 10)), true),
        ("day", Arc::new(Date32Array::from_iter(some(900, 5).into_iter().map(|x| x.map(|x| 20_000 + x as i32)))), true),
        ("moment", Arc::new(TimestampMicrosecondArray::from_iter(some(900 * 86_400, 5).into_iter().map(|x| x.map(|x| (x as i64 - 300 * 86_400) * 1_000_000 + 250_000))).with_timezone("UTC")), true),
    ])
    .unwrap();
    let customers = RecordBatch::try_from_iter_with_nullable(vec![
        ("nr", Arc::new(Int64Array::from_iter((0..30).map(Some).chain([Some(3), Some(4), None, Some(99)]))) as ArrayRef, true),
        ("region", Arc::new(StringArray::from_iter((0..34).map(|i| (i % 7 != 5).then(|| ["north", "south", "west"][i % 3])))), true),
        ("score", Arc::new(Int64Array::from_iter((0..34).map(|i| (i % 5 != 2).then_some(i * 3)))), true),
    ])
    .unwrap();
    let products = RecordBatch::try_from_iter_with_nullable(vec![
        ("code", text(&[Some("a"), Some("A"), Some("ü"), Some("z"), None]), true),
        ("kind", text(&[Some("small"), Some("large"), Some("large"), Some("none"), Some("lost")]), true),
    ])
    .unwrap();
    vec![("sales", sales), ("customers", customers), ("products", products)]
}

/// The question, and whether the source can take the work over: then hardly a row comes here.
const QUESTIONS: &[(&str, bool)] = &[
    ("SELECT SUM(price * pieces), AVG(price * pieces), COUNT(*) FROM sales", true),
    ("SELECT status, SUM(price * (1 - 0.19) * pieces) AS net, SUM(pieces * 2 + 1) FROM sales WHERE pieces > 3 GROUP BY status", true),
    ("SELECT status, COUNT(DISTINCT customer), COUNT(DISTINCT product), SUM(pieces) FROM sales GROUP BY status", true),
    ("SELECT COUNT(DISTINCT product) FROM sales WHERE status = 'it''s'", true),
    (
        "SELECT COUNT(*) FILTER (WHERE status = 'paid'), SUM(price) FILTER (WHERE status = 'open' AND pieces > 5), AVG(pieces) FILTER (WHERE status IS NULL), MAX(day) FILTER (WHERE status = 'none') FROM sales",
        true,
    ),
    (
        "SELECT product, SUM(CASE WHEN status = 'paid' THEN price ELSE 0 END) AS paid, SUM(CASE WHEN status = 'open' THEN pieces END), SUM(COALESCE(price, 0)) FROM sales WHERE status <> 'x' GROUP BY product",
        true,
    ),
    ("SELECT date_trunc('month', day) AS m, SUM(price) FROM sales GROUP BY 1", true),
    ("SELECT date_trunc('week', day), date_trunc('quarter', day), COUNT(*) FROM sales GROUP BY 1, 2", true),
    ("SELECT EXTRACT(year FROM day) AS y, EXTRACT(month FROM moment) AS m, COUNT(*) FROM sales GROUP BY 1, 2", true),
    ("SELECT date_trunc('month', moment), CAST(day AS DATE), MIN(price) FROM sales WHERE pieces = 7 GROUP BY 1, 2", true),
    ("SELECT x.m, x.r FROM (SELECT status AS m, SUM(turnover) AS r, COUNT(*) AS n FROM (SELECT status, price * pieces AS turnover FROM sales) GROUP BY status) x WHERE x.n > 1", true),
    // Not the same everywhere, so these are worked out here.
    ("SELECT SUM(price / pieces), SUM(pieces % 3) FROM sales WHERE pieces > 0", false),
    ("SELECT upper(status), COUNT(*) FROM sales GROUP BY 1", false),
    // Joined with something else.
    ("SELECT c.region, SUM(s.price * s.pieces), COUNT(*), COUNT(s.price), AVG(s.price), MIN(s.pieces), MAX(s.day) FROM sales s JOIN customers c ON s.customer = c.nr GROUP BY c.region", true),
    ("SELECT c.region, s.status, COUNT(DISTINCT s.product), AVG(s.pieces) FROM customers c JOIN sales s ON s.customer = c.nr WHERE s.price > 100 GROUP BY c.region, s.status", true),
    ("SELECT c.region, SUM(s.price), COUNT(*), MAX(c.score), COUNT(DISTINCT c.nr) FROM sales s LEFT JOIN customers c ON s.customer = c.nr GROUP BY c.region", true),
    ("SELECT COUNT(*), SUM(s.pieces) FROM sales s JOIN customers c ON s.customer = c.nr WHERE c.region = 'nowhere'", true),
    ("SELECT upper(c.region) AS r, date_trunc('year', s.day) AS y, SUM(s.price) FILTER (WHERE s.status = 'paid') FROM sales s JOIN customers c ON s.customer = c.nr GROUP BY 1, 2", true),
    ("SELECT c.region, p.kind, SUM(s.price), COUNT(*) FROM sales s JOIN customers c ON s.customer = c.nr JOIN products p ON p.code = s.product GROUP BY c.region, p.kind", true),
    ("SELECT c.region, COUNT(DISTINCT s.product) FILTER (WHERE s.status = 'paid' AND s.pieces > 15), COUNT(*) FROM sales s JOIN customers c ON s.customer = c.nr GROUP BY c.region", true),
    ("SELECT status, SUM(price) FROM sales WHERE customer IN (SELECT nr FROM customers WHERE region = 'west') GROUP BY status", true),
    ("SELECT status, COUNT(*) FROM sales WHERE NOT EXISTS (SELECT 1 FROM customers WHERE nr = customer) GROUP BY status", true),
    ("SELECT status, COUNT(*) FROM sales WHERE customer NOT IN (SELECT nr FROM customers WHERE nr IS NOT NULL) GROUP BY status", true),
    ("SELECT a.status, COUNT(*), SUM(b.pieces) FROM sales a JOIN sales b ON a.customer = b.customer WHERE a.id < 50 GROUP BY a.status", true),
    // Sums of the other side depend on how many partners a row has.
    ("SELECT c.region, SUM(c.score), SUM(s.price) FROM sales s JOIN customers c ON s.customer = c.nr GROUP BY c.region", false),
    ("SELECT c.region, SUM(s.price) FROM customers c LEFT JOIN sales s ON s.customer = c.nr GROUP BY c.region", false),
    ("SELECT c.region, SUM(s.price * c.score) FROM sales s JOIN customers c ON s.customer = c.nr GROUP BY c.region", false),
    ("SELECT c.region, COUNT(*) FROM sales s JOIN customers c ON s.customer = c.nr AND s.pieces > c.score GROUP BY c.region", false),
    ("SELECT c.region, s.status, SUM(s.price) FROM sales s JOIN customers c ON s.customer = c.nr GROUP BY ROLLUP (c.region, s.status)", false),
];

/// Rows as text, in an order of their own. Sums of fractions depend on their order in the last places.
fn shown(rows: impl IntoIterator<Item = Vec<Option<String>>>) -> Vec<String> {
    let mut all: Vec<String> = rows
        .into_iter()
        .map(|r| {
            r.into_iter()
                .map(|v| match v {
                    Some(v) => v.parse::<f64>().map_or(v.trim_end_matches('Z').to_string(), |x| format!("{x:.6e}")),
                    None => "-".into(),
                })
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .collect();
    all.sort();
    all
}

async fn judged(judge: &SessionContext, sql: &str) -> Vec<String> {
    let parts = judge.sql(sql).await.unwrap_or_else(|e| panic!("{e}\n{sql}")).collect().await.unwrap();
    shown(parts.iter().flat_map(|b| (0..b.num_rows()).map(|r| b.columns().iter().map(|c| (!c.is_null(r)).then(|| array_value_to_string(c, r).unwrap())).collect()).collect::<Vec<_>>()))
}

fn answered(r: &QueryResult) -> Vec<String> {
    shown(r.rows.iter().map(|r| {
        r.iter()
            .map(|v| match v {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                v => Some(v.to_string()),
            })
            .collect()
    }))
}

/// Asks everything, and says how many rows of the sales came here.
async fn the_same(app: &App, source: &str) {
    let judge = SessionContext::new();
    for (name, rows) in tables() {
        judge.register_batch(name, rows).unwrap();
    }
    let mut wrong = vec![];
    for (sql, there) in QUESTIONS {
        let r = app.engine.sql(sql, &Default::default(), 10_000, false).await.unwrap_or_else(|e| panic!("{e:#}\n{sql}"));
        let calls: Vec<_> = r.source_calls.iter().filter(|c| c.source == source).collect();
        let came: usize = calls.iter().map(|c| c.rows).max().unwrap_or(0);
        let said = calls.iter().map(|c| format!("{} {:?} -> {}", c.statement, c.params, c.rows)).collect::<Vec<_>>().join("\n   ");
        let grouped = calls.iter().any(|c| c.statement.contains("SUM(") || c.statement.contains("COUNT(") || c.statement.contains("GROUP BY"));
        // Without a customer nobody has to be asked.
        if (grouped != *there && !calls.is_empty()) || (*there && came > SALES / 4) {
            wrong.push(format!("{sql}\n   {said}"));
        }
        let (is, should) = (answered(&r), judged(&judge, sql).await);
        if is != should {
            wrong.push(format!("OTHER ANSWER {sql}\n   {said}\n   {:?}\n   {:?}", &is[..is.len().min(8)], &should[..should.len().min(8)]));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// The smaller tables come from files.
async fn with_files(app: &Arc<App>) {
    let files: SourceConfig = serde_json::from_value(json!({"id": "files", "kind": "csv", "title": "Files", "domain": "sales", "selected_tables": []})).unwrap();
    app.upsert_source(files, None).await.unwrap();
    for (name, rows) in tables().into_iter().skip(1) {
        let mut csv = vec![];
        datafusion::arrow::csv::Writer::new(&mut csv).write(&rows).unwrap();
        assert!(app.upload_csv("files", csv, UploadRequest { name: &format!("{name}.csv"), who: "test", ..Default::default() }).await.unwrap().applied);
    }
}

/// Answers the statements of the SQL API with DataFusion, which reads this much of Databricks.
async fn warehouse() -> (String, Arc<Mutex<Vec<String>>>) {
    let mut cfg = SessionConfig::new();
    cfg.options_mut().sql_parser.dialect = datafusion::common::config::Dialect::Databricks;
    let ctx = SessionContext::new_with_config(cfg);
    let columns = |a: &[ColumnarValue]| ColumnarValue::values_to_arrays(a);
    ctx.register_udf(create_udf(
        "unix_seconds",
        vec![DataType::Timestamp(datafusion::arrow::datatypes::TimeUnit::Microsecond, Some("UTC".into()))],
        DataType::Float64,
        Volatility::Immutable,
        Arc::new(move |a| {
            // A fraction, since there a quotient of whole numbers is one.
            let a = cast(&columns(a)?[0], &DataType::Int64)?;
            Ok(ColumnarValue::Array(Arc::new(a.as_any().downcast_ref::<Int64Array>().unwrap().iter().map(|x| x.map(|x| x.div_euclid(1_000_000) as f64)).collect::<Float64Array>())))
        }),
    ));
    ctx.register_udf(create_udf(
        "date_from_unix_date",
        vec![DataType::Int32],
        DataType::Date32,
        Volatility::Immutable,
        Arc::new(move |a| {
            let a = columns(a)?[0].clone();
            Ok(ColumnarValue::Array(Arc::new(a.as_any().downcast_ref::<Int32Array>().unwrap().iter().collect::<Date32Array>())))
        }),
    ));
    let mut known = vec![];
    for (name, rows) in tables() {
        let columns: Vec<Value> = rows
            .schema()
            .fields()
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let kind = match f.data_type() {
                    DataType::Int64 => "bigint",
                    DataType::Float64 => "double",
                    DataType::Date32 => "date",
                    DataType::Timestamp(..) => "timestamp",
                    _ => "string",
                };
                json!({"name": f.name(), "type_text": kind, "type_name": kind.to_uppercase(), "position": i})
            })
            .collect();
        if name == "sales" {
            known.push(json!({"name": name, "table_type": "MANAGED", "table_id": name, "columns": columns}));
        }
        ctx.register_batch(name, rows).unwrap();
    }
    let log = Arc::new(Mutex::new(vec![]));
    let seen = log.clone();
    let app = axum::Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
        let (ctx, seen, known) = (ctx.clone(), seen.clone(), json!({"tables": known}));
        async move {
            let path = uri.path().to_string();
            if path.ends_with("/catalogs") {
                return axum::Json(json!({"catalogs": [{"name": "main"}]}));
            }
            if path.ends_with("/schemas") {
                return axum::Json(json!({"schemas": [{"name": "s"}]}));
            }
            if path.ends_with("/tables") {
                return axum::Json(known);
            }
            let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
            let mut sql = asked["statement"].as_str().unwrap_or_default().replace("`main`.`s`.", "");
            seen.lock().unwrap().push(sql.clone());
            for p in asked["parameters"].as_array().into_iter().flatten().rev() {
                let v = p["value"].as_str().unwrap_or_default().replace('\'', "''");
                let v = if p["type"] == "STRING" { format!("'{v}'") } else { format!("CAST('{v}' AS {})", p["type"].as_str().unwrap()) };
                sql = sql.replace(&format!(":{}", p["name"].as_str().unwrap()), &v);
            }
            let done = async { ctx.sql(&sql).await?.collect().await }.await;
            axum::Json(match done {
                Err(e) => json!({"statement_id": "1", "status": {"state": "FAILED", "error": {"error_code": "BAD_REQUEST", "message": format!("{e}: {sql}")}}}),
                Ok(parts) => {
                    let rows: Vec<Vec<Option<String>>> = parts
                        .iter()
                        .flat_map(|b| (0..b.num_rows()).map(|r| b.columns().iter().map(|c| (!c.is_null(r)).then(|| array_value_to_string(c, r).unwrap())).collect::<Vec<_>>()).collect::<Vec<_>>())
                        .collect();
                    json!({"statement_id": "1", "status": {"state": "SUCCEEDED"}, "manifest": {"schema": {"columns": []}}, "result": {"data_array": rows}})
                }
            })
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (at, log)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_warehouse_adds_up_as_it_is_done_here() {
    let (host, log) = warehouse().await;
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    let config = serde_json::from_value(json!({"id": "dwh", "kind": "databricks", "title": "dwh", "domain": "sales", "settings": {"host": host, "warehouse_id": "w"}})).unwrap();
    let st = app.upsert_source(config, Some(SourceSecrets { values: [("token".to_string(), "test".to_string())].into() })).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
    with_files(&app).await;
    the_same(&app, "dwh").await;

    // The rule of a metric is added up there as well, also by the columns of a file, and for an earlier state.
    let metric = MetricSpec {
        title: "Net revenue".into(),
        definition: "What was paid, without tax.".into(),
        domain: "sales".into(),
        sql: "SELECT SUM(price * pieces * 0.81) / COUNT(DISTINCT customer) FROM dwh.s.sales WHERE status = 'paid'".into(),
        ..Default::default()
    };
    let p = app.propose_metric(metric, "human:test").await.unwrap();
    crate::metrics::publish(&app, &p.id).await;
    let judge = SessionContext::new();
    for (name, rows) in tables() {
        judge.register_batch(name, rows).unwrap();
    }
    let r = app.engine.sql("SELECT p.kind, METRIC(net_revenue) FROM sales s JOIN products p ON p.code = s.product GROUP BY p.kind", &Default::default(), 100, false).await.unwrap();
    let sent = &r.source_calls.iter().find(|c| c.source == "dwh").unwrap();
    assert!(sent.statement.contains("SUM(CASE WHEN") && sent.statement.contains("GROUP BY") && sent.rows <= 5 * 41, "{} {}", sent.statement, sent.rows);
    assert_eq!(answered(&r), judged(&judge, "SELECT p.kind, SUM(s.price * s.pieces * 0.81) FILTER (WHERE s.status = 'paid') / COUNT(DISTINCT s.customer) FILTER (WHERE s.status = 'paid') FROM sales s JOIN products p ON p.code = s.product GROUP BY p.kind").await);

    // Of the customers that are asked for, only the sales are added up.
    log.lock().unwrap().clear();
    app.engine.sql("SELECT c.nr, SUM(s.price) FROM customers c JOIN sales s ON s.customer = c.nr WHERE c.nr IN (7, 8) GROUP BY c.nr", &Default::default(), 10, false).await.unwrap();
    let asked = log.lock().unwrap().join("\n");
    assert!(asked.contains("SUM(`price`)") && asked.contains("WHERE") && asked.split("WHERE").nth(1).unwrap().contains("`customer`") && asked.ends_with("GROUP BY `customer`"), "{asked}");
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_adds_up_as_it_is_done_here() {
    let Some(url) = std::env::var("INVARIANT_TEST_PG_OWNER").ok().filter(|s| !s.is_empty()) else {
        eprintln!("INVARIANT_TEST_PG_OWNER not set: skipping");
        return;
    };
    let (db, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(connection);
    let schema = format!("grouped_{}", std::process::id());
    let mut sql =
        format!("CREATE SCHEMA {schema}; CREATE TABLE {schema}.sales (id bigint, customer bigint, product text, status text, price numeric(12,3), pieces int, day date, moment timestamptz);");
    let sales = &tables()[0].1;
    for r in 0..sales.num_rows() {
        let row: Vec<String> = sales.columns().iter().map(|c| if c.is_null(r) { "NULL".into() } else { format!("'{}'", array_value_to_string(c, r).unwrap().replace('\'', "''")) }).collect();
        sql += &format!("INSERT INTO {schema}.sales VALUES ({});", row.join(","));
    }
    db.batch_execute(&sql).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    let config = serde_json::from_value(json!({"id": "pg", "kind": "postgres", "title": "pg", "domain": "sales", "settings": {"url": url}, "schemas": [schema]})).unwrap();
    let st = app.upsert_source(config, None).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
    with_files(&app).await;
    let done = tokio::spawn({
        let app = app.clone();
        async move { the_same(&app, "pg").await }
    })
    .await;
    db.batch_execute(&format!("DROP SCHEMA {schema} CASCADE")).await.unwrap();
    done.unwrap();
}
