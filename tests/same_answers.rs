//! One question asked in SQL, in SPARQL and in both together has one answer: the one SQLite gives
//! when it is asked directly. The data has what usually goes wrong: missing values, equal rows,
//! empty text, keys without a partner, several partners for one key, and no rows at all.

use crate::discovery::connect;
use invariant_engine::app::App;
use invariant_query::hybrid::Params;
use invariant_semantic::oxigraph::model::Term;
use invariant_semantic::store::SparqlOutput;
use rusqlite::{Connection, types::ValueRef};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;

const SHOP: &str = "
    CREATE TABLE sales (id INTEGER PRIMARY KEY, client INTEGER, state TEXT, amount REAL, pieces INTEGER, day TEXT);
    INSERT INTO sales VALUES (1,10,'paid',100.5,2,'2026-01-05'),(2,10,'paid',100.5,2,'2026-01-05'),(3,11,'open',NULL,1,'2026-01-06'),(4,NULL,'paid',20.25,NULL,'2026-02-01'),
        (5,99,'paid',7,3,'2026-02-02'),(6,12,NULL,-15.75,1,NULL),(7,12,'',0,0,'2026-02-03'),(8,13,'open',300,10,'2026-03-01'),(9,11,'paid',12.5,5,'2026-03-02'),(10,10,'lost',NULL,NULL,'2026-03-03');
    CREATE TABLE tags (nr INTEGER PRIMARY KEY, sale INTEGER, tag TEXT);
    INSERT INTO tags VALUES (1,1,'gift'),(2,1,'fast'),(3,2,'gift'),(4,4,'fast'),(5,4,'fast'),(6,77,'gift'),(7,8,NULL);
    CREATE TABLE refunds (id INTEGER PRIMARY KEY, amount REAL);";
const CRM: &str = "
    CREATE TABLE clients (nr INTEGER PRIMARY KEY, name TEXT, city TEXT, grade INTEGER);
    INSERT INTO clients VALUES (10,'Añil & Söhne','Köln',1),(11,'O''Brien \"Ltd\"','Cork',NULL),(12,'Zed',NULL,2),(13,'Zed','Köln',2),(14,'Nobody','Oslo',3);";

struct Question {
    what: &'static str,
    /// For SQLite, with the tables under their plain names.
    judge: &'static str,
    /// The other ways to ask. The judge's own SQL is asked as well.
    ways: &'static [Way],
    /// How many rows may be read from the databases at most, for each way.
    rows: usize,
}

