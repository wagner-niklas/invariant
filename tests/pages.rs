//! Concept pages, documents, entity sets, rules, search and Ask over a small file source.

use invariant_core::graph::Lookup;
use invariant_core::vocab::rr;
use invariant_core::vocab::{dct, owl, rdf, skos};
use invariant_engine::app::App;
use invariant_engine::catalog::{Matching, SetChoice};
use invariant_query::sources::SourceConfig;
use invariant_semantic::model::SourceKind;
use invariant_semantic::oxigraph::model::Term;
use invariant_semantic::pages::{AssetSpec, PageSpec};
use invariant_semantic::review::{ProposalKind, Status};
use invariant_semantic::rules::RuleSpec;
use invariant_semantic::store::parse_nquads;
use std::collections::BTreeMap;
use std::sync::Arc;

async fn demo(data: &std::path::Path, root: &std::path::Path) -> Arc<App> {
    let files = root.join("files/sales");
    std::fs::create_dir_all(&files).unwrap();
    let rows: String = (1..=40).map(|i| format!("{i},Customer {i},{}\n", ["open", "closed", "on hold"][i % 3])).collect();
    std::fs::write(files.join("orders.csv"), format!("id,name,status\n{rows}")).unwrap();
    let app = App::open(Some(data), "https://example.test/").unwrap();
    let cfg = SourceConfig {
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
    app.upsert_source(cfg, None).await.unwrap();
    app
}

async fn approve_and_publish(app: &Arc<App>, id: &str) {
    app.decide(id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
}

/// A one-page PDF containing one line of text, with a correct cross-reference table.
fn pdf(line: &str) -> Vec<u8> {
    let content = format!("BT /F1 12 Tf 72 720 Td ({line}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
    ];
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = vec![];
    for (i, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for o in offsets {
        out.push_str(&format!("{o:010} 00000 n \n"));
    }
    out.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1));
    out.into_bytes()
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_documents_entities_rules_search_and_ask() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let app = demo(&data, tmp.path()).await;
    let table = app.available_metas()[0].tables[0].table.clone();
    let table_iri = app.ks.iris.table(&table).as_str().to_string();
    let meta = app.source_meta("demo").unwrap();
    let status = app.ks.iris.column(&meta.tables[0].column_ref("status")).into_string();

    // Documents: text and PDF, deduplicated by content.
    let md = app.upload_document("policy.md", b"# Order policy\nAn order on hold waits for payment.".to_vec(), "sales", "human:test").await.unwrap();
    let scan = app.upload_document("../../terms.pdf", pdf("Refunds need a manager"), "sales", "human:test").await.unwrap();
    assert_eq!(scan.title, "terms.pdf", "path parts are dropped");
    assert!(app.document_text(&scan.id).unwrap().contains("Refunds"), "{}", app.document_text(&scan.id).unwrap());
    assert!(app.upload_document("copy.md", b"# Order policy\nAn order on hold waits for payment.".to_vec(), "sales", "human:test").await.is_err());
    assert!(app.upload_document("x.exe", b"MZ".to_vec(), "sales", "human:test").await.is_err());
    assert!(app.upload_document("broken.pdf", b"%PDF-1.4 nonsense".to_vec(), "sales", "human:test").await.is_err());

    // Entity matching is a switch per column. Discovery only suggests it.
    app.discover("demo").await.unwrap();
    let column = |app: &Arc<App>| app.columns().into_iter().find(|c| c.iri == status).expect("column");
    let order = app.proposals_of(Some(ProposalKind::ConceptMatch), Some(Status::Pending)).into_iter().find(|proposal| proposal.object.ends_with("/concept/order")).unwrap();
    assert!(order.changeset().unwrap().added.iter().any(|q| q.predicate == dct::SUBJECT));
    approve_and_publish(&app, &order.id).await;
    {
        let view = app.ks.read();
        assert!(view.store.is_a(&order.object, skos::CONCEPT));
        assert!(!view.store.is_a(&order.object, owl::CLASS));
        assert!(!view.store.iris(&format!("{table_iri}#subject"), rr::CLASS).contains(&order.object));
    }
    let waiting = |app: &Arc<App>| {
        let mut open = app.proposals_of(None, Some(Status::Pending));
        open.retain(|p| p.payload["column"] == status.as_str() && matches!(p.kind, ProposalKind::EntitySet | ProposalKind::CodeListBinding | ProposalKind::Unbinding));
        assert_eq!(open.len(), 1, "{open:?}");
        open.remove(0)
    };
    assert_eq!(column(&app).state, Matching::Suggested);

    // On: nothing to choose, and switching back before approval withdraws it for good.
    app.set_matching(&status, true, "human:test").await.unwrap();
    assert_eq!(column(&app).state, Matching::WaitingOn);
    app.set_matching(&status, false, "human:test").await.unwrap();
    assert_eq!(column(&app).state, Matching::Off);
    app.discover("demo").await.unwrap();
    assert_eq!(column(&app).state, Matching::Off, "a declined suggestion does not come back");

    // Without a fitting set, the new one is named after the table and column.
    app.set_matching(&status, true, "human:test").await.unwrap();
    assert_eq!(column(&app).set.unwrap().1, "Orders status");
    // The reviewer can rename it before approving.
    let renamed = app.change_entity_set(&waiting(&app).id, SetChoice::New("Order status".into()), "human:reviewer").await.unwrap();
    assert!(renamed.title.contains("Order status"));
    assert!(!renamed.changeset().unwrap().added.iter().any(|q| q.predicate == rdf::TYPE && q.object == Term::NamedNode(owl::OBJECT_PROPERTY.into_owned())));
    approve_and_publish(&app, &renamed.id).await;
    assert_eq!(column(&app).state, Matching::On);
    let set = app.entity_sets().into_iter().find(|s| s.columns.iter().any(|c| c.0 == status)).expect("entity set");
    assert_eq!(set.title, "Order status");
    let mapped = |app: &Arc<App>| app.entity_set(&set.iri).iter().map(|m| m.mapped.len()).sum::<usize>();
    assert_eq!((app.entity_set(&set.iri).len(), mapped(&app)), (3, 3));

    // Off: the mappings go once published, the set and its entries stay.
    let property = app.ks.iris.ontology_term("sales", "legacyStatus");
    let concepts = app.ks.iris.graph(invariant_core::vocab::Layer::Concepts, "sales");
    let mappings = app.ks.iris.graph(invariant_core::vocab::Layer::Mappings, "sales");
    let legacy = parse_nquads(&format!("{property} {} {} {concepts} .\n<{status}#map> {} {property} {mappings} .", rdf::TYPE, owl::OBJECT_PROPERTY, rr::PREDICATE,)).unwrap();
    app.import_rdf(legacy.clone(), "human:test", "Import a legacy property mapping").unwrap();
    app.set_matching(&status, false, "human:test").await.unwrap();
    assert_eq!(column(&app).state, Matching::WaitingOff);
    assert_eq!(mapped(&app), 3, "nothing changes before publication");
    approve_and_publish(&app, &waiting(&app).id).await;
    assert_eq!(column(&app).state, Matching::Off);
    assert_eq!((app.entity_set(&set.iri).len(), mapped(&app)), (3, 0));
    for quad in legacy {
        assert!(app.ks.read().store.contains(&quad).unwrap());
    }

    // On again: the values fit the set that stayed, so it is reused without asking.
    app.set_matching(&status, true, "human:test").await.unwrap();
    assert_eq!(column(&app).set.unwrap().0, set.iri);
    let binding = waiting(&app);
    assert_eq!(binding.kind, ProposalKind::CodeListBinding);
    approve_and_publish(&app, &binding.id).await;
    assert_eq!(column(&app).state, Matching::On);
    // The column's link is the decision: its values follow the dictionary without more review.
    assert!(app.proposals_of(Some(ProposalKind::ValueMapping), Some(Status::Pending)).is_empty());
    assert_eq!(mapped(&app), 3);

    // Approved and published in one step, without what else happens to be approved.
    let bystander = app.propose_page(PageSpec { title: "Bystander".into(), definition: "Not yet.".into(), domain: "sales".into(), ..Default::default() }, "human:test").unwrap();
    app.decide(&bystander.id, true, "human:reviewer", None, None).unwrap();
    crate::review::switch(&app, &status, false).await.unwrap();
    assert_eq!((column(&app).state, mapped(&app)), (Matching::Off, 0));
    let head = app.ks.head();
    crate::review::switch(&app, &status, true).await.unwrap();
    assert_eq!((column(&app).state, mapped(&app)), (Matching::On, 3));
    assert!(app.ks.head() > head);
    assert!(app.pages().iter().all(|x| x.title != "Bystander"));
    app.decide(&bystander.id, false, "human:reviewer", None, None).unwrap();

    // Domains: one level of subdomains, and tables move between them with their mappings.
    let domain = |app: &Arc<App>, slug: &str| app.domains().into_iter().find(|d| d.slug == slug);
    assert_eq!(domain(&app, "sales").unwrap().tables.len(), 1, "a source's default domain is listed");
    app.create_domain("Commerce", "Everything sold.", None, "human:test").await.unwrap();
    app.create_domain("Orders", "", Some("commerce"), "human:test").await.unwrap();
    assert!(app.create_domain("Orders", "", None, "human:test").await.is_err());
    assert!(app.create_domain("Lines", "", Some("orders"), "human:test").await.is_err(), "two levels only");
    let page = app
        .propose_asset_page(AssetSpec { asset: table_iri.clone(), description: "Order lines.".into(), markdown: String::new(), domain: "elsewhere".into(), ..Default::default() }, "human:test")
        .unwrap();
    assert_eq!(page.domain, "sales", "a table's page lives where the table does");
    assert_eq!(app.assign(std::slice::from_ref(&table_iri), "orders", "human:test").await.unwrap(), 1);
    assert!(app.review.get(&page.id).unwrap().added.contains("/graph/data/orders"), "a waiting change follows the table");
    assert_eq!(app.domain_of(&table), "orders");
    let orders = domain(&app, "orders").unwrap();
    assert_eq!((orders.parent.as_deref(), orders.tables.len()), (Some("commerce"), 1));
    assert!(orders.sets.iter().any(|s| s.iri == set.iri), "a set belongs where its columns are");
    assert_eq!((column(&app).state, mapped(&app)), (Matching::On, 3), "matching survives the move");
    let moved = |slug: &str| {
        app.ks
            .read()
            .store
            .quads_for_pattern(None, None, None, Some(app.ks.iris.graph(invariant_core::vocab::Layer::Mappings, slug).as_ref().into()))
            .flatten()
            .filter(|q| q.predicate.as_ref() == invariant_core::vocab::inv::DENOTES)
            .count()
    };
    assert!(moved("orders") >= 3 && moved("sales") == 0, "{} {}", moved("orders"), moved("sales"));
    // Exporting the parent brings the subdomain's table.
    let request = invariant_semantic::export::ExportRequest { revision: None, domain: Some("commerce".into()), graphs: vec![], subjects: vec![], include_dependencies: true, format: None };
    let plan = {
        let v = app.ks.read();
        invariant_semantic::export::plan(v.store, &app.ks.iris, &request, v.head).unwrap()
    };
    assert!(plan.quads.iter().any(|q| q.subject.to_string().contains(&table_iri)), "table in the parent's export");
    // The set was created under another domain; the entries the table maps to come along.
    let denoted: Vec<_> = plan.quads.iter().filter(|q| q.predicate.as_ref() == invariant_core::vocab::inv::DENOTES).map(|q| q.object.to_string()).collect();
    assert!(!denoted.is_empty() && denoted.iter().all(|e| plan.quads.iter().any(|q| q.subject.to_string() == *e)), "exported mappings point at exported entities");
    assert!(app.delete_domain("orders", "human:test").await.is_err(), "not while it holds a table");
    assert!(app.delete_domain("commerce", "human:test").await.is_err(), "not while it has subdomains");
    app.update_domain("orders", "Orders", "Order intake.", None, "human:test").await.unwrap();
    assert_eq!(domain(&app, "orders").unwrap().parent, None);
    app.assign(std::slice::from_ref(&table_iri), "sales", "human:test").await.unwrap_or_else(|e| panic!("{e}"));
    app.delete_domain("orders", "human:test").await.unwrap();
    app.delete_domain("commerce", "human:test").await.unwrap();
    assert!(domain(&app, "commerce").is_none());

    // A concept page: proposed, invisible until published, then versioned.
    let spec = PageSpec {
        title: "Purchase order".into(),
        synonyms: vec!["purchase".into()],
        definition: "A request by a customer to buy goods.".into(),
        domain: "sales".into(),
        markdown: "Orders **on hold** wait for payment.".into(),
        held_in: vec![table_iri.clone()],
        values: Some(set.iri.clone()),
        sources: vec![md.iri.clone(), "https://example.org/orders".into()],
        ..Default::default()
    };
    let p = app.propose_page(spec, "human:test").unwrap();
    assert!(app.pages().iter().all(|x| x.title != "Purchase order"));
    approve_and_publish(&app, &p.id).await;
    let page = app.pages().into_iter().find(|x| x.title == "Purchase order").expect("page");
    assert_eq!(page.synonyms, vec!["purchase"]);
    assert_eq!(page.held_in[0].iri, table_iri);
    assert_eq!(page.values.as_ref().unwrap().iri, set.iri);
    assert_eq!(page.sources.len(), 2);

    let mut edit = invariant_semantic::pages::PageSpec {
        id: page.iri.clone(),
        title: page.title.clone(),
        synonyms: page.synonyms.clone(),
        definition: page.definition.clone(),
        domain: "sales".into(),
        markdown: "Updated".into(),
        status: "certified".into(),
        held_in: vec![table_iri.clone()],
        values: Some(set.iri.clone()),
        ..Default::default()
    };
    let a = app.propose_page(edit.clone(), "human:test").unwrap();
    edit.markdown = "Other".into();
    let b = app.propose_page(edit, "human:test").unwrap();
    app.decide(&a.id, true, "human:reviewer", None, None).unwrap();
    assert!(app.decide(&b.id, true, "human:reviewer", None, None).is_err(), "two edits of one version");
    app.decide(&b.id, false, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
    let page = app.page(&page.iri).unwrap();
    assert_eq!(page.markdown, "Updated");
    assert_eq!(page.status, "certified");

    let p = app
        .propose_asset_page(
            AssetSpec { asset: table_iri.clone(), description: "One row per order.".into(), markdown: "Loaded nightly.".into(), domain: "sales".into(), ..Default::default() },
            "human:test",
        )
        .unwrap();
    approve_and_publish(&app, &p.id).await;
    let asset = app.asset_page(&table_iri);
    assert_eq!(asset.description, "One row per order.");
    assert!(asset.concepts.iter().any(|(r, _)| r.iri == page.iri), "{:?}", asset.concepts);
    // A document a page cites links back to that page.
    for source in page.sources.iter().filter(|s| s.iri.contains("/document/")) {
        let cited = app.asset_page(&source.iri);
        assert!(cited.concepts.iter().any(|(r, how)| r.iri == page.iri && how == "cites this"), "{:?}", cited.concepts);
    }

    // A blocking rule that fails stops publication.
    let rule = RuleSpec {
        slug: String::new(),
        title: "Orders have an owner".into(),
        definition: "Every order page names who answers for it.".into(),
        domain: "sales".into(),
        owner: String::new(),
        severity: "block".into(),
        applies_to: vec![page.iri.clone()],
        select: Some("SELECT $this WHERE { FILTER NOT EXISTS { GRAPH ?g { $this inv:owner ?o } } }".into()),
    };
    let p = app.propose_rule(rule.clone(), "human:test").unwrap();
    let blocked = app.decide(&p.id, true, "human:reviewer", None, None);
    assert!(blocked.is_err(), "a failing blocking rule must stop its approval");
    app.decide(&p.id, false, "human:reviewer", None, None).unwrap();
    let p = app.propose_rule(RuleSpec { severity: "warn".into(), ..rule }, "human:test").unwrap();
    approve_and_publish(&app, &p.id).await;
    app.check_rules().unwrap();
    let (_, status_) = app.rules().into_iter().find(|(r, _)| r.title == "Orders have an owner").unwrap();
    assert_eq!(status_.unwrap().violations, Some(1));

    // Search and Ask are local.
    let hits = app.search("purchase", 10).unwrap();
    assert!(hits.iter().any(|h| h.kind == "page" && h.iri == page.iri), "{hits:?}");
    assert!(app.search("refunds manager", 10).unwrap().iter().any(|h| h.kind == "document"));
    let answer = app.ask(&app.engine, "How many purchases are on hold?", true).await.unwrap();
    assert!(answer.pages.iter().any(|p| p.iri == page.iri), "{answer:?}");
    assert!(answer.entities.iter().any(|e| e.label.eq_ignore_ascii_case("on hold")), "{answer:?}");
    let result = answer.result.expect("the template query runs");
    assert_eq!(result.rows[0][0].as_i64(), Some(13), "{result:?}");

    // Removing a document retracts it.
    app.remove_document(&scan.id, "human:test").unwrap();
    assert_eq!(app.documents().len(), 1);
    assert!(app.search("refunds manager", 10).unwrap().iter().all(|h| h.kind != "document" || h.iri != scan.iri));

    // Everything survives a restart.
    drop(app);
    let reopened = App::open(Some(&data), "https://example.test/").unwrap();
    assert_eq!(reopened.page(&page.iri).unwrap().markdown, "Updated");
    assert!(reopened.document_text(&md.id).unwrap().contains("on hold"));
}

/// Changing a view's SQL is an everyday edit: what people wrote about it has to survive.
#[tokio::test]
async fn redefining_a_view_keeps_its_notes_and_concepts() {
    use invariant_semantic::pages::{AssetSpec, PageSpec};
    use invariant_semantic::views::ViewSpec;
    let app = invariant_engine::app::App::open(None, "https://example.test/").unwrap();
    let view = |sql: &str, domain: &str| ViewSpec {
        name: "codes".into(),
        title: "Codes".into(),
        description: String::new(),
        domain: domain.into(),
        concept: None,
        sql: sql.into(),
        columns: vec![],
        based_on: vec![],
    };
    let p = app.propose_view(view("SELECT 'DE' AS code, 1 AS n", "sales"), "human:a").await.unwrap();
    app.publish_now(&p.id, "human:a").await.unwrap();
    let iri = p.subject;
    let column = app.ks.iris.view_column("codes", "code").into_string();
    let notes = AssetSpec { asset: iri.clone(), markdown: "Ask **Ana**.".into(), domain: "sales".into(), ..Default::default() };
    let p = app.propose_asset_page(notes, "human:a").unwrap();
    app.publish_now(&p.id, "human:a").await.unwrap();
    let page = PageSpec { title: "Code".into(), definition: "A code.".into(), domain: "sales".into(), held_in: vec![column, iri.clone()], ..Default::default() };
    let p = app.propose_page(page, "human:a").unwrap();
    app.publish_now(&p.id, "human:a").await.unwrap();

    let p = app.propose_view(ViewSpec { description: "All codes.".into(), ..view("SELECT 'FR' AS code", "hr") }, "human:a").await.unwrap();
    app.publish_now(&p.id, "human:a").await.unwrap();
    let after = app.asset_page(&iri);
    assert_eq!((after.markdown.as_str(), after.concepts.len()), ("Ask **Ana**.", 2));
    let views = app.views();
    assert_eq!((views.len(), views[0].description.as_str(), views[0].domain.as_str(), views[0].columns.len(), &views[0].concept), (1, "All codes.", "hr", 1, &None));
}

/// What people made can be deleted again, with nothing left pointing at it.
#[tokio::test]
async fn deleting_concepts_and_views() {
    use invariant_semantic::pages::PageSpec;
    use invariant_semantic::rules::RuleSpec;
    use invariant_semantic::views::ViewSpec;
    let app = invariant_engine::app::App::open(None, "https://example.test/").unwrap();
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
    let page = |title: &str, held_in: Vec<String>, broader: Vec<String>| PageSpec { title: title.into(), definition: "A term.".into(), domain: "sales".into(), held_in, broader, ..Default::default() };
    let mentioned = |iri: &str| {
        app.ks
            .read()
            .store
            .iter()
            .flatten()
            .any(|q| !q.graph_name.to_string().contains("/graph/system/") && (q.subject.to_string() == format!("<{iri}>") || q.object.to_string() == format!("<{iri}>")))
    };
    macro_rules! publish {
        ($p:expr) => {{
            let p = $p.unwrap();
            app.publish_now(&p.id, "human:a").await.unwrap();
            p.subject
        }};
    }

    let codes = publish!(app.propose_view(view("codes", "SELECT 'DE' AS code, 1 AS n"), "human:a").await);
    let column = app.ks.iris.view_column("codes", "code").into_string();
    let above = publish!(app.propose_view(view("above", "SELECT code FROM views.codes"), "human:a").await);
    let code = publish!(app.propose_page(page("Code", vec![column.clone(), codes.clone()], vec![]), "human:a"));
    let narrow = publish!(app.propose_page(page("Country code", vec![], vec![code.clone()]), "human:a"));

    // A rule that applies only to the page comes first.
    let rule = RuleSpec {
        slug: String::new(),
        title: "Codes are short".into(),
        definition: "Two letters.".into(),
        domain: "sales".into(),
        owner: String::new(),
        severity: "warn".into(),
        applies_to: vec![code.clone()],
        select: None,
    };
    publish!(app.propose_rule(rule, "human:a"));
    let why = app.propose_removal(&code, None, "human:a").unwrap_err().to_string();
    assert!(why.contains("Codes are short"), "{why}");
    let (r, _) = app.rules().into_iter().find(|(r, _)| r.title == "Codes are short").unwrap();
    publish!(app.retire_rule(&r.slug, "human:a"));

    assert!(app.propose_removal(&code, Some("old"), "human:a").is_err(), "not when it changed meanwhile");
    let version = app.page(&code).unwrap().version;
    publish!(app.propose_removal(&code, Some(&version), "human:a"));
    assert!(app.page(&code).is_none() && !mentioned(&code));
    assert!(app.page(&narrow).unwrap().broader.is_empty(), "other pages stay, without the link");
    let again = publish!(app.propose_page(page("Code", vec![column.clone()], vec![]), "human:a"));
    assert!(app.page(&again).is_some(), "the same name can be used again");

    // A view another view reads comes after it.
    let why = app.retire_view("codes", "human:a").unwrap_err().to_string();
    assert!(why.contains("above"), "{why}");
    publish!(app.retire_view("above", "human:a"));
    publish!(app.retire_view("codes", "human:a"));
    assert!(app.views().is_empty());
    assert!(!mentioned(&above) && !mentioned(&codes) && !mentioned(&column));
    assert!(app.page(&again).unwrap().held_in.is_empty());
    publish!(app.propose_view(view("codes", "SELECT 'FR' AS code"), "human:a").await);
    assert_eq!(app.views().len(), 1);
}

/// Whatever something is called, its own name finds it, and before anything else.
#[tokio::test(flavor = "multi_thread")]
async fn an_exact_name_comes_first() {
    let tmp = tempfile::tempdir().unwrap();
    let app = demo(tmp.path(), tmp.path()).await;
    let long = "x".repeat(200);
    for title in ["a:b/c\\d", "[x] {y} <z>", "AND OR NOT", "東京電力", &long, "[x] {y} <z> and more"] {
        let p = app.propose_page(PageSpec { title: title.into(), definition: "A name like in real data.".into(), domain: "sales".into(), ..Default::default() }, "human:test").unwrap();
        approve_and_publish(&app, &p.id).await;
        assert_eq!(app.search(title, 5).unwrap().first().map(|h| h.title.as_str()), Some(title));
    }
    assert_eq!(app.search("[x] {y} <z>", 5).unwrap()[0].title, "[x] {y} <z>");
}
