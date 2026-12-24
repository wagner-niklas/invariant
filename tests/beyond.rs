//! Large workloads: none of them may be cut, refused or left out. See `docs/limits.md`.

use crate::discovery::connect;
use crate::properties::{agree, column, property};
use crate::review::publish_all;
use invariant_engine::app::App;
use invariant_engine::discovery::extraction::As;
use invariant_engine::discovery::properties::{PropertyRole, Spec};
use invariant_query::hybrid::QueryResult;
use invariant_semantic::documentation::Change;
use invariant_semantic::review::{ProposalKind, Status};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MB: usize = 1 << 20;

/// A database with these tables: columns, and the rows by their number.
fn table(dir: &Path, name: &str, columns: &str, rows: usize, row: impl Fn(usize) -> Vec<String>) {
    let mut db = Connection::open(dir.join("data.db")).unwrap();
    let all = db.transaction().unwrap();
    all.execute_batch(&format!("CREATE TABLE {name} ({columns})")).unwrap();
    for i in 0..rows {
        let values = row(i);
        let marks = vec!["?"; values.len()].join(",");
        all.prepare_cached(&format!("INSERT INTO {name} VALUES ({marks})")).unwrap().execute(rusqlite::params_from_iter(values)).unwrap();
    }
    all.commit().unwrap();
}

async fn ask(app: &App, sql: &str, rows: usize) -> anyhow::Result<QueryResult> {
    app.engine.sql(sql, &Default::default(), rows, false).await
}

async fn number(app: &App, sql: &str) -> i64 {
    ask(app, sql, 10).await.unwrap_or_else(|e| panic!("{sql}: {e:#}")).rows[0][0].as_i64().unwrap()
}

/// Rows, nesting and memory: 100,000 rows, two levels and "too many rows" were the ends before.
#[tokio::test(flavor = "multi_thread")]
async fn queries_end_where_the_memory_ends() {
    let tmp = tempfile::tempdir().unwrap();
    table(tmp.path(), "events", "id INTEGER PRIMARY KEY, kind TEXT, amount INTEGER", 250_000, |i| vec![i.to_string(), format!("kind {}", i % 7), (i % 1000).to_string()]);
    let app = connect(tmp.path(), &[("data", "Data")]).await;
    let r = ask(&app, "SELECT id, kind FROM data.main.events", 240_000).await.unwrap();
    assert_eq!((r.rows.len(), r.truncated), (240_000, true), "as many as asked for, and it says that there are more");
    let r = ask(&app, "SELECT id FROM data.main.events", 1_000_000).await.unwrap();
    assert_eq!((r.rows.len(), r.truncated), (250_000, false));

    // SQL in SPARQL in SQL, five times.
    let mut q = "SELECT count(*) AS n FROM data.main.events".to_string();
    for _ in 0..5 {
        q = format!("SELECT n FROM SPARQL_TABLE('SELECT ?n WHERE {{ SQL_TABLE(\"{}\") }}')", q.replace('\\', "\\\\").replace('"', "\\\"").replace('\'', "''"));
    }
    match ask(&app, &q, 10).await {
        Ok(r) => assert_eq!(r.rows[0][0].to_string().trim_matches('"'), "250000"),
        Err(e) => panic!("{q}\n{e:#}"),
    }

    // With little memory a large answer is refused with the reason. Sorting goes to the disk, and
    // the same rows can still be written out one after the other.
    app.engine.allow_memory(24 * MB);
    let no = ask(&app, "SELECT a.id, a.kind, b.kind AS other, a.amount FROM data.main.events a JOIN data.main.events b ON a.id = b.id", 1_000_000).await.unwrap_err();
    assert!(format!("{no:#}").contains("24 MB"), "{no:#}");
    assert_eq!(number(&app, "SELECT max(n) FROM (SELECT id, row_number() OVER (ORDER BY amount, id) AS n FROM data.main.events)").await, 250_000);
}

/// Nobody waits for it any more, so it ends: the server is free for the next one at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_query_ends_when_nobody_waits() {
    let tmp = tempfile::tempdir().unwrap();
    table(tmp.path(), "events", "id INTEGER PRIMARY KEY, amount INTEGER", 30_000, |i| vec![i.to_string(), (i % 1000).to_string()]);
    let app = connect(tmp.path(), &[("data", "Data")]).await;
    let long = "SELECT sum(a.amount * b.amount % 7) FROM data.main.events a, data.main.events b, data.main.events c WHERE a.amount + b.amount + c.amount <> 1";
    assert!(tokio::time::timeout(Duration::from_millis(300), ask(&app, long, 10)).await.is_err());
    let sparql = "SELECT (COUNT(*) AS ?n) WHERE { GRAPH ?g { ?a ?p ?b } GRAPH ?h { ?c ?q ?d } GRAPH ?i { ?e ?r ?f } GRAPH ?j { ?k ?l ?m } }";
    assert!(tokio::time::timeout(Duration::from_millis(300), app.engine.sparql(sparql, &Default::default())).await.is_err());
    let t = Instant::now();
    assert_eq!(number(&app, "SELECT count(*) FROM data.main.events").await, 30_000);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