enum Way {
    Sql(&'static str),
    Sparql(&'static str),
}
use Way::*;

const QUESTIONS: &[Question] = &[
    Question {
        what: "rows with missing values",
        judge: "SELECT id, client, amount FROM sales",
        rows: 10,
        ways: &[
            Sparql("SELECT ?id ?client ?amount { ?s sales:id ?id . OPTIONAL { ?s sales:client ?client } OPTIONAL { ?s sales:amount ?amount } }"),
            Sql("SELECT * FROM SPARQL_TABLE('SELECT ?id ?client ?amount { ?s sales:id ?id . OPTIONAL { ?s sales:client ?client } OPTIONAL { ?s sales:amount ?amount } }')"),
            Sparql("SELECT ?id ?client ?amount { SQL_TABLE(\"SELECT id, client, amount FROM sales\") }"),
        ],
    },
    Question {
        what: "equal rows stay",
        judge: "SELECT client, amount, pieces FROM sales WHERE client = 10 AND amount IS NOT NULL",
        rows: 2,
        ways: &[
            Sparql("SELECT ?client ?amount ?pieces { ?s sales:client ?client ; sales:amount ?amount ; sales:pieces ?pieces . FILTER(?client = 10) }"),
            Sparql("SELECT ?client ?amount ?pieces { SQL_TABLE(\"SELECT client, amount, pieces FROM sales WHERE client = 10 AND amount IS NOT NULL\") }"),
            Sql("SELECT * FROM SPARQL_TABLE('SELECT ?client ?amount ?pieces { ?s sales:client ?client ; sales:amount ?amount ; sales:pieces ?pieces . FILTER(?client = 10) }')"),
        ],
    },
    Question {
        what: "each only once",
        judge: "SELECT DISTINCT client, amount FROM sales WHERE client IS NOT NULL AND amount IS NOT NULL",
        rows: 7,
        ways: &[Sparql("SELECT DISTINCT ?client ?amount { ?s sales:client ?client ; sales:amount ?amount }")],
    },
    Question { what: "empty text is a value", judge: "SELECT id FROM sales WHERE state = ''", rows: 1, ways: &[Sparql("SELECT ?id { ?s sales:id ?id ; sales:state '' }")] },
    Question {
        what: "not equal leaves out what is missing",
        judge: "SELECT id FROM sales WHERE state <> 'paid'",
        rows: 4,
        ways: &[Sparql("SELECT ?id { ?s sales:id ?id ; sales:state ?x . FILTER(?x != 'paid') }")],
    },
    Question {
        what: "what is missing",
        judge: "SELECT id FROM sales WHERE state IS NULL OR amount IS NULL",
        rows: 10,
        ways: &[Sparql("SELECT ?id { ?s sales:id ?id . OPTIONAL { ?s sales:state ?x } OPTIONAL { ?s sales:amount ?a } FILTER(!BOUND(?x) || !BOUND(?a)) }")],
    },
    Question {
        what: "a join of two databases",
        judge: "SELECT s.id, c.name FROM sales s JOIN clients c ON c.nr = s.client",
        rows: 18,
        ways: &[
            Sparql("SELECT ?id ?name { ?s sales:id ?id ; sales:client ?nr . ?c clients:nr ?nr ; clients:name ?name }"),
            Sql("SELECT s.id, c.name FROM sales s JOIN SPARQL_TABLE('SELECT ?nr ?name { ?c clients:nr ?nr ; clients:name ?name }') c ON c.nr = s.client"),
            Sparql("SELECT ?id ?name { SQL_TABLE(\"SELECT id, client AS nr FROM sales\") ?c clients:nr ?nr ; clients:name ?name }"),
            Sparql("SELECT ?id ?name { ?s sales:id ?id ; sales:client ?nr . SQL_TABLE(\"SELECT nr, name FROM clients\") }"),
        ],
    },
    Question {
        what: "a join that keeps what has no partner",
        judge: "SELECT s.id, c.city FROM sales s LEFT JOIN clients c ON c.nr = s.client",
        rows: 20,
        ways: &[
            Sparql("SELECT ?id ?city { ?s sales:id ?id . OPTIONAL { ?s sales:client ?nr . ?c clients:nr ?nr ; clients:city ?city } }"),
            Sql("SELECT s.id, c.city FROM sales s LEFT JOIN SPARQL_TABLE('SELECT ?nr ?city { ?c clients:nr ?nr . OPTIONAL { ?c clients:city ?city } }') c ON c.nr = s.client"),
        ],
    },
    Question {
        what: "several partners for one row",
        judge: "SELECT s.id, t.tag FROM sales s JOIN tags t ON t.sale = s.id",
        rows: 17,
        ways: &[Sparql("SELECT ?id ?tag { ?s sales:id ?id . ?t tags:sale ?id . OPTIONAL { ?t tags:tag ?tag } }")],
    },
    Question {
        what: "those without a partner",
        judge: "SELECT nr FROM clients c WHERE NOT EXISTS (SELECT 1 FROM sales s WHERE s.client = c.nr)",
        rows: 15,
        ways: &[
            Sparql("SELECT ?nr { ?c clients:nr ?nr . FILTER NOT EXISTS { ?s sales:client ?nr } }"),
            Sparql("SELECT ?nr { ?c clients:nr ?nr . MINUS { SQL_TABLE(\"SELECT client AS nr FROM sales WHERE client IS NOT NULL\") } }"),
            Sql("SELECT c.nr FROM clients c LEFT ANTI JOIN SPARQL_TABLE('SELECT ?client { ?s sales:client ?client }') s ON s.client = c.nr"),
        ],
    },
    Question {
        what: "sums of groups, with a group that has none",
        judge: "SELECT state, COUNT(*), COUNT(amount), SUM(amount), AVG(amount), MIN(pieces), MAX(pieces) FROM sales WHERE state IS NOT NULL AND state <> 'lost' GROUP BY state",
        rows: 16,
        ways: &[Sql(
            "SELECT t.state, COUNT(*), COUNT(s.amount), SUM(s.amount), AVG(s.amount), MIN(s.pieces), MAX(s.pieces) FROM sales s JOIN SPARQL_TABLE('SELECT DISTINCT ?state { ?s sales:state ?state . FILTER(?state != \"lost\") }') t ON t.state = s.state GROUP BY t.state",
        )],
    },
    // The standard gives no total when a value is unbound, so the query says what counts instead.
    Question {
        what: "totals over what may be missing",
        judge: "SELECT state, COUNT(*), COUNT(amount), TOTAL(amount) FROM sales WHERE state IS NOT NULL GROUP BY state",
        rows: 9,
        ways: &[Sparql("SELECT ?state (COUNT(*) AS ?n) (COUNT(?a) AS ?m) (SUM(COALESCE(?a, 0)) AS ?sum) { ?s sales:state ?state . OPTIONAL { ?s sales:amount ?a } } GROUP BY ?state")],
    },
    Question {
        what: "a sum over two databases is not counted twice",
        judge: "SELECT c.city, SUM(s.amount), COUNT(DISTINCT s.client) FROM sales s JOIN clients c ON c.nr = s.client WHERE c.city IS NOT NULL AND s.amount IS NOT NULL GROUP BY c.city",
        rows: 18,
        ways: &[
            Sparql("SELECT ?city (SUM(?a) AS ?sum) (COUNT(DISTINCT ?nr) AS ?n) { ?s sales:client ?nr ; sales:amount ?a . ?c clients:nr ?nr ; clients:city ?city } GROUP BY ?city"),
            Sql(
                "SELECT c.city, SUM(s.amount), COUNT(DISTINCT s.client) FROM sales s JOIN SPARQL_TABLE('SELECT ?nr ?city { ?c clients:nr ?nr ; clients:city ?city }') c ON c.nr = s.client WHERE s.amount IS NOT NULL GROUP BY c.city",
            ),
            Sparql(
                "SELECT ?city (SUM(?amount) AS ?sum) (COUNT(DISTINCT ?nr) AS ?n) { SQL_TABLE(\"SELECT id, client AS nr, amount FROM sales WHERE amount IS NOT NULL\") ?c clients:nr ?nr ; clients:city ?city } GROUP BY ?city",
            ),
        ],
    },
    Question {
        what: "groups that fulfil a condition",
        judge: "SELECT client, SUM(amount) FROM sales WHERE client IS NOT NULL AND amount IS NOT NULL GROUP BY client HAVING COUNT(*) > 1",
        rows: 7,
        ways: &[Sparql("SELECT ?c (SUM(?a) AS ?t) { ?s sales:client ?c ; sales:amount ?a } GROUP BY ?c HAVING(COUNT(*) > 1)")],
    },
    Question {
        what: "different values",
        judge: "SELECT COUNT(DISTINCT tag), COUNT(tag), COUNT(*) FROM tags",
        rows: 7,
        ways: &[Sparql("SELECT (COUNT(DISTINCT ?x) AS ?a) (COUNT(?x) AS ?b) (COUNT(*) AS ?c) { ?t tags:nr ?nr . OPTIONAL { ?t tags:tag ?x } }")],
    },
    Question {
        what: "counting nothing",
        judge: "SELECT COUNT(*) FROM refunds",
        rows: 1,
        ways: &[
            Sparql("SELECT (COUNT(*) AS ?n) { ?s refunds:id ?id }"),
            Sparql("SELECT (COUNT(*) AS ?n) { SQL_TABLE(\"SELECT id FROM refunds\") }"),
            Sql("SELECT COUNT(*) FROM SPARQL_TABLE('SELECT ?id { ?s refunds:id ?id }')"),
        ],
    },
    Question {
        what: "groups of nothing",
        judge: "SELECT id, SUM(amount) FROM refunds GROUP BY id",
        rows: 0,
        ways: &[Sparql("SELECT ?id (SUM(?a) AS ?t) { ?s refunds:id ?id ; refunds:amount ?a } GROUP BY ?id")],
    },
    Question {
        what: "names with other letters and signs",
        judge: "SELECT nr FROM clients WHERE name IN ('Añil & Söhne', 'O''Brien \"Ltd\"')",
        rows: 2,
        ways: &[Sparql("SELECT ?nr { ?c clients:nr ?nr ; clients:name ?n . FILTER(?n IN ('Añil & Söhne', \"O'Brien \\\"Ltd\\\"\")) }")],
    },
    // Sorting is done here, so every row that could be among them is read.
    Question {
        what: "the largest",
        judge: "SELECT id, amount FROM sales WHERE amount IS NOT NULL ORDER BY amount DESC, id LIMIT 3",
        rows: 8,
        ways: &[Sparql("SELECT ?id ?a { ?s sales:id ?id ; sales:amount ?a } ORDER BY DESC(?a) ?id LIMIT 3")],
    },
    Question {
        what: "a span of days",
        judge: "SELECT id FROM sales WHERE day >= '2026-02-01' AND day < '2026-03-01'",
        rows: 4,
        ways: &[Sparql("SELECT ?id { ?s sales:id ?id ; sales:day ?d . FILTER(?d >= '2026-02-01' && ?d < '2026-03-01') }")],
    },
    Question {
        what: "calculated values",
        judge: "SELECT id, amount * pieces - 1 FROM sales WHERE amount IS NOT NULL AND pieces IS NOT NULL",
        rows: 10,
        ways: &[Sparql("SELECT ?id (?a * ?p - 1 AS ?x) { ?s sales:id ?id ; sales:amount ?a ; sales:pieces ?p }")],
    },
    Question {
        what: "one or the other",
        judge: "SELECT id FROM sales WHERE client = 12 UNION ALL SELECT id FROM sales WHERE amount < 1",
        rows: 5,
        ways: &[Sparql("SELECT ?id { { ?s sales:id ?id ; sales:client 12 } UNION { ?s sales:id ?id ; sales:amount ?a . FILTER(?a < 1) } }")],
    },
    Question {
        what: "totals of a joined total",
        judge: "SELECT c.name, t.total FROM clients c JOIN (SELECT client, SUM(amount) AS total FROM sales WHERE amount IS NOT NULL GROUP BY client) t ON t.client = c.nr",
        rows: 15,
        ways: &[
            Sparql("SELECT ?name ?t { ?c clients:nr ?nr ; clients:name ?name . { SELECT ?nr (SUM(?a) AS ?t) { ?s sales:client ?nr ; sales:amount ?a } GROUP BY ?nr } }"),
            Sql("SELECT c.name, t.total FROM clients c JOIN SPARQL_TABLE('SELECT ?nr (SUM(?a) AS ?total) { ?s sales:client ?nr ; sales:amount ?a } GROUP BY ?nr') t ON t.nr = c.nr"),
        ],
    },
];

/// Text for a value, whichever way it came. Numbers compare by value.
fn cell(v: &str) -> String {
    v.parse::<f64>().map_or_else(|_| format!("'{v}'"), |n| format!("{:.6}", n + 0.0))
}

fn sorted(mut rows: Vec<Vec<String>>, ordered: bool) -> Vec<Vec<String>> {
    if !ordered {
        rows.sort();
    }
    rows
}

fn judged(db: &Connection, sql: &str) -> Vec<Vec<String>> {
    let mut s = db.prepare(sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    let n = s.column_count();
    s.query_map([], |r| {
        (0..n)
            .map(|i| {
                Ok(match r.get_ref(i)? {
                    ValueRef::Null => "-".into(),
                    ValueRef::Integer(x) => cell(&x.to_string()),
                    ValueRef::Real(x) => cell(&x.to_string()),
                    ValueRef::Text(t) => cell(std::str::from_utf8(t).unwrap()),
                    ValueRef::Blob(_) => "blob".into(),
                })
            })
            .collect()
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

async fn asked(app: &App, way: &Way) -> anyhow::Result<(Vec<Vec<String>>, usize, String)> {
    let (rows, calls) = match way {
        Sql(q) => {
            let r = app.engine.sql(q, &Params::new(), 1000, false).await?;
            (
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
                    .collect(),
                r.source_calls,
            )
        }
        Sparql(q) => {
            let (out, calls, _, _) = app.engine.sparql(q, &Params::new()).await?;
            let SparqlOutput::Table(t) = out else { anyhow::bail!("no table") };
            (
                t.rows
                    .iter()
                    .map(|r| {
                        r.iter()
                            .map(|v| match v {
                                None => "-".into(),
                                Some(Term::Literal(l)) => cell(l.value()),
                                Some(t) => t.to_string(),
                            })
                            .collect()
                    })
                    .collect(),
                calls,
            )
        }
    };
    Ok((rows, calls.iter().map(|c| c.rows).sum(), calls.iter().map(|c| format!("{} rows: {}", c.rows, c.statement)).collect::<Vec<_>>().join("\n")))
}

#[tokio::test(flavor = "multi_thread")]
async fn every_way_to_ask_gives_one_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let app = two(tmp.path()).await;
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(&format!("{SHOP}{CRM}")).unwrap();
    let (mut wrong, mut n) = (vec![], 0);
    for q in QUESTIONS {
        let ordered = q.judge.contains("ORDER BY");
        let right = sorted(judged(&db, q.judge), ordered);
        // TOTAL is a word of SQLite only.
        let own = Sql(q.judge);
        for way in (!q.judge.contains("TOTAL(")).then_some(&own).into_iter().chain(q.ways) {
            let text = match way {
                Sql(t) | Sparql(t) => t,
            };
            n += 1;
            match asked(&app, way).await {
                Err(e) => wrong.push(format!("{}: {text}\n  {e:#}", q.what)),
                Ok((rows, read, sent)) => {
                    let rows = sorted(rows, ordered);
                    if rows != right {
                        wrong.push(format!("{}: {text}\n  is    {rows:?}\n  right {right:?}\n{sent}", q.what));
                    } else if read > q.rows {
                        wrong.push(format!("{}: {text}\n  reads {read} rows instead of {}\n{sent}", q.what, q.rows));
                    }
                }
            }
        }
    }
    println!("{} questions, asked in {n} ways", QUESTIONS.len());
    assert!(wrong.is_empty(), "{} of {n} are wrong:\n{}", wrong.len(), wrong.join("\n\n"));
}

async fn two(dir: &Path) -> Arc<App> {
    for (name, sql) in [("shop", SHOP), ("crm", CRM)] {
        Connection::open(dir.join(format!("{name}.db"))).unwrap().execute_batch(sql).unwrap();
    }
    connect(dir, &[("shop", "Shop"), ("crm", "Clients")]).await
}

/// Two columns of one name are two columns: the answer goes by their places.
#[tokio::test(flavor = "multi_thread")]
async fn columns_with_one_name_keep_their_values() {
    let tmp = tempfile::tempdir().unwrap();
    let app = two(tmp.path()).await;
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(&format!("{SHOP}{CRM}")).unwrap();
    for q in ["SELECT t.nr, c.nr FROM tags t JOIN sales s ON s.id = t.sale LEFT JOIN clients c ON c.nr = s.client", "SELECT a.id, b.id, a.state, b.state FROM sales a JOIN sales b ON b.id = a.id + 1"]
    {
        let r = app.engine.sql(q, &Params::new(), 100, false).await.unwrap();
        assert_eq!(r.columns[0], r.columns[1]);
        assert_eq!(sorted(asked(&app, &Sql(q)).await.unwrap().0, false), sorted(judged(&db, q), false), "{q}");
    }
    // In SPARQL a name is one variable, so there the query has to say which is which.
    let q = "SELECT ?id { SQL_TABLE(\"SELECT a.id, b.id FROM sales a JOIN sales b ON b.id = a.id + 1\") }";
    for e in [app.engine.sparql(q, &Params::new()).await.err().unwrap(), app.engine.check_sparql(q, &Params::new()).await.err().unwrap()] {
        assert!(format!("{e:#}").contains("two columns for ?id"), "{e:#}");
    }
}
