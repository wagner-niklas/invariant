use invariant_engine::app::App;
use invariant_query::sources::SourceConfig;
use invariant_semantic::model::SourceKind;
use invariant_semantic::ontology::{Definition, ResourceSpec};
use invariant_semantic::shacl;
use invariant_semantic::store::{Changeset, RevisionKind, parse_nquads};
use std::collections::BTreeMap;

const BASE: &str = "https://kg.example.test/";

fn import(app: &App, text: &str) -> anyhow::Result<()> {
    app.import_rdf(parse_nquads(text)?, "editor", "Import fixture")?;
    Ok(())
}

#[test]
fn shape_activation_and_import_use_the_same_candidate_graph() {
    let app = App::open(None, BASE).unwrap();
    let shapes = br#"
        @prefix sh: <http://www.w3.org/ns/shacl#> .
        @prefix ex: <https://kg.example.test/> .
        ex:ContactShape a sh:NodeShape ; sh:targetClass ex:Contact ;
            sh:or (
                [ sh:property [ sh:path (ex:organisation ex:name) ; sh:minCount 1 ] ]
                [ sh:property [ sh:path ex:email ; sh:minCount 1 ] ]
            ) .
    "#;
    app.replace_shapes(shapes, "editor").unwrap();
    let head = app.ks.head();
    let contact = "<https://kg.example.test/jamie> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://kg.example.test/Contact> .";
    let error = import(&app, contact).unwrap_err();
    let failure = error.downcast_ref::<shacl::ValidationFailure>().unwrap();
    assert!(!failure.0.conforms);
    let report = invariant_semantic::export::parse_rdf(failure.0.rdf_turtle.as_bytes(), invariant_semantic::oxigraph::io::RdfFormat::Turtle).unwrap();
    assert!(report.iter().any(|q| q.predicate.as_str() == "http://www.w3.org/ns/shacl#sourceConstraintComponent" && q.object.to_string() == "<http://www.w3.org/ns/shacl#OrConstraintComponent>"));
    assert_eq!(app.ks.head(), head);
    import(
        &app,
        &format!(
            r#"
        {contact}
        <https://kg.example.test/jamie> <https://kg.example.test/organisation> <https://kg.example.test/team> <https://kg.example.test/graph/team> .
        <https://kg.example.test/team> <https://kg.example.test/name> "Example" <https://kg.example.test/graph/names> .
    "#
        ),
    )
    .unwrap();
    assert_eq!(app.ks.head(), head + 1);
}

#[test]
fn activation_rejects_non_core_and_preserves_the_active_profile() {
    let app = App::open(None, BASE).unwrap();
    let revision = app.ks.head();
    for shapes in [
        r#"<shape> <http://www.w3.org/ns/shacl#sparql> [ <http://www.w3.org/ns/shacl#select> "SELECT $this WHERE {}" ] ."#,
        r#"<shape> <http://www.w3.org/2002/07/owl#imports> <https://example.test/other-shapes> ."#,
        r#"<ontology/shapes#ConceptShape> <http://www.w3.org/ns/shacl#deactivated> true ."#,
        r#"@prefix sh: <http://www.w3.org/ns/shacl#> .
          <shape> sh:targetNode <target> ; sh:property [ sh:path <identifier> ; sh:minCount "invalid" ] ."#,
    ] {
        assert!(app.replace_shapes(shapes.as_bytes(), "editor").is_err());
        assert_eq!(app.ks.head(), revision);
    }
}

#[test]
fn warnings_appear_in_standard_reports_without_blocking_publication() {
    let app = App::open(None, BASE).unwrap();
    app.replace_shapes(
        br#"
        @prefix sh: <http://www.w3.org/ns/shacl#> .
        <CustomerShape> sh:targetClass <Customer> ;
            sh:property [ sh:path <customerNumber> ; sh:minCount 1 ; sh:severity sh:Warning ] .
    "#,
        "publisher",
    )
    .unwrap();
    let before = app.ks.head();
    import(&app, "<https://kg.example.test/jamie> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://kg.example.test/Customer> .").unwrap();
    let view = app.ks.read();
    assert_eq!(view.head, before + 1);
    let report = shacl::validate_published(view.store, &app.ks.iris).unwrap();
    assert!(!report.conforms);
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].severity, "Warning");
}

