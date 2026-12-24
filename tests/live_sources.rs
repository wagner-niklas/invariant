//! SQLite, MySQL and SQL Server as sources, against real databases. The MySQL part runs when
//! INVARIANT_TEST_MYSQL holds the URL of an empty test server and a user who may create
//! databases and users there, e.g. mysql://root:test@127.0.0.1:53306

use invariant_core::vocab::{ColumnRef, TableRef};
use invariant_engine::app::App;
use invariant_query::hybrid::{Params, QueryResult};
use invariant_query::marks::{Look, Pick, mark};
use invariant_query::sources::{SourceConfig, SourceSecrets};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Instant;

async fn connect(config: Value, secrets: &[(&str, &str)]) -> Arc<App> {
    let app = App::open(None, "https://example.test/").unwrap();
    let config: SourceConfig = serde_json::from_value(config).unwrap();
    let secrets = SourceSecrets { values: secrets.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
    let st = app.upsert_source(config, Some(secrets)).await.unwrap();
    assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    app
}

async fn run(app: &App, sql: &str) -> QueryResult {
    app.engine.sql(sql, &Params::new(), 10_000, false).await.unwrap_or_else(|e| panic!("{e:#}\n{sql}"))
}

/// A condition must keep the same rows when the source checks it as when DataFusion does.
/// The LIMIT inside keeps the condition from being sent.
async fn same_rows(app: &App, table: &str, conditions: &[&str]) {
    for c in conditions {
        let here = run(app, &format!("SELECT id FROM (SELECT * FROM {table} LIMIT 100000) WHERE {c} ORDER BY id")).await;
        let there = run(app, &format!("SELECT id FROM {table} WHERE {c} ORDER BY id")).await;
        assert_eq!(here.rows, there.rows, "{c}\n{}", there.source_calls[0].statement);
    }
}

fn sent(r: &QueryResult) -> &str {
    assert_eq!(r.source_calls.len(), 1);
    &r.source_calls[0].statement
}

const SQLITE: &str = r#"
PRAGMA foreign_keys = OFF;
CREATE TABLE country (code TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE);
INSERT INTO country VALUES ('DE', 'Germany'), ('FR', 'France'), ('de', 'lower'), ('Ä', 'umlaut');
CREATE TABLE orders (
  id INTEGER PRIMARY KEY, country TEXT COLLATE NOCASE REFERENCES Country, amount DECIMAL(10,2) CHECK (amount >= 0), weight REAL, paid BOOLEAN,
  day DATE, at DATETIME, free, note TEXT, raw BLOB, bad_day DATE, "odd ""name" INTEGER, twice INTEGER GENERATED ALWAYS AS (id * 2) VIRTUAL,
  CONSTRAINT note_length CHECK (length(note) < 100));
INSERT INTO orders (id, country, amount, weight, paid, day, at, free, note, raw, bad_day, "odd ""name") VALUES
 (1, 'DE', 10, 1.5, 1, '2026-01-01', '2026-01-01 10:00:00', 1, 'a_b', x'00ff', '2026-01-01', 7),
 (2, 'de', 10.5, 2.0, 0, '2026-02-01', '2026-02-01T11:30:00.250', 'x', 'A_B', NULL, 'soon', NULL),
 (3, 'FR', 0.1, NULL, NULL, NULL, '2026-03-01', 2.5, 'axb', NULL, NULL, 9),
 (4, NULL, NULL, 0.1, 1, '2025-12-31', NULL, NULL, NULL, NULL, NULL, 7),
 (5, 'DE ', 9007199254740993, 3, 0, '2026-01-02', '2026-01-01 10:00', '1', 'Ä', NULL, NULL, NULL);
CREATE VIEW german AS SELECT o.id, c.name FROM orders o JOIN country c ON c.code = o.country WHERE o.country = 'DE';
CREATE VIEW broken AS SELECT * FROM missing;
CREATE TABLE empty (id INTEGER PRIMARY KEY, name VARCHAR(20), since DATE);
CREATE VIRTUAL TABLE words USING fts5(word);
INSERT INTO words VALUES ('hello');
"#;

fn sqlite_file(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("shop.db");
    rusqlite::Connection::open(&path).unwrap().execute_batch(SQLITE).unwrap();
    path
}

async fn sqlite(path: &std::path::Path) -> Arc<App> {
    connect(json!({"id": "shop", "kind": "sqlite", "title": "Shop", "domain": "sales", "settings": {"path": path}}), &[]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_is_described_as_it_is() {
    let tmp = tempfile::tempdir().unwrap();
    let path = sqlite_file(tmp.path());
    let before = std::fs::read(&path).unwrap();
    let app = sqlite(&path).await;
    let meta = app.source_meta("shop").unwrap();
    let names: Vec<&str> = meta.tables.iter().map(|t| t.table.table.as_str()).collect();
    // Neither the view nobody can read nor the inner tables of the full-text index.
    assert_eq!(names, ["country", "empty", "german", "orders", "words"]);
    let table = |n: &str| meta.tables.iter().find(|t| t.table.table == n).unwrap();
    let orders = table("orders");
    assert_eq!((orders.kind.as_str(), orders.row_estimate, orders.primary_key.as_slice()), ("BASE TABLE", Some(5), &["id".to_string()][..]));
    let fk = &orders.foreign_keys[0];
    assert_eq!((fk.columns[0].as_str(), fk.references.table.as_str(), fk.referenced_columns[0].as_str()), ("country", "country", "code"));
    assert!(orders.constraints.iter().any(|c| c.contains("length(note) < 100")) && orders.constraints.iter().any(|c| c.contains("amount >= 0")), "{:?}", orders.constraints);
    assert!(table("country").constraints.iter().any(|c| c.contains("UNIQUE (name)")));
    assert_eq!((table("german").kind.as_str(), table("german").row_estimate), ("VIEW", None));
    let read: Vec<&str> = meta.lineage.iter().filter(|e| e.downstream.table == "german").map(|e| e.upstream.table.as_str()).collect();
    assert_eq!(read, ["orders", "country"]);
    let types = run(&app, "SELECT id, amount, weight, paid, day, at, free, note, raw, bad_day, twice FROM shop.main.orders").await.types;
    assert_eq!(types, ["Int64", "Float64", "Float64", "Boolean", "Date32", "Timestamp(µs)", "Utf8", "Utf8", "Utf8", "Utf8", "Int64"]);
    assert_eq!(run(&app, "SELECT * FROM shop.main.empty").await.types, ["Int64", "Utf8", "Date32"]);

    let source = app.engine.source("shop").unwrap();
    let column = |c: &str| ColumnRef::new(TableRef::new("shop", "shop", "main", "orders"), c);
    let v = source.distinct_values(&column("country"), 10).await.unwrap();
    assert_eq!((v.values.len(), v.truncated, v.distinct_total), (4, false, Some(4)), "{:?}", v.values);
    let p = source.pairs(&column("country"), &column("free"), 100).await.unwrap().unwrap();
    assert!(
        !p.truncated && p.values.iter().map(|(k, n, c)| (k.as_str(), n.as_deref(), *c)).eq([("DE", Some("1"), 1), ("DE ", Some("1"), 1), ("FR", Some("2.5"), 1), ("de", Some("x"), 1)]),
        "{:?}",
        p.values
    );
    assert!(source.pairs(&column("country"), &column("free"), 1).await.unwrap().unwrap().truncated);
    let v = source.distinct_values(&column("free"), 2).await.unwrap();
    assert_eq!((v.values, v.truncated, v.distinct_total), (vec![("1".into(), 2), ("2.5".into(), 1)], true, None));
    assert!(source.permissions().await.unwrap().read_only_enforced);
    assert!(source.ping().await.unwrap().starts_with("SQLite 3."));
    // Reading leaves the file, and its folder, as they were.
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_keeps_the_rows_datafusion_would() {
    let tmp = tempfile::tempdir().unwrap();
    let app = sqlite(&sqlite_file(tmp.path())).await;
    same_rows(
        &app,
        "shop.main.orders",
        &[
            "id = 3",
            "id <> 3",
            "id IN (1, 2, 9)",
            "id NOT IN (1, 2)",
            "id > 2 AND id <= 4",
            "NOT (id = 1 OR country = 'FR')",
            "country = 'DE'",
            "country = 'DE '",
            "country <> 'DE'",
            "country > 'DE'",
            "country IN ('de', 'FR')",
            "country NOT IN ('de')",
            "country IS NULL",
            "country IS NOT NULL",
            "note LIKE 'a%'",
            "note NOT LIKE 'a%'",
            "note LIKE 'a\\_b'",
            "note LIKE 'ä'",
            "note ILIKE 'A%'",
            "amount = 10.5",
            "amount > 10",
            "amount <= 0.1",
            "amount = 9007199254740992",
            "weight = 0.1",
            "weight >= 1.5",
            "paid",
            "NOT paid",
            "paid = false",
            "paid IS NULL",
            "day = '2026-01-01'",
            "day > '2025-12-31'",
            "day <> '2026-01-01'",
            "day IS NULL",
            "at >= '2026-01-01 10:00:00'",
            "at = '2026-02-01 11:30:00.25'",
            "at IS NULL",
            "free = '1'",
            "free > '1'",
            "free IS NULL",
            "raw = '00ff'",
            "bad_day = 'soon'",
            "\"odd \"\"name\" = 7",
            "twice = 4",
            "id + 1 = 3",
            "country = note",
            "id = 1 OR note = 'A_B'",
        ],
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_answers_with_as_little_as_needed() {
    let tmp = tempfile::tempdir().unwrap();
    let path = sqlite_file(tmp.path());
    let app = sqlite(&path).await;
    let r = run(&app, "SELECT day, at, raw FROM shop.main.orders WHERE id = 2").await;
    assert_eq!(
        sent(&r),
        "SELECT \"day\" AS \"day\", \"at\" AS \"at\", CASE typeof(\"raw\") WHEN 'blob' THEN lower(hex(\"raw\")) ELSE CAST(\"raw\" AS TEXT) END AS \"raw\" FROM main.\"orders\" WHERE (\"id\" = ?) LIMIT 10001"
    );
    assert_eq!(r.rows, [[json!("2026-02-01"), json!("2026-02-01T11:30:00.250"), Value::Null]]);
    assert_eq!(r.source_calls[0].params, ["2"]);
    assert!(sent(&run(&app, "SELECT id FROM shop.main.orders LIMIT 2").await).ends_with(" LIMIT 2"));
    let r = run(&app, "SELECT count(*) FROM shop.main.orders").await;
    assert_eq!(r.rows, [[json!(5)]]);
    // The keys of a join are sent along. They come from the other side, here from values.
    let r = run(&app, "SELECT o.id FROM (VALUES ('DE'), ('FR')) AS k(code) JOIN shop.main.orders o ON o.country = k.code ORDER BY 1").await;
    assert_eq!(r.rows, [[json!(1)], [json!(3)]]);
    assert!(r.source_calls[0].join_filter.as_deref().is_some_and(|f| f.contains("IN (?, ?)")), "{:?}", r.source_calls);
    // The best rows are found without waiting for a filter that ends only with the answer.
    let start = Instant::now();
    assert_eq!(run(&app, "SELECT id FROM shop.main.orders ORDER BY id DESC LIMIT 2").await.rows, [[json!(5)], [json!(4)]]);
    assert_eq!(run(&app, "SELECT max(id) FROM shop.main.orders").await.rows, [[json!(5)]]);
    assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());

    // A value that arrives later and has another type is an error, not a silent NULL.
    rusqlite::Connection::open(&path).unwrap().execute("INSERT INTO orders (id, \"odd \"\"name\") VALUES (6, 'text')", []).unwrap();
    let e = app.engine.sql("SELECT \"odd \"\"name\" FROM shop.main.orders", &Params::new(), 10, false).await.unwrap_err();
    assert!(format!("{e:#}").contains("Reconnect the source"), "{e:#}");
    app.connect("shop").await.unwrap();
    assert_eq!(run(&app, "SELECT \"odd \"\"name\" FROM shop.main.orders").await.types, ["Utf8"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_files_that_cannot_be_read_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("no.db"), "this is not a database, but it is long enough to look like one".repeat(20)).unwrap();
    for (path, why) in [("missing.db", "cannot open"), ("no.db", "not a database"), ("", "is not a file")] {
        let app = App::open(None, "https://example.test/").unwrap();
        let path = tmp.path().join(path);
        let config = serde_json::from_value(json!({"id": "x", "kind": "sqlite", "title": "X", "domain": "d", "settings": {"path": path}})).unwrap();
        let st = app.upsert_source(config, None).await.unwrap();
        assert!(!st.connected && st.error.as_deref().is_some_and(|e| e.contains(why)), "{:?}", st.error);
    }
    assert!(!tmp.path().join("missing.db").exists());
}

const MYSQL: &str = r#"
DROP DATABASE IF EXISTS inv_shop; DROP DATABASE IF EXISTS inv_other;
CREATE DATABASE inv_shop CHARACTER SET utf8mb4; CREATE DATABASE inv_other;
CREATE TABLE inv_shop.country (code CHAR(2) PRIMARY KEY, name VARCHAR(50) NOT NULL, UNIQUE KEY by_name (name)) COMMENT 'Countries';
INSERT INTO inv_shop.country VALUES ('DE', 'Germany'), ('FR', 'France'), ('PL', 'Poland');
CREATE TABLE inv_shop.orders (
  id INT PRIMARY KEY, country CHAR(2) COMMENT 'Ship to', tag VARCHAR(20), latin VARCHAR(20) CHARACTER SET latin1, amount DECIMAL(10,2), weight FLOAT, ratio DOUBLE, paid BIT(1), flags BIT(4), small TINYINT(1),
  big BIGINT UNSIGNED, day DATE, at DATETIME(6), stamp TIMESTAMP(3) NULL, span TIME, y YEAR, doc JSON, raw VARBINARY(10), state ENUM('new','done'), opts SET('a','b'), place POINT, `odd ``name` INT,
  twice INT GENERATED ALWAYS AS (id * 2) VIRTUAL, CONSTRAINT amount_ok CHECK (amount >= 0), CONSTRAINT fk_country FOREIGN KEY (country) REFERENCES inv_shop.country (code));
SET SESSION sql_mode = ''; SET SESSION time_zone = '+02:00';
INSERT INTO inv_shop.orders (id, country, tag, latin, amount, weight, ratio, paid, flags, small, big, day, at, stamp, span, y, doc, raw, state, opts, place, `odd ``name`) VALUES
 (1, 'DE', 'abc', 'é', 10.5, 1.1, 0.1, 1, 5, 2, 7, '2026-01-01', '2026-01-01 10:00:00.123456', '2026-01-01 12:00:00', '10:00:00', 2026, '{"a": 1}', 0x00ff, 'new', 'a,b', ST_GeomFromText('POINT(1 2)'), 1),
 (2, 'FR', 'ABC', 'e', 0.1, 2.5, 1e300, 0, 0, 0, 8, '0000-00-00', '0000-00-00 00:00:00', NULL, '-01:30:00', NULL, 'null', NULL, 'done', '', NULL, NULL),
 (3, 'PL', 'abc ', 'É', 0, NULL, -1, NULL, NULL, 1, 9, NULL, NULL, '2026-07-01 00:00:00', NULL, NULL, NULL, '', NULL, NULL, NULL, 3),
 (4, NULL, 'äbc', NULL, NULL, 0.5, NULL, 1, 1, NULL, NULL, '2025-12-31', '2025-12-31 23:59:59.999999', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 4),
 (5, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
CREATE VIEW inv_shop.german AS SELECT o.id, c.name FROM inv_shop.orders o JOIN inv_shop.country c ON c.code = o.country;
CREATE TABLE inv_other.t (id INT PRIMARY KEY);
DROP USER IF EXISTS 'inv_reader'@'%'; CREATE USER 'inv_reader'@'%' IDENTIFIED BY 'reader';
GRANT SELECT, SHOW VIEW ON inv_shop.* TO 'inv_reader'@'%'; GRANT SELECT, INSERT ON inv_other.* TO 'inv_reader'@'%';
"#;

#[tokio::test(flavor = "multi_thread")]
async fn mysql_is_read_as_it_is() {
    use mysql_async::prelude::*;
    let Some(url) = std::env::var("INVARIANT_TEST_MYSQL").ok().filter(|s| !s.is_empty()) else {
        eprintln!("INVARIANT_TEST_MYSQL not set: skipping");
        return;
    };
    let root = mysql_async::Pool::new(url.as_str());
    let mut c = root.get_conn().await.unwrap();
    for s in MYSQL.split(";\n").flat_map(|l| if l.contains("INSERT") || l.contains("CREATE TABLE") { vec![l] } else { l.split("; ").collect() }).filter(|s| !s.trim().is_empty()) {
        c.query_drop(s).await.unwrap_or_else(|e| panic!("{e}\n{s}"));
    }
    c.query_drop("ANALYZE TABLE inv_shop.orders").await.unwrap();
    let o = mysql_async::Opts::from_url(&url).unwrap();
    let settings = json!({"host": o.ip_or_hostname(), "port": o.tcp_port().to_string(), "user": "inv_reader"});
    let config = |id: &str, settings: Value| json!({"id": id, "kind": "mysql", "title": "Shop", "domain": "sales", "settings": settings});
    let app = connect(config("shop", settings.clone()), &[("password", "reader")]).await;
    let meta = app.source_meta("shop").unwrap();
    let names: Vec<String> = meta.tables.iter().map(|t| t.table.sql_name()).collect();
    assert_eq!(names, ["shop.inv_other.t", "shop.inv_shop.country", "shop.inv_shop.german", "shop.inv_shop.orders"]);
    let table = |n: &str| meta.tables.iter().find(|t| t.table.table == n).unwrap();
    let orders = table("orders");
    assert_eq!((orders.primary_key.as_slice(), orders.foreign_keys[0].references.table.as_str(), orders.foreign_keys[0].referenced_columns[0].as_str()), (&["id".to_string()][..], "country", "code"));
    assert!(orders.constraints.iter().any(|c| c.starts_with("amount_ok: CHECK (")), "{:?}", orders.constraints);
    assert_eq!(orders.columns[1].comment.as_deref(), Some("Ship to"));
    assert_eq!(orders.columns[0].distinct_estimate, Some(5));
    assert_eq!(table("country").comment.as_deref(), Some("Countries"));
    assert!(table("country").constraints.iter().any(|c| c == "by_name: UNIQUE (name)"));
    assert_eq!((table("german").kind.as_str(), table("german").comment.as_deref(), table("german").row_estimate), ("VIEW", None, None));
    assert_eq!(meta.lineage.len(), 2, "{:?}", meta.lineage);

    let r = run(&app, "SELECT * FROM shop.inv_shop.orders WHERE id = 1").await;
    let mut row: std::collections::BTreeMap<_, _> = r.columns.iter().cloned().zip(r.rows[0].clone()).collect();
    assert_eq!(row.remove("place").unwrap().as_str().unwrap().replace(' ', ""), "POINT(12)");
    assert_eq!(row.remove("doc").unwrap().as_str().unwrap().replace(' ', ""), "{\"a\":1}");
    assert_eq!(
        json!(row),
        json!({
        "id": 1, "country": "DE", "tag": "abc", "latin": "é", "amount": 10.5, "weight": 1.100000023841858, "ratio": 0.1, "paid": true, "flags": 5, "small": 2, "big": 7, "day": "2026-01-01",
        "at": "2026-01-01T10:00:00.123456", "stamp": "2026-01-01T10:00:00Z", "span": "10:00:00", "y": 2026, "raw": "00ff", "state": "new", "opts": "a,b", "odd `name": 1, "twice": 2})
    );

    same_rows(
        &app,
        "shop.inv_shop.orders",
        &[
            "id = 3",
            "id <> 3",
            "id IN (1, 2)",
            "id NOT IN (1, 2)",
            "id > 2 AND id <= 4",
            "NOT (id = 1 OR country = 'FR')",
            "country = 'DE'",
            "country = 'de'",
            "country <> 'DE'",
            "country IS NULL",
            "tag = 'abc'",
            "tag = 'ABC'",
            "tag = 'abc '",
            "tag <> 'abc'",
            "tag > 'abc'",
            "tag IN ('abc', 'x')",
            "tag NOT IN ('abc')",
            "NOT (tag = 'abc')",
            "tag LIKE 'a%'",
            "tag LIKE 'ABC'",
            "tag NOT LIKE 'a%'",
            "tag LIKE 'a\\_c'",
            "tag IS NOT NULL",
            "latin = 'é'",
            "latin = 'e'",
            "latin = '日'",
            "latin IN ('日', 'e')",
            "latin LIKE '日%'",
            "amount = 0.1",
            "amount > 0",
            "weight > 1.1",
            "weight = 0.5",
            "ratio = 0.1",
            "ratio < 0",
            "paid",
            "NOT paid",
            "paid = false",
            "paid IS NULL",
            "flags = 5",
            "small = 2",
            "big >= 8",
            "day = '2026-01-01'",
            "day < '2026-01-01'",
            "day <> '2026-01-01'",
            "day IS NULL",
            "day IS NOT NULL",
            "at >= '2026-01-01 10:00:00'",
            "at = '2026-01-01 10:00:00.123456'",
            "at IS NULL",
            "stamp = '2026-01-01T10:00:00Z'",
            "stamp > '2026-06-30T21:59:59Z'",
            "stamp IS NULL",
            "span = '10:00:00'",
            "y = 2026",
            "doc IS NULL",
            "raw = '00ff'",
            "raw = ''",
            "state = 'new'",
            "state = 'NEW'",
            "opts = 'a,b'",
            "\"odd `name\" = 3",
            "twice = 4",
            "id = 1 OR tag = 'ABC'",
        ],
    )
    .await;
    let r = run(&app, "SELECT id FROM shop.inv_shop.orders WHERE tag = 'abc' LIMIT 1").await;
    assert!(sent(&r).ends_with("FROM `inv_shop`.`orders` WHERE (`tag` = ?)"), "{}", sent(&r));
    let r = run(&app, "SELECT o.id FROM (VALUES ('DE'), ('FR')) AS k(code) JOIN shop.inv_shop.orders o ON o.country = k.code ORDER BY 1").await;
    assert_eq!(r.rows, [[json!(1)], [json!(2)]]);
    assert!(r.source_calls[0].join_filter.as_deref().is_some_and(|f| f.contains("IN (?, ?)")), "{:?}", r.source_calls);
    assert_eq!(run(&app, "SELECT count(*) FROM shop.inv_shop.german").await.rows, [[json!(3)]]);

    let source = app.engine.source("shop").unwrap();
    let column = |c: &str| ColumnRef::new(TableRef::new("shop", "def", "inv_shop", "orders"), c);
    let v = source.distinct_values(&column("tag"), 10).await.unwrap();
    // Values MySQL itself would call equal.
    assert_eq!((v.values.len(), v.distinct_total), (4, Some(4)), "{:?}", v.values);
    for c in &orders.columns {
        source.distinct_values(&column(&c.name), 10).await.unwrap_or_else(|e| panic!("{}: {e:#}", c.name));
        assert!(source.pairs(&column("id"), &column(&c.name), 10).await.unwrap_or_else(|e| panic!("{}: {e:#}", c.name)).is_some());
    }
    let p = source.permissions().await.unwrap();
    assert!(p.warnings.len() == 1 && p.warnings[0].starts_with("The user holds INSERT on inv_other.*."), "{:?}", p.warnings);

    // A number too large for the type of the column is an error, not another number.
    c.query_drop("INSERT INTO inv_shop.orders (id, big) VALUES (9, 18446744073709551615)").await.unwrap();
    let e = app.engine.sql("SELECT big FROM shop.inv_shop.orders", &Params::new(), 10, false).await.unwrap_err();
    assert!(format!("{e:#}").contains("18446744073709551615"), "{e:#}");
    // Many rows arrive in parts.
    c.query_drop("SET SESSION cte_max_recursion_depth = 100000").await.ok();
    c.query_drop("SET SESSION max_recursive_iterations = 100000").await.ok();
    c.query_drop("INSERT INTO inv_other.t WITH RECURSIVE n AS (SELECT 1 AS i UNION ALL SELECT i + 1 FROM n WHERE i < 20000) SELECT i FROM n").await.unwrap();
    assert_eq!(run(&app, "SELECT count(*), sum(id) FROM shop.inv_other.t").await.rows, [[json!(20000), json!(200010000)]]);

    // The certificate a test server makes for itself is refused unless one asks for that.
    let with = |tls: &str| {
        let mut s = settings.clone();
        s["tls"] = json!(tls);
        config("tls", s)
    };
    let app = App::open(None, "https://example.test/").unwrap();
    let secret = || Some(SourceSecrets { values: [("password".to_string(), "reader".to_string())].into() });
    let st = app.upsert_source(serde_json::from_value(with("verify")).unwrap(), secret()).await.unwrap();
    assert!(!st.connected && st.error.as_deref().is_some_and(|e| e.contains("CA certificate")), "{:?}", st.error);
    let st = app.upsert_source(serde_json::from_value(with("unverified")).unwrap(), secret()).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
}

/// Counting and summing at the source gives the same as doing it here. Runs when
/// INVARIANT_TEST_PG_OWNER holds the URL of an empty test server and a user who may create
/// schemas there.
#[tokio::test(flavor = "multi_thread")]
async fn postgres_counts_the_same_as_we_do() {
    let Some(url) = std::env::var("INVARIANT_TEST_PG_OWNER").ok().filter(|s| !s.is_empty()) else {
        eprintln!("INVARIANT_TEST_PG_OWNER not set: skipping");
        return;
    };
    let (db, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(connection);
    db.batch_execute(
        "DROP SCHEMA IF EXISTS inv_grouped CASCADE; CREATE SCHEMA inv_grouped;
        CREATE TABLE inv_grouped.t (id bigint primary key, small smallint, code varchar(20), country text, amount numeric(12,2), weight double precision, paid boolean, day date, at timestamp);
        INSERT INTO inv_grouped.t SELECT i, (i % 11)::smallint - 5, CASE WHEN i % 13 = 0 THEN NULL ELSE (ARRAY['a','A','ä','Z','z ','','B-1'])[i % 7 + 1] END, (ARRAY['DE','de','FR',NULL])[i % 4 + 1],
            CASE WHEN i % 9 = 0 THEN NULL ELSE (i * 37 % 1001)::numeric / 4 - 50 END, CASE WHEN i % 17 = 0 THEN NULL ELSE i / 8.0 END, CASE i % 3 WHEN 0 THEN true WHEN 1 THEN false END,
            date '2025-12-25' + i % 20, timestamp '2026-01-01 00:00:00' + i * interval '61 minutes' FROM generate_series(1, 5000) i;",
    )
    .await
    .unwrap();
    let app = App::open(None, "https://example.test/").unwrap();
    let st = app
        .upsert_source(serde_json::from_value(json!({"id": "pg", "kind": "postgres", "title": "pg", "domain": "pg", "settings": {"url": url}, "schemas": ["inv_grouped"]})).unwrap(), None)
        .await
        .unwrap();
    assert!(st.connected, "{:?}", st.error);
    let table = app.source_meta("pg").unwrap().tables[0].table.sql_name();
    let mut kept = 0;
    for (what, rest) in [
        ("count(*) AS n", ""),
        ("count(amount) AS n, sum(amount) AS s, min(amount) AS a, max(amount) AS b", ""),
        ("country, count(*) AS n", "GROUP BY country"),
        ("code, count(*) AS n, sum(small) AS s", "GROUP BY code"),
        ("paid, day, count(*) AS n, min(id) AS a, max(id) AS b", "GROUP BY paid, day"),
        ("country, sum(weight) AS s, max(weight) AS b", "WHERE weight > 10 GROUP BY country"),
        ("country, avg(amount) AS a, avg(small) AS b, avg(weight) AS c", "GROUP BY country"),
        ("country, count(DISTINCT code) AS n", "GROUP BY country"),
        ("min(at) AS a, max(at) AS b, min(day) AS c", "WHERE paid"),
        ("code, count(*) AS n", "WHERE country = 'DE' AND code <> 'a' GROUP BY code HAVING count(*) > 100"),
        ("min(code) AS a, max(code) AS b", ""),
        ("DISTINCT country, paid", ""),
        ("small, count(*) AS n", "WHERE amount IS NULL GROUP BY small"),
        ("count(*) AS n, sum(amount) AS s, avg(amount) AS a", "WHERE id < 0"),
        ("country, count(*) AS n", "WHERE id < 0 GROUP BY country"),
    ] {
        let of = |from: &str| {
            format!("SELECT * FROM (SELECT {what} FROM {from} {rest}) x ORDER BY {}", (1..=what.split(" AS ").count().max(1)).take(1).map(|n| n.to_string()).collect::<Vec<_>>().join(", "))
        };
        let here = run(&app, &of(&format!("(SELECT * FROM {table} LIMIT 100000)"))).await;
        let there = run(&app, &of(&table)).await;
        let same = |r: &QueryResult| {
            let mut v: Vec<String> = r.rows.iter().map(|r| r.iter().map(|v| v.as_f64().map_or_else(|| v.to_string(), |f| format!("{f:.6}"))).collect::<Vec<_>>().join(" | ")).collect();
            v.sort();
            (r.columns.clone(), v)
        };
        println!("{} rows for: {}", there.source_calls[0].rows, sent(&there));
        assert_eq!(same(&here), same(&there), "{what} {rest}\n{}", sent(&there));
        if there.source_calls[0].rows < 1_500 {
            kept += 1
        }
    }
    assert!(kept >= 13, "most of them are counted there: {kept}");
    db.batch_execute("DROP SCHEMA inv_grouped CASCADE").await.unwrap();
}

const MSSQL: &[&str] = &[
    "DROP DATABASE IF EXISTS inv_shop",
    "CREATE DATABASE inv_shop",
    // Holds for the statements that follow on the same connection.
    "USE inv_shop",
    "CREATE TABLE country (code char(2) PRIMARY KEY, name nvarchar(50) NOT NULL CONSTRAINT by_name UNIQUE); \
     INSERT INTO country VALUES ('DE', N'Germany'), ('FR', N'France'), ('PL', N'Poland'); \
     EXEC sys.sp_addextendedproperty N'MS_Description', N'Countries', N'SCHEMA', N'dbo', N'TABLE', N'country'",
    "CREATE TABLE orders (id int PRIMARY KEY, country char(2) CONSTRAINT fk_country REFERENCES country (code), tag nvarchar(20), latin varchar(20), \
     amount decimal(10,2) CONSTRAINT amount_ok CHECK (amount >= 0), price money, weight real, ratio float, paid bit, small tinyint, big bigint, day date, at datetime2, \
     old datetime, stamp datetimeoffset(3), span time, note ntext, raw varbinary(10), guid uniqueidentifier, [odd ]]name] int, twice AS id * 2); \
     EXEC sys.sp_addextendedproperty N'MS_Description', N'Ship to', N'SCHEMA', N'dbo', N'TABLE', N'orders', N'COLUMN', N'country'",
    "INSERT INTO orders (id, country, tag, latin, amount, price, weight, ratio, paid, small, big, day, at, old, stamp, span, note, raw, guid, [odd ]]name]) VALUES \
     (1, 'DE', N'abc', 'é', 10.5, 3.25, 1.1, 0.1, 1, 2, 7, '2026-01-01', '2026-01-01T10:00:00.1234567', '2026-01-01T10:00:00.003', '2026-01-01T12:00:00+02:00', '10:00:00', N'long', 0x00ff, '6F9619FF-8B86-D011-B42D-00C04FC964FF', 1), \
     (2, 'FR', N'ABC', 'e', 0.1, 0, 2.5, 1e300, 0, 0, 8, '2026-02-15', '2026-02-15T00:00:00', NULL, NULL, NULL, NULL, NULL, NULL, NULL), \
     (3, 'PL', N'abc ', 'E', 0, NULL, NULL, -1, NULL, 1, 9, NULL, NULL, NULL, '2026-07-01T00:00:00+00:00', NULL, N'', 0x, NULL, 3), \
     (4, NULL, N'äbc', NULL, NULL, NULL, 0.5, NULL, 1, NULL, NULL, '2025-12-31', '2025-12-31T23:59:59.9999999', NULL, NULL, NULL, NULL, NULL, NULL, 4), \
     (5, NULL, N'a[b]c', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
    "CREATE VIEW german AS SELECT o.id, c.name FROM dbo.orders o JOIN dbo.country c ON c.code = o.country",
    "CREATE TABLE many (id int PRIMARY KEY, part int); \
     INSERT INTO many SELECT TOP (20000) ROW_NUMBER() OVER (ORDER BY (SELECT NULL)), ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) % 7 FROM sys.all_objects a CROSS JOIN sys.all_objects b",
    "IF SUSER_ID('inv_reader') IS NOT NULL DROP LOGIN inv_reader",
    "CREATE LOGIN inv_reader WITH PASSWORD = 'Reader-Pass-123'",
    "CREATE USER inv_reader FOR LOGIN inv_reader; GRANT SELECT, VIEW DEFINITION TO inv_reader; GRANT INSERT ON many TO inv_reader",
];

/// Runs when INVARIANT_TEST_MSSQL holds host:port of an empty test server, and
/// INVARIANT_TEST_MSSQL_PASSWORD the password of its `sa`.
#[tokio::test(flavor = "multi_thread")]
async fn sql_server_is_read_as_it_is() {
    use tokio_util::compat::TokioAsyncWriteCompatExt;
    let var = |k: &str| std::env::var(k).ok().filter(|s| !s.is_empty());
    let (Some(at), Some(password)) = (var("INVARIANT_TEST_MSSQL"), var("INVARIANT_TEST_MSSQL_PASSWORD")) else {
        eprintln!("INVARIANT_TEST_MSSQL not set: skipping");
        return;
    };
    let (host, port) = at.split_once(':').expect("host:port");
    let mut config = tiberius::Config::new();
    config.host(host);
    config.port(port.parse().unwrap());
    config.authentication(tiberius::AuthMethod::sql_server("sa", &password));
    config.trust_cert();
    let tcp = tokio::net::TcpStream::connect(config.get_addr()).await.unwrap();
    let mut admin = tiberius::Client::connect(config, tcp.compat_write()).await.unwrap();
    for s in MSSQL {
        admin.simple_query(*s).await.unwrap_or_else(|e| panic!("{e}\n{s}")).into_results().await.unwrap_or_else(|e| panic!("{e}\n{s}"));
    }

    let settings = json!({"host": host, "port": port, "user": "inv_reader", "database": "inv_shop"});
    let config = |id: &str, settings: Value| json!({"id": id, "kind": "sqlserver", "title": "Shop", "domain": "sales", "settings": settings});
    let app = connect(config("shop", settings.clone()), &[("password", "Reader-Pass-123")]).await;
    let meta = app.source_meta("shop").unwrap();
    let names: Vec<String> = meta.tables.iter().map(|t| t.table.sql_name()).collect();
    assert_eq!(names, ["shop.dbo.country", "shop.dbo.german", "shop.dbo.many", "shop.dbo.orders"]);
    let table = |n: &str| meta.tables.iter().find(|t| t.table.table == n).unwrap();
    let orders = table("orders");
    assert_eq!((orders.primary_key.as_slice(), orders.foreign_keys[0].references.table.as_str(), orders.foreign_keys[0].referenced_columns[0].as_str()), (&["id".to_string()][..], "country", "code"));
    assert!(orders.constraints.iter().any(|c| c.starts_with("amount_ok: CHECK (")), "{:?}", orders.constraints);
    assert_eq!(orders.columns[1].comment.as_deref(), Some("Ship to"));
    assert_eq!(table("country").comment.as_deref(), Some("Countries"));
    assert!(table("country").constraints.iter().any(|c| c == "by_name: UNIQUE (name)"));
    assert_eq!(meta.lineage.len(), 2, "{:?}", meta.lineage);

    let r = run(&app, "SELECT * FROM shop.dbo.orders WHERE id = 1").await;
    let row: std::collections::BTreeMap<_, _> = r.columns.iter().cloned().zip(r.rows[0].clone()).collect();
    assert_eq!(
        json!(row),
        json!({
        "id": 1, "country": "DE", "tag": "abc", "latin": "é", "amount": 10.5, "price": 3.25, "weight": 1.100000023841858, "ratio": 0.1, "paid": true, "small": 2, "big": 7, "day": "2026-01-01",
        "at": "2026-01-01T10:00:00.123457", "old": "2026-01-01T10:00:00.003333", "stamp": "2026-01-01T10:00:00Z", "span": "10:00:00.0000000", "note": "long", "raw": "00ff",
        "guid": "6f9619ff-8b86-d011-b42d-00c04fc964ff", "odd ]name": 1, "twice": 2})
    );

    same_rows(
        &app,
        "shop.dbo.orders",
        &[
            "id = 3",
            "id <> 3",
            "id IN (1, 2)",
            "id NOT IN (1, 2)",
            "NOT (id = 1 OR country = 'FR')",
            "country = 'DE'",
            "country = 'de'",
            "country <> 'DE'",
            "country IS NULL",
            "tag = 'abc'",
            "tag = 'ABC'",
            "tag = 'abc '",
            "tag <> 'abc'",
            "tag > 'abc'",
            "tag IN ('abc', 'x')",
            "tag = 'äbc'",
            "tag LIKE 'a%'",
            "tag LIKE 'ABC'",
            "tag NOT LIKE 'a%'",
            "tag LIKE 'a[b]%'",
            "tag LIKE 'a_c'",
            "latin = 'é'",
            "latin = 'e'",
            "latin = '日'",
            "latin IN ('日', 'e')",
            "amount = 0.1",
            "amount > 0",
            "price = 3.25",
            "weight > 1.1",
            "weight = 0.5",
            "ratio = 0.1",
            "ratio < 0",
            "paid",
            "NOT paid",
            "paid = false",
            "paid IS NULL",
            "small = 2",
            "big >= 8",
            "day = '2026-01-01'",
            "day < '2026-01-01'",
            "day <> '2026-01-01'",
            "day IS NULL",
            "at >= '2026-01-01 10:00:00'",
            "at = '2026-01-01 10:00:00.123457'",
            "at IS NULL",
            "old = '2026-01-01 10:00:00.003333'",
            "stamp = '2026-01-01T10:00:00Z'",
            "stamp > '2026-06-30T23:59:59Z'",
            "span = '10:00:00.0000000'",
            "note = 'long'",
            "note = ''",
            "raw = '00ff'",
            "guid = '6f9619ff-8b86-d011-b42d-00c04fc964ff'",
            "guid = 'no guid'",
            "\"odd ]name\" = 3",
            "twice = 4",
        ],
    )
    .await;
    let r = run(&app, "SELECT id FROM shop.dbo.orders WHERE tag = 'abc' LIMIT 1").await;
    // A condition on text is checked again here, so the source cannot stop early.
    assert!(!sent(&r).contains("TOP") && sent(&r).ends_with("FROM [dbo].[orders] WHERE ([tag] = @P1)"), "{}", sent(&r));
    let r = run(&app, "SELECT id FROM shop.dbo.orders WHERE id > 1 LIMIT 1").await;
    assert!(sent(&r).starts_with("SELECT TOP (1) "), "{}", sent(&r));
    let r = run(&app, "SELECT o.id FROM (VALUES ('DE'), ('FR')) AS k(code) JOIN shop.dbo.orders o ON o.country = k.code ORDER BY 1").await;
    assert_eq!(r.rows, [[json!(1)], [json!(2)]]);

    // Counted and added up there as it would be here.
    for (what, rest) in [
        ("count(*) AS n, sum(id) AS s, avg(id) AS a", "FROM {t}"),
        ("part, count(*) AS n, sum(id) AS s, min(id) AS a, max(id) AS b, count(DISTINCT part) AS d", "FROM {t} GROUP BY part"),
        ("part, sum(id * 2) AS s", "FROM {t} WHERE id > 100 GROUP BY part"),
        ("part, count(*) AS n", "FROM {t} WHERE id < 0 GROUP BY part"),
    ] {
        let of = |t: &str| format!("SELECT * FROM (SELECT {what} {}) x ORDER BY 1", rest.replace("{t}", t));
        let here = run(&app, &of("(SELECT * FROM shop.dbo.many LIMIT 100000)")).await;
        let there = run(&app, &of("shop.dbo.many")).await;
        assert_eq!(here.rows, there.rows, "{what} {rest}\n{}", sent(&there));
        assert!(sent(&there).contains("COUNT_BIG") || sent(&there).contains("SUM("), "{}", sent(&there));
    }
    for part in ["month", "year"] {
        let of = |t: &str| format!("SELECT date_trunc('{part}', day) AS p, date_part('{part}', day) AS n, count(*) AS c FROM {t} GROUP BY 1, 2 ORDER BY 1, 2");
        let here = run(&app, &of("(SELECT * FROM shop.dbo.orders LIMIT 100000)")).await;
        let there = run(&app, &of("shop.dbo.orders")).await;
        assert_eq!(here.rows, there.rows, "{part}\n{}", sent(&there));
    }

    let source = app.engine.source("shop").unwrap();
    let column = |c: &str| ColumnRef::new(TableRef::new("shop", "inv_shop", "dbo", "orders"), c);
    let v = source.distinct_values(&column("tag"), 10).await.unwrap();
    assert!(v.values.iter().any(|v| v.0 == "abc") && v.values.iter().any(|v| v.0 == "ABC"), "{:?}", v.values);
    for c in &orders.columns {
        source.distinct_values(&column(&c.name), 10).await.unwrap_or_else(|e| panic!("{}: {e:#}", c.name));
        assert!(source.pairs(&column("id"), &column(&c.name), 10).await.unwrap_or_else(|e| panic!("{}: {e:#}", c.name)).is_some());
    }
    // The marks of values are those every other source makes.
    let picks = [Pick::one("tag", 100), Pick::kind("tag")];
    let seen = source.marks(&column("tag").table, &picks, &Look { rows: Some(100), ..Default::default() }).await.unwrap().unwrap();
    let mut expected = ["abc", "äbc", "a[b]c"].map(mark);
    expected.sort_unstable();
    // SQL Server has no regular expressions, but it can count letters.
    let mut lengths = ["length:3", "length:5"].map(mark);
    lengths.sort_unstable();
    let marks = |i: usize| seen.marks[i].iter().map(|m| m.0).collect::<Vec<_>>();
    assert_eq!((seen.rows, marks(0), marks(1)), (5, expected.to_vec(), lengths.to_vec()));

    let p = source.permissions().await.unwrap();
    assert!(!p.read_only_enforced && p.warnings.len() == 1 && p.warnings[0].contains("dbo.many"), "{:?}", p.warnings);
    assert!(source.ping().await.unwrap().starts_with("SQL Server "));
    // Many rows arrive in parts.
    assert_eq!(run(&app, "SELECT count(*), sum(id) FROM (SELECT * FROM shop.dbo.many LIMIT 100000)").await.rows, [[json!(20000), json!(200010000)]]);

    // The certificate a test server makes for itself is refused unless one asks for that.
    let with = |tls: &str| {
        let mut s = settings.clone();
        s["tls"] = json!(tls);
        config("tls", s)
    };
    let app = App::open(None, "https://example.test/").unwrap();
    let secret = || Some(SourceSecrets { values: [("password".to_string(), "Reader-Pass-123".to_string())].into() });
    let st = app.upsert_source(serde_json::from_value(with("verify")).unwrap(), secret()).await.unwrap();
    assert!(!st.connected, "{:?}", st.error);
    let st = app.upsert_source(serde_json::from_value(with("unverified")).unwrap(), secret()).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
}
