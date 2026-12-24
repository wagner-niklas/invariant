//! Metrics end to end: one reviewed calculation under a term gives the same number in SQL,
//! SPARQL and Ask, for every grouping, and is carried by the exports.

use invariant_engine::app::App;
use invariant_query::hybrid::{Param, Params};
use invariant_query::sources::SourceConfig;
use invariant_semantic::export::{self, ExportRequest, Format};
use invariant_semantic::metrics::MetricSpec;
use invariant_semantic::model::SourceKind;
use invariant_semantic::pages::PageSpec;
use invariant_semantic::store::SparqlOutput;
use invariant_semantic::views::ViewSpec;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

const BASE: &str = "https://example.test/";
const MARGIN: &str = "SELECT SUM(revenue - cost) / SUM(revenue) FROM demo.sales.orders WHERE state <> 'cancelled'";

pub(crate) async fn demo(data: &Path, root: &Path) -> Arc<App> {
    let dir = root.join("files/sales");
    std::fs::create_dir_all(&dir).unwrap();
    // DE: 40/200, FR: 90/100, ZZ (no meaning): 5/10; the cancelled row must never count.
    std::fs::write(
        dir.join("orders.csv"),
        "id,country,revenue,cost,state,customer\n1,DE,100.0,90.0,paid,a\n2,Germany,100.0,70.0,paid,b\n3,FR,100.0,10.0,paid,a\n4,DE,1000.0,0.0,cancelled,b\n5,ZZ,10.0,5.0,paid,c\n",
    )
    .unwrap();
    std::fs::write(dir.join("contacts.csv"), "customer,email\na,a1@example.com\na,a2@example.com\nb,b@example.com\nc,c@example.com\n").unwrap();
    let app = App::open(Some(data), BASE).unwrap();
    let cfg = SourceConfig {
        id: "demo".into(),
        kind: SourceKind::Lakehouse,
        title: "Demo".into(),
        domain: "sales".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), root.join("files").to_string_lossy().into_owned()), ("catalog".into(), "lake".into())]),
    };
    let st = app.upsert_source(cfg, None).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
    app.discover("demo").await.unwrap();
    app
}

