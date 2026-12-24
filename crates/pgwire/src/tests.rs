use super::*;
use invariant_api::auth::{Auth, Scope};
use invariant_engine::{app::App, llm::LlmHub};
use tokio_postgres::{Client, NoTls, SimpleQueryMessage};

struct Running {
    state: AppState,
    addr: std::net::SocketAddr,
    _dir: tempfile::TempDir,
    _close: tokio::sync::watch::Sender<bool>,
}

async fn running() -> Running {
    let dir = tempfile::tempdir().unwrap();
    rusqlite::Connection::open(dir.path().join("shop.db"))
        .unwrap()
        .execute_batch(
            "CREATE TABLE clients (nr INTEGER PRIMARY KEY, title TEXT, api_token TEXT);
         INSERT INTO clients VALUES (1,'Añil','a@x.org'),(2,'O''Brien',NULL),(9,'Nine','n@x.org'),(10,'Ten','t@x.org');
         CREATE TABLE \"Order Items\" (id INTEGER PRIMARY KEY, client INTEGER REFERENCES clients(nr), amount REAL, note TEXT);
         INSERT INTO \"Order Items\" VALUES (1,1,10.5,'x'),(2,1,4.5,NULL),(3,2,1.25,'y;z');",
        )
        .unwrap();
    let app = App::open(None, "https://kg.test/").unwrap();
    let config = serde_json::from_value(serde_json::json!({"id": "shop", "kind": "sqlite", "title": "Shop", "domain": "shop", "settings": {"path": dir.path().join("shop.db")}})).unwrap();
    assert!(app.upsert_source(config, None).await.unwrap().connected);
    let (close, closing) = tokio::sync::watch::channel(false);
    let state = AppState {
        app,
        auth: Arc::new(Auth::open(None).unwrap()),
        graph: Default::default(),
        plugins: Default::default(),
        llm: LlmHub::open(None).unwrap(),
        public_url: "https://invariant.test".into(),
        shared: true,
        closing,
        started: Instant::now(),
        started_at: invariant_api::auth::now(),
        postgres: None,
    };
    let l = Listening::new(&Options { addr: "127.0.0.1:0".into(), cert: None, key: None, plain: false }).await.unwrap();
    let addr = l.addr();
    tokio::spawn(l.serve(state.clone()));
    Running { state, addr, _dir: dir, _close: close }
}

impl Running {
    fn token(&self, scopes: &[Scope]) -> (String, String) {
        let t = self.state.auth.issue("Power BI", scopes.to_vec(), "test", None, "app").unwrap();
        (t.token, t.record.id)
    }
    async fn connect(&self, password: &str, database: &str) -> Result<Client, tokio_postgres::Error> {
        let (client, connection) = tokio_postgres::Config::new().host("127.0.0.1").port(self.addr.port()).user("anyone").password(password).dbname(database).connect(NoTls).await?;
        tokio::spawn(connection);
        Ok(client)
    }
}

async fn text(c: &Client, sql: &str) -> Vec<Vec<Option<String>>> {
    let all = c.simple_query(sql).await.unwrap_or_else(|e| panic!("{:?}\n{sql}", e.as_db_error()));
    all.iter().filter_map(|m| if let SimpleQueryMessage::Row(r) = m { Some((0..r.len()).map(|i| r.get(i).map(String::from)).collect()) } else { None }).collect()
}

async fn flat(c: &Client, sql: &str) -> String {
    text(c, sql).await.into_iter().map(|r| r.into_iter().map(|v| v.unwrap_or("-".into())).collect::<Vec<_>>().join("|")).collect::<Vec<_>>().join(" ")
}

