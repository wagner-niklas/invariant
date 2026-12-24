//! Value dictionaries end to end: a column is read with its dictionary, exceptions count in one
//! column only, SQL and SPARQL agree, and exports carry the same knowledge.

use invariant_core::graph::Lookup;
use invariant_core::vocab::skos;
use invariant_engine::app::App;
use invariant_engine::catalog::{Matching, ValueSource};
use invariant_query::hybrid::Params;
use invariant_query::sources::SourceConfig;
use invariant_semantic::export::{self, ExportRequest, Format};
use invariant_semantic::matching;
use invariant_semantic::model::SourceKind;
use invariant_semantic::oxigraph::model::{NamedNodeRef, Term};
use invariant_semantic::pages::PageSpec;
use invariant_semantic::review::{ProposalKind, Status};
use invariant_semantic::semantics::ValueMeaning;
use invariant_semantic::store::{Changeset, KnowledgeStore, RevisionKind, SparqlOutput};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

const BASE: &str = "https://example.test/";

fn write_table(root: &Path, schema: &str, countries: &[&str]) {
    let dir = root.join("files").join(schema);
    std::fs::create_dir_all(&dir).unwrap();
    let rows: String = countries.iter().enumerate().map(|(i, c)| format!("{},\"{c}\"\n", i + 1)).collect();
    std::fs::write(dir.join("clients.csv"), format!("id,country\n{rows}")).unwrap();
}