#[tokio::test]
async fn review_cannot_publish_data_rejected_by_an_active_shape() {
    let app = App::open(None, BASE).unwrap();
    app.replace_shapes(
        br#"
        @prefix sh: <http://www.w3.org/ns/shacl#> .
        @prefix owl: <http://www.w3.org/2002/07/owl#> .
        <entity-shape> a sh:NodeShape ; sh:targetClass owl:NamedIndividual ;
            sh:property [ sh:path <employeeNumber> ; sh:minCount 1 ] .
    "#,
        "publisher",
    )
    .unwrap();
    let head = app.ks.head();
    let p = app
        .propose_semantic_resource(
            ResourceSpec { label: "Jamie".into(), description: String::new(), domain: "shared".into(), language: None, definition: Definition::Entity { class: None } },
            "editor",
        )
        .unwrap();
    // Refused when it would be approved, so it never waits to be published.
    assert!(app.decide(&p.id, true, "reviewer", None, None).unwrap_err().downcast_ref::<shacl::ValidationFailure>().is_some());
    assert_eq!(app.review.get(&p.id).unwrap().status, invariant_semantic::review::Status::Pending);
    assert!(app.ks.ledger.decision(&app.ks.iris, &p.id).is_none());
    assert_eq!(app.ks.head(), head);
}

#[tokio::test]
async fn discovery_does_not_log_a_rejected_revision() {
    let app = App::open(None, BASE).unwrap();
    app.replace_shapes(
        br#"
        @prefix sh: <http://www.w3.org/ns/shacl#> .
        @prefix inv: <https://w3id.org/invariant/ns#> .
        @prefix csvw: <http://www.w3.org/ns/csvw#> .
        <table-shape> a sh:NodeShape ; sh:targetClass csvw:Table ;
            sh:property [ sh:path <dataOwner> ; sh:minCount 1 ] .
    "#,
        "publisher",
    )
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let schema = tmp.path().join("sales");
    std::fs::create_dir(&schema).unwrap();
    std::fs::write(schema.join("orders.csv"), "id,name\n1,Example\n").unwrap();
    app.upsert_source(
        SourceConfig {
            id: "demo".into(),
            kind: SourceKind::Lakehouse,
            title: "Test Lakehouse".into(),
            domain: "sales".into(),
            schema_domains: BTreeMap::new(),
            schemas: vec![],
            selected_tables: None,
            excluded_columns: vec![],
            settings: BTreeMap::from([("path".into(), tmp.path().to_str().unwrap().to_owned()), ("catalog".into(), "lake".into())]),
        },
        None,
    )
    .await
    .unwrap();
    let head = app.ks.head();
    let error = app.discover("demo").await.unwrap_err();
    assert!(error.downcast_ref::<shacl::ValidationFailure>().is_some(), "{error:#}");
    assert_eq!(app.ks.head(), head);
    assert!(app.ks.read_changeset(head + 1).is_err());
}

#[test]
fn rollback_cannot_restore_an_old_integrity_failure() {
    let app = App::open(None, BASE).unwrap();
    let bad = parse_nquads(
        r#"
        <https://kg.example.test/term> <http://www.w3.org/2004/02/skos/core#prefLabel> "Same"@en .
        <https://kg.example.test/term> <http://www.w3.org/2004/02/skos/core#altLabel> "Same"@en .
    "#,
    )
    .unwrap();
    // Simulate older on-disk history that predated S13 checks.
    let old = app.ks.publish(Changeset { added: bad.clone(), removed: vec![] }, RevisionKind::Import, "old", "Historical import", vec![]).unwrap();
    app.ks.publish(Changeset { added: vec![], removed: vec![bad[1].clone()] }, RevisionKind::Publish, "old", "Correct label", vec![]).unwrap();
    let head = app.ks.head();
    let error = app.rollback(old.number, "editor").unwrap_err();
    assert!(error.to_string().contains("SKOS S13"), "{error:#}");
    assert_eq!(app.ks.head(), head);
}