fn why(e: tokio_postgres::Error) -> (String, String) {
    let e = e.as_db_error().unwrap_or_else(|| panic!("{e}"));
    (e.code().code().into(), e.message().into())
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_token_that_may_query_gets_in_and_only_to_read() {
    let r = running().await;
    let (good, id) = r.token(&[Scope::Query]);
    assert_eq!(why(r.connect("wrong", "shop").await.err().unwrap()).0, "28P01");
    assert_eq!(why(r.connect(&r.token(&[Scope::Read]).0, "shop").await.err().unwrap()).0, "28000");
    let (code, message) = why(r.connect(&good, "nowhere").await.err().unwrap());
    assert!(code == "3D000" && message.contains("shop, invariant"), "{message}");

    let c = r.connect(&good, "shop").await.unwrap();
    for sql in [
        "DELETE FROM clients",
        "CREATE TABLE x (a int)",
        "COPY clients TO '/tmp/x'",
        "SELECT 1; DROP TABLE clients",
        "WITH x AS (DELETE FROM clients RETURNING *) SELECT * FROM x",
        "SELECT * INTO y FROM clients",
        "EXPLAIN ANALYZE DELETE FROM clients",
    ] {
        assert!(c.simple_query(sql).await.is_err(), "{sql}");
    }
    assert_eq!(why(c.simple_query("UPDATE clients SET title = ''").await.unwrap_err()).0, "25006");
    // Without the right, a secret does not exist: not by name, not in *, not in the catalog.
    assert!(c.simple_query("SELECT api_token FROM clients").await.is_err());
    assert_eq!(text(&c, "SELECT * FROM clients").await[0].len(), 2);
    assert_eq!(flat(&c, "SELECT count(*) FROM information_schema.columns WHERE column_name = 'api_token'").await, "0");
    let all = r.connect(&r.token(&[Scope::Query, Scope::Admin]).0, "shop").await.unwrap();
    assert_eq!(flat(&all, "SELECT api_token FROM clients WHERE nr = 1").await, "a@x.org");

    // A connection does not outlive its token.
    r.state.auth.revoke(&id).unwrap();
    assert_eq!(why(c.simple_query("SELECT 1").await.unwrap_err()).0, "28000");
}

#[tokio::test(flavor = "multi_thread")]
async fn names_values_and_parameters_work_as_in_postgresql() {
    let r = running().await;
    let token = r.token(&[Scope::Query]).0;
    let c = r.connect(&token, "shop").await.unwrap();
    // As Power BI writes a filter, a group and a preview.
    assert_eq!(flat(&c, r#"select "_"."client", "_"."total" from (select "rows"."client" as "client", sum("rows"."amount") as "total" from "main"."Order Items" "rows" group by "client") "_" order by "_"."client" limit 1000"#).await, "1|15 2|1.25");
    assert_eq!(flat(&c, r#"SELECT "main"."Order Items"."note" FROM "main"."Order Items" ORDER BY id"#).await, "x - y;z");
    assert_eq!(flat(&c, "-- two\nSELECT nr FROM clients WHERE title = 'O''Brien'; SELECT 'a;b' AS x;").await, "2 a;b");
    assert_eq!(flat(&c, "WITH clients AS (SELECT 7 AS nr) SELECT nr FROM clients").await, "7");
    assert_eq!(flat(&c, "SELECT nr FROM clients WHERE nr < '10' ORDER BY 1").await, "1 2 9");
    // The database of all sources names the source as well.
    let all = r.connect(&token, "invariant").await.unwrap();
    assert_eq!(flat(&all, r#"SELECT count(*) FROM "shop.main"."clients""#).await, "4");
    assert_eq!(flat(&all, "SELECT count(*) FROM shop.main.clients").await, "4");

    // What only Invariant has works in a query somebody writes.
    let m = r
        .state
        .app
        .propose_metric(
            invariant_semantic::metrics::MetricSpec {
                title: "Turnover".into(),
                definition: "All amounts.".into(),
                domain: "shop".into(),
                sql: "SELECT SUM(amount) FROM shop.main.\"Order Items\"".into(),
                ..Default::default()
            },
            "test",
        )
        .await
        .unwrap();
    r.state.app.decide(&m.id, true, "test", None, None).unwrap();
    r.state.app.publish("test", None).await.unwrap();
    assert_eq!(flat(&c, "SELECT METRIC(turnover) AS t FROM \"Order Items\"").await, "16.25");
    assert_eq!(flat(&c, "SELECT client.title, amount FROM \"Order Items\" WHERE id = 3").await, "O'Brien|1.25");
    // Prepared, in binary. The type of $1 is the one of the column, so 9 is less than 10.
    let rows = c.query("SELECT nr, title FROM clients WHERE nr < $1 ORDER BY nr", &[&10i64]).await.unwrap();
    assert_eq!(rows.iter().map(|r| (r.get(0), r.get(1))).collect::<Vec<(i64, &str)>>(), [(1, "Añil"), (2, "O'Brien"), (9, "Nine")]);
    let evil = "x' OR 'a'='a";
    assert!(c.query("SELECT nr FROM clients WHERE title = $1", &[&evil]).await.unwrap().is_empty());
    let row = c
        .query_one("SELECT amount, note, CAST('2026-02-03' AS DATE) d, CAST('2026-02-03 04:05:06.7' AS TIMESTAMP) t, amount > 1 b, CAST(NULL AS BIGINT) n FROM \"Order Items\" WHERE id = 2", &[])
        .await
        .unwrap();
    assert_eq!((row.get::<_, f64>(0), row.get::<_, Option<&str>>(1), row.get::<_, bool>(4), row.get::<_, Option<i64>>(5)), (4.5, None, true, None));
    assert_eq!(row.columns().iter().map(|c| c.type_().name()).collect::<Vec<_>>(), ["float8", "text", "date", "timestamp", "bool", "int8"]);
    assert_eq!(flat(&c, "SELECT CAST('2026-02-03' AS DATE), CAST('2026-02-03 04:05:06.7' AS TIMESTAMP), 1 = 1, CAST(12.5 AS DECIMAL(10,2))").await, "2026-02-03|2026-02-03 04:05:06.7|t|12.50");
    // A mistake says what is wrong, and the connection goes on.
    assert!(why(c.simple_query("SELECT titel FROM clients").await.unwrap_err()).1.contains("titel"));
    assert!(c.query("SELECT titel FROM clients", &[]).await.is_err());
    assert_eq!(flat(&c, "BEGIN; SET extra_float_digits = 3; SELECT 1; COMMIT").await, "1");
    assert_eq!(flat(&c, "SHOW server_version").await, VERSION);
}

#[tokio::test(flavor = "multi_thread")]
async fn programs_find_tables_keys_and_types() {
    let r = running().await;
    let c = r.connect(&r.token(&[Scope::Query]).0, "shop").await.unwrap();
    // Power BI: tables, columns, keys and relationships.
    assert_eq!(
        flat(&c, "select TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE from INFORMATION_SCHEMA.tables where TABLE_SCHEMA not in ('information_schema', 'pg_catalog') order by TABLE_SCHEMA, TABLE_NAME").await,
        "main|Order Items|BASE TABLE main|clients|BASE TABLE"
    );
    assert_eq!(flat(&c, "select COLUMN_NAME, ORDINAL_POSITION, IS_NULLABLE, case when (data_type like '%unsigned%') then DATA_TYPE || ' unsigned' else DATA_TYPE end as DATA_TYPE from INFORMATION_SCHEMA.columns where TABLE_SCHEMA = 'main' and TABLE_NAME = 'Order Items' order by TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION").await,
        "id|1|NO|bigint client|2|YES|bigint amount|3|YES|double precision note|4|YES|text");
    assert_eq!(flat(&c, "select i.CONSTRAINT_SCHEMA || '_' || i.CONSTRAINT_NAME as INDEX_NAME, ii.COLUMN_NAME, ii.ORDINAL_POSITION, case when i.CONSTRAINT_TYPE = 'PRIMARY KEY' then 'Y' else 'N' end as PRIMARY_KEY from INFORMATION_SCHEMA.table_constraints i inner join INFORMATION_SCHEMA.key_column_usage ii on i.CONSTRAINT_SCHEMA = ii.CONSTRAINT_SCHEMA and i.CONSTRAINT_NAME = ii.CONSTRAINT_NAME and i.TABLE_SCHEMA = ii.TABLE_SCHEMA and i.TABLE_NAME = ii.TABLE_NAME where i.TABLE_SCHEMA = 'main' and i.TABLE_NAME = 'clients' and i.CONSTRAINT_TYPE in ('PRIMARY KEY', 'UNIQUE') order by i.CONSTRAINT_SCHEMA || '_' || i.CONSTRAINT_NAME, ii.TABLE_SCHEMA, ii.TABLE_NAME, ii.ORDINAL_POSITION").await, "main_clients_pkey|nr|1|Y");
    assert_eq!(flat(&c, "select pkcol.COLUMN_NAME as PK_COLUMN_NAME, fkcol.TABLE_SCHEMA AS FK_TABLE_SCHEMA, fkcol.TABLE_NAME AS FK_TABLE_NAME, fkcol.COLUMN_NAME as FK_COLUMN_NAME, fkcol.ORDINAL_POSITION as ORDINAL, fkcol.CONSTRAINT_SCHEMA || '_' || fkcol.TABLE_NAME || '_' || 'clients' || '_' || fkcol.CONSTRAINT_NAME as FK_NAME from (select distinct constraint_catalog, constraint_schema, unique_constraint_schema, constraint_name, unique_constraint_name from INFORMATION_SCHEMA.referential_constraints) rel inner join INFORMATION_SCHEMA.key_column_usage fkcol on rel.constraint_catalog = fkcol.constraint_catalog and rel.constraint_schema = fkcol.constraint_schema and rel.constraint_name = fkcol.constraint_name inner join INFORMATION_SCHEMA.key_column_usage pkcol on rel.constraint_catalog = pkcol.constraint_catalog and rel.unique_constraint_schema = pkcol.constraint_schema and rel.unique_constraint_name = pkcol.constraint_name where pkcol.TABLE_SCHEMA = 'main' and pkcol.TABLE_NAME = 'clients' and pkcol.ORDINAL_POSITION = fkcol.ORDINAL_POSITION order by FK_NAME, fkcol.ORDINAL_POSITION").await,
        "nr|main|Order Items|client|1|main_Order Items_clients_Order Items_client_clients_fkey");
    assert_eq!(flat(&c, "select character_set_name from INFORMATION_SCHEMA.character_sets").await, "UTF8");

    // Npgsql, which Power BI uses, reads the types when it connects.
    let types = text(&c, NPGSQL).await;
    assert!(
        types.iter().any(|r| r[2].as_deref() == Some("numeric")) && types.iter().any(|r| r[2].as_deref() == Some("_int4") && r[3].as_deref() == Some("a") && r[5].as_deref() == Some("23")),
        "{types:?}"
    );

    // psql \d, and DBeaver or a JDBC driver.
    assert_eq!(flat(&c, r#"SELECT n.nspname as "Schema", c.relname as "Name", CASE c.relkind WHEN 'r' THEN 'table' WHEN 'v' THEN 'view' END as "Type", pg_catalog.pg_get_userbyid(c.relowner) as "Owner" FROM pg_catalog.pg_class c LEFT JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace LEFT JOIN pg_catalog.pg_am am ON am.oid = c.relam WHERE c.relkind IN ('r','p','v','m','S','f','') AND n.nspname <> 'pg_catalog' AND n.nspname !~ '^pg_toast' AND n.nspname <> 'information_schema' AND pg_catalog.pg_table_is_visible(c.oid) ORDER BY 1,2"#).await, "main|Order Items|table|invariant main|clients|table|invariant");
    assert_eq!(flat(&c, r#"SELECT a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod), (SELECT pg_catalog.pg_get_expr(d.adbin, d.adrelid, true) FROM pg_catalog.pg_attrdef d WHERE d.adrelid = a.attrelid AND d.adnum = a.attnum AND a.atthasdef), a.attnotnull FROM pg_catalog.pg_attribute a WHERE a.attrelid = 'main.clients'::regclass AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum"#).await, "nr|bigint|-|t title|text|-|f");
    assert_eq!(flat(&c, r#"SELECT c.relname FROM pg_catalog.pg_class c WHERE c.relname OPERATOR(pg_catalog.~) '^(clients)$' COLLATE pg_catalog.default"#).await, "clients");
    assert_eq!(
        flat(&c, "SELECT conname, contype, conkey, confkey, conrelid::regclass::text FROM pg_constraint WHERE contype = 'f'").await,
        "Order Items_client_clients_fkey|f|{2}|{1}|main.Order Items"
    );
    assert_eq!(flat(&c, "SELECT current_database(), current_schema(), current_user, current_setting('server_version_num')").await, "shop|public|Power BI|160000");
    assert!(flat(&c, "select version()").await.starts_with("PostgreSQL 16"));
    assert_eq!(flat(&c, "SELECT datname FROM pg_database WHERE datallowconn ORDER BY 1").await, "invariant shop");
    // Prepared, with a parameter.
    assert_eq!(c.query("SELECT attname FROM pg_attribute JOIN pg_class ON pg_class.oid = attrelid WHERE relname = $1 AND attnum > $2", &[&"clients", &1i16]).await.unwrap().len(), 1);
}

#[tokio::test]
async fn tokens_do_not_cross_the_network_in_the_open_by_accident() {
    let open = |plain| Options { addr: "0.0.0.0:0".into(), cert: None, key: None, plain };
    assert!(Listening::new(&open(false)).await.err().unwrap().to_string().contains("INVARIANT_PG_TLS_CERT"));
    assert!(Listening::new(&open(true)).await.is_ok());
}

const NPGSQL: &str = "SELECT ns.nspname, t.oid, t.typname, t.typtype, t.typnotnull, t.elemtypoid
FROM (
    SELECT
        typ.oid, typ.typnamespace, typ.typname, typ.typtype, typ.typrelid, typ.typnotnull, typ.relkind,
        elemtyp.oid AS elemtypoid, elemtyp.typname AS elemtypname, elemcls.relkind AS elemrelkind,
        CASE WHEN elemproc.proname='array_recv' THEN 'a' ELSE elemtyp.typtype END AS elemtyptype
    FROM (
        SELECT typ.oid, typnamespace, typname, typrelid, typnotnull, relkind, typelem AS elemoid,
            CASE WHEN proc.proname='array_recv' THEN 'a' ELSE typ.typtype END AS typtype,
            CASE
                WHEN proc.proname='array_recv' THEN typ.typelem
                WHEN typ.typtype='r' THEN rngsubtype
                WHEN typ.typtype='m' THEN (SELECT rngtypid FROM pg_range WHERE rngmultitypid = typ.oid)
                WHEN typ.typtype='d' THEN typ.typbasetype
            END AS elemtypoid
        FROM pg_type AS typ
        LEFT JOIN pg_class AS cls ON (cls.oid = typ.typrelid)
        LEFT JOIN pg_proc AS proc ON proc.oid = typ.typreceive
        LEFT JOIN pg_range ON (pg_range.rngtypid = typ.oid)
    ) AS typ
    LEFT JOIN pg_type AS elemtyp ON elemtyp.oid = elemtypoid
    LEFT JOIN pg_class AS elemcls ON (elemcls.oid = elemtyp.typrelid)
    LEFT JOIN pg_proc AS elemproc ON elemproc.oid = elemtyp.typreceive
) AS t
JOIN pg_namespace AS ns ON (ns.oid = typnamespace)
WHERE
    typtype IN ('b', 'r', 'm', 'e', 'd') OR
    (typtype = 'c' AND relkind='c') OR
    (typtype = 'p' AND typname IN ('record', 'void', 'unknown')) OR
    (typtype = 'a' AND (
        elemtyptype IN ('b', 'r', 'm', 'e', 'd') OR
        (elemtyptype = 'p' AND elemtypname IN ('record', 'void')) OR
        (elemtyptype = 'c' AND elemrelkind='c')
    ))
ORDER BY CASE
       WHEN typtype IN ('b', 'e', 'p') THEN 0
       WHEN typtype = 'r' THEN 1
       WHEN typtype = 'm' THEN 2
       WHEN typtype = 'c' THEN 3
       WHEN typtype = 'd' AND elemtyptype <> 'a' THEN 4
       WHEN typtype = 'a' THEN 5
       WHEN typtype = 'd' AND elemtyptype = 'a' THEN 6
END";
