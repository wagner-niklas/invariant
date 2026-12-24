//! A dot after a column goes on to what it stands for. SQLite is asked the same question with the
//! joins written out, and says what is right. The data has what usually goes wrong: keys without
//! a partner, missing keys, equal names in both tables, and two databases.

use crate::discovery::connect;
use invariant_engine::app::App;
use invariant_query::hybrid::{Params, QueryResult, Readable};
use invariant_query::writing::Problem;
use invariant_semantic::views::ViewSpec;
use rusqlite::{Connection, types::ValueRef};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

const SHOP: &str = "
    CREATE TABLE sales (id INTEGER PRIMARY KEY, client INTEGER, seller INTEGER, country TEXT, amount REAL, name TEXT);
    INSERT INTO sales VALUES (1,10,1,'DE',100.5,'a'),(2,10,2,'Germany',100.5,'b'),(3,11,2,'FR',NULL,'c'),(4,NULL,1,'DE',20.25,'d'),(5,99,3,NULL,7,'e'),(6,12,NULL,'Deutschland',-15.75,'f'),(7,12,3,'FR',0,'g');
    CREATE TABLE staff (id INTEGER PRIMARY KEY, name TEXT, boss INTEGER);
    INSERT INTO staff VALUES (1,'Ada',NULL),(2,'Bo',1),(3,'Cy',2);
    CREATE TABLE lines (nr INTEGER PRIMARY KEY, sale INTEGER, pieces INTEGER);
    INSERT INTO lines VALUES (1,1,2),(2,1,3),(3,2,1),(4,6,5),(5,77,9);
    CREATE TABLE notes (nr INTEGER PRIMARY KEY, partner TEXT);
    INSERT INTO notes VALUES (1,'100234'),(2,'ab7'),(3,'zz');";
