use invariant_engine::app::App;
use invariant_semantic::oxigraph::model::Term;
use invariant_semantic::pages::PageSpec;
use invariant_semantic::store::parse_nquads;
use std::collections::HashSet;

const BASE: &str = "https://kg.example.test/";
const CONCEPT: &str = "https://kg.example.test/concept/shipment";
const GRAPH: &str = "https://kg.example.test/graph/concepts/logistics";
const SKOS: &str = "http://www.w3.org/2004/02/skos/core#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

#[tokio::test]
async fn editing_an_imported_concept_keeps_its_other_statements() {
    let app = App::open(None, BASE).unwrap();
    let data = parse_nquads(&format!(
        r#"<{CONCEPT}> <{RDF_TYPE}> <{SKOS}Concept> <{GRAPH}> .
<{CONCEPT}> <{RDF_TYPE}> <http://www.w3.org/2002/07/owl#Class> <{GRAPH}> .
<{CONCEPT}> <{RDF_TYPE}> <https://example.test/LocalClassification> <{GRAPH}> .
<{CONCEPT}> <{SKOS}prefLabel> "Shipment"@en <{GRAPH}> .
<{CONCEPT}> <{SKOS}prefLabel> "Lieferung"@de <{GRAPH}> .
<{CONCEPT}> <{SKOS}altLabel> "Warensendung"@de <{GRAPH}> .
<{CONCEPT}> <{SKOS}definition> "Movement of goods."@en <{GRAPH}> .
<{CONCEPT}> <{SKOS}inScheme> <{BASE}concept/> <{GRAPH}> .
<{CONCEPT}> <http://www.w3.org/2000/01/rdf-schema#seeAlso> <https://example.test/definition> <{GRAPH}> .
<{BASE}source/erp/erp/sales/shipments#subject> <http://www.w3.org/ns/r2rml#class> <{CONCEPT}> <{BASE}graph/mappings/logistics> .
"#
    ))
    .unwrap();
    app.import_rdf(data.clone(), "editor", "Import glossary").unwrap();
    let page = app.page(CONCEPT).unwrap();
    let spec = PageSpec {
        id: CONCEPT.into(),
        expected: Some(page.version.clone()),
        title: page.title,
        definition: page.definition,
        domain: page.domain,
        markdown: "See the shipping policy.".into(),
        ..Default::default()
    };
    let certification = app.propose_page_status(CONCEPT, "certified", Some(&page.version), "editor").unwrap();
    app.decide(&certification.id, true, "reviewer", None, None).unwrap();
    let rev = app.publish("reviewer", None).await.unwrap();
    let diff = app.ks.read_changeset(rev.number).unwrap();
    assert_eq!((diff.added.len(), diff.removed.len()), (1, 0));
    assert_eq!(diff.added[0].predicate.as_str(), "https://w3id.org/invariant/ns#status");
    assert!(app.propose_page(spec.clone(), "editor").unwrap_err().to_string().contains("changed"));

    let edit = app.propose_page(PageSpec { expected: Some(app.page(CONCEPT).unwrap().version), title: "Freight shipment".into(), status: "certified".into(), ..spec }, "editor").unwrap();
    app.decide(&edit.id, true, "reviewer", None, None).unwrap();
    app.publish("reviewer", None).await.unwrap();
    assert_eq!(app.page(CONCEPT).unwrap().title, "Freight shipment");
    let view = app.ks.read();
    for quad in data {
        let replaced = quad.predicate.as_str() == format!("{SKOS}prefLabel") && matches!(&quad.object, Term::Literal(label) if label.language() == Some("en"));
        assert_eq!(view.store.contains(&quad).unwrap(), !replaced, "{quad}");
    }
}

#[test]
fn rejected_import_keeps_the_published_dataset_and_revision() {
    let app = App::open(None, BASE).unwrap();
    let head = app.ks.head();
    let invalid = format!(
        r#"
        _:concept <{RDF_TYPE}> <{SKOS}Concept> .
        _:concept <{SKOS}inScheme> <{BASE}concept/> .
    "#
    );
    let error = app.import_rdf(parse_nquads(&invalid).unwrap(), "editor", "Invalid").unwrap_err();
    assert!(error.to_string().contains("SHACL validation failed"), "{error}");
    assert_eq!(app.ks.head(), head);
    assert!(app.ks.read_changeset(head + 1).is_err());
}

#[test]
fn imports_cannot_add_skos_hierarchy_conflicts_across_graphs() {
    let app = App::open(None, BASE).unwrap();
    let hierarchy = format!(
        "<{BASE}express> <{SKOS}broader> <{BASE}shipment> <{GRAPH}> .\n\
         <{BASE}shipment> <{SKOS}broader> <{BASE}delivery> <{GRAPH}> ."
    );
    app.import_rdf(parse_nquads(&hierarchy).unwrap(), "editor", "Hierarchy").unwrap();
    let head = app.ks.head();
    let conflict = format!("<{BASE}delivery> <{SKOS}related> <{BASE}express> <{BASE}imported> .");
    let error = app.import_rdf(parse_nquads(&conflict).unwrap(), "editor", "Conflict").unwrap_err();
    assert!(error.to_string().contains("SKOS S27"), "{error}");
    assert_eq!(app.ks.head(), head);
}

#[test]
fn import_scopes_blank_node_identifiers_to_each_document() {
    let app = App::open(None, BASE).unwrap();
    for name in ["first", "second"] {
        let data = format!("_:{label} <{BASE}value> \"{name}\" .", label = "row");
        app.import_rdf(parse_nquads(&data).unwrap(), "editor", name).unwrap();
    }
    let subjects: HashSet<_> = app.ks.read().store.iter().map(Result::unwrap).filter(|q| q.predicate.as_str() == format!("{BASE}value")).map(|q| q.subject).collect();
    assert_eq!(subjects.len(), 2);
}
