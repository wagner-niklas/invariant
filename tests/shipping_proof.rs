//! End-to-end proof against PostgreSQL with data/shipping/erp.sql and the
//! lakehouse in data/shipping/lakehouse. Runs when INVARIANT_TEST_PG holds a connection URL, e.g.
//! postgres://invariant_reader:invariant-demo-reader@127.0.0.1:55432/erp

use invariant_engine::app::App;
use invariant_engine::catalog::SetChoice;
use invariant_query::hybrid::{HybridEngine, Params};
use invariant_query::sources::{self, SourceConfig, SourceSecrets};
use invariant_semantic::export::{self, ExportRequest, Format};
use invariant_semantic::model::SourceKind;
use invariant_semantic::oxigraph::model::Term;
use invariant_semantic::resolve::Resolution;
use invariant_semantic::review::{ProposalKind, Status};
use invariant_semantic::store::{Changeset, KnowledgeStore, RevisionKind, SparqlOutput};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const BASE: &str = "https://kg.example.com/";

fn pg_url() -> Option<String> {
    std::env::var("INVARIANT_TEST_PG").ok().filter(|s| !s.is_empty())
}

fn repo_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap()
}

pub async fn connect_demo(app: &Arc<App>, url: &str) {
    let erp = SourceConfig {
        id: "erp".into(),
        kind: SourceKind::Postgres,
        title: "ERP (PostgreSQL)".into(),
        domain: "shipping".into(),
        schema_domains: BTreeMap::from([("sales".into(), "shipping".into()), ("hr".into(), "hr".into())]),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("url".into(), url.to_string())]),
    };
    let st = app.upsert_source(erp, None).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
    let crm = SourceConfig {
        id: "crm".into(),
        kind: SourceKind::Lakehouse,
        title: "CRM export (lakehouse)".into(),
        domain: "shipping".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), repo_root().join("tests/data/shipping/lakehouse").to_string_lossy().to_string()), ("catalog".into(), "lake".into())]),
    };
    let st = app.upsert_source(crm, None).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
}

