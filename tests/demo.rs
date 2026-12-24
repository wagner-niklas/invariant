//! The demo as its README describes it: real data in several systems and an ontology, set up like a
//! person would, and every answer on that page. The same for the data about airports. Each runs when
//! its variable is set and its start.sh has started the databases.

use crate::review::at_rest;
use invariant_engine::app::App;
use invariant_query::uploads::UploadRequest;
use invariant_semantic::review::{ProposalKind, Status};
use invariant_semantic::semantics::ValueMeaning;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Demo {
    /// Runs it.
    variable: &'static str,
    folder: &'static str,
    /// Name, type, port and database.
    databases: &'static [(&'static str, &'static str, &'static str, &'static str)],
    /// The source and the file to upload.
    file: (&'static str, &'static str),
}

const SOLAR: Demo = Demo {
    variable: "INVARIANT_TEST_DEMO",
    folder: "../demo",
    databases: &[("sales", "postgres", "5434", "sales"), ("engineering", "mysql", "3308", "engineering")],
    file: ("interfaces", "registers.csv"),
};
const AIRPORTS: Demo = Demo {
    variable: "INVARIANT_TEST_AIRPORTS",
    folder: "data/airports",
    databases: &[("airports", "postgres", "5433", "airports"), ("flights", "mysql", "3307", "flights"), ("strikes", "sqlserver", "1434", "safety")],
    file: ("safety", ".data/airline-safety.csv"),
};

impl Demo {
    fn path(&self, file: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(self.folder).join(file)
    }
    fn text(&self, file: &str) -> String {
        std::fs::read_to_string(self.path(file)).unwrap()
    }
}

async fn set_up(demo: &Demo, dir: &Path) -> Arc<App> {
    let app = App::open(Some(dir), "https://example.test/").unwrap();
    let databases = demo.databases.iter().map(|(id, kind, port, database)| (*id, *kind, json!({"host": "localhost", "port": port, "database": database, "user": "demo"})));
    for (id, kind, settings) in databases.chain([(demo.file.0, "csv", json!({}))]) {
        let secrets = (kind != "csv").then(|| serde_json::from_value(json!({"values": {"password": "demo"}})).unwrap());
        let st =
            app.upsert_source(serde_json::from_value(json!({"id": id, "kind": kind, "title": id, "domain": "default", "selected_tables": [], "settings": settings})).unwrap(), secrets).await.unwrap();
        assert!(st.connected && st.graph_error.is_none(), "{id}: {:?} {:?}", st.error, st.graph_error);
        if kind != "csv" {
            let tables = app.available_metas().into_iter().find(|m| m.id == *id).unwrap().tables.into_iter().map(|t| t.table).collect();
            app.set_table_selection(id, tables, None).await.unwrap();
        }
    }
    let (source, name) = demo.file;
    let file = std::fs::read(demo.path(name)).unwrap();
    app.upload_csv(source, file, UploadRequest { name: name.trim_start_matches(".data/"), replace: None, sheet: None, accept: false, who: "human:test" }).await.unwrap();
    app.import_rdf(invariant_semantic::export::read_any(demo.text("ontology.ttl").as_bytes(), "ontology.ttl").unwrap(), "human:test", "The ontology").unwrap();
    app.find_relations().await.unwrap();
    app.start_building(false, "human:test").unwrap();
    publish_all(&app).await;
    app
}

/// Publishes whatever Review shows, like somebody who follows the README, until only questions are left.
async fn publish_all(app: &Arc<App>) {
    for _ in 0..8 {
        at_rest(app).await;
        let relations: Vec<String> = app.waiting_relations(None).into_iter().map(|p| p.id).collect();
        if !relations.is_empty() {
            app.accept_relations(&relations, "human:test").await.unwrap();
            app.start_building(false, "human:test").unwrap();
            at_rest(app).await;
        }
        let ids: Vec<String> = app.review.list().into_iter().filter(|p| p.status == Status::Pending && p.kind != ProposalKind::Ambiguity).map(|p| p.id).collect();
        if ids.is_empty() {
            return;
        }
        app.approve_and_publish(&ids, "human:test", None).await.unwrap();
    }
    panic!("it never ends");
}