async fn demo(data: &Path, root: &Path) -> Arc<App> {
    write_table(root, "sales", &["DE", "DE", "Germany", "FR", "France", "Allemagne", "a|b", "US", "United States", "ZZ"]);
    write_table(root, "support", &["DE", "FR", "Allemagne", "US", "ZZ"]);
    let app = App::open(Some(data), BASE).unwrap();
    let cfg = SourceConfig {
        id: "demo".into(),
        kind: SourceKind::Lakehouse,
        title: "Demo".into(),
        domain: "sales".into(),
        schema_domains: BTreeMap::from([("support".into(), "support".into())]),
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

fn column(app: &App, schema: &str) -> String {
    let meta = app.source_meta("demo").unwrap();
    let table = meta.tables.iter().find(|t| t.table.schema == schema).unwrap_or_else(|| panic!("{:?}", meta.tables.iter().map(|t| &t.table).collect::<Vec<_>>()));
    app.ks.iris.column(&table.column_ref("country")).into_string()
}

/// Every value with its source and the entry's last IRI segment.
fn values(app: &App, column: &str) -> BTreeMap<String, (ValueSource, String)> {
    app.column_values(column).into_iter().map(|v| (v.value, (v.how, v.entry.map(|e| e.0.rsplit('/').next().unwrap().to_string()).unwrap_or_default()))).collect()
}

fn open(app: &App) -> BTreeSet<String> {
    app.proposals_of(Some(ProposalKind::Ambiguity), Some(Status::Pending)).into_iter().map(|p| p.subject).collect()
}

/// The rows of one country, joined once from SQL and once from SPARQL.
async fn rows_of(app: &App, column: &str, schema: &str, entity: &str) -> Vec<String> {
    let table = app.source_meta("demo").unwrap().tables.iter().find(|t| t.table.schema == schema).unwrap().table.sql_name();
    let graph = format!("GRAPH ?m {{ ?fv inv:field <{column}> ; inv:value ?raw ; inv:denotes <{entity}> }}");
    let sql = format!("SELECT CAST(c.id AS VARCHAR) FROM {table} c JOIN SPARQL_TABLE('SELECT ?raw WHERE {{ {graph} }}') g ON c.country = g.raw");
    let mut a: Vec<String> = app.engine.sql(&sql, &Params::new(), usize::MAX, false).await.unwrap().rows.iter().map(|r| r[0].as_str().unwrap().to_string()).collect();
    let sparql = format!("SELECT ?id WHERE {{ SQL_TABLE(\"SELECT CAST(id AS VARCHAR) AS id, country AS raw FROM {table}\") {graph} }}");
    let (out, ..) = app.engine.sparql(&sparql, &Params::new()).await.unwrap();
    let SparqlOutput::Table(t) = out else { panic!("expected a table") };
    let mut b: Vec<String> = t
        .rows
        .iter()
        .map(|r| match &r[0] {
            Some(Term::Literal(l)) => l.value().to_string(),
            other => panic!("{other:?}"),
        })
        .collect();
    a.sort();
    b.sort();
    assert_eq!(a, b, "SQL and SPARQL disagree");
    a
}

fn run_export(app: &App, format: Format, domain: Option<&str>) -> export::ExportResult {
    let req = ExportRequest { domain: domain.map(str::to_string), include_dependencies: true, format: Some(format), ..Default::default() };
    app.export(&req).unwrap()
}

fn unzip(bytes: &[u8]) -> BTreeMap<String, String> {
    export::unzip(bytes).unwrap().into_iter().map(|(n, b)| (n, String::from_utf8(b).unwrap())).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn columns_dictionaries_and_exceptions() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let app = demo(&data, tmp.path()).await;
    let (sales, support) = (column(&app, "sales"), column(&app, "support"));
    let entity = |key: &str| format!("{BASE}entity/country/{key}");

    // One switch per column; what the dictionary explains needs no further decision.
    for c in [&sales, &support] {
        crate::review::switch(&app, c, true).await.unwrap();
        assert_eq!(app.columns().into_iter().find(|x| x.iri == *c).unwrap().state, Matching::On);
    }
    let v = values(&app, &sales);
    for (value, key) in [("DE", "DEU"), ("Germany", "DEU"), ("FR", "FRA"), ("France", "FRA"), ("US", "USA"), ("United States", "USA")] {
        assert_eq!(v[value], (ValueSource::Dictionary, key.to_string()), "{value}");
    }
    for value in ["Allemagne", "a|b", "ZZ"] {
        assert_eq!(v[value].0, ValueSource::Open, "{value}");
    }
    assert!(app.proposals_of(Some(ProposalKind::ValueMapping), None).is_empty());
    assert_eq!(open(&app).len(), 5, "{:?}", open(&app));
    assert_eq!(rows_of(&app, &sales, "sales", &entity("DEU")).await, ["1", "2", "3"]);

    // One name added to the dictionary counts in both columns, after approval only.
    let alias = app.propose_alias(&entity("DEU"), "Allemagne", "fr", "human:test").unwrap();
    assert_eq!(alias.payload["affected"].as_array().unwrap().len(), 2, "{:?}", alias.payload);
    assert_eq!(rows_of(&app, &sales, "sales", &entity("DEU")).await.len(), 3);
    app.decide(&alias.id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
    assert_eq!(rows_of(&app, &sales, "sales", &entity("DEU")).await, ["1", "2", "3", "6"]);
    assert_eq!(rows_of(&app, &support, "support", &entity("DEU")).await, ["1", "3"]);
    assert!(!open(&app).iter().any(|s| s.contains("Allemagne")), "answered questions leave Review");
    // A name another entry already has is flagged, with what it would undo.
    let clash = app.propose_alias(&entity("FRA"), "Germany", "en", "human:test").unwrap();
    assert!(clash.flags.contains(&"ambiguous".to_string()) && clash.payload["lost"].as_array().unwrap().len() == 1, "{clash:?}");
    app.decide(&clash.id, false, "human:reviewer", None, None).unwrap();

    // An exception holds in its column and nowhere else.
    let set = |c: &str, v: &str, m: ValueMeaning, apply: bool| {
        let (app, c, v) = (app.clone(), c.to_string(), v.to_string());
        async move {
            let p = app.set_value_meaning(&c, &[v], m, "human:test")?;
            if apply {
                app.approve_and_publish(&[p.id], "human:reviewer", None).await?;
            }
            anyhow::Ok(())
        }
    };
    set(&sales, "ZZ", ValueMeaning::Entry(entity("FRA")), true).await.unwrap();
    assert_eq!(values(&app, &sales)["ZZ"], (ValueSource::Exception, "FRA".into()));
    assert_eq!(values(&app, &support)["ZZ"].0, ValueSource::Open);
    assert_eq!(rows_of(&app, &sales, "sales", &entity("FRA")).await, ["10", "4", "5"]);
    assert_eq!(rows_of(&app, &support, "support", &entity("FRA")).await, ["2"]);
    // Until somebody agrees it waits, and a newer choice replaces it.
    set(&support, "ZZ", ValueMeaning::Entry(entity("FRA")), false).await.unwrap();
    set(&support, "ZZ", ValueMeaning::Nothing, false).await.unwrap();
    assert_eq!(values(&app, &support)["ZZ"].0, ValueSource::Open);
    let waiting = app.proposals_of(Some(ProposalKind::ValueMapping), Some(Status::Pending));
    assert_eq!(waiting.len(), 1);
    app.decide(&waiting[0].id, true, "human:reviewer", None, None).unwrap();
    app.publish("human:reviewer", None).await.unwrap();
    assert_eq!(values(&app, &support)["ZZ"].0, ValueSource::NoMeaning);
    assert!(!open(&app).iter().any(|s| s.contains("ZZ")));
    assert!(set(&sales, "nowhere", ValueMeaning::Nothing, true).await.is_err());
    assert!(set(&sales, "ZZ", ValueMeaning::Entry(format!("{BASE}entity/us-state/DE")), true).await.is_err(), "only entries of the column's dictionary");
    // Overruling the dictionary, and taking it back.
    set(&support, "US", ValueMeaning::Entry(entity("DEU")), true).await.unwrap();
    assert_eq!(rows_of(&app, &support, "support", &entity("USA")).await, Vec::<String>::new());
    set(&support, "US", ValueMeaning::Dictionary, true).await.unwrap();
    assert_eq!(values(&app, &support)["US"], (ValueSource::Dictionary, "USA".into()));

    // Several values of a column are one question, and can have one answer.
    let some = |v: &[&str]| v.iter().map(|v| v.to_string()).collect::<Vec<_>>();
    let before = (values(&app, &sales), app.ks.head());
    let unexplained = open(&app).len();
    let columns: BTreeSet<String> = app.proposals_of(Some(ProposalKind::Ambiguity), Some(Status::Pending)).iter().map(|p| p.payload["field"].to_string()).collect();
    assert_eq!(app.review.counts().kinds.get(&ProposalKind::Ambiguity).copied().unwrap_or_default(), columns.len(), "of {unexplained} values");
    let three = app.set_value_meaning(&sales, &some(&["US", "DE", "ZZ", "DE"]), ValueMeaning::Nothing, "human:test").unwrap();
    assert_eq!(three.title, "3 values in country have no meaning");
    let effect = serde_json::to_value(app.effect(&three.changeset().unwrap())).unwrap();
    assert_eq!(effect["lines"].as_array().unwrap().len(), 1, "{effect}");
    assert_eq!(effect["lines"][0]["what"], "values", "{effect}");
    assert!(effect["lines"][0]["examples"].to_string().contains("US: no meaning instead of"), "{effect}");
    // Another choice for one of them leaves the others as they were chosen.
    let one = app.set_value_meaning(&sales, &some(&["DE"]), ValueMeaning::Entry(entity("FRA")), "human:other").unwrap();
    let waiting = app.proposals_of(Some(ProposalKind::ValueMapping), Some(Status::Pending));
    assert_eq!(waiting.len(), 2);
    let rest = waiting.iter().find(|p| p.id != one.id).unwrap();
    assert_eq!((rest.payload["values"].clone(), rest.proposed_by.as_str()), (serde_json::json!(["US", "ZZ"]), "human:test"));
    assert!(app.set_value_meaning(&sales, &some(&["US", "nowhere"]), ValueMeaning::Nothing, "human:test").is_err(), "all or none");
    assert!(app.set_value_meaning(&sales, &[], ValueMeaning::Nothing, "human:test").is_err());
    app.approve_and_publish(&waiting.iter().map(|p| p.id.clone()).collect::<Vec<_>>(), "human:reviewer", None).await.unwrap();
    assert_eq!(app.ks.head(), before.1 + 1, "one revision");
    let now = values(&app, &sales);
    assert_eq!((now["US"].0, now["ZZ"].0, now["DE"].clone()), (ValueSource::NoMeaning, ValueSource::NoMeaning, (ValueSource::Exception, "FRA".into())));
    set(&sales, "ZZ", ValueMeaning::Entry(entity("FRA")), true).await.unwrap();
    let back = app.set_value_meaning(&sales, &some(&["US", "DE"]), ValueMeaning::Dictionary, "human:test").unwrap();
    app.approve_and_publish(&[back.id], "human:reviewer", None).await.unwrap();
    assert_eq!(values(&app, &sales), before.0);

    // Pages with one title in two domains, and two tables of one name, keep their own files.
    for (domain, text) in [("sales", "Who buys."), ("support", "Who asks.")] {
        app.create_domain(domain, "", None, "human:test").await.ok();
        let spec = PageSpec {
            title: "Client".into(),
            definition: text.into(),
            domain: domain.into(),
            markdown: "See | and [x].".into(),
            held_in: vec![if domain == "sales" { sales.clone() } else { support.clone() }],
            ..Default::default()
        };
        // The second title gets its own identity when the first is taken.
        if let Ok(p) = app.propose_page(spec, "human:test") {
            app.decide(&p.id, true, "human:reviewer", None, None).unwrap();
            app.publish("human:reviewer", None).await.unwrap();
        }
    }
    let okf = run_export(&app, Format::Okf, None);
    assert!(okf.validation.ok, "{:?}", okf.validation);
    let files = unzip(&okf.files[0].bytes);
    for (dir, n) in [("domains", 2), ("tables", 2), ("value_dictionaries", 1), ("documented_rules", 1), ("concepts", 1)] {
        let found = files.keys().filter(|f| f.starts_with(&format!("{dir}/")) && !f.ends_with("index.md")).count();
        assert!(found >= n, "{dir}: {found} in {:?}", files.keys());
        assert!(files[&format!("{dir}/index.md")].matches("\n* [").count() >= n, "{}", files[&format!("{dir}/index.md")]);
        assert!(files["index.md"].contains(&format!("({dir}/)")));
    }
    assert_eq!(files.values().filter(|b| b.contains("type: \"Business Concept\"\ntitle: \"Client\"")).count(), app.pages().iter().filter(|p| p.title == "Client").count());
    let dictionary = files.iter().find(|(n, b)| n.starts_with("value_dictionaries/") && b.contains(&entity("DEU"))).unwrap().1;
    let entries = app.ks.read().store.subjects(skos::IN_SCHEME, &app.columns().into_iter().find(|c| c.iri == sales).unwrap().scheme.unwrap().0).into_iter().collect::<BTreeSet<_>>().len();
    assert_eq!(dictionary.matches("\n| ").count(), entries + 1, "every entry and the heading");
    assert!(dictionary.contains("Allemagne (fr)"));
    assert!(!dictionary.contains("/tables/") && !dictionary.contains("ZZ"), "a dictionary does not say who uses it");
    let table = files.iter().find(|(n, b)| n.starts_with("tables/") && b.contains(&format!("{BASE}source/demo/lake/sales/"))).expect("the sales table").1;
    assert!(table.contains("| `country` | `ZZ` | ["), "{table}");
    assert!(table.contains("* `country`: `a\\|b`"), "{table}");
    assert!(!table.contains("`Germany`"), "ordinary values are not listed: {table}");
    // Every link this export writes leads to one of its files.
    for (name, body) in &files {
        for target in body.split("](/").skip(1).filter_map(|r| r.split(')').next()) {
            assert!(files.contains_key(target), "{name} links to {target}");
        }
    }

    // Ossie has no place for most of this, and says so by name.
    let ossie = run_export(&app, Format::Ossie, None);
    assert!(ossie.validation.ok, "{:?}", ossie.validation);
    for kind in ["Concepts", "Documented rules", "Value dictionaries", "Domains"] {
        assert!(ossie.losses.iter().any(|l| l.what == kind && l.count > 0), "{kind}: {:?}", ossie.losses);
    }

    // One domain on its own reads values the same way: its dictionary comes complete.
    let out = run_export(&app, Format::JsonLd, Some("sales"));
    assert!(out.validation.ok, "{:?}", out.validation);
    let quads = export::read_any(&out.files[0].bytes, &out.files[0].name).unwrap();
    let copy = KnowledgeStore::in_memory(BASE).unwrap();
    copy.publish(Changeset { added: quads.clone(), removed: vec![] }, RevisionKind::Import, "test", "reload", vec![]).unwrap();
    assert!(quads.iter().all(|q| copy.raw().contains(q).unwrap()), "loading an export changes nothing in it");
    assert!(matching::derive(copy.raw(), &Changeset::default()).unwrap().is_empty());
    assert_eq!(copy.raw().subjects(skos::IN_SCHEME, &format!("{BASE}codelist/country")).len(), app.ks.read().store.subjects(skos::IN_SCHEME, &format!("{BASE}codelist/country")).len());

    // The source changes: new spellings follow the dictionary, vanished ones leave, and an
    // exception goes only when someone agrees.
    write_table(tmp.path(), "sales", &["deutschland", "FR", "US", "United States"]);
    app.discover("demo").await.unwrap();
    app.extract(None).await.unwrap();
    let v = values(&app, &sales);
    assert_eq!(v["deutschland"], (ValueSource::Dictionary, "DEU".into()));
    assert!(!v.contains_key("Germany") && !v.contains_key("a|b"), "{v:?}");
    assert!(v.contains_key("ZZ"));
    let stale: Vec<_> = app.proposals_of(Some(ProposalKind::StaleLink), Some(Status::Pending));
    assert_eq!(stale.len(), 1, "{stale:?}");
}

/// A graph that began with an earlier starting vocabulary. What it does not have yet is added in one
/// revision, once. What people changed or took away stays that way.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_vocabulary_is_completed_once() {
    use invariant_core::vocab::dct;
    use invariant_semantic::oxigraph::model::{Literal, NamedNode, Quad};
    use invariant_semantic::reference::{STARTER_VERSION, VERSION_INFO};
    let tmp = tempfile::tempdir().unwrap();
    let app = App::open(Some(tmp.path()), BASE).unwrap();
    let all = |app: &App, s: &str, p: NamedNodeRef| app.ks.raw().quads_for_pattern(Some(NamedNodeRef::new_unchecked(s).into()), Some(p), None, None).flatten().collect::<Vec<Quad>>();
    let v = NamedNodeRef::new_unchecked(VERSION_INFO);
    let version = app.ks.raw().quads_for_pattern(None, Some(v), None, None).flatten().find(|q| matches!(&q.object, Term::Literal(l) if l.value() == STARTER_VERSION)).unwrap();
    let britain = format!("{BASE}entity/country/GBR");
    let list = all(&app, &britain, skos::IN_SCHEME)[0].object.clone();
    let Term::NamedNode(list) = list else { panic!("a list") };

    // No version yet and no other names. Somebody has since named the list and Britain differently.
    app.ks.raw().remove(&version).unwrap();
    let title = all(&app, list.as_str(), dct::TITLE).remove(0);
    app.ks.raw().remove(&title).unwrap();
    let titled = Quad::new(title.subject.clone(), title.predicate.clone(), Literal::new_language_tagged_literal_unchecked("Our countries", "en"), title.graph_name.clone());
    app.ks.raw().insert(&titled).unwrap();
    let others = all(&app, &britain, skos::ALT_LABEL);
    assert!(!others.is_empty());
    others.iter().for_each(|q| {
        app.ks.raw().remove(q).unwrap();
    });
    let names = all(&app, &britain, skos::PREF_LABEL);
    names.iter().for_each(|q| {
        app.ks.raw().remove(q).unwrap();
    });
    let own = Quad::new(NamedNode::new_unchecked(&britain), skos::PREF_LABEL, Literal::new_language_tagged_literal_unchecked("Britain (old)", "en"), names[0].graph_name.clone());
    app.ks.raw().insert(&own).unwrap();
    let head = app.ks.head();
    drop(app);

    let app = App::open(Some(tmp.path()), BASE).unwrap();
    assert_eq!(app.ks.head(), head + 1);
    assert!(app.ks.raw().contains(&version).unwrap());
    assert_eq!(all(&app, list.as_str(), dct::TITLE), [titled], "a title that people gave stays");
    assert_eq!(all(&app, &britain, skos::ALT_LABEL).len(), others.len(), "names that are new are added");
    assert_eq!(all(&app, &britain, skos::PREF_LABEL), [own], "a name that people gave stays");
    drop(app);
    assert_eq!(App::open(Some(tmp.path()), BASE).unwrap().ks.head(), head + 1, "only once");
}