pub(crate) async fn publish(app: &Arc<App>, id: &str) {
    app.decide(id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
}

pub(crate) fn margin() -> MetricSpec {
    MetricSpec {
        title: "Margin".into(),
        synonyms: vec!["profit rate".into()],
        definition: "The part of revenue that is left after cost.".into(),
        domain: "sales".into(),
        sql: MARGIN.into(),
        unit: "share".into(),
        ..Default::default()
    }
}

async fn rows(app: &App, sql: &str) -> Vec<Vec<Value>> {
    app.engine.sql(sql, &Params::new(), 100, false).await.unwrap_or_else(|e| panic!("{e:#}\n{sql}")).rows
}

async fn fails(app: &App, sql: &str) -> String {
    format!("{:#}", app.engine.sql(sql, &Params::new(), 100, false).await.err().unwrap_or_else(|| panic!("{sql} should fail")))
}

fn near(v: &Value, want: f64) {
    assert!((v.as_f64().unwrap_or_else(|| panic!("{v}")) - want).abs() < 1e-9, "{v} is not {want}");
}

pub(crate) fn run_export(app: &App, req: ExportRequest) -> export::ExportResult {
    app.export(&ExportRequest { include_dependencies: true, ..req }).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn one_calculation_everywhere() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let app = demo(&data, tmp.path()).await;
    let table = app.source_meta("demo").unwrap().tables.iter().find(|t| t.table.table == "orders").unwrap().clone();
    let country = app.ks.iris.column(&table.column_ref("country")).into_string();
    crate::review::switch(&app, &country, true).await.unwrap();

    // What cannot be calculated again for each group is refused before review.
    for (sql, why) in [
        ("SELECT SUM(nope) FROM demo.sales.orders", "nope"),
        ("SELECT SUM(id) / COUNT(*) FROM demo.sales.orders", "fraction"),
        ("SELECT MAX(state) FROM demo.sales.orders", "number"),
        ("SELECT SUM(revenue) + id FROM demo.sales.orders", ""),
        ("SELECT SUM(revenue) + APPROX_DISTINCT(id) FROM demo.sales.orders", "APPROX_DISTINCT"),
        ("SELECT SUM(revenue) FROM demo.sales.missing", "missing"),
        ("DELETE FROM demo.sales.orders", "one calculation"),
    ] {
        let e = format!("{:#}", app.propose_metric(MetricSpec { sql: sql.into(), ..margin() }, "human:test").await.unwrap_err());
        assert!(e.contains(why), "{sql}: {e}");
    }

    // Term and calculation are one proposal, and count only after review.
    let p = app.propose_metric(margin(), "human:test").await.unwrap();
    assert!(fails(&app, "SELECT METRIC(margin) FROM demo.sales.orders").await.contains("no published metric"));
    publish(&app, &p.id).await;
    let page = app.metrics().remove(0);
    let metric = page.metric.clone().unwrap();
    assert_eq!((page.title.as_str(), page.domain.as_str(), metric.name.as_str(), metric.base.label.as_str()), ("Margin", "sales", "margin", "demo.sales.orders"));
    assert_eq!(metric.columns.iter().map(|c| c.label.rsplit('.').next().unwrap()).collect::<Vec<_>>(), ["cost", "revenue", "state"]);
    assert!(metric.broken.is_none());

    // The ratio of the sums, for all rows and for each group.
    let all = 135.0 / 310.0;
    near(&rows(&app, "SELECT METRIC(margin) FROM demo.sales.orders").await[0][0], all);
    near(&app.preview_metric(&app.engine, MARGIN, Some("margin")).await.unwrap().current.unwrap(), all);
    let by = rows(&app, "SELECT o.country, METRIC(margin) AS m FROM demo.sales.orders o GROUP BY o.country HAVING METRIC(margin) > 0.2 ORDER BY METRIC(margin) DESC").await;
    assert_eq!(by.iter().map(|r| r[0].as_str().unwrap()).collect::<Vec<_>>(), ["FR", "ZZ", "Germany"]);
    // With graph bindings, parameters, and from SPARQL.
    let meant = format!(
        "SELECT METRIC(margin) FROM demo.sales.orders o JOIN SPARQL_TABLE('SELECT DISTINCT ?raw WHERE {{ GRAPH ?m {{ ?v inv:field <{country}> ; inv:value ?raw ; inv:denotes <{BASE}entity/country/DEU> }} }}') g ON o.country = g.raw WHERE o.id < $below"
    );
    let r = app.engine.sql(&meant, &Params::from([("below".into(), Param::Int(100))]), 10, false).await.unwrap();
    near(&r.rows[0][0], 0.2);
    let (out, ..) = app.engine.sparql("SELECT ?margin WHERE { SQL_TABLE(\"SELECT METRIC(margin) FROM demo.sales.orders\") }", &Params::new()).await.unwrap();
    let SparqlOutput::Table(t) = out else { panic!("a table") };
    near(&serde_json::json!(invariant_semantic::store::term_plain(t.rows[0][0].as_ref().unwrap()).parse::<f64>().unwrap()), all);

    // A join that repeats rows would count them twice: refused, not wrong.
    let e = fails(&app, "SELECT METRIC(margin) FROM demo.sales.orders o JOIN demo.sales.contacts c ON o.customer = c.customer").await;
    assert!(e.contains("more than once"), "{e}");
    near(&rows(&app, "SELECT METRIC(margin) FROM demo.sales.orders o JOIN (SELECT DISTINCT customer FROM demo.sales.contacts) c ON o.customer = c.customer").await[0][0], all);
    assert!(fails(&app, "SELECT METRIC(margin) FROM demo.sales.contacts").await.contains("FROM demo.sales.orders"));

    // Ask answers with the same calculation.
    let r = app.ask(&app.engine, "What is our margin in Germany?", true).await.unwrap();
    let plan = r.plan.unwrap_or_else(|| panic!("{}", r.note.as_deref().unwrap_or("a plan")));
    assert!(plan.query.contains("METRIC(margin)") && plan.explanation.contains("country means Germany"), "{plan:?}");
    assert!(!plan.explanation.contains("Not used"), "{}", plan.explanation);
    near(&r.result.unwrap_or_else(|| panic!("{:?}", r.note)).rows[0][0], 0.2);
    near(&app.ask(&app.engine, "profit rate", true).await.unwrap().result.unwrap().rows[0][0], all);
    assert!(app.ask(&app.engine, "margin last year", true).await.unwrap().plan.unwrap().explanation.contains("Not used from the question: last, year"));
    // Grouped by a column's own name; what the table does not hold gets no number.
    let r = app.ask(&app.engine, "margin by customer", true).await.unwrap();
    assert_eq!(r.result.unwrap_or_else(|| panic!("{:?}", r.note)).rows.iter().map(|r| r[0].as_str().unwrap()).collect::<Vec<_>>(), ["a", "c", "b"]);
    let r = app.ask(&app.engine, "margin by salesperson", true).await.unwrap();
    assert!(r.plan.is_none() && r.note.as_deref().unwrap_or_default().contains("no column for \"salesperson\""), "{:?}", r.note);
    // Grouped by meaning: both spellings are Germany, and what is not explained is shown.
    let concept = PageSpec { title: "Destination".into(), definition: "Where an order goes.".into(), domain: "sales".into(), held_in: vec![country.clone()], ..Default::default() };
    publish(&app, &app.propose_page(concept, "human:test").unwrap().id).await;
    let r = app.ask(&app.engine, "margin by destination", true).await.unwrap();
    let got = r.result.unwrap_or_else(|| panic!("{:?}", r.note)).rows;
    assert_eq!(got.iter().map(|r| r[0].as_str().unwrap()).collect::<Vec<_>>(), ["France", "not explained: ZZ", "Germany"]);
    near(&got[2][1], 0.2);

    // One definition per term. Changing it is a new review.
    let second = MetricSpec { concept: page.iri.clone(), name: "margin_2".into(), ..margin() };
    assert!(app.propose_metric(second, "human:test").await.unwrap_err().to_string().contains("already calculated by METRIC(margin)"));
    assert!(app.propose_metric(margin(), "human:test").await.unwrap_err().to_string().contains("already a concept page"));
    let same = MetricSpec { concept: page.iri.clone(), ..margin() };
    assert!(app.propose_metric(same.clone(), "human:test").await.unwrap_err().to_string().contains("nothing changed"));
    let changed = app.propose_metric(MetricSpec { sql: "SELECT SUM(revenue - cost) / SUM(revenue) FROM demo.sales.orders;".into(), ..same.clone() }, "human:test").await.unwrap();
    near(&rows(&app, "SELECT METRIC(margin) FROM demo.sales.orders").await[0][0], all);
    publish(&app, &changed.id).await;
    near(&rows(&app, "SELECT METRIC(margin) FROM demo.sales.orders").await[0][0], 1135.0 / 1310.0);
    app.rollback(app.ks.head() - 1, "human:test").unwrap();
    near(&rows(&app, "SELECT METRIC(margin) FROM demo.sales.orders").await[0][0], all);

    // Editing the term keeps its calculation, also in another domain.
    let page = app.metrics().remove(0);
    let edit = PageSpec { id: page.iri.clone(), title: "Gross margin".into(), definition: page.definition.clone(), domain: "finance".into(), ..Default::default() };
    publish(&app, &app.propose_page(edit, "human:test").unwrap().id).await;
    let page = app.metrics().remove(0);
    assert_eq!((page.title.as_str(), page.domain.as_str(), page.metric.as_ref().unwrap().sql.as_str()), ("Gross margin", "finance", MARGIN));
    near(&rows(&app, "SELECT METRIC(margin) FROM demo.sales.orders").await[0][0], all);

    // Exports: RDF gives it back unchanged, OKF has a file, Ossie a metric of the table.
    let rdf = run_export(&app, ExportRequest { domain: Some("finance".into()), format: Some(Format::NQuads), ..Default::default() });
    assert!(rdf.validation.ok, "{:?}", rdf.validation);
    assert!(String::from_utf8_lossy(&rdf.files[0].bytes).contains("ns#calculates"));
    let one = run_export(&app, ExportRequest { subjects: vec![page.iri.clone()], format: Some(Format::NQuads), ..Default::default() });
    assert!(String::from_utf8_lossy(&one.files[0].bytes).contains("ns#calculates"), "a term brings its calculation");
    let okf = run_export(&app, ExportRequest { format: Some(Format::Okf), ..Default::default() });
    assert!(okf.validation.ok, "{:?}", okf.validation);
    let files: BTreeMap<String, String> = export::unzip(&okf.files[0].bytes).unwrap().into_iter().map(|(n, b)| (n, String::from_utf8(b).unwrap())).collect();
    let file = &files["metric_views/gross-margin.md"];
    assert!(file.contains(MARGIN) && file.contains("](/tables/lake-sales-orders.md)") && file.contains("](/concepts/gross-margin.md)"), "{file}");
    assert!(files["concepts/gross-margin.md"].contains("](/metric_views/gross-margin.md)") && files["tables/lake-sales-orders.md"].contains("](/metric_views/gross-margin.md)"));
    assert!(files["index.md"].contains("[Metric views](metric_views/)"));
    let ossie = run_export(&app, ExportRequest { format: Some(Format::Ossie), ..Default::default() });
    assert!(ossie.validation.ok, "{:?}", ossie.validation);
    let model: Value = serde_yaml::from_slice(&ossie.files[0].bytes).unwrap();
    let orders = model["datasets"].as_array().unwrap().iter().find(|d| d["name"] == "orders").unwrap();
    assert_eq!(orders["metrics"][0]["name"], "margin");
    assert_eq!(orders["metrics"][0]["expression"]["sql"], "SUM(revenue - cost) FILTER (WHERE state <> 'cancelled') / SUM(revenue) FILTER (WHERE state <> 'cancelled')");
    assert!(!ossie.losses.iter().any(|l| l.what == "Metric views"), "{:?}", ossie.losses);

    // The source loses a column: the metric says so instead of failing without a reason.
    std::fs::write(tmp.path().join("files/sales/orders.csv"), "id,country,revenue,state,customer\n1,DE,100.0,paid,a\n").unwrap();
    app.maintain().await.unwrap();
    let m = app.metrics().remove(0).metric.unwrap();
    if m.broken.is_none() {
        for p in app.proposals_of(None, Some(invariant_semantic::review::Status::Pending)).into_iter().filter(|p| p.title.contains("cost")) {
            publish(&app, &p.id).await;
        }
    }
    let m = app.metrics().remove(0).metric.unwrap();
    assert_eq!(m.broken.as_deref(), Some("demo.sales.orders.cost no longer exists"));
    assert!(fails(&app, "SELECT METRIC(margin) FROM demo.sales.orders").await.contains("no longer exists"));

    // Retiring removes the calculation and keeps the term.
    publish(&app, &app.retire_metric("margin", "human:test").unwrap().id).await;
    assert!(app.metrics().is_empty() && app.page(&page.iri).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn metrics_over_views() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let app = demo(&data, tmp.path()).await;
    let table = app.source_meta("demo").unwrap().tables.iter().find(|t| t.table.table == "orders").unwrap().clone();
    crate::review::switch(&app, app.ks.iris.column(&table.column_ref("country")).as_str(), true).await.unwrap();
    let view = |name: &str, sql: &str| ViewSpec {
        name: name.into(),
        title: name.into(),
        description: String::new(),
        domain: "sales".into(),
        concept: None,
        sql: sql.into(),
        columns: vec![],
        based_on: vec![],
    };
    // The view renames the country and hides the join.
    let sales = "SELECT o.country AS destination, o.revenue, o.cost, c.n AS contacts FROM demo.sales.orders o LEFT JOIN (SELECT customer, COUNT(*) AS n FROM demo.sales.contacts GROUP BY customer) c ON o.customer = c.customer WHERE o.state <> 'cancelled'";
    publish(&app, &app.propose_view(view("paid", sales), "human:test").await.unwrap().id).await;
    let spec = MetricSpec { sql: "SELECT SUM(revenue - cost) / SUM(revenue) FROM views.paid".into(), ..margin() };
    publish(&app, &app.propose_metric(spec, "human:test").await.unwrap().id).await;
    let m = app.metrics().remove(0).metric.unwrap();
    assert!(m.broken.is_none() && m.base.iri == format!("{BASE}view/paid"), "{m:?}");

    // A view column that repeats a source column is read with its dictionary.
    let r = app.ask(&app.engine, "margin in Germany", true).await.unwrap();
    near(&r.result.unwrap_or_else(|| panic!("{:?} {:?}", r.note, r.plan)).rows[0][0], 0.2);
    // A view can use the metric, and joins inside it are checked as well.
    publish(&app, &app.propose_view(view("by_country", "SELECT destination, METRIC(margin) FROM views.paid GROUP BY destination"), "human:test").await.unwrap().id).await;
    near(&rows(&app, "SELECT margin FROM views.by_country WHERE destination = 'FR'").await[0][0], 0.9);
    let bad = view("doubled", "SELECT METRIC(margin) FROM views.paid p JOIN demo.sales.contacts c ON p.contacts = LENGTH(c.customer)");
    assert!(format!("{:#}", app.propose_view(bad, "human:test").await.unwrap_err()).contains("more than once"));

    // Views and rules can be changed again after they were published.
    publish(&app, &app.propose_view(view("by_country", "SELECT destination, METRIC(margin) AS share FROM views.paid GROUP BY destination"), "human:test").await.unwrap().id).await;
    near(&rows(&app, "SELECT share FROM views.by_country WHERE destination = 'FR'").await[0][0], 0.9);
    let rule = |definition: &str| invariant_semantic::rules::RuleSpec {
        title: "Paid only".into(),
        slug: "paid-only".into(),
        definition: definition.into(),
        domain: "sales".into(),
        owner: String::new(),
        severity: "info".into(),
        applies_to: vec![format!("{BASE}view/paid")],
        select: None,
    };
    publish(&app, &app.propose_rule(rule("Cancelled orders do not count."), "human:test").unwrap().id).await;
    let p = app.propose_rule(rule("Cancelled orders never count."), "human:test").unwrap();
    app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
    assert!(app.propose_rule(rule("Something else."), "human:test").unwrap_err().to_string().contains("waits to be published"));
    app.publish("human:reviewer", None).await.unwrap();
    assert!(app.rules().iter().any(|(r, _)| r.definition == "Cancelled orders never count."));

    // A question about something the metric's table does not hold gets no number.
    let hidden = "SELECT revenue, cost FROM demo.sales.orders";
    publish(&app, &app.propose_view(view("totals", hidden), "human:test").await.unwrap().id).await;
    let spec = MetricSpec { title: "Rough margin".into(), sql: "SELECT SUM(revenue - cost) / SUM(revenue) FROM views.totals".into(), synonyms: vec![], ..margin() };
    publish(&app, &app.propose_metric(spec, "human:test").await.unwrap().id).await;
    let r = app.ask(&app.engine, "rough margin in Germany", true).await.unwrap();
    assert!(r.plan.is_none() && r.note.as_deref().unwrap_or_default().contains("no column that holds Germany"), "{:?}", r.note);
    let ossie = run_export(&app, ExportRequest { format: Some(Format::Ossie), ..Default::default() });
    assert_eq!(ossie.losses.iter().find(|l| l.what == "Metric views").map(|l| l.count), Some(2));
}
