//! Moving every kind of thing into a domain, with what belongs to it and what still waits.

use invariant_core::graph::Lookup;
use invariant_core::vocab::Layer;
use invariant_engine::app::App;
use invariant_engine::domains::DomainInfo;
use invariant_query::sources::SourceConfig;
use invariant_semantic::metrics::MetricSpec;
use invariant_semantic::model::SourceKind;
use invariant_semantic::ontology::{Definition, ResourceSpec};
use invariant_semantic::pages::{AssetSpec, PageSpec};
use invariant_semantic::review::Proposal;
use invariant_semantic::rules::RuleSpec;
use invariant_semantic::views::ViewSpec;
use std::collections::BTreeMap;
use std::sync::Arc;

const BASE: &str = "https://example.test/";

async fn publish(app: &Arc<App>, p: &Proposal) {
    app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap_or_else(|e| panic!("{}: {e:#}", p.title));
}

fn domain(app: &App, slug: &str) -> DomainInfo {
    app.domains().into_iter().find(|d| d.slug == slug).unwrap_or_default()
}

/// What a domain holds: tables, pages, metrics, rules, views, documents, classes.
fn held(app: &App, slug: &str) -> [usize; 7] {
    let d = domain(app, slug);
    [d.tables.len(), d.pages.len(), d.metrics.len(), d.rules.len(), d.views.len(), d.documents.len(), d.semantic_resources.len()]
}

