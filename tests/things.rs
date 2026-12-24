//! One value dictionary per real thing: codes and names of a table are read with the same
//! entries, other tables join by their codes, and lists made column by column become one.

use invariant_core::graph::Lookup;
use invariant_core::vocab::{dct, inv, skos};
use invariant_engine::app::App;
use invariant_engine::catalog::{ColumnInfo, Matching, SetChoice};
use invariant_engine::things::REPLACES;
use invariant_query::sources::SourceConfig;
use invariant_semantic::model::SourceKind;
use invariant_semantic::pages::PageSpec;
use invariant_semantic::review::{Proposal, ProposalKind, Status};
use invariant_semantic::store::RevisionKind;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

const NAMES: [&str; 10] = ["Alfreds Futterkiste", "Ana Trujillo", "Antonio Moreno", "Around the Horn", "Berglunds snabbköp", "Blauer See", "Blondel", "Bólido", "Bon app'", "Bottom-Dollar"];

fn write(root: &Path, table: &str, head: &str, rows: impl Iterator<Item = String>) {
    let dir = root.join("files/gold");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{table}.csv")), format!("{head}\n{}", rows.map(|r| r + "\n").collect::<String>())).unwrap();
}

async fn demo(root: &Path) -> Arc<App> {
    let code = |i: usize| format!("C{i:02}");
    write(root, "dim_customer", "customerID,companyName,contactName,city", NAMES.iter().enumerate().map(|(i, n)| format!("{},{n},Contact {i},{}", code(i), ["Berlin", "London", "Paris"][i % 3])));
    write(root, "dim_product", "productID,productName,categoryID,categoryName", (0..6).map(|i| format!("{i},Product {i},{},{}", i % 2, ["Beverages", "Seafood"][i % 2])));
    write(root, "fact_sales", "orderID,customerID,productID,revenue", (0..60).map(|i| format!("{},{},{},{}.5", 1000 + i, code(i % 9), i % 6, i)));
    write(root, "sales_by_customer", "client,revenue", NAMES.iter().take(9).map(|n| format!("{n},5.5")));
    let app = App::open(Some(&root.join("data")), "https://example.test/").unwrap();
    connect(&app, root).await;
    app
}

async fn connect(app: &Arc<App>, root: &Path) {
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
}

fn column(app: &App, table: &str, name: &str) -> ColumnInfo {
    app.columns().into_iter().find(|c| c.column == name && c.table.ends_with(&format!(".{table}"))).unwrap_or_else(|| panic!("{table}.{name}"))
}
fn set(app: &App, table: &str, name: &str) -> (Matching, Option<String>) {
    let c = column(app, table, name);
    (c.state, c.set.map(|s| s.1))
}
async fn on(app: &Arc<App>, table: &str, name: &str) -> anyhow::Result<bool> {
    crate::review::switch(app, &column(app, table, name).iri, true).await?;
    Ok(column(app, table, name).state == Matching::On)
}
fn merges(app: &App) -> Vec<Proposal> {
    app.proposals_of(Some(ProposalKind::EntitySet), Some(Status::Pending)).into_iter().filter(|p| p.flags.iter().any(|f| f == REPLACES)).collect()
}
async fn concept(app: &Arc<App>, title: &str, table: &str) -> String {
    let held_in = vec![column(app, table, "customerID").table_iri];
    let p = app.propose_page(PageSpec { title: title.into(), definition: "Who buys.".into(), domain: "sales".into(), held_in, ..Default::default() }, "human:test").unwrap();
    app.decide(&p.id, true, "human:test", None, None).unwrap();
    app.publish("human:test", None).await.unwrap();
    p.subject
}

