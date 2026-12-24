use invariant_core::graph::Lookup;
use invariant_core::vocab::{inv, owl, rdfs, skos};
use invariant_engine::app::App;
use invariant_semantic::ontology::{Definition, ResourceSpec, Role};
use invariant_semantic::oxigraph::model::NamedNodeRef;
use invariant_semantic::pages::PageSpec;
use invariant_semantic::review::Proposal;
use std::collections::BTreeSet;
use std::sync::Arc;

const BASE: &str = "https://kg.example.test/";

async fn publish(app: &Arc<App>, proposal: &Proposal) {
    app.decide(&proposal.id, true, "reviewer", None, None).unwrap();
    app.publish("reviewer", None).await.unwrap();
}

fn spec(label: &str, definition: Definition) -> ResourceSpec {
    ResourceSpec { label: label.into(), description: "Published domain definition.".into(), language: Some("en".into()), domain: "logistics".into(), definition }
}

#[tokio::test]
async fn glossary_terms_and_explicit_definitions_publish_with_distinct_identities() {
    let app = App::open(None, BASE).unwrap();
    let glossary = app.propose_page(PageSpec { title: "Customer".into(), definition: "A party that purchases goods.".into(), domain: "logistics".into(), ..Default::default() }, "editor").unwrap();
    publish(&app, &glossary).await;
    let class = app.propose_semantic_resource(spec("Customer", Definition::Class { parent: None, concept: Some(glossary.subject.clone()) }), "editor").unwrap();
    assert_ne!(class.subject, glossary.subject);
    {
        let view = app.ks.read();
        assert!(view.store.is_a(&glossary.subject, skos::CONCEPT));
        assert!(!view.store.is_a(&glossary.subject, owl::CLASS));
        assert!(!view.store.known(&class.subject));
    }
    publish(&app, &class).await;
    let entity = app.propose_semantic_resource(spec("Acme", Definition::Entity { class: Some(class.subject.clone()) }), "editor").unwrap();
    let object_property = app
        .propose_semantic_resource(spec("refers customer", Definition::ObjectProperty { domain_class: Some(class.subject.clone()), range_class: Some(class.subject.clone()), concept: None }), "editor")
        .unwrap();
    let datatype_property = app
        .propose_semantic_resource(
            spec("customer number", Definition::DatatypeProperty { domain_class: Some(class.subject.clone()), datatype: Some("http://www.w3.org/2001/XMLSchema#string".into()), concept: None }),
            "editor",
        )
        .unwrap();
    for proposal in [&entity, &object_property, &datatype_property] {
        app.decide(&proposal.id, true, "reviewer", None, None).unwrap();
    }
    app.publish("reviewer", None).await.unwrap();
    let view = app.ks.read();
    assert!(view.store.is_a(&class.subject, owl::CLASS));
    assert!(!view.store.is_a(&class.subject, skos::CONCEPT));
    assert!(view.store.is_a(&entity.subject, owl::NAMED_INDIVIDUAL));
    assert!(view.store.is_a(&entity.subject, NamedNodeRef::new(&class.subject).unwrap()));
    assert!(!view.store.is_a(&entity.subject, skos::CONCEPT));
    assert!(view.store.is_a(&object_property.subject, owl::OBJECT_PROPERTY));
    assert_eq!(view.store.iri(&object_property.subject, rdfs::RANGE).as_deref(), Some(class.subject.as_str()));
    assert!(view.store.is_a(&datatype_property.subject, owl::DATATYPE_PROPERTY));
    assert_eq!(view.store.iri(&glossary.subject, inv::FORMALIZED_BY).as_deref(), Some(class.subject.as_str()));
    let resources = invariant_semantic::ontology::list(view.store, &app.ks.iris);
    let individual = resources.iter().find(|r| r.iri == entity.subject).unwrap();
    assert_eq!(individual.roles, BTreeSet::from([Role::Entity]));
}

#[tokio::test]
async fn a_glossary_term_cannot_be_used_as_a_class() {
    let app = App::open(None, BASE).unwrap();
    let glossary = app.propose_page(PageSpec { title: "Vocabulary term".into(), definition: "A definition for an internal glossary.".into(), ..Default::default() }, "editor").unwrap();
    publish(&app, &glossary).await;
    let proposal = app.propose_semantic_resource(spec("Example", Definition::Entity { class: Some(glossary.subject) }), "editor");
    assert!(proposal.unwrap_err().to_string().contains("not a published class"));
}