/// The queries of the README, each with its title, language and the table below it.
fn queries(readme: &str) -> Vec<(String, String, String, Vec<Vec<String>>)> {
    readme
        .split("\n### ")
        .skip(1)
        .map(|part| {
            let title = part.lines().next().unwrap().to_string();
            let (_, code) = part.split_once("\n```").unwrap();
            let (code, after) = code.split_once("\n```").unwrap();
            let (language, query) = code.split_once('\n').unwrap();
            (title, language.to_string(), query.to_string(), table(after.split("\n## ").next().unwrap()))
        })
        .collect()
}

/// The rows of the first table in a text, without its head.
fn table(text: &str) -> Vec<Vec<String>> {
    let rows = text.lines().skip_while(|l| !l.starts_with('|')).take_while(|l| l.starts_with('|')).skip(2);
    rows.map(|l| l.trim_matches('|').split('|').map(|c| c.trim().to_string()).collect()).collect()
}

fn shown(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Number(n) => n.as_f64().unwrap().to_string(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

async fn works_as_its_readme_says(demo: &Demo) {
    if std::env::var(demo.variable).is_ok_and(|v| !v.is_empty()) {
        let tmp = tempfile::tempdir().unwrap();
        let app = set_up(demo, tmp.path()).await;
        answers(demo, &app).await;
    } else {
        eprintln!("{} not set: skipping", demo.variable);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn demo_solar() {
    works_as_its_readme_says(&SOLAR).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn demo_airports() {
    works_as_its_readme_says(&AIRPORTS).await;
}

async fn answers(demo: &Demo, app: &Arc<App>) {
    let readme = demo.text("README.md");
    // The questions that the README answers. Each has the answer among what is offered.
    let means = readme.split_once("**Answer three questions.**").map_or("", |(_, after)| after);
    let means: String = means.lines().map(|l| format!("{}\n", l.trim_start())).collect();
    for row in table(&means) {
        let value = row[0].trim_matches('`');
        let asked = app.review.list().into_iter().find(|p| p.status == Status::Pending && p.payload["value"] == value).unwrap_or_else(|| panic!("{value} is asked"));
        let offered: Vec<(String, String)> = serde_json::from_value(asked.payload["candidates"].clone()).unwrap();
        let (entry, _) = offered.iter().find(|c| c.1 == row[1]).unwrap_or_else(|| panic!("{value}: {offered:?}"));
        app.set_value_meaning(asked.payload["field"].as_str().unwrap(), &[value.to_string()], ValueMeaning::Entry(entry.clone()), "human:test").unwrap();
    }
    publish_all(app).await;

    let all = queries(&readme);
    assert!(all.len() >= 8);
    for (title, language, query, expected) in all.iter().filter(|q| !q.0.contains("open data")) {
        assert!(!expected.is_empty(), "{title} has no answer");
        let r = match language.as_str() {
            "sql" => app.engine.sql(query, &Default::default(), 100, false).await.unwrap_or_else(|e| panic!("{title}: {e:#}")).rows,
            _ => {
                let out = app.engine.sparql_answer(query, &Default::default()).await.unwrap_or_else(|e| panic!("{title}: {e:#}")).out;
                out.table().unwrap().rows.iter().map(|r| r.iter().map(|t| t.as_ref().map_or(Value::Null, |t| invariant_semantic::store::term_plain(t).into())).collect()).collect()
            }
        };
        let got: Vec<Vec<String>> = r.iter().map(|r| r.iter().map(shown).collect()).collect();
        assert_eq!(&got, expected, "{title}");
    }

    // Everyday words, without a model.
    let (_, words) = readme.split_once("## Ask in your own words").unwrap();
    for row in table(words) {
        let a = app.ask(&app.engine, &row[0], true).await.unwrap();
        let rows: Vec<String> = a.result.iter().flat_map(|r| &r.rows).map(|r| r.iter().map(shown).collect::<Vec<_>>().join(" ")).collect();
        let note = a.note.unwrap_or_default();
        let right = row[1].split(", ").all(|part| rows.iter().any(|r| r == part)) || !note.is_empty() && note.contains(&row[1]);
        assert!(right, "{}: {rows:?} {note} {:?}", row[0], a.plan);
    }
}