fn entity_of(r: &Resolution) -> Option<String> {
    match r {
        Resolution::Resolved { entity, .. } => Some(entity.iri.clone()),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn shipping_proof() {
    let Some(url) = pg_url() else {
        eprintln!("INVARIANT_TEST_PG not set: skipping");
        return;
    };
    let app = App::open(None, BASE).unwrap();
    connect_demo(&app, &url).await;
    let d1 = app.discover("erp").await.unwrap();
    let d2 = app.discover("crm").await.unwrap();
    println!("discover: {d1}\n{d2}");
    for p in app.review.list() {
        println!("  [{:?}] {} | {} | conf {:.2} | flags {:?}", p.kind, p.title, p.domain, p.confidence, p.flags);
    }
    let perms = app.source_status().into_iter().find(|s| s.config.id == "erp").unwrap().permissions.unwrap();
    println!("permissions: {perms:?}");

    // Five codes of two letters may be in a list by chance, so discovery offers a new dictionary for
    // the states. The reviewer knows better and chooses the one that is there.
    let states = app.proposals_of(Some(ProposalKind::EntitySet), Some(Status::Pending)).into_iter().find(|p| p.subject.contains("ship_to_state")).expect("ship_to_state waits for a dictionary");
    let subdivisions = app.ks.iris.code_list("iso3166-2-us").into_string();
    let chosen = app.change_entity_set(&states.id, SetChoice::Existing(subdivisions), "human:reviewer").await.unwrap();
    assert_eq!(chosen.kind, ProposalKind::CodeListBinding);

    for p in app.proposals_of(None, Some(Status::Pending)) {
        if matches!(p.kind, ProposalKind::ConceptMatch | ProposalKind::CodeListBinding) && !p.flags.iter().any(|f| f.contains("ambiguous")) {
            app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
        }
    }
    let r = app.publish("human:reviewer", None).await.unwrap();
    println!("published revision {} (+{} −{})", r.number, r.added, r.removed);
    for p in app.proposals_of(None, Some(Status::Pending)) {
        println!("  [{:?}] {} | {} | conf {:.2} | flags {:?}", p.kind, p.title, p.domain, p.confidence, p.flags);
    }

    // Confirming that a column uses a dictionary is the decision. No value needs its own.
    assert!(app.proposals_of(Some(ProposalKind::ValueMapping), None).is_empty());

    let country = "erp.sales.shipments.ship_to_country";
    let state = "erp.sales.shipments.ship_to_state";
    let deu = format!("{BASE}entity/country/DEU");
    let delaware = format!("{BASE}entity/us-state/DE");
    for v in ["DE", "Germany", "Deutschland"] {
        let r = app.resolve(v, Some(country));
        assert_eq!(entity_of(&r).as_deref(), Some(deu.as_str()), "{v}: {r:?}");
    }
    let r = app.resolve("DE", Some(state));
    assert_eq!(entity_of(&r).as_deref(), Some(delaware.as_str()), "{r:?}");
    println!("DE/Germany/Deutschland -> {deu}; state DE -> {delaware}");

    // Somebody says that the entity behind the shipping values is Q183 of Wikidata.
    let link = format!("<{deu}> <http://www.w3.org/2004/02/skos/core#exactMatch> <http://www.wikidata.org/entity/Q183> <{BASE}graph/links/by-hand> .");
    app.import_rdf(invariant_semantic::store::parse_nquads(&link).unwrap(), "human:reviewer", "Link Germany").unwrap();
    let Resolution::Resolved { entity, .. } = app.resolve("Deutschland", Some(country)) else { panic!() };
    assert!(entity.links.iter().any(|l| l.target == "http://www.wikidata.org/entity/Q183" && l.relation.ends_with("exactMatch")), "{:?}", entity.links);
    assert!(!entity.links.iter().any(|l| l.relation.contains("sameAs")), "owl:sameAs must not be the default");

    // Ground truth straight from the source.
    let truth = |codes: &[&str]| {
        let list = codes.iter().map(|c| format!("'{c}'")).collect::<Vec<_>>().join(",");
        format!("SELECT shipment_id FROM erp.sales.shipments WHERE ship_to_country IN ({list}) ORDER BY shipment_id")
    };
    let col_iri = {
        let m = app.source_meta("erp").unwrap();
        let t = m.tables.iter().find(|t| t.table.table == "shipments").unwrap();
        app.ks.iris.column(&t.column_ref("ship_to_country")).into_string()
    };
    let col = col_iri.as_str();
    let germany_before = ids_sql(&app.engine, truth(&["DE", "Germany", "Deutschland"])).await;
    let germany_after = ids_sql(&app.engine, truth(&["DE", "Germany", "Deutschland", "Allemagne"])).await;
    assert_eq!(germany_before.len(), 2000);
    assert_eq!(germany_after.len(), 2400);

    assert_eq!(sql_direction(&app.engine, col).await, germany_before);
    assert_eq!(sparql_direction(&app.engine, col).await, germany_before);

    // A new alias changes answers only after approval and publication.
    assert!(entity_of(&app.resolve("Allemagne", Some(country))).is_none());
    let alias = app.propose_alias(&deu, "Allemagne", "fr", "human:steward").unwrap();
    assert!(entity_of(&app.resolve("Allemagne", Some(country))).is_none(), "pending alias must not change answers");
    assert_eq!(sql_direction(&app.engine, col).await, germany_before);
    app.decide(&alias.id, true, "human:reviewer", None, None).unwrap();
    assert!(entity_of(&app.resolve("Allemagne", Some(country))).is_none(), "approved but unpublished alias must not change answers");
    assert_eq!(sparql_direction(&app.engine, col).await, germany_before);
    let rev = app.publish("human:reviewer", Some("Accept French alias Allemagne".into())).await.unwrap();
    assert_eq!(entity_of(&app.resolve("Allemagne", Some(country))).as_deref(), Some(deu.as_str()));
    let sql_ids = sql_direction(&app.engine, col).await;
    let sparql_ids = sparql_direction(&app.engine, col).await;
    assert_eq!(sql_ids, germany_after);
    assert_eq!(sparql_ids, germany_after);
    println!("alias published in revision {}: {} -> {} shipments", rev.number, germany_before.len(), germany_after.len());
    let Resolution::Resolved { entity, .. } = app.resolve("Allemagne", Some(country)) else { panic!() };
    assert!(entity.labels.iter().any(|l| l.0 == "Allemagne"), "an alias is listed among the entry's names");
    assert_eq!(entity.label, "Germany", "and does not rename it");

    // A concept page holds the meaning of the column; a rule checks it; both publish together.
    let countries = app.entity_sets().into_iter().find(|s| s.columns.iter().any(|c| c.0 == col)).expect("ship_to_country has an entity set");
    let page = app
        .propose_page(
            invariant_semantic::pages::PageSpec {
                title: "Shipping country".into(),
                synonyms: vec!["destination country".into()],
                definition: "The country a shipment is delivered to.".into(),
                domain: "shipping".into(),
                markdown: "Recorded by the warehouse as a code or a written name.".into(),
                held_in: vec![col_iri.clone()],
                values: Some(countries.iri.clone()),
                ..Default::default()
            },
            "human:steward",
        )
        .unwrap();
    app.decide(&page.id, true, "human:reviewer", None, None).unwrap();
    let rule = app
        .propose_rule(
            invariant_semantic::rules::RuleSpec {
                slug: String::new(),
                title: "Every shipping value denotes a country".into(),
                definition: "No observed shipping value is left without a meaning.".into(),
                domain: "shipping".into(),
                owner: String::new(),
                severity: "warn".into(),
                applies_to: vec![col_iri.clone()],
                select: Some("SELECT $this ?value WHERE { GRAPH ?m { ?fv inv:field $this ; inv:value ?value } FILTER NOT EXISTS { GRAPH ?n { ?fv inv:denotes ?e } } }".into()),
            },
            "human:steward",
        )
        .unwrap();
    app.decide(&rule.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", Some("Shipping country page and rule".into())).await.unwrap();
    app.check_rules().unwrap();
    let page = app.pages().into_iter().find(|p| p.title == "Shipping country").expect("page published");
    assert_eq!(page.held_in[0].iri, col_iri);
    let (_, status) = app.rules().into_iter().find(|(r, _)| r.title.starts_with("Every shipping value")).unwrap();
    let status = status.unwrap();
    println!("rule: {:?} violations, sample {:?}", status.violations, status.sample);
    assert!(status.error.is_none(), "{:?}", status.error);

    // Everyday language, answered locally from the page and the approved value mappings.
    let answer = app.ask(&app.engine, "How many shipments have destination country Germany?", true).await.unwrap();
    println!("ask: {:?}\n{:?}", answer.plan, answer.note);
    assert!(answer.pages.iter().any(|p| p.iri == page.iri), "{answer:?}");
    assert_eq!(answer.result.expect("query ran").rows[0][0].as_i64(), Some(2400));
    assert!(app.search("destination country", 10).unwrap().iter().any(|h| h.iri == page.iri));

    let req = ExportRequest { revision: None, domain: Some("shipping".into()), graphs: vec![], subjects: vec![], include_dependencies: true, format: Some(Format::JsonLd) };
    let out = app.export(&req).unwrap();
    println!("export: {} quads, {} graphs, excluded domains {:?}, validation ok {}, losses {:?}", out.plan.quad_count, out.plan.parts.len(), out.plan.excluded_domains, out.validation.ok, out.losses);
    assert!(out.validation.ok, "{:?}", out.validation);
    assert!(out.plan.excluded_domains.contains(&"hr".to_string()));
    let bytes = &out.files[0].bytes;
    let text = String::from_utf8_lossy(bytes);
    for leak in ["employees", "work_country", "salary", "/graph/mappings/hr", "/graph/concepts/hr", "@example.com", "@example.org"] {
        assert!(!text.contains(leak), "export leaks {leak}");
    }

    for part in ["Shipping country", "Every shipping value denotes a country"] {
        assert!(text.contains(part), "export misses {part}");
    }
    let okf = app.export(&ExportRequest { format: Some(Format::Okf), ..req.clone() }).unwrap();
    assert!(okf.validation.ok, "{:?}", okf.validation);

    // Reload into a fresh, independent store with no foundation and the same live source.
    let quads = export::read_any(bytes, &out.files[0].name).unwrap();
    let ks2 = Arc::new(KnowledgeStore::in_memory(BASE).unwrap());
    ks2.publish(Changeset { added: quads, removed: vec![] }, RevisionKind::Import, "human:reviewer", "Reload shipping export", vec![]).unwrap();
    let engine2 = HybridEngine::new(ks2.clone());
    let cfg = app.source_configs().into_iter().find(|c| c.id == "erp").unwrap();
    let src = sources::build(cfg, SourceSecrets::default(), &Default::default()).unwrap();
    let meta = src.discover().await.unwrap();
    engine2.register(src, &meta.tables.iter().map(|t| t.table.clone()).collect::<Vec<_>>());
    assert_eq!(sql_direction(&engine2, col).await, sql_ids);
    assert_eq!(sparql_direction(&engine2, col).await, sparql_ids);
    let hr = ks2.sparql("ASK { GRAPH ?g { ?s ?p ?o } FILTER(CONTAINS(STR(?g), '/hr') || CONTAINS(STR(?s), 'employees')) }", &[]).unwrap();
    assert!(matches!(hr, SparqlOutput::Boolean { value: false }), "unrelated HR data reached the reloaded store");
    let reloaded = {
        let v = ks2.read();
        invariant_semantic::pages::get(v.store, &ks2.iris, &page.iri).expect("the page survives the round trip")
    };
    assert_eq!((reloaded.title.as_str(), reloaded.definition.as_str(), reloaded.markdown.as_str()), ("Shipping country", page.definition.as_str(), page.markdown.as_str()));
    assert_eq!(reloaded.held_in.iter().map(|h| &h.iri).collect::<Vec<_>>(), vec![&col_iri]);
    let n = ks2.len();
    println!("reloaded {n} quads; both directions reproduce {} shipment ids; no HR data", sql_ids.len());
}

async fn ids_sql(e: &HybridEngine, q: String) -> Vec<String> {
    e.sql(&q, &Params::new(), usize::MAX, false).await.unwrap().rows.iter().map(|r| r[0].as_str().unwrap().to_string()).collect()
}

/// SQL with SPARQL_TABLE: live rows joined with graph bindings.
async fn sql_direction(e: &HybridEngine, col: &str) -> Vec<String> {
    let q = format!(
        "SELECT s.shipment_id FROM erp.sales.shipments s \
         JOIN SPARQL_TABLE('SELECT ?raw WHERE {{ GRAPH ?m {{ ?fv inv:field <{col}> ; inv:value ?raw ; inv:denotes ?e }} \
         GRAPH ?l {{ ?e skos:exactMatch <http://www.wikidata.org/entity/Q183> }} }}') g ON s.ship_to_country = g.raw \
         ORDER BY s.shipment_id"
    );
    let r = e.sql(&q, &Params::new(), usize::MAX, false).await.unwrap();
    // Without a sort between join and scan the source must still receive the join keys, and at
    // once: an unfinished join filter shows up as a long stall and an unfiltered fetch.
    let count = q.replace("SELECT s.shipment_id", "SELECT COUNT(*)").replace("ORDER BY s.shipment_id", "");
    let started = std::time::Instant::now();
    let c = e.sql(&count, &Params::new(), usize::MAX, false).await.unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "count over SPARQL_TABLE stalled: {:?}", started.elapsed());
    assert!(c.source_calls.iter().all(|call| call.join_filter.is_some()), "join keys not pushed to the source: {}", c.source_calls[0].statement);
    assert_eq!(c.rows[0][0].as_u64(), Some(r.rows.len() as u64));
    r.rows.iter().map(|r| r[0].as_str().unwrap().to_string()).collect()
}

/// SPARQL with SQL_TABLE: graph patterns joined with live rows.
async fn sparql_direction(e: &HybridEngine, col: &str) -> Vec<String> {
    let q = format!(
        "SELECT ?shipment_id WHERE {{ \
           SQL_TABLE(\"SELECT shipment_id, ship_to_country AS raw FROM erp.sales.shipments\") \
           GRAPH ?m {{ ?fv inv:field <{col}> ; inv:value ?raw ; inv:denotes ?e }} \
           GRAPH ?l {{ ?e skos:exactMatch <http://www.wikidata.org/entity/Q183> }} \
         }} ORDER BY ?shipment_id"
    );
    let (out, ..) = e.sparql(&q, &Params::new()).await.unwrap();
    let SparqlOutput::Table(t) = out else { panic!("expected a table") };
    t.rows
        .iter()
        .map(|r| match &r[0] {
            Some(Term::Literal(l)) => l.value().to_string(),
            other => panic!("{other:?}"),
        })
        .collect()
}