/// 20 values of one property and 500 values of a dictionary were kept, and whole numbers had none.
#[tokio::test(flavor = "multi_thread")]
async fn every_value_is_kept() {
    let tmp = tempfile::tempdir().unwrap();
    // One machine with 130 spare parts, and 3,000 machines.
    table(tmp.path(), "machines", "machine_no TEXT PRIMARY KEY, plant INTEGER", 3_000, |i| vec![format!("M-{i:05}"), (40_000 + i).to_string()]);
    table(tmp.path(), "parts", "machine_no TEXT, spare TEXT", 3_200, |i| vec![format!("M-{:05}", i.saturating_sub(129)), format!("SP {i:05}")]);
    let app = connect(tmp.path(), &[("data", "Data")]).await;
    let slug = app.new_type("Machine", &[column(&app, "machines.machine_no"), column(&app, "parts.machine_no")], None).unwrap();
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(&app).await;
    let spec = Spec { title: "Spare part".into(), role: PropertyRole::Attribute, datatype: Some("string".into()), columns: vec![column(&app, "parts.spare")], ..Default::default() };
    let p = app.propose_property(&slug, spec, "human:test").await.unwrap();
    agree(&app, p).await;
    publish_all(&app).await;
    let first = app.entity_set(&app.entity_type(&slug).unwrap().list).into_iter().find(|e| e.label == "M-00000").unwrap().iri;
    let of = property(&app, &slug, "Spare part").iri;
    let count = |app: Arc<App>| {
        let q = format!("SELECT (COUNT(DISTINCT ?v) AS ?n) WHERE {{ GRAPH ?g {{ <{first}> <{of}> ?v }} }}");
        async move { format!("{:?}", app.engine.sparql(&q, &Default::default()).await.unwrap().0) }
    };
    assert!(count(app.clone()).await.contains("\"130\""), "{}", count(app.clone()).await);

    // A person may choose a column of whole numbers with thousands of values.
    app.extract_as(&column(&app, "machines.plant"), As::Dictionary, "human:test").await.unwrap();
    publish_all(&app).await;
    assert!(
        app.entity_sets().iter().any(|s| s.values == 3_000 && s.columns.iter().any(|c| c.0.ends_with("/plant"))),
        "{:?}",
        app.entity_sets().iter().map(|s| (&s.title, s.values)).collect::<Vec<_>>()
    );

    // What could only be read in part, or not at all, takes nothing away.
    app.engine.allow_memory(MB / 4);
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    while app.entity_progress().running {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    println!("{:?}", app.entity_progress().errors);
    let taken = app.review.list().into_iter().filter(|p| p.status == Status::Pending && !p.removed.trim().is_empty()).map(|p| p.title).collect::<Vec<_>>();
    assert!(taken.is_empty(), "{taken:?}");
    app.engine.allow_memory(512 * MB);
    assert!(count(app.clone()).await.contains("\"130\""));
    assert_eq!(app.entity_type(&slug).unwrap().entries, 3_071, "71 are only in the other table");
}

/// 170 columns point at one key, and one table has 420 columns.
#[tokio::test(flavor = "multi_thread")]
async fn wide_and_many() {
    let tmp = tempfile::tempdir().unwrap();
    let code = |i: usize| format!("C{:05}", i * 7919 % 100_000);
    table(tmp.path(), "customers", "customer_no TEXT PRIMARY KEY, name TEXT", 3_000, |i| vec![code(i), format!("Name {i}")]);
    let wide: Vec<String> = (0..420).map(|c| if c % 6 == 0 { format!("party_{c} TEXT") } else { format!("figure_{c} REAL") }).collect();
    table(tmp.path(), "wide", &wide.join(", "), 400, |i| (0..420).map(|c| if c % 6 == 0 { code((i * 13 + c * 31) % 3_000) } else { format!("{}.5", i * c) }).collect());
    for t in 0..100 {
        table(tmp.path(), &format!("t{t}"), "id INTEGER PRIMARY KEY, who TEXT", 200, |i| vec![i.to_string(), code((i * 17 + t * 41) % 3_000)]);
    }
    let app = connect(tmp.path(), &[("data", "Data")]).await;
    let report = app.find_relations().await.unwrap();
    assert_eq!((report.left, report.skipped), (0, 0), "{report:?}");
    let found: BTreeSet<String> = app.review.list().into_iter().filter(|p| p.kind == ProposalKind::Relationship && p.object.ends_with("customers.customer_no")).map(|p| p.subject).collect();
    assert_eq!(found.len(), 170, "{found:?}");
}

/// Somebody ends a search, and the next one goes on where it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_can_be_stopped_and_goes_on() {
    let tmp = tempfile::tempdir().unwrap();
    let code = |i: usize| format!("C{:05}", i * 7919 % 100_000);
    table(tmp.path(), "customers", "customer_no TEXT PRIMARY KEY, name TEXT", 5_000, |i| vec![code(i), format!("Name {i}")]);
    for t in 0..60 {
        table(tmp.path(), &format!("t{t}"), "id INTEGER PRIMARY KEY, who TEXT", 2_000, |i| vec![i.to_string(), code((i * 17 + t * 41) % 5_000)]);
    }
    let app = connect(tmp.path(), &[("data", "Data")]).await;
    let search = |stop: bool| {
        let app = app.clone();
        async move {
            app.start_relations(false);
            if stop {
                app.relations.stop();
            }
            while app.relations.progress().running {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            app.relations.progress().last.unwrap()
        }
    };
    let found = |app: &App| app.review.list().into_iter().filter(|p| p.kind == ProposalKind::Relationship && p.status == Status::Pending).count();
    let first = search(true).await;
    assert!(first.stopped && first.left > 0, "{first:?}");
    let before = found(&app);
    let second = search(false).await;
    assert_eq!((second.stopped, second.left, found(&app)), (false, 0, 60), "{second:?}");
    // Stopping the next one takes nothing back.
    search(true).await;
    assert_eq!(found(&app), 60);
    println!("{before} were found before it was stopped");
}

/// 50 suggestions were made, and the others never.
#[tokio::test(flavor = "multi_thread")]
async fn suggestions_go_on() {
    let tmp = tempfile::tempdir().unwrap();
    // Names of one word that differ, so that each is a concept of its own.
    let word = |i: usize| format!("{}{}{}ex", ["ba", "de", "fi", "go", "lu"][i / 25], ["r", "l", "m", "n", "t"][i / 5 % 5], ["a", "e", "i", "o", "u"][i % 5]);
    for t in 0..120 {
        table(tmp.path(), &word(t), "a TEXT, b TEXT", 1, |_| vec!["x".into(), "y".into()]);
    }
    let app = connect(tmp.path(), &[("data", "Data")]).await;
    let concepts = |app: &App| app.review.list().into_iter().filter(|p| p.kind == ProposalKind::ConceptMatch && p.status == Status::Pending).count();
    for (all, later) in [(50, 70), (100, 20), (120, 0), (120, 0)] {
        let r = app.discover("data").await.unwrap();
        assert_eq!((concepts(&app), r["concepts_later"].as_u64()), (all, Some(later)), "{r}");
    }
}

/// 5,000 changes were the most that could wait together.
#[tokio::test(flavor = "multi_thread")]
async fn many_names_can_be_reviewed_together() {
    let tmp = tempfile::tempdir().unwrap();
    for t in 0..12 {
        let columns: Vec<String> = (0..500).map(|c| format!("c{c} TEXT")).collect();
        table(tmp.path(), &format!("t{t}"), &columns.join(", "), 1, |_| vec!["x".into(); 500]);
    }
    let app = connect(tmp.path(), &[("data", "Data")]).await;
    let (iris, meta) = (app.ks.iris.clone(), app.source_meta("data").unwrap());
    let changes: Vec<Change> = meta
        .tables
        .iter()
        .flat_map(|t| t.columns.iter().map(|c| iris.column(&t.column_ref(&c.name)).into_string()))
        .map(|iri| Change { iri, title: Some("Something".into()), ..Default::default() })
        .collect();
    assert_eq!(changes.len(), 6_000);
    let p = app.propose_names(&changes, "human:test").unwrap();
    app.approve_and_publish(&[p.id], "human:reviewer", None).await.unwrap();
    assert_eq!(
        app.ks.read().store.quads_for_pattern(None, Some(invariant_core::vocab::dct::TITLE), Some(invariant_semantic::oxigraph::model::Literal::from("Something").as_ref().into()), None).count(),
        6_000
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn history_is_read_to_its_end() {
    let tmp = tempfile::tempdir().unwrap();
    table(tmp.path(), "a", "x TEXT, y TEXT", 1, |_| vec!["1".into(), "2".into()]);
    let app = connect(tmp.path(), &[("data", "Data")]).await;
    let (x, y) = (column(&app, "a.x"), column(&app, "a.y"));
    let write = |iri: &str, title: String| {
        let (app, iri) = (app.clone(), iri.to_string());
        async move { app.write_names(&[Change { iri, title: Some(title), ..Default::default() }], "human:test").await.unwrap() }
    };
    let first = write(&x, "First".into()).await;
    for i in 0..230 {
        write(&y, format!("Name {i}")).await;
    }
    let (changes, before) = app.entity_history(&x, None).unwrap();
    assert!(changes.is_empty() && before.is_some(), "it says that there is more to look at");
    let (changes, before) = app.entity_history(&x, before).unwrap();
    assert!(changes.iter().any(|c| c.revision == first) && before.is_none());
}

/// 500 entries were the most that could be looked for elsewhere.
#[tokio::test(flavor = "multi_thread")]
async fn long_lists_can_be_looked_for() {
    let tmp = tempfile::tempdir().unwrap();
    table(tmp.path(), "towns", "town_code TEXT PRIMARY KEY, town TEXT", 1_200, |i| vec![format!("T{i:04}"), format!("Town of {}", ["north", "south", "east"][i % 3].to_owned() + &i.to_string())]);
    let app = connect(tmp.path(), &[("data", "Data")]).await;
    let slug = app.new_type("Town", &[column(&app, "towns.town_code")], Some(&column(&app, "towns.town"))).unwrap();
    app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
    publish_all(&app).await;
    let plan = app.link_plan(&app.entity_type(&slug).unwrap().list, "wikidata").unwrap();
    assert_eq!((plan.refused.as_deref(), plan.names.len()), (None, 1_200));
}

/// An endpoint that gives 25 rows at a time and only says so in a header.
#[tokio::test(flavor = "multi_thread")]
async fn an_endpoint_that_cuts_its_answers_is_read_to_the_end() {
    use invariant_semantic::oxigraph::{io::RdfFormat, store::Store};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let store = Store::new().unwrap();
    let people: String = (0..230).map(|i| format!("ex:p{i} a ex:Person ; ex:name \"P {i}\" . ")).collect();
    let kinds: String = (0..60).map(|i| format!("ex:k{i} a ex:Kind{i} ; ex:q{i} 1 . ")).collect();
    let wide: String = (0..70).map(|i| format!("ex:w ex:has{i} {i} . ")).collect();
    store.load_from_slice(RdfFormat::Turtle, &format!("@prefix ex: <https://example.org/> . {people} {kinds} ex:w a ex:Wide . {wide}")).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/sparql", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let store = store.clone();
            tokio::spawn(async move {
                let (mut buf, mut part) = (vec![], [0u8; 8192]);
                let body = loop {
                    let n = s.read(&mut part).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&part[..n]);
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let size: usize = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if body.len() >= size {
                        break body.to_string();
                    }
                };
                let query = reqwest::Url::parse(&format!("http://x/?{body}")).unwrap().query_pairs().find(|p| p.0 == "query").unwrap().1.into_owned();
                let mut out: serde_json::Value = serde_json::from_slice(&crate::knowledge::answer(&store, &query)).unwrap();
                out["results"]["bindings"].as_array_mut().unwrap().truncate(25);
                let out = out.to_string();
                let _ = s
                    .write_all(
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/sparql-results+json\r\nX-SPARQL-MaxRows: 25\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len())
                            .as_bytes(),
                    )
                    .await;
            });
        }
    });
    let app = App::open(None, "https://example.test/").unwrap();
    let config = |classes: &str| {
        serde_json::from_value(serde_json::json!({"id": "graph", "kind": "rdf_endpoint", "title": "Graph", "domain": "shared", "settings": {"endpoint": url, "class_limit": classes, "class:Person": "https://example.org/Person"}})).unwrap()
    };
    assert!(app.upsert_source(config(""), None).await.unwrap().connected);
    let meta = app.source_meta("graph").unwrap();
    assert_eq!(meta.tables.len(), 62, "all classes");
    assert_eq!(meta.tables.iter().find(|t| t.table.table == "Wide").unwrap().columns.len(), 72, "all properties, the class and the thing itself");
    assert_eq!(number(&app, "SELECT count(DISTINCT subject) FROM graph.rdf.classes.\"Person\"").await, 230);
    // Whoever wants fewer says so, and it says how many are left.
    assert!(app.upsert_source(config("5"), None).await.unwrap().connected);
    let meta = app.source_meta("graph").unwrap();
    assert!(meta.tables.len() == 5 && meta.description.as_deref().unwrap().contains("57 more are there"), "{:?}", meta.description);
}