#[tokio::test(flavor = "multi_thread")]
async fn everything_moves_into_a_domain() {
    let tmp = tempfile::tempdir().unwrap();
    let files = tmp.path().join("files/sales");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("orders.csv"), "id,revenue,status\n1,10,open\n2,30,closed\n").unwrap();
    let app = App::open(Some(&tmp.path().join("data")), BASE).unwrap();
    let source = SourceConfig {
        id: "demo".into(),
        kind: SourceKind::Lakehouse,
        title: "Demo".into(),
        domain: "sales".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), files.parent().unwrap().to_string_lossy().into_owned()), ("catalog".into(), "lake".into())]),
    };
    app.upsert_source(source, None).await.unwrap();
    let table = app.table_domains()[0].iri.clone();
    app.create_domain("Finance", "", None, "human:test").await.unwrap();

    let metric = MetricSpec {
        title: "Revenue".into(),
        synonyms: vec!["turnover".into()],
        definition: "What customers paid.".into(),
        domain: "sales".into(),
        sql: "SELECT SUM(revenue) FROM demo.sales.orders".into(),
        ..Default::default()
    };
    let p = app.propose_metric(metric, "human:test").await.unwrap();
    publish(&app, &p).await;
    let page = app.metrics().remove(0);
    let edit = PageSpec {
        id: page.iri.clone(),
        title: page.title.clone(),
        synonyms: page.synonyms.clone(),
        definition: page.definition.clone(),
        domain: "sales".into(),
        held_in: vec![table.clone()],
        ..Default::default()
    };
    let p = app.propose_page(edit.clone(), "human:test").unwrap();
    publish(&app, &p).await;
    let resource = |label: &str, definition| ResourceSpec { label: label.into(), description: String::new(), language: None, domain: "sales".into(), definition };
    let class = app.propose_semantic_resource(resource("Income", Definition::Class { parent: None, concept: Some(page.iri.clone()) }), "human:test").unwrap();
    publish(&app, &class).await;
    let rule = RuleSpec {
        slug: String::new(),
        title: "Revenue has an owner".into(),
        definition: "Someone answers for it.".into(),
        domain: "sales".into(),
        owner: String::new(),
        severity: "warn".into(),
        applies_to: vec![page.iri.clone()],
        select: Some("SELECT $this WHERE { FILTER NOT EXISTS { GRAPH ?g { $this inv:owner ?o } } }".into()),
    };
    let p = app.propose_rule(rule.clone(), "human:test").unwrap();
    publish(&app, &p).await;
    let rule_iri = p.subject.clone();
    let view = ViewSpec {
        name: "open_orders".into(),
        title: "Open orders".into(),
        description: String::new(),
        domain: "sales".into(),
        concept: None,
        sql: "SELECT id, revenue FROM demo.sales.orders WHERE status = 'open'".into(),
        columns: vec![],
        based_on: vec![],
    };
    let p = app.propose_view(view, "human:test").await.unwrap();
    publish(&app, &p).await;
    let view_iri = p.subject.clone();
    let document = app.upload_document("policy.md", b"Revenue is counted once.".to_vec(), "sales", "human:test").await.unwrap();
    let p = app.propose_asset_page(AssetSpec { asset: document.iri.clone(), markdown: "Read this first.".into(), domain: "sales".into(), ..Default::default() }, "human:test").unwrap();
    publish(&app, &p).await;
    assert_eq!(held(&app, "sales"), [1, 1, 1, 1, 1, 1, 1]);

    // Changes that wait while things move: they stay valid and follow.
    let waiting_page = app.propose_page(PageSpec { owner: "Ada".into(), ..edit }, "human:test").unwrap();
    let waiting_rule = app.propose_rule(RuleSpec { slug: "revenue-has-an-owner".into(), severity: "info".into(), ..rule }, "human:test").unwrap();
    let waiting_table = app.propose_asset_page(AssetSpec { asset: table.clone(), description: "One row per order.".into(), domain: "sales".into(), ..Default::default() }, "human:test").unwrap();

    // The page first, on its own: the class it is formalised by stays, linked as before.
    assert_eq!(app.assign(std::slice::from_ref(&page.iri), "finance", "human:test").await.unwrap(), 1);
    assert_eq!((held(&app, "sales"), held(&app, "finance")), ([1, 0, 0, 1, 1, 1, 1], [0, 1, 1, 0, 0, 0, 0]));
    assert_eq!(app.page(&page.iri).unwrap().formalized_by[0].iri, class.subject);

    let everything = [table, page.iri.clone(), class.subject.clone(), rule_iri, view_iri, document.iri.clone()];
    assert_eq!(app.assign(&everything, "finance", "human:test").await.unwrap(), 5, "the page is already there");
    assert_eq!((held(&app, "sales"), held(&app, "finance")), ([0; 7], [1; 7]));
    assert_eq!(app.assign(&everything, "finance", "human:test").await.unwrap(), 0);
    {
        // Only what describes the old graphs, the glossary and the reviewers is left behind.
        let v = app.ks.read();
        let left: Vec<String> = v
            .store
            .iter()
            .flatten()
            .filter(|q| q.graph_name.to_string().ends_with("/sales>") && !q.graph_name.to_string().contains("/sources/"))
            .map(|q| q.to_string())
            .filter(|q| !["graph/", "agent/"].iter().any(|p| q.starts_with(&format!("<{BASE}{p}"))) && !q.starts_with(&app.ks.iris.concept_scheme().to_string()))
            .collect();
        assert!(left.is_empty(), "{left:#?}");
        let reviewer = app.ks.iris.agent("human:reviewer");
        assert!(v.store.about(reviewer.as_str()).iter().any(|q| q.graph_name == app.ks.iris.graph(Layer::Concepts, "finance").into()), "reviewers are named where their reviews are");
    }

    // Everything still says and does the same.
    let after = app.page(&page.iri).unwrap();
    assert_eq!((after.domain.as_str(), after.held_in.len(), after.metric.is_some()), ("finance", 1, true));
    assert_eq!(after.formalized_by[0].iri, class.subject, "identifiers do not change");
    assert_eq!(app.asset_page(&document.iri).markdown, "Read this first.");
    app.check_rules().unwrap();
    assert_eq!(app.rules().iter().find(|(r, _)| r.domain == "finance").unwrap().1.as_ref().unwrap().violations, Some(1));
    let rows = app.engine.sql("SELECT METRIC(revenue), (SELECT COUNT(*) FROM views.open_orders) FROM demo.sales.orders", &Default::default(), 10, false).await.unwrap().rows;
    assert_eq!((rows[0][0].as_i64(), rows[0][1].as_i64()), (Some(40), Some(1)));

    for p in [&waiting_page, &waiting_rule, &waiting_table] {
        assert_eq!(app.review.get(&p.id).unwrap().domain, "finance", "{}", p.title);
        publish(&app, p).await;
    }
    assert_eq!((held(&app, "sales"), held(&app, "finance")), ([0; 7], [1; 7]));
    assert_eq!(app.page(&page.iri).unwrap().owner, "Ada");

    // What cannot be placed is refused, and nothing moves.
    let builtin = app.rules().into_iter().find(|(r, _)| r.builtin).unwrap().0.iri;
    app.create_domain("Legal", "", None, "human:test").await.unwrap();
    for bad in [builtin, format!("{BASE}nothing")] {
        assert!(app.assign(&[page.iri.clone(), bad], "legal", "human:test").await.is_err());
    }
    assert!(app.assign(std::slice::from_ref(&page.iri), "nowhere", "human:test").await.is_err());
    assert_eq!(held(&app, "legal"), [0; 7]);
}

