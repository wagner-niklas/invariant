//! A definition that has an owner is only changed with the owner's consent, whichever way somebody
//! tries. Administrators can always approve, and what nobody owns is open to all reviewers.

use crate::discovery::connect;
use invariant_engine::app::App;
use invariant_engine::owners::Owners;
use invariant_query::person::{Person, acting};
use invariant_semantic::metrics::MetricSpec;
use invariant_semantic::pages::PageSpec;
use invariant_semantic::store::parse_nquads;
use rusqlite::Connection;
use std::path::Path;
use std::sync::Arc;

fn person(email: &str) -> Person {
    Person { email: Some(email.into()), admin: false }
}

fn owners() -> Owners {
    Owners { people: [("Finance".to_string(), vec!["Ana@x.org ".to_string(), "deputy@x.org".into()])].into(), domains: [("shop".to_string(), "sales@x.org".to_string())].into() }
}

fn turnover(sql: &str) -> MetricSpec {
    MetricSpec {
        title: "Turnover".into(),
        definition: "All that was sold.".into(),
        domain: "default".into(),
        owner: "Finance".into(),
        sql: format!("SELECT {sql} FROM shop.main.sales"),
        ..Default::default()
    }
}

async fn shop(dir: &Path) -> Arc<App> {
    Connection::open(dir.join("shop.db")).unwrap().execute_batch("CREATE TABLE sales (id INTEGER PRIMARY KEY, amount REAL); INSERT INTO sales VALUES (1,10),(2,20);").unwrap();
    let app = connect(dir, &[("shop", "Shop")]).await;
    app.set_owners(owners()).unwrap();
    let p = app.propose_metric(turnover("SUM(amount)"), "human:x").await.unwrap();
    app.approve_and_publish(&[p.id], "human:admin", None).await.unwrap();
    app
}

#[track_caller]
fn refused<T>(r: anyhow::Result<T>, owner: &str) {
    let e = format!("{:#}", r.err().expect("only the owner may do this"));
    assert!(e.contains(&format!("{owner} owns this")), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_a_delegate_or_an_administrator_approves() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    let concept = app.metrics().remove(0);
    let head = app.ks.head();
    let change = |sql: &'static str| MetricSpec { concept: concept.iri.clone(), name: "turnover".into(), ..turnover(sql) };

    let p = app.propose_metric(change("COUNT(*)"), "human:eve").await.unwrap();
    let ids = vec![p.id.clone()];
    // A stranger, and a token that belongs to nobody.
    for who in [person("eve@x.org"), Person::default(), person("finance")] {
        acting(who, async {
            refused(app.decide(&p.id, true, "human:eve", None, None), "Finance");
            refused(app.publish_now(&p.id, "human:eve").await, "Finance");
            refused(app.approve_and_publish(&ids, "human:eve", None).await, "Finance");
            let (done, errors) = app.decide_all(&ids, true, "human:eve").unwrap();
            assert!(done == 0 && errors[0].contains("Finance owns this"));
        })
        .await;
    }
    assert_eq!(app.ks.head(), head);
    acting(person("DEPUTY@x.org"), app.approve_and_publish(&ids, "human:deputy", None)).await.unwrap();

    // Taking the definition over in the proposal itself does not help.
    let page = app.pages().into_iter().find(|p| p.iri == concept.iri).unwrap();
    let spec = PageSpec {
        id: page.iri.clone(),
        title: page.title.clone(),
        definition: "Something else.".into(),
        domain: page.domain.clone(),
        owner: "eve@x.org".into(),
        expected: Some(page.version.clone()),
        status: page.status.clone(),
        ..Default::default()
    };
    let p = app.propose_page(spec, "human:eve").unwrap();
    refused(acting(person("eve@x.org"), async { app.decide(&p.id, true, "human:eve", None, None) }).await, "Finance");
    acting(person("eve@x.org"), async { app.decide(&p.id, false, "human:eve", None, None) }).await.unwrap();
    // The end of it is a change as well.
    let p = app.propose_page_status(&concept.iri, "deprecated", None, "human:eve").unwrap();
    refused(acting(person("eve@x.org"), async { app.decide(&p.id, true, "human:eve", None, None) }).await, "Finance");
    acting(Person { email: None, admin: true }, async { app.decide(&p.id, true, "human:root", None, None) }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn there_is_no_way_around_an_owner() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    let concept = app.metrics().remove(0).iri;
    let more = format!("<{concept}> <http://www.w3.org/2004/02/skos/core#definition> \"Wrong\"@en <https://example.test/graph/concepts/default> .\n");
    let free = "<https://else.test/a> <http://www.w3.org/2000/01/rdf-schema#label> \"A\" <https://else.test/g> .\n";
    acting(person("eve@x.org"), async {
        refused(app.import_rdf(parse_nquads(&more).unwrap(), "human:eve", "Import"), "Finance");
        refused(app.rollback(app.ks.head() - 1, "human:eve"), "Finance");
        app.import_rdf(parse_nquads(free).unwrap(), "human:eve", "Import").unwrap();
    })
    .await;

    // A table has no owner of its own: the domain's owner answers for it.
    let column = app.ks.iris.column(&invariant_core::vocab::ColumnRef::new(invariant_core::vocab::TableRef::new("shop", "shop", "main", "sales"), "amount")).into_string();
    let names = vec![serde_json::from_value(serde_json::json!({"iri": column, "title": "Amount in EUR"})).unwrap()];
    refused(acting(person("eve@x.org"), app.write_names(&names, "human:eve")).await, "sales@x.org");
    let p = app.propose_names(&names, "human:eve").unwrap();
    refused(acting(person("ana@x.org"), async { app.decide(&p.id, true, "human:ana", None, None) }).await, "sales@x.org");
    acting(person("sales@x.org"), app.approve_and_publish(&[p.id], "human:sales", None)).await.unwrap();

    // What nobody owns is open to everybody who may review.
    let p = app.propose_page(PageSpec { title: "Sample".into(), definition: "Any.".into(), domain: "default".into(), ..Default::default() }, "human:eve").unwrap();
    acting(person("eve@x.org"), app.approve_and_publish(&[p.id], "human:eve", None)).await.unwrap();
    // An owner nobody knows cannot be answered for by a guess.
    let p = app.propose_page(PageSpec { title: "Other".into(), definition: "Any.".into(), domain: "default".into(), owner: "Legal".into(), ..Default::default() }, "human:eve").unwrap();
    refused(acting(person("eve@x.org"), app.approve_and_publish(&[p.id], "human:eve", None)).await, "Legal");
}