#[tokio::test(flavor = "multi_thread")]
async fn one_switch_gives_one_list_per_thing() {
    let tmp = tempfile::tempdir().unwrap();
    let app = demo(tmp.path()).await;
    let page = concept(&app, "Client", "dim_customer").await;

    // Suggested as one, named after the concept the table describes; keys of any type too.
    for c in ["customerID", "companyName"] {
        assert_eq!(set(&app, "dim_customer", c), (Matching::Suggested, Some("Client".into())));
    }
    assert_eq!(set(&app, "dim_product", "productID"), (Matching::Suggested, Some("Product".into())));
    assert_eq!(set(&app, "dim_product", "categoryID"), (Matching::Suggested, Some("Category".into())));
    assert_eq!(set(&app, "dim_customer", "contactName"), (Matching::Off, None));
    assert_eq!(column(&app, "fact_sales", "productID").state, Matching::Blocked, "nothing to point at yet");

    // One switch, one revision, both columns.
    let head = app.ks.head();
    assert!(on(&app, "dim_customer", "companyName").await.unwrap());
    assert_eq!(app.ks.head(), head + 1);
    let list = column(&app, "dim_customer", "customerID").scheme.unwrap();
    assert_eq!(column(&app, "dim_customer", "companyName").scheme.as_ref(), Some(&list));
    let entries = app.entity_set(&list.0);
    assert_eq!(entries.len(), NAMES.len());
    let first = entries.iter().find(|e| e.codes == ["C00"]).unwrap();
    assert_eq!((first.label.as_str(), first.mapped.len()), (NAMES[0], 2));
    assert!(first.iri.ends_with("/entity/client/c00"), "no names in addresses: {}", first.iri);
    {
        let v = app.ks.read();
        assert_eq!(v.store.iri(&page, inv::VALUES_FROM).as_ref(), Some(&list.0));
        let c = column(&app, "dim_customer", "customerID");
        assert_eq!(v.store.iri(&c.table_iri, inv::IDENTIFIED_BY), Some(c.iri));
    }
    assert!(app.proposals_of(Some(ProposalKind::Ambiguity), Some(Status::Pending)).is_empty());

    // Numbers are codes as well, and a category inside a product table is a thing of its own.
    assert!(on(&app, "dim_product", "productID").await.unwrap());
    assert!(on(&app, "dim_product", "categoryName").await.unwrap());
    assert_eq!(app.entity_set(&column(&app, "dim_product", "categoryID").scheme.unwrap().0).len(), 2);

    // Other tables that carry the code are suggested the same list, and join it.
    assert_eq!(set(&app, "fact_sales", "customerID"), (Matching::Suggested, Some("Client".into())));
    assert_eq!(set(&app, "fact_sales", "productID"), (Matching::Suggested, Some("Product".into())));
    assert!(on(&app, "fact_sales", "customerID").await.unwrap());
    assert!(on(&app, "fact_sales", "productID").await.unwrap());
    assert_eq!(column(&app, "fact_sales", "customerID").scheme.as_ref(), Some(&list));
    assert!(app.column_values(&column(&app, "fact_sales", "productID").iri).iter().all(|v| v.entry.is_some()));

    // What only describes a customer gets no list, with the reason. A city is shared by several.
    let no = on(&app, "dim_customer", "contactName").await.unwrap_err().to_string();
    assert!(no.contains("describes"), "{no}");
    assert!(on(&app, "dim_customer", "city").await.unwrap());
    assert_eq!(set(&app, "dim_customer", "city").1.as_deref(), Some("Customer city"));

    // Off is per column, and takes the row's identity along with the code.
    let key = column(&app, "dim_customer", "customerID");
    crate::review::switch(&app, &key.iri, false).await.unwrap();
    assert_eq!((set(&app, "dim_customer", "customerID").0, set(&app, "dim_customer", "companyName").0), (Matching::Off, Matching::On));
    assert_eq!(app.ks.read().store.iri(&key.table_iri, inv::IDENTIFIED_BY), None);
    app.discover("demo").await.unwrap();
    assert!(merges(&app).is_empty(), "a column someone switched off is not brought back");
    // On again: the list that stayed knows the codes.
    assert!(on(&app, "dim_customer", "customerID").await.unwrap());
    assert_eq!(column(&app, "dim_customer", "customerID").scheme, Some(list));
    assert_eq!(app.entity_sets().iter().filter(|s| s.title.starts_with("Client")).count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_made_column_by_column_become_one() {
    let tmp = tempfile::tempdir().unwrap();
    let app = demo(tmp.path()).await;
    let page = concept(&app, "Customer", "dim_customer").await;
    // As it was before: one list per column.
    let old = |table: &str, name: &str, slug: &str, domain: &str| {
        let c = column(&app, table, name);
        let col = invariant_semantic::semantics::column_ref_from_iri(&app.ks.iris, &c.iri).unwrap();
        (col, slug.to_string(), domain.to_string())
    };
    for (col, slug, domain) in [
        old("dim_customer", "customerID", "dim-customer-customerid", "sales"),
        old("dim_customer", "companyName", "dim-customer-companyname", "sales"),
        old("dim_customer", "contactName", "dim-customer-contactname", "sales"),
    ] {
        let sample = app.engine.source("demo").unwrap().distinct_values(&col, 500).await.unwrap();
        let mut cs = invariant_semantic::pages::entity_set_changeset(&app.ks.iris, &slug, &slug, &sample.values, &domain);
        cs.extend(invariant_semantic::semantics::binding_changeset(&app.ks.iris, &col, app.ks.iris.code_list(&slug).as_str(), &domain));
        cs.extend(invariant_semantic::semantics::extraction_changeset(&app.ks.iris, &sample, &domain));
        app.ks.publish(cs, RevisionKind::Publish, "human:test", "old", vec![]).unwrap();
    }
    // Another table reads the names with the same list.
    let client = column(&app, "sales_by_customer", "client").iri;
    let col = invariant_semantic::semantics::column_ref_from_iri(&app.ks.iris, &client).unwrap();
    let cs = invariant_semantic::semantics::binding_changeset(&app.ks.iris, &col, app.ks.iris.code_list("dim-customer-companyname").as_str(), "sales");
    app.ks.publish(cs, RevisionKind::Publish, "human:test", "old", vec![]).unwrap();
    app.resolver.rebuild(&app.ks);
    let alfreds = app.ks.iris.entity("dim-customer-companyname", "alfreds futterkiste").into_string();
    let alias = app.propose_alias(&alfreds, "Alfred's", "en", "human:test").unwrap();
    app.decide(&alias.id, true, "human:test", None, None).unwrap();
    app.publish("human:test", None).await.unwrap();

    // Connecting again proposes one list and changes nothing by itself.
    let head = app.ks.head();
    connect(&app, tmp.path()).await;
    assert_eq!(app.ks.head(), head);
    let found = merges(&app);
    assert_eq!(found.len(), 1, "{found:?}");
    let p = &found[0];
    assert_eq!(p.title, "One value dictionary \"Customer\" for customerID and companyName");
    let said = |l: &str| p.evidence.iter().find(|e| e.label == l).unwrap_or_else(|| panic!("{l}: {:?}", p.evidence)).detail.clone();
    assert!(said("Entries").starts_with("10: C00 = Alfreds Futterkiste, "));
    assert!(said("Also read with it").contains("client") && said("Takes the place of").contains("20 entries") && said("No list any more").starts_with("contactName:"));
    let c = column(&app, "dim_customer", "customerID");
    assert_eq!((c.state, c.merge.as_ref()), (Matching::On, Some(&p.id)));

    // A list that changes meanwhile takes the proposal back; it comes again as things are now.
    let more = app.propose_alias(&alfreds, "Alfreds F.", "en", "human:test").unwrap();
    app.publish_now(&more.id, "human:test").await.unwrap();
    assert!(app.decide(&p.id, true, "human:test", None, None).unwrap_err().to_string().contains("changed"));
    app.suggest_lists("demo").await.unwrap();
    let id = merges(&app).remove(0).id;
    // The name can be changed; an alias that waits for an old entry is taken back.
    let renamed = app.change_entity_set(&id, SetChoice::New("Buyer".into()), "human:test").await.unwrap();
    assert!(renamed.title.contains("Buyer"));
    let late = app.propose_alias(&alfreds, "AF", "en", "human:test").unwrap();
    let head = app.ks.head();
    app.publish_now(&id, "human:test").await.unwrap();
    assert_eq!(app.ks.head(), head + 1);
    assert_eq!(app.review.get(&late.id).unwrap().status, Status::Superseded);

    let list = app.ks.iris.code_list("buyer").into_string();
    for (t, c) in [("dim_customer", "customerID"), ("dim_customer", "companyName"), ("sales_by_customer", "client")] {
        let c = column(&app, t, c);
        assert_eq!(c.scheme.as_ref().map(|s| &s.0), Some(&list));
        assert!(app.column_values(&c.iri).iter().all(|v| v.entry.as_ref().is_some_and(|e| e.0.contains("/entity/buyer/c"))), "{:?}", app.column_values(&c.iri));
    }
    assert_eq!(column(&app, "dim_customer", "contactName").scheme, None);
    assert_eq!(app.entity_sets().iter().filter(|s| s.iri.contains("dim-customer")).count(), 0);
    {
        let v = app.ks.read();
        let new = app.ks.iris.entity("buyer", "c00").into_string();
        assert_eq!(v.store.iri(&alfreds, dct::IS_REPLACED_BY).as_ref(), Some(&new));
        assert_eq!(v.store.objects(&new, skos::ALT_LABEL).count(), 2);
        assert_eq!(v.store.iri(&page, inv::VALUES_FROM).as_ref(), Some(&list));
    }
    connect(&app, tmp.path()).await;
    assert!(merges(&app).is_empty(), "nothing left to put together");
    // And back.
    app.rollback(head, "human:test").unwrap();
    assert_eq!(column(&app, "dim_customer", "contactName").state, Matching::On);
    assert!(app.column_values(&client).iter().all(|v| v.entry.as_ref().is_some_and(|e| e.0.contains("companyname"))));
}