/// One home and any number of other domains: nothing is copied, and each domain shows, finds and
/// exports it.
#[tokio::test(flavor = "multi_thread")]
async fn things_are_in_several_domains() {
    let tmp = tempfile::tempdir().unwrap();
    let files = tmp.path().join("files/sales");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("orders.csv"), "id,revenue\n1,10\n2,30\n").unwrap();
    let app = App::open(Some(&tmp.path().join("data")), BASE).unwrap();
    let source = SourceConfig {
        id: "demo".into(),
        kind: SourceKind::Lakehouse,
        title: "Demo".into(),
        domain: "sales".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), files.parent().unwrap().to_string_lossy().into_owned()), ("catalog".into(), "lake".into())]),
    };
    app.upsert_source(source, None).await.unwrap();
    let table = app.table_domains()[0].iri.clone();
    for title in ["Finance", "Service"] {
        app.create_domain(title, "", None, "human:test").await.unwrap();
    }
    let metric =
        MetricSpec { title: "Revenue".into(), definition: "What customers paid.".into(), domain: "sales".into(), sql: "SELECT SUM(revenue) FROM demo.sales.orders".into(), ..Default::default() };
    let p = app.propose_metric(metric, "human:test").await.unwrap();
    publish(&app, &p).await;
    let page = app.metrics().remove(0).iri;
    let rule = RuleSpec {
        slug: String::new(),
        title: "Revenue has an owner".into(),
        definition: "Someone answers for it.".into(),
        domain: "sales".into(),
        owner: String::new(),
        severity: "warn".into(),
        applies_to: vec![page.clone()],
        select: Some("SELECT $this WHERE { FILTER NOT EXISTS { GRAPH ?g { $this inv:owner ?o } } }".into()),
    };
    let p = app.propose_rule(rule, "human:test").unwrap();
    publish(&app, &p).await;
    let rule = p.subject.clone();
    // Nobody has given this one a domain.
    let loose = app.propose_page(PageSpec { title: "Customer".into(), definition: "Who buys.".into(), domain: "shared".into(), ..Default::default() }, "human:test").unwrap();
    publish(&app, &loose).await;

    let version = |iri: &str| app.page(iri).unwrap().version;
    let before = version(&page);
    let all = [table.clone(), page.clone(), rule.clone(), loose.subject.clone()];
    assert_eq!(app.add_to_domain(&all, "finance", "human:test").await.unwrap(), 4);
    assert_eq!(app.add_to_domain(&all, "finance", "human:test").await.unwrap(), 0, "it is there already");
    assert_eq!((held(&app, "sales"), held(&app, "finance")), ([1, 1, 1, 1, 0, 0, 0], [1, 2, 1, 1, 0, 0, 0]));
    let finance = domain(&app, "finance");
    let home = |iri: &str| finance.pages.iter().find(|m| m.iri == iri).unwrap().home.clone();
    assert_eq!((home(&page), home(&loose.subject)), (Some("sales".into()), None), "without a domain, the first one is its home");
    assert_eq!((app.page(&page).unwrap().domain, version(&page)), ("sales".into(), before), "the page itself did not change");

    // Search and exports of both domains have it.
    let index = app.current_index().unwrap();
    for d in ["sales", "finance"] {
        assert!(index.browse("", Some("metric"), Some(d), 0, 10).unwrap().iter().any(|h| h.iri == page), "{d}");
    }
    assert!(index.browse("", Some("metric"), Some("service"), 0, 10).unwrap().is_empty());
    {
        let v = app.ks.read();
        let request = invariant_semantic::export::ExportRequest { domain: Some("finance".into()), include_dependencies: true, ..Default::default() };
        let plan = invariant_semantic::export::plan(v.store, &app.ks.iris, &request, v.head).unwrap();
        for (what, text) in [("definition", "What customers paid."), ("calculation", "SUM(revenue)"), ("check", "FILTER NOT EXISTS"), ("table", "/orders/revenue>")] {
            assert!(plan.quads.iter().any(|q| q.to_string().contains(text)), "the export misses the {what}");
        }
        let bundle = invariant_semantic::okf::write(&app.ks.iris, &plan, chrono::Utc::now(), Some("finance"), &|_| Ok(Default::default())).unwrap();
        let file = |name: &str| String::from_utf8(bundle.files.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("no {name}")).1.clone()).unwrap();
        assert!(
            file("concepts/revenue.md").contains("x-invariant-domain: \"sales\"\n") && file("concepts/revenue.md").contains("x-invariant-also-in: [\"finance\"]"),
            "{}",
            file("concepts/revenue.md")
        );
        assert!(file("domains/finance.md").contains("concepts/revenue.md"));
    }

    // Editing the concept or renaming the domain keeps both.
    let now = app.page(&page).unwrap();
    let p = app.propose_page(PageSpec { id: page.clone(), title: now.title, definition: "All that customers paid.".into(), domain: "sales".into(), ..Default::default() }, "human:test").unwrap();
    publish(&app, &p).await;
    app.update_domain("finance", "Money", "", None, "human:test").await.unwrap();
    assert_eq!((held(&app, "sales"), held(&app, "finance")), ([1, 1, 1, 1, 0, 0, 0], [1, 2, 1, 1, 0, 0, 0]));

    // Its domains can be said at once, and leaving home passes it on.
    let place = |home: &str, also: &[&str]| invariant_engine::domains::Place { home: home.into(), also: also.iter().map(|s| s.to_string()).collect() };
    app.set_domains(&page, &place("finance", &["sales", "service"]), "human:test").await.unwrap();
    assert_eq!((app.page(&page).unwrap().domain.as_str(), app.included()[&page].clone()), ("finance", vec!["sales".to_string(), "service".into()]));
    app.leave_domain(std::slice::from_ref(&page), "finance", "human:test").await.unwrap();
    assert_eq!((app.page(&page).unwrap().domain.as_str(), app.included()[&page].clone()), ("sales", vec!["service".to_string()]));
    app.leave_domain(std::slice::from_ref(&page), "service", "human:test").await.unwrap();
    app.leave_domain(std::slice::from_ref(&table), "sales", "human:test").await.unwrap();
    assert_eq!((held(&app, "sales")[0], domain(&app, "finance").tables[0].home.clone()), (0, None), "the table stays where it was included");
    assert!(app.leave_domain(std::slice::from_ref(&page), "service", "human:test").await.is_err());
    for bad in [place("nowhere", &[]), place("sales", &["nowhere"]), place("sales", &["shared"])] {
        assert!(app.set_domains(&page, &bad, "human:test").await.is_err());
    }

    // A domain that only includes things can go; they stay at home.
    app.add_to_domain(std::slice::from_ref(&page), "service", "human:test").await.unwrap();
    app.delete_domain("service", "human:test").await.unwrap();
    assert!(!app.included().contains_key(&page) && app.page(&page).is_some());
    assert!(app.delete_domain("finance", "human:test").await.is_err(), "it is the home of a table and a concept");
    // What is deleted leaves every domain.
    let p = app.retire_rule("revenue-has-an-owner", "human:test").unwrap();
    publish(&app, &p).await;
    assert!(!app.included().contains_key(&rule));
}
