//! What exports say about who wrote and approved the knowledge, and that Ossie files follow the
//! official schema.

use crate::metrics::{demo, margin, publish, run_export};
use invariant_engine::app::App;
use invariant_semantic::export::{ExportRequest, Format, unzip, validate_ossie};
use invariant_semantic::okf::{Trust, trust};
use invariant_semantic::pages::PageSpec;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn okf(app: &App, revision: Option<u64>) -> BTreeMap<String, String> {
    let out = run_export(app, ExportRequest { format: Some(Format::Okf), revision, ..Default::default() });
    assert!(out.validation.ok, "{:?}", out.validation);
    unzip(&out.files[0].bytes).unwrap().into_iter().map(|(n, b)| (n, String::from_utf8(b).unwrap())).collect()
}

fn front(file: &str) -> serde_yaml::Value {
    serde_yaml::from_str(file.strip_prefix("---\n").unwrap().split_once("\n---\n").unwrap().0).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn okf_says_who_wrote_and_who_approved() {
    let tmp = tempfile::tempdir().unwrap();
    let app = demo(&tmp.path().join("data"), tmp.path()).await;
    let term = |definition: &str| PageSpec { title: "Größe / Total".into(), definition: definition.into(), domain: "sales".into(), ..Default::default() };
    let first = app.propose_page(term("The first text."), "human:ana").unwrap();
    publish(&app, &first.id).await;
    let approved = app.ks.head();
    let metric = app.propose_metric(margin(), "llm:local/model").await.unwrap();
    publish(&app, &metric.id).await;

    let files = okf(&app, None);
    let name = files.keys().find(|n| n.starts_with("concepts/gr")).unwrap().clone();
    let page = front(&files[&name]);
    assert_eq!(page["generated"]["by"], "human:ana");
    assert_eq!(page["verified"][0]["by"], "human:reviewer");
    assert_eq!(trust(&page), Trust::HumanReviewed);
    assert!(page.get("resource").is_none(), "an idea is no asset");
    assert_eq!(page["x-invariant-iri"].as_str(), app.pages().iter().find(|p| p.title.starts_with("Gr")).map(|p| p.iri.as_str()));

    // A model wrote it, a person approved it.
    let margin = front(&files["metric_views/margin.md"]);
    assert_eq!((margin["type"].as_str(), margin["runtime"].as_str()), (Some("Attested Computation"), Some("invariant")));
    assert_eq!(margin["generated"]["by"], "local/model");
    assert_eq!(trust(&margin), Trust::HumanReviewed);
    assert!(margin.get("attester").is_none(), "nothing checks a receipt, so nothing may claim it");
    assert!(files.contains_key("references/run-a-metric.md"));

    // Discovery read the table. Nobody approved that.
    let table = front(&files["tables/lake-sales-orders.md"]);
    assert_eq!(trust(&table), Trust::Unverified, "{table:?}");
    assert!(table["resource"].as_str().unwrap().contains("/source/demo/"));
    assert!(!table["generated"]["by"].as_str().unwrap().starts_with("human:"), "{table:?}");

    // Links to names with other letters are encoded and still lead to the file.
    assert!(files["concepts/index.md"].contains("](gr%C3%B6%C3%9Fe-total.md)"), "{}", files["concepts/index.md"]);
    assert!(files["index.md"].starts_with("---\nokf_version: \"0.3\"\n"));

    // A later text by someone else needs its own approval, and the old revision keeps the old one.
    let iri = app.pages().iter().find(|p| p.title.starts_with("Gr")).unwrap().iri.clone();
    publish(&app, &app.propose_page(PageSpec { id: iri, ..term("The second text.") }, "human:ben").unwrap().id).await;
    let (now, before) = (front(&okf(&app, None)[&name]), front(&okf(&app, Some(approved))[&name]));
    assert_eq!((now["generated"]["by"].as_str(), now["description"].as_str()), (Some("human:ben"), Some("The second text.")));
    assert_eq!((before["generated"]["by"].as_str(), before["description"].as_str()), (Some("human:ana"), Some("The first text.")));
    assert!(app.export_plan(&ExportRequest { revision: Some(app.ks.head() + 1), ..Default::default() }).is_err());

    // Going back is a change of its own that nobody reviewed.
    app.rollback(approved, "human:ops").unwrap();
    let back = front(&okf(&app, None)[&name]);
    assert_eq!((back["generated"]["by"].as_str(), back["description"].as_str()), (Some("human:ops"), Some("The first text.")));
    assert_eq!(trust(&back), Trust::Unverified);
}

#[tokio::test(flavor = "multi_thread")]
async fn ossie_follows_the_official_schema() {
    let tmp = tempfile::tempdir().unwrap();
    let app = demo(&tmp.path().join("data"), tmp.path()).await;
    publish(&app, &app.propose_metric(margin(), "human:ana").await.unwrap().id).await;
    let out = run_export(&app, ExportRequest { format: Some(Format::Ossie), ..Default::default() });
    assert!(out.validation.ok, "{:?}", out.validation);
    let model: Value = serde_yaml::from_slice(&out.files[0].bytes).unwrap();
    assert_eq!(validate_ossie(&model).1, Vec::<String>::new());

    // The check finds what the schema and the text of the specification forbid.
    let breaks: [(&str, fn(&mut Value)); 7] = [
        ("another version", |m| m["version"] = json!("0.2")),
        ("an unknown key", |m| m["datasets"][0]["owner"] = json!("me")),
        ("no table name", |m| m["datasets"][0]["source"]["identifier"] = json!([])),
        ("an unknown type", |m| m["datasets"][0]["fields"][0]["datatype"] = json!("text")),
        ("an extension without data", |m| m["datasets"][0]["nonportable_extensions"] = json!([{"vendor_name": "x"}])),
        ("one name twice", |m| m["datasets"][0]["fields"][1]["name"] = json!(m["datasets"][0]["fields"][0]["name"].as_str().unwrap().to_uppercase())),
        ("a key that is no field", |m| m["datasets"][0]["primary_key"] = json!(["nothing"])),
    ];
    for (what, spoil) in breaks {
        let mut wrong = model.clone();
        spoil(&mut wrong);
        assert!(!validate_ossie(&wrong).1.is_empty(), "{what} is accepted");
    }
}
