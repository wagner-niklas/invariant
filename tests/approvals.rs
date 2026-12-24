//! What was approved is written down in RDF, and only that can be published.

use invariant_engine::app::App;
use invariant_semantic::ontology::{Definition, ResourceSpec};
use invariant_semantic::review::Status;
use invariant_state::State;

const BASE: &str = "https://example.test/";

fn class(label: &str) -> ResourceSpec {
    ResourceSpec { label: label.into(), description: String::new(), domain: "shared".into(), language: None, definition: Definition::Entity { class: None } }
}

#[tokio::test]
async fn an_approval_is_recorded_and_publishing_holds_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), BASE).unwrap();
    let p = app.propose_semantic_resource(class("Plant"), "human:ana").unwrap();
    app.decide(&p.id, true, "human:ben", Some("Agreed".into()), None).unwrap();
    let approval = app.ks.ledger.decision(&app.ks.iris, &p.id).unwrap();
    assert!(approval.approved);
    assert_eq!(approval.by, "human:ben");

    // Somebody changes the stored queue by hand after the approval.
    drop(app);
    let state = State::open(dir.path()).unwrap();
    let text = String::from_utf8(state.get("review.json").unwrap().unwrap()).unwrap();
    assert!(text.contains("Plant"));
    state.put("review.json", text.replace("Plant", "Plane").as_bytes()).unwrap();
    drop(state);
    let app = App::open(Some(dir.path()), BASE).unwrap();
    let head = app.ks.head();
    let refused = app.publish("human:ben", None).await.unwrap_err().to_string();
    assert!(refused.contains("changed after it was approved"), "{refused}");
    assert_eq!(app.ks.head(), head);

    // Looked at again, it can be published, and the version names that approval.
    app.decide(&p.id, true, "human:cara", None, None).unwrap();
    app.publish("human:cara", None).await.unwrap();
    assert_eq!(app.review.get(&p.id).unwrap().status, Status::Published);
    let versions = app.ks.ledger.versions(&app.ks.iris, &p.subject);
    assert_eq!(versions.len(), 1, "{versions:?}");
}

#[tokio::test]
async fn an_item_marked_approved_without_a_record_is_not_published() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), BASE).unwrap();
    let p = app.propose_semantic_resource(class("Plant"), "human:ana").unwrap();
    // The queue alone says so; nobody approved.
    app.review.decide(&p.id, true, "human:mallory", None).unwrap();
    let refused = app.publish("human:mallory", None).await.unwrap_err().to_string();
    assert!(refused.contains("no recorded approval"), "{refused}");
}