const CRM: &str = "
    CREATE TABLE clients (nr INTEGER PRIMARY KEY, name TEXT, city INTEGER, seller INTEGER);
    INSERT INTO clients VALUES (10,'Alfa',1,3),(11,'Beta',2,1),(12,'Zed',NULL,2),(13,'Nobody',1,1);
    CREATE TABLE cities (id INTEGER PRIMARY KEY, name TEXT, \"Order\" TEXT);
    INSERT INTO cities VALUES (1,'Köln','x'),(2,'Cork','y');
    CREATE TABLE codes (code INTEGER, word TEXT);
    INSERT INTO codes VALUES (1,'one'),(2,'two'),(2,'zwei');
    CREATE TABLE partners (code TEXT PRIMARY KEY, title TEXT);
    INSERT INTO partners VALUES ('0000100234','Long'),('AB7','Short');";

fn iri(app: &App, table: &str, column: &str) -> String {
    let t = app.tables_with(table);
    app.ks.iris.column(&t.column_ref(column)).into_string()
}
trait Tables {
    fn tables_with(&self, table: &str) -> invariant_semantic::model::TableMeta;
}
impl Tables for App {
    fn tables_with(&self, table: &str) -> invariant_semantic::model::TableMeta {
        ["shop", "crm"].iter().flat_map(|s| self.source_meta(s).unwrap().tables).find(|t| t.table.table == table).unwrap()
    }
}

async fn relate(app: &Arc<App>, pairs: &[(&str, &str, &str, &str)]) {
    for (a, x, b, y) in pairs {
        let p = app.propose_relation(&iri(app, a, x), &iri(app, b, y), &vec![], "human:test").unwrap();
        app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    }
    app.publish("human:reviewer", None).await.unwrap();
}

async fn two(dir: &Path) -> Arc<App> {
    for (name, sql) in [("shop", SHOP), ("crm", CRM)] {
        Connection::open(dir.join(format!("{name}.db"))).unwrap().execute_batch(sql).unwrap();
    }
    let app = connect(dir, &[("shop", "Shop"), ("crm", "Clients")]).await;
    relate(
        &app,
        &[
            ("sales", "client", "clients", "nr"),
            ("sales", "seller", "staff", "id"),
            ("staff", "boss", "staff", "id"),
            ("lines", "sale", "sales", "id"),
            ("clients", "city", "cities", "id"),
            ("clients", "seller", "staff", "id"),
        ],
    )
    .await;
    app
}

async fn ask(app: &App, sql: &str) -> QueryResult {
    app.engine.sql(sql, &Params::new(), 1000, false).await.unwrap_or_else(|e| panic!("{e:#}\n{sql}"))
}
async fn wrong(app: &App, sql: &str) -> Problem {
    let e = app.engine.sql(sql, &Params::new(), 100, false).await.err().unwrap_or_else(|| panic!("{sql} should fail"));
    e.downcast::<Problem>().unwrap_or_else(|e| panic!("not explained: {e:#}\n{sql}"))
}

fn cell(v: &str) -> String {
    v.parse::<f64>().map_or_else(|_| format!("'{v}'"), |n| format!("{:.6}", n + 0.0))
}
fn judged(db: &Connection, sql: &str) -> Vec<Vec<String>> {
    let mut s = db.prepare(sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    let n = s.column_count();
    s.query_map([], |r| {
        (0..n)
            .map(|i| {
                Ok(match r.get_ref(i)? {
                    ValueRef::Integer(x) => cell(&x.to_string()),
                    ValueRef::Real(x) => cell(&x.to_string()),
                    ValueRef::Text(t) => cell(std::str::from_utf8(t).unwrap()),
                    _ => "-".into(),
                })
            })
            .collect()
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}
fn told(r: &QueryResult) -> Vec<Vec<String>> {
    r.rows
        .iter()
        .map(|r| {
            r.iter()
                .map(|v| match v {
                    Value::Null => "-".into(),
                    Value::String(s) => cell(s),
                    v => cell(&v.to_string()),
                })
                .collect()
        })
        .collect()
}

/// (with a dot, with the joins written out)
const QUESTIONS: &[(&str, &str)] = &[
    // Rows without a partner stay, and no name collides although all four tables have one.
    ("SELECT id, name, client.name FROM sales", "SELECT s.id, s.name, c.name FROM sales s LEFT JOIN clients c ON c.nr = s.client"),
    ("SELECT id, client.city.name FROM sales", "SELECT s.id, t.name FROM sales s LEFT JOIN clients c ON c.nr = s.client LEFT JOIN cities t ON t.id = c.city"),
    // Two ways to one table are two things.
    (
        "SELECT id, seller.name, client.seller.name, seller.boss.name FROM sales",
        "SELECT s.id, a.name, b.name, d.name FROM sales s LEFT JOIN staff a ON a.id = s.seller LEFT JOIN clients c ON c.nr = s.client LEFT JOIN staff b ON b.id = c.seller LEFT JOIN staff d ON d.id = a.boss",
    ),
    ("SELECT name, boss.boss.name FROM staff", "SELECT a.name, c.name FROM staff a LEFT JOIN staff b ON b.id = a.boss LEFT JOIN staff c ON c.id = b.boss"),
    ("SELECT client.name, SUM(amount), COUNT(*) FROM sales GROUP BY ALL", "SELECT c.name, SUM(s.amount), COUNT(*) FROM sales s LEFT JOIN clients c ON c.nr = s.client GROUP BY c.name"),
    (
        "SELECT client.city.name AS city, COUNT(*) AS n FROM sales GROUP BY client.city.name HAVING COUNT(client.name) > 0 ORDER BY client.city.name NULLS FIRST",
        "SELECT t.name, COUNT(*) FROM sales s LEFT JOIN clients c ON c.nr = s.client LEFT JOIN cities t ON t.id = c.city GROUP BY t.name HAVING COUNT(c.name) > 0 ORDER BY t.name",
    ),
    (
        "SELECT id FROM sales WHERE client.name = 'Alfa' OR seller.name = 'Cy' ORDER BY client.name DESC NULLS LAST, id",
        "SELECT s.id FROM sales s LEFT JOIN clients c ON c.nr = s.client LEFT JOIN staff a ON a.id = s.seller WHERE c.name = 'Alfa' OR a.name = 'Cy' ORDER BY c.name DESC NULLS LAST, s.id",
    ),
    ("SELECT id FROM sales WHERE client.name IS NULL", "SELECT s.id FROM sales s LEFT JOIN clients c ON c.nr = s.client WHERE c.name IS NULL"),
    // Adding up lines: a path from the many to the one never counts twice.
    (
        "SELECT sale.client.name, SUM(pieces), COUNT(*) FROM lines GROUP BY 1",
        "SELECT c.name, SUM(l.pieces), COUNT(*) FROM lines l LEFT JOIN sales s ON s.id = l.sale LEFT JOIN clients c ON c.nr = s.client GROUP BY 1",
    ),
    // Next to other joins, of every kind and on either side.
    (
        "SELECT s.id, l.nr, s.client.name FROM sales s LEFT JOIN lines l ON l.sale = s.id",
        "SELECT s.id, l.nr, c.name FROM sales s LEFT JOIN clients c ON c.nr = s.client LEFT JOIN lines l ON l.sale = s.id",
    ),
    ("SELECT l.nr, s.client.name FROM lines l JOIN sales s ON l.sale = s.id", "SELECT l.nr, c.name FROM lines l JOIN sales s ON l.sale = s.id LEFT JOIN clients c ON c.nr = s.client"),
    (
        "SELECT l.nr, s.client.name FROM lines l LEFT JOIN sales s ON l.sale = s.id AND s.client.name = 'Alfa'",
        "SELECT l.nr, x.name FROM lines l LEFT JOIN (SELECT s.id, c.name FROM sales s JOIN clients c ON c.nr = s.client AND c.name = 'Alfa') x ON l.sale = x.id",
    ),
    ("SELECT s.id, c.name FROM sales s JOIN staff c ON c.id = s.client.seller", "SELECT s.id, a.name FROM sales s JOIN clients c ON c.nr = s.client JOIN staff a ON a.id = c.seller"),
    (
        "SELECT a.client.name, b.client.name FROM sales a, sales b WHERE a.id = b.id + 1",
        "SELECT c.name, d.name FROM sales a JOIN sales b ON a.id = b.id + 1 LEFT JOIN clients c ON c.nr = a.client LEFT JOIN clients d ON d.nr = b.client",
    ),
    // Inside, around and next to other queries.
    (
        "SELECT name FROM clients k WHERE EXISTS (SELECT 1 FROM sales WHERE client = k.nr AND seller.name = 'Bo')",
        "SELECT name FROM clients k WHERE EXISTS (SELECT 1 FROM sales s JOIN staff a ON a.id = s.seller WHERE s.client = k.nr AND a.name = 'Bo')",
    ),
    (
        "SELECT id FROM sales WHERE seller IN (SELECT id FROM staff WHERE staff.name = client.name OR boss.name = 'Ada')",
        "SELECT s.id FROM sales s LEFT JOIN clients c ON c.nr = s.client WHERE s.seller IN (SELECT a.id FROM staff a LEFT JOIN staff b ON b.id = a.boss WHERE a.name = c.name OR b.name = 'Ada')",
    ),
    (
        "WITH x AS (SELECT client.name AS who, amount FROM sales) SELECT who, SUM(amount) FROM x GROUP BY who",
        "SELECT c.name, SUM(s.amount) FROM sales s LEFT JOIN clients c ON c.nr = s.client GROUP BY c.name",
    ),
    (
        "SELECT client.name FROM sales UNION ALL SELECT boss.name FROM staff",
        "SELECT c.name FROM sales s LEFT JOIN clients c ON c.nr = s.client UNION ALL SELECT b.name FROM staff a LEFT JOIN staff b ON b.id = a.boss",
    ),
    ("SELECT *, client.name FROM sales", "SELECT s.*, c.name FROM sales s LEFT JOIN clients c ON c.nr = s.client"),
    (
        "SELECT DISTINCT client.city.name FROM sales ORDER BY client.city.name NULLS FIRST",
        "SELECT DISTINCT t.name FROM sales s LEFT JOIN clients c ON c.nr = s.client LEFT JOIN cities t ON t.id = c.city ORDER BY t.name",
    ),
    // The key itself: 99 has no partner.
    ("SELECT id, client.nr FROM sales", "SELECT s.id, c.nr FROM sales s LEFT JOIN clients c ON c.nr = s.client"),
    ("select ID, CLIENT.CITY.\"Order\" from SALES", "SELECT s.id, t.\"Order\" FROM sales s LEFT JOIN clients c ON c.nr = s.client LEFT JOIN cities t ON t.id = c.city"),
    ("SELECT id, SUM(amount) OVER (PARTITION BY client.name) FROM sales", "SELECT s.id, SUM(s.amount) OVER (PARTITION BY c.name) FROM sales s LEFT JOIN clients c ON c.nr = s.client"),
];

#[tokio::test(flavor = "multi_thread")]
async fn a_path_answers_like_its_joins() {
    let tmp = tempfile::tempdir().unwrap();
    let app = two(tmp.path()).await;
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(&format!("{SHOP}{CRM}")).unwrap();
    let mut bad = vec![];
    for (dot, joins) in QUESTIONS {
        let ordered = joins.contains("ORDER BY") && !joins.contains("OVER");
        let sorted = |mut rows: Vec<Vec<String>>| {
            if !ordered {
                rows.sort()
            }
            rows
        };
        let right = sorted(judged(&db, joins));
        match app.engine.sql(dot, &Params::new(), 1000, false).await {
            Err(e) => bad.push(format!("{dot}\n  {e:#}")),
            Ok(r) => {
                let is = sorted(told(&r));
                if is != right {
                    bad.push(format!("{dot}\n  is    {is:?}\n  right {right:?}\n  {}", r.read_as.unwrap_or_default()))
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} of {} are wrong:\n{}", bad.len(), QUESTIONS.len(), bad.join("\n\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_is_ordinary_sql() {
    let tmp = tempfile::tempdir().unwrap();
    let app = two(tmp.path()).await;
    let r = ask(&app, "SELECT id, client.name FROM sales").await;
    assert_eq!(r.columns, ["id", "client.name"], "called as it was written");
    // What ran can be read, and gives the same when it is run as it is.
    let exact = r.read_as.unwrap();
    assert!(exact.contains("LEFT JOIN"), "{exact}");
    let again = ask(&app, &exact).await;
    assert_eq!((again.rows, again.read_as), (r.rows, None));
    // What the answer rests on names the relationship, also when the join is written by hand.
    for sql in ["SELECT client.name FROM sales", "SELECT c.name FROM sales s JOIN clients c ON c.nr = s.client"] {
        let b = app.basis(&app.engine, "sql", sql, &Params::new()).await.unwrap();
        assert!(b.joins.len() == 1 && b.joins[0].known, "{sql}: {:?}", json!(b.joins));
    }
    // SQLite keeps the key unique, so nothing but the two tables is read.
    assert_eq!(r.source_calls.len(), 2, "{:?}", r.source_calls);
    // A condition reaches the other database.
    let r = ask(&app, "SELECT id FROM sales WHERE client.name = 'Alfa'").await;
    assert!(r.source_calls.iter().any(|c| c.rows == 1 && c.statement.contains("clients")), "{:?}", r.source_calls);

    // A query that worked means what it meant: a table wins over a column of the same name.
    let r = ask(&app, "SELECT client.name FROM staff client WHERE client.id = 1").await;
    assert_eq!((r.rows, r.columns), (vec![vec![json!("Ada")]], vec!["name".to_string()]));

    // And so does the name of a schema.
    let r = ask(&app, "SELECT main.staff.name, shop.main.staff.id FROM shop.main.staff ORDER BY 2").await;
    assert_eq!(r.rows[0], [json!("Ada"), json!(1)]);

    // A view keeps the joins, so a relationship that is taken back later changes nothing.
    let p = app
        .propose_view(
            ViewSpec {
                name: "by_client".into(),
                title: "By client".into(),
                description: "Sales of each client.".into(),
                sql: "SELECT client.name AS client, COUNT(*) AS n FROM sales GROUP BY ALL".into(),
                domain: "default".into(),
                ..serde_json::from_value(json!({"name": "", "title": "", "description": "", "domain": "", "sql": ""})).unwrap()
            },
            "human:test",
        )
        .await
        .unwrap();
    app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
    assert!(app.views()[0].sql.contains("LEFT JOIN"));
    assert_eq!(ask(&app, "SELECT n FROM by_client WHERE client = 'Alfa'").await.rows, [[json!(2)]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_says_why_it_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let app = two(tmp.path()).await;
    let sql = "SELECT client.nam FROM sales";
    let p = wrong(&app, sql).await;
    assert_eq!((p.message.as_str(), &sql[p.range.clone().unwrap()]), ("client leads to clients, which has no column nam.", "client.nam"));
    assert_eq!(ask(&app, &p.fixes[0].query).await.row_count, 7, "{p:?}");
    let p = wrong(&app, "SELECT amount.name FROM sales").await;
    assert!(p.message.starts_with("amount leads nowhere yet"), "{p:?}");
    let p = wrong(&app, "SELECT client.name FROM sales a JOIN sales b ON a.id = b.id").await;
    assert_eq!((p.message.as_str(), p.fixes.len()), ("Several tables here have a column client. Say which one.", 2));
    ask(&app, &p.fixes[1].query).await;

    // A key that is there twice would count rows twice, so there is no answer instead.
    relate(&app, &[("sales", "seller", "codes", "code")]).await;
    let p = wrong(&app, "SELECT seller.word, SUM(amount) FROM sales GROUP BY ALL").await;
    assert_eq!(p.message, "codes has several rows with one code, so seller does not say which one is meant.");

    // Somebody who may not read a column does not read it through a path either.
    let clients = app.tables_with("clients");
    let all = ["sales", "clients", "staff"].iter().flat_map(|t| {
        let t = app.tables_with(t);
        t.columns.iter().map(|c| t.column_ref(&c.name)).collect::<Vec<_>>()
    });
    let closed = clients.column_ref("name");
    let some = app.engine.limited(Arc::new(Readable { open: all.filter(|c| *c != closed).collect(), closed: [closed].into() }));
    assert!(some.sql("SELECT id, client.nr FROM sales", &Params::new(), 10, false).await.is_ok());
    for sql in ["SELECT client.name FROM sales", "SELECT id FROM sales WHERE client.name = 'Alfa'"] {
        let e = some.sql(sql, &Params::new(), 10, false).await.err().unwrap();
        assert!(format!("{e:#}").contains("may not read"), "{e:#}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_goes_on_in_the_graph() {
    let tmp = tempfile::tempdir().unwrap();
    let app = two(tmp.path()).await;
    crate::review::switch(&app, &iri(&app, "sales", "country"), true).await.unwrap();
    for (dot, call) in [
        ("SELECT country.label, COUNT(*) AS n FROM sales GROUP BY ALL ORDER BY n DESC, 1", "SELECT LABEL(country), COUNT(*) AS n FROM sales GROUP BY ALL ORDER BY n DESC, 1"),
        (
            "SELECT country.label AS c, COUNT(*) FROM sales GROUP BY country.label ORDER BY country.label",
            "SELECT LABEL(country) AS c, COUNT(*) FROM sales GROUP BY LABEL(country) ORDER BY LABEL(country)",
        ),
        ("SELECT id FROM sales WHERE country.label = 'Germany' ORDER BY id", "SELECT id FROM sales WHERE LABEL(country) = 'Germany' ORDER BY id"),
        ("SELECT id, country.entity AS e FROM sales ORDER BY id", "SELECT id, ENTITY(country) AS e FROM sales ORDER BY id"),
        // Through a table first.
        ("SELECT nr, sale.country.label FROM lines ORDER BY nr", "SELECT l.nr, LABEL(s.country) FROM lines l LEFT JOIN sales s ON s.id = l.sale ORDER BY l.nr"),
    ] {
        let (a, b) = (ask(&app, dot).await, ask(&app, call).await);
        assert_eq!(a.rows, b.rows, "{dot}\n{:?}", a.read_as);
        assert!(a.rows.iter().any(|r| r.iter().any(|v| !v.is_null())), "{dot}");
    }
    assert_eq!(ask(&app, "SELECT country.label FROM sales").await.columns, ["country.label"]);
    let r = ask(&app, "SELECT id FROM sales WHERE country.label = 'Germany'").await;
    assert_eq!(r.row_count, 4, "DE, Germany and Deutschland");
    assert!(r.source_calls[0].pushed_filters.iter().any(|f| f.contains("Deutschland")), "{:?}", r.source_calls);
}

/// Whatever reads SQL reads paths: metrics, views, SPARQL. And two systems that write one key
/// differently still mean the same row.
#[tokio::test(flavor = "multi_thread")]
async fn a_path_goes_together_with_everything_else() {
    let tmp = tempfile::tempdir().unwrap();
    let app = two(tmp.path()).await;
    relate(&app, &[("notes", "partner", "partners", "code")]).await;
    assert_eq!(ask(&app, "SELECT nr, partner.title FROM notes ORDER BY nr").await.rows, [[json!(1), json!("Long")], [json!(2), json!("Short")], [json!(3), Value::Null]]);

    let spec = invariant_semantic::metrics::MetricSpec {
        title: "Turnover".into(),
        definition: "All that was sold.".into(),
        domain: "default".into(),
        sql: "SELECT SUM(amount) FROM shop.main.sales".into(),
        ..Default::default()
    };
    let p = app.propose_metric(spec, "human:test").await.unwrap();
    app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
    let r = ask(&app, "SELECT client.name AS client, METRIC(turnover) AS t FROM sales WHERE client.name IS NOT NULL GROUP BY client.name ORDER BY 1").await;
    assert_eq!(r.rows, [[json!("Alfa"), json!(201.0)], [json!("Beta"), Value::Null], [json!("Zed"), json!(-15.75)]]);

    let (out, ..) = app.engine.sparql("SELECT ?who { SQL_TABLE(\"SELECT client.name AS who FROM sales WHERE id = 1\") }", &Params::new()).await.unwrap();
    let invariant_semantic::store::SparqlOutput::Table(t) = out else { panic!("a table") };
    assert_eq!(invariant_semantic::store::term_plain(t.rows[0][0].as_ref().unwrap()), "Alfa");

    crate::review::switch(&app, &iri(&app, "sales", "country"), true).await.unwrap();
    let view = ViewSpec {
        name: "places".into(),
        title: "Places".into(),
        description: "Where sales go.".into(),
        domain: "default".into(),
        ..serde_json::from_value(json!({"name": "", "title": "", "domain": "", "sql": "SELECT id, country FROM sales"})).unwrap()
    };
    let p = app.propose_view(view, "human:test").await.unwrap();
    app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
    assert_eq!(ask(&app, "SELECT COUNT(*) FROM places WHERE country.label = 'Germany'").await.rows, [[json!(4)]]);
}
