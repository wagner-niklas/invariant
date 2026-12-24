//! A company as it really is, and what is left to do by hand; see `world`.

use crate::world::{self, SYSTEMS, Truth};
use invariant_core::vocab::ColumnRef;
use invariant_engine::app::App;
use invariant_engine::names::Sees;
use invariant_semantic::documentation::Change;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

pub async fn connected(dir: &Path) -> (Arc<App>, Truth) {
    let truth = world::build(dir);
    let app = App::open(None, "https://example.test/").unwrap();
    for (id, title) in SYSTEMS {
        let config = serde_json::from_value(json!({"id": id, "kind": "sqlite", "title": title, "domain": id, "settings": {"path": dir.join(format!("{id}.db"))}})).unwrap();
        let st = app.upsert_source(config, None).await.unwrap();
        assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    }
    (app, truth)
}

fn short(c: &ColumnRef) -> String {
    format!("{}.{}.{}", c.table.source, c.table.table, c.column)
}

/// Joins as `source.table.a+b`, in an order that does not matter.
fn pairs_of(from: &str, to: &str) -> (String, String) {
    let split = |c: &str| {
        let (t, c) = c.rsplit_once('.').unwrap();
        (t.to_string(), c.split('+').map(String::from).collect::<Vec<_>>())
    };
    let ((a, x), (b, y)) = (split(from), split(to));
    let mut both: Vec<(String, String)> = x.into_iter().zip(y).collect();
    both.sort();
    let (x, y): (Vec<_>, Vec<_>) = both.into_iter().unzip();
    (format!("{a}.{}", x.join("+")), format!("{b}.{}", y.join("+")))
}

async fn compare_joins(app: &Arc<App>, truth: &Truth, ids: &[String]) -> (usize, usize, usize) {
    let (found, report) = app.look_for_relations(ids, false).await.unwrap();
    assert_eq!(report.skipped, 0, "{:?}", report.why);
    let all = |c: &ColumnRef, more: Vec<&String>| format!("{}{}", short(c), more.iter().map(|m| format!("+{m}")).collect::<String>());
    let found: BTreeSet<(String, String)> = found.iter().map(|f| pairs_of(&all(&f.from, f.with.iter().map(|w| &w.0).collect()), &all(&f.to, f.with.iter().map(|w| &w.1).collect()))).collect();
    let known: BTreeSet<(String, String)> = truth.joins.iter().map(|(a, b)| pairs_of(a, b)).collect();
    let show = |l: Vec<&(String, String)>| l.iter().map(|(a, b)| format!("\n  {a} -> {b}")).collect::<String>();
    println!(
        "{} of {} joins, {} ms\nwrong:{}\nmissed:{}",
        found.intersection(&known).count(),
        known.len(),
        report.millis,
        show(found.difference(&known).collect()),
        show(known.difference(&found).collect())
    );
    (found.intersection(&known).count(), known.len(), found.difference(&known).count())
}

async fn connect(dir: &Path, systems: &[(&str, &str)]) -> Arc<App> {
    let app = App::open(None, "https://example.test/").unwrap();
    for (id, title) in systems {
        let config = serde_json::from_value(json!({"id": id, "kind": "sqlite", "title": title, "domain": id, "settings": {"path": dir.join(format!("{id}.db"))}})).unwrap();
        let st = app.upsert_source(config, None).await.unwrap();
        assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    }
    app
}

/// What is known of columns whose names say nothing: right, suggested as sure but wrong, all.
fn compare_meanings(app: &App, truth: &Truth) -> (usize, usize, usize) {
    let rows = app.documentation();
    let words = |s: &str| invariant_semantic::things::words(s).into_iter().map(|w| if w == "no" || w == "id" { "number".into() } else { w }).collect::<BTreeSet<String>>();
    let (mut right, mut wrong) = (0, 0);
    for (column, means) in &truth.meanings {
        let r = rows.rows.iter().find(|r| r.column.as_ref().is_some_and(|c| *column == format!("{}.{}.{c}", r.table.source, r.table.table))).unwrap_or_else(|| panic!("{column}"));
        let m = r.suggestion.clone().unwrap_or_default();
        let name = if m.name.is_empty() && m.unknown.is_empty() { r.column.clone().unwrap() } else { m.name.clone() };
        let fits = words(means).is_subset(&words(&name));
        right += usize::from(fits);
        wrong += usize::from(!fits && m.sure);
        println!("  {} {}{column}: {name}  [{}]", if fits { "+" } else { "-" }, if m.sure { "sure " } else { "" }, m.because);
    }
    println!("{right} of {} meanings, {wrong} wrong although sure", truth.meanings.len());
    for r in rows.rows.iter().filter(|r| r.column.is_none()) {
        if let Some(m) = &r.suggestion {
            println!("  table {}.{}: {} {} [{}]", r.table.source, r.table.table, m.name, m.sure, m.because);
        }
    }
    (right, wrong, truth.meanings.len())
}

/// A company without SAP, half of it without names.
#[tokio::test(flavor = "multi_thread")]
async fn recovered_works() {
    let tmp = tempfile::tempdir().unwrap();
    let truth = world::works::build(tmp.path());
    let app = connect(tmp.path(), &world::works::SYSTEMS).await;
    let ids = world::works::SYSTEMS.map(|s| s.0.to_string());
    let (right, all, wrong) = compare_joins(&app, &truth, &ids).await;
    assert!(right * 100 >= all * 95 && wrong == 0);
    app.find_relations().await.unwrap();
    // What the columns with names, tax numbers and two letters for a country mean, nobody says.
    let (right, wrong, all) = compare_meanings(&app, &truth);
    assert!(right * 100 >= all * 80 && wrong == 0);
    println!("accepted:");
    let ids: Vec<String> = app.likely_relations(None).into_iter().map(|p| p.id).collect();
    app.accept_relations(&ids, "human:test").await.unwrap();
    // What the columns with names, tax numbers and two letters for a country mean, nobody says.
    let (right, wrong, all) = compare_meanings(&app, &truth);
    assert!(right * 100 >= all * 80 && wrong == 0);
    compare_companies(&app, &truth).await;

    // One name that a person writes goes on to everything connected, without reading anything.
    let column = |c: &str| app.documentation().rows.iter().find(|r| r.name() == c).cloned().unwrap();
    app.write_names(
        &[
            Change { iri: column("lab.main.CHARC.CHAR_ID").iri, title: Some("Property".into()), ..Default::default() },
            Change { iri: column("old.main.T010.F001").iri, title: Some("Buyer number".into()), ..Default::default() },
            Change { iri: column("old.main.T010.F004").iri, title: Some("Country".into()), ..Default::default() },
        ],
        "human:test",
    )
    .await
    .unwrap();
    let m = column("old.main.T100.F002").suggestion.unwrap();
    assert!(m.sure && m.name == "Buyer number" && m.because.contains("points at T010.F001"), "{m:?}");
    assert_eq!(column("old.main.T010").suggestion.unwrap().name, "Buyers");

    // What was accepted is what people can ask for.
    app.write_names(&app.suggested(Some("old"), None).unwrap(), "human:test").await.unwrap();
    let asked = app.ask(&app.engine_for(Sees::Open), "number of buyers by country", true).await.unwrap();
    let (plan, result) = (asked.plan.unwrap(), asked.result.unwrap());
    assert!(plan.query.contains("GROUP BY t.\"F004\"") && result.columns == ["Country", "n"] && result.rows.len() > 3 && !plan.explanation.contains("Not used"), "{} {}", plan.query, plan.explanation);
    // One number for everything would look like the answer.
    let asked = app.ask(&app.engine_for(Sees::Open), "number of buyers by mood", true).await.unwrap();
    assert!(asked.result.is_none() && asked.note.unwrap().contains("mood"));
}

/// A system whose own descriptions explain the short forms of the others, and what was learned
/// is still there after a restart.
#[tokio::test(flavor = "multi_thread")]
async fn recovered_short_forms() {
    let (dir, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let db = rusqlite::Connection::open(dir.path().join("x.db")).unwrap();
    db.execute_batch(
        "
        CREATE TABLE WGT_LOG (WGT_ID INTEGER, SCL_NO TEXT, U_7 TEXT);
        CREATE TABLE SCL_REG (SCL_NO TEXT, WGT_MAX REAL, WGT_CLS TEXT);
        CREATE TABLE FIELD_TEXTS (TBL TEXT, FLD TEXT, TXT TEXT);
        CREATE TABLE OWN_NOTES (TBL TEXT, FLD TEXT, API_TOKEN TEXT);
        INSERT INTO OWN_NOTES VALUES ('WGT_LOG','WGT_ID','Paid too much'),('WGT_LOG','SCL_NO','Paid too little'),('SCL_REG','WGT_CLS','Paid nothing at all'),('WGT_LOG','U_7','Paid by the hour');
        INSERT INTO FIELD_TEXTS VALUES ('SCL_REG','SCL_NO','Scale number'),('SCL_REG','WGT_MAX','Weight maximum'),('SCL_REG','WGT_CLS','Weight class'),('WGT_LOG','SCL_NO','Scale number');
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 60) INSERT INTO SCL_REG SELECT 'S' || (i * 37), i, 'A' FROM n;
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 400) INSERT INTO WGT_LOG SELECT i, 'S' || ((i % 60 + 1) * 37), 'worker' || i || '@scale.example' FROM n;
    ",
    )
    .unwrap();
    let app = App::open(Some(data.path()), "https://example.test/").unwrap();
    let config = serde_json::from_value(json!({"id": "x", "kind": "sqlite", "title": "X", "domain": "x", "settings": {"path": dir.path().join("x.db")}})).unwrap();
    app.upsert_source(config, None).await.unwrap();
    app.find_relations().await.unwrap();
    let check = |app: &Arc<App>| {
        let d = app.documentation();
        let of = |c: &str| d.rows.iter().find(|r| r.name() == format!("x.main.{c}")).cloned().unwrap();
        let told = of("SCL_REG.WGT_CLS").suggestion.unwrap();
        assert!(told.sure && told.name == "Weight class" && told.because.contains("FIELD_TEXTS"), "{told:?}");
        let learned = of("WGT_LOG.WGT_ID").suggestion.unwrap();
        assert!(learned.name.starts_with("Weight") && learned.because.contains("WGT = weight"), "{learned:?}");
        assert!(d.rows.iter().all(|r| r.suggestion.as_ref().is_none_or(|m| !m.name.contains("Paid"))), "a secret column names nothing");
    };
    check(&app);
    // Who may not read it cannot get to it by going back or by an import either.
    let u7 = app.documentation().rows.iter().find(|r| r.name() == "x.main.WGT_LOG.U_7").unwrap().iri.clone();
    let head = app.ks.head();
    app.write_names(&[Change { iri: u7.clone(), sensitivity: Some("internal".into()), ..Default::default() }], "human:admin").await.unwrap();
    let open = app.ks.head();
    app.write_names(&[Change { iri: u7.clone(), sensitivity: Some("secret".into()), ..Default::default() }], "human:admin").await.unwrap();
    assert!(app.rollback_as(open, "human:editor", Sees::Open).unwrap_err().to_string().contains("protected"));
    let quad = invariant_semantic::store::parse_nquads(&format!("<{u7}> <{}> \"public\" <https://example.test/graph/mappings/x> .", invariant_core::vocab::inv::SENSITIVITY.as_str())).unwrap();
    assert!(app.import_rdf_as(quad, "human:editor", "x", Sees::Open).unwrap_err().to_string().contains("protected"));
    app.rollback_as(head, "human:admin", Sees::All).unwrap();
    drop(app);
    check(&App::open(Some(data.path()), "https://example.test/").unwrap());
}

/// What a person does in the app: every table that lists the same things is put into one type, which
/// is allowed to name one of them twice. What can be compared is found.
pub async fn one_type(app: &Arc<App>, truth: &Truth) -> String {
    let short_table = |iri: &str| {
        let t = invariant_semantic::semantics::table_ref_from_iri(&app.ks.iris, iri).unwrap();
        format!("{}.{}", t.source, t.table)
    };
    let all = app.entity_types();
    let tables: Vec<_> = truth
        .records
        .keys()
        .map(|t| all.iter().flat_map(|x| &x.tables).find(|l| short_table(&l.table) == *t).unwrap_or_else(|| panic!("{t} is in no type")).clone())
        .map(|mut l| {
            l.on = true;
            l.roles.traits.clear();
            l
        })
        .collect();
    let strategy = invariant_core::identity::Strategy { repeats: true, ..Default::default() };
    let slug = app.choose_entity_type(None, invariant_engine::discovery::Chosen { title: Some("Companies".into()), strategy: Some(strategy), tables: Some(tables), off: false }).unwrap();
    let t = app.entity_type(&slug).unwrap();
    println!("compared: {:?}", t.strategy.traits);
    for l in t.on() {
        println!("    {} {:?}", short_table(&l.table), l.roles);
    }
    slug
}

/// Which tables list the same things, without a name that says it.
async fn compare_companies(app: &Arc<App>, truth: &Truth) {
    let short_table = |iri: &str| {
        let t = invariant_semantic::semantics::table_ref_from_iri(&app.ks.iris, iri).unwrap();
        format!("{}.{}", t.source, t.table)
    };
    let slug = one_type(app, truth).await;
    let on: Vec<_> = app.entity_type(&slug).unwrap().tables.into_iter().filter(|t| t.on).collect();
    println!("lists of companies: {:?}", on.iter().map(|l| (short_table(&l.table), &l.roles)).collect::<Vec<_>>());
    let counts = app.find_entities(&slug).await.unwrap();
    println!("{} records, {} companies, {} questions, notes {:?}", counts.records, counts.entities, counts.open, counts.notes);
    assert_eq!(on.iter().map(|l| short_table(&l.table)).collect::<BTreeSet<_>>(), truth.records.keys().map(|k| k.to_string()).collect::<BTreeSet<_>>());
}

/// Nothing was adjusted to this one before its first run, which is what a stranger can expect:
/// 13 of 14 joins and 13 of 23 meanings, and no wrong one among those called sure. The gaps it
/// showed are closed since, so its numbers today say less.
#[tokio::test(flavor = "multi_thread")]
async fn recovered_freight() {
    let tmp = tempfile::tempdir().unwrap();
    let truth = world::freight::build(tmp.path());
    let app = connect(tmp.path(), &world::freight::SYSTEMS).await;
    let (right, all, wrong) = compare_joins(&app, &truth, &world::freight::SYSTEMS.map(|s| s.0.to_string())).await;
    assert!(right * 100 >= all * 95 && wrong == 0);
    app.find_relations().await.unwrap();
    compare_meanings(&app, &truth);
    let ids: Vec<String> = app.likely_relations(None).into_iter().map(|p| p.id).collect();
    app.accept_relations(&ids, "human:test").await.unwrap();
    println!("accepted:");
    let (right, wrong, all) = compare_meanings(&app, &truth);
    assert!(right * 100 >= all * 65 && wrong == 0);
    compare_companies(&app, &truth).await;
}

/// The names of the largest system are gone; the others still have theirs.
#[tokio::test(flavor = "multi_thread")]
async fn recovered_without_names() {
    let tmp = tempfile::tempdir().unwrap();
    let mut truth = world::build(tmp.path());
    let was = world::works::nameless(tmp.path(), "sap", &mut truth);
    let app = connect(tmp.path(), &SYSTEMS).await;
    let (right, all, wrong) = compare_joins(&app, &truth, &SYSTEMS.map(|s| s.0.to_string())).await;
    assert!(right * 100 >= all * 95 && wrong <= 1);
    app.find_relations().await.unwrap();
    let ids: Vec<String> = app.likely_relations(None).into_iter().map(|p| p.id).collect();
    app.accept_relations(&ids, "human:test").await.unwrap();
    for r in &app.documentation().rows {
        if let (Some(m), "sap") = (&r.suggestion, r.table.source.as_str()) {
            let c = format!("sap.{}.{}", r.table.table, r.column.clone().unwrap_or_default());
            if !m.name.is_empty() {
                println!("  {c} was {}: {}{} [{}]", was.get(&c).map_or("a table", |w| w), if m.sure { "SURE " } else { "" }, m.name, m.because);
            }
        }
    }
}

/// The databases in folders, to open them in the app.
#[test]
fn messy_world_to_look_at() {
    if let Ok(dir) = std::env::var("INVARIANT_WORLD") {
        for (name, build) in [("messy", world::build as fn(&Path) -> Truth), ("works", world::works::build), ("freight", world::freight::build)] {
            let dir = Path::new(&dir).join(name);
            std::fs::create_dir_all(&dir).unwrap();
            build(&dir);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn messy_joins() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, truth) = connected(tmp.path()).await;
    let ids = SYSTEMS.map(|s| s.0.to_string());
    let (found, report) = app.look_for_relations(&ids, false).await.unwrap();
    assert_eq!(report.skipped, 0, "{:?}", report.why);
    let all = |c: &ColumnRef, more: Vec<&String>| format!("{}{}", short(c), more.iter().map(|m| format!("+{m}")).collect::<String>());
    let found: BTreeSet<(String, String)> = found.iter().map(|f| (all(&f.from, f.with.iter().map(|w| &w.0).collect()), all(&f.to, f.with.iter().map(|w| &w.1).collect()))).collect();
    let show = |l: Vec<&(String, String)>| l.iter().map(|(a, b)| format!("\n  {a} -> {b}")).collect::<String>();
    println!(
        "{} of {} joins, {} ms\nwrong:{}\nmissed:{}",
        found.intersection(&truth.joins).count(),
        truth.joins.len(),
        report.millis,
        show(found.difference(&truth.joins).collect()),
        show(truth.joins.difference(&found).collect())
    );
    assert!(found.intersection(&truth.joins).count() * 100 >= truth.joins.len() * 95 && found.difference(&truth.joins).count() <= 1);

    // Accepted, each of them gives a query that finds the right rows.
    app.find_relations().await.unwrap();
    let ids: Vec<String> = app.waiting_relations(None).into_iter().map(|p| p.id).collect();
    app.accept_relations(&ids, "human:test").await.unwrap();
    assert_eq!(app.find_relations().await.unwrap().proposed, 0, "what is known is not proposed again");
    let all = app.relations();
    let joined = async |from: &str, to: &str| {
        let r = all.iter().find(|r| short(&r.from) == from && short(&r.to).starts_with(to)).unwrap_or_else(|| panic!("{from} {to}"));
        let sql = r.sql.trim_end_matches("LIMIT 100").to_string();
        let count = async |sql: String| app.engine.sql(&sql, &Default::default(), 10, false).await.unwrap().rows[0][0].as_i64().unwrap();
        let t = format!("\"{}\".\"{}\".\"{}\"", r.from.table.source, r.from.table.schema, r.from.table.table);
        // A column that only the other table has says whether its row was found.
        let theirs = match to {
            "sap.BKPF" => "BUDAT",
            "sap.KNA1" => "NAME1",
            _ => "KOKRS",
        };
        (count(format!("SELECT count(*) FROM {t}")).await, count(format!("SELECT count(*) FROM ({sql})")).await, count(format!("SELECT count(\"{theirs}\") FROM ({sql})")).await)
    };
    // Three columns: without them, each item would find a hundred documents.
    let r = all.iter().find(|r| !r.with.is_empty()).unwrap();
    assert!(r.join.is_some() && r.with.len() == 2 && !r.declared, "{r:?}");
    assert_eq!(joined("sap.BSEG.BUKRS", "sap.BKPF").await, (18_000, 18_000, 18_000));
    // Somebody typed the numbers without their zeros.
    assert_eq!(joined("crm.accounts.sap_kd_nr", "sap.KNA1").await, (900, 900, 360));
    assert_eq!(joined("plant.WO_HDR.KST", "sap.CSKS").await, (3000, 3000, 3000));

    let files = crate::exports::okf(&app, None);
    assert!(
        files.iter().any(|(name, text)| name.contains("bseg") && text.contains("# Joins with several columns") && text.contains("`BELNR` = `BELNR`")),
        "{:?}",
        files.iter().find(|f| f.0.contains("bseg"))
    );

    // Taken back, it is gone as a whole.
    let p = app.propose_unrelate(&r.from_iri, &r.to_iri, r.join.as_deref(), "human:test").unwrap();
    app.publish_now(&p.id, "human:test").await.unwrap();
    assert!(app.relations().iter().all(|r| r.with.is_empty()) && app.relations().len() == all.len() - 1);
}

/// Nobody described anything. What the glossary knows is accepted at once, what it does not know
/// is explained once, and both are found and used from then on.
#[tokio::test(flavor = "multi_thread")]
async fn messy_names() {
    use invariant_engine::names::{Filter, State};
    use invariant_semantic::glossary::Entry;
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = connected(dir.path()).await;
    app.find_relations().await.unwrap();
    let iri = |c: &str| {
        let (t, column) = c.rsplit_once('.').unwrap();
        app.metas().into_iter().flat_map(|m| m.tables).find(|x| short(&x.column_ref("x")) == format!("{t}.x")).map(|x| app.ks.iris.column(&x.column_ref(column)).into_string()).unwrap()
    };
    let row = |c: &str| {
        let i = iri(c);
        app.documentation().rows.iter().find(|r| r.iri == i).cloned().unwrap()
    };

    let (_, total, before) = app.descriptions(&Filter::default()).unwrap();
    println!("{total} names: {before:?}");
    assert_eq!(before.tables + before.columns, total);
    // No product is known. What `KUNNR` means follows from the numbers it shares with a column
    // that says it, and a person has to agree.
    let kunnr = row("sap.KNA1.KUNNR");
    assert!(kunnr.state == State::Unclear && kunnr.suggestion.as_ref().is_some_and(|m| m.name.to_lowercase().contains("customer number") && m.because.contains("point at it")), "{kunnr:?}");
    assert_eq!(row("sap.BSEG.KOSTL").suggestion.unwrap().name, "Cost center");
    assert!(row("sap.BSEG.MANDT").suggestion.is_none_or(|m| m.name.is_empty()), "what nothing explains stays open");
    // What is taken without a look is right: no short form names another one.
    for r in app.documentation().rows.iter().filter(|r| r.state == State::Suggested) {
        let name = r.suggestion.as_ref().unwrap().name.clone();
        assert!(!["vkorg", "hkont", "akont", "bukrs"].contains(&name.to_lowercase().as_str()), "{} is called {name}", r.iri);
    }
    // Before anybody accepted it, it can be found by what it means.
    let found = |q: &str| app.current_index().unwrap().search(q, 10).unwrap().into_iter().map(|h| h.title).collect::<Vec<_>>();
    assert!(found("cost center").iter().any(|t| t.contains("CSKS")), "{:?}", found("cost center"));

    let head = app.ks.head();
    let all = app.suggested(None, None).unwrap();
    app.write_names(&all, "human:test").await.unwrap();
    assert_eq!(app.ks.head(), head + 1, "one revision for all of them");
    let (_, _, after) = app.descriptions(&Filter::default()).unwrap();
    assert!(after.clear >= before.clear + before.suggested && after.suggested * 10 < before.suggested, "{after:?}, and what people accepted explains a few more");
    let table = app.metas().into_iter().flat_map(|m| m.tables).find(|t| t.table.table == "BSEG").unwrap();
    assert!(table.column("KOSTL").unwrap().comment.as_ref().unwrap().starts_with("Cost center"), "what people accepted reaches everything that reads tables");

    // One explanation names every column that uses the word.
    let unknown = app.unknown_words(None);
    println!("unknown: {:?}", unknown.iter().map(|u| (&u.short, u.uses)).collect::<Vec<_>>());
    let first = &unknown[0];
    let p = app.propose_glossary(&[Entry { short: first.short.clone(), name: "explained here".into(), ..Default::default() }], "human:test").unwrap();
    assert!(app.unknown_words(None).iter().any(|u| u.short == first.short), "not before somebody agreed");
    app.approve_and_publish(&[p.id], "human:reviewer", None).await.unwrap();
    assert!(app.unknown_words(None).iter().all(|u| u.short != first.short));

    // A list from a spreadsheet, with the names people use and a German separator.
    let import =
        app.read_names("\u{feff}Tabelle;Spalte;Bezeichnung;Beschreibung;Sensitivity\r\nkna1;kunnr;Kundennummer;Nummer im SAP;\r\nKNA1;NOPE;x;;\r\nsap.KNA1;NAME1;;;secret\r\n".as_bytes()).unwrap();
    assert_eq!((import.changes.len(), &import.unknown[..]), (2, &["KNA1.NOPE".to_string()][..]));
    app.write_names(&import.changes, "human:test").await.unwrap();
    assert_eq!((row("sap.KNA1.KUNNR").title.as_str(), row("sap.KNA1.NAME1").decided), ("Kundennummer", true));
    let csv = String::from_utf8(app.names_csv(&Filter { source: Some("sap".into()), ..Default::default() }).unwrap()).unwrap();
    assert!(csv.contains("KUNNR") && csv.contains("Kundennummer"));
    assert!(app.read_names(csv.as_bytes()).unwrap().changes.is_empty(), "what was written is read as the same");
    // Excel on Windows does not write UTF-8.
    let import = app.read_names(b"table;column;name\nKNA1;KUNNR;K\xe4ufernummer\n").unwrap();
    assert_eq!(import.changes[0].title.as_deref(), Some("K\u{e4}ufernummer"));

    // Who may not read a secret cannot name it, whatever way is tried.
    let limited = app.engine_for(Sees::Open);
    let sql = async |e: &invariant_query::hybrid::HybridEngine, q: &str| e.sql(q, &Default::default(), 5, false).await.map_err(|e| format!("{e:#}"));
    let all = sql(&app.engine, "SELECT * FROM KNA1").await.unwrap();
    let some = sql(&limited, "SELECT * FROM KNA1").await.unwrap();
    assert!(all.columns.contains(&"NAME1".to_string()) && !some.columns.contains(&"NAME1".to_string()) && some.columns.contains(&"KUNNR".to_string()), "{:?}", some.columns);
    for q in ["SELECT NAME1 FROM KNA1", "SELECT KUNNR FROM KNA1 WHERE NAME1 LIKE 'B%'", "SELECT KUNNR FROM KNA1 ORDER BY NAME1", "SELECT count(DISTINCT NAME1) FROM KNA1"] {
        assert!(sql(&app.engine, q).await.is_ok(), "{q}");
        let e = sql(&limited, q).await.unwrap_err();
        assert!(e.contains("secret"), "{q}: {e}");
    }
    assert!(limited.sparql_answer("SELECT ?n { SQL_TABLE(\"SELECT NAME1 AS n FROM KNA1\") }", &Default::default()).await.is_err());
    // It is decided per column, both ways.
    app.write_names(&[Change { iri: iri("sap.KNA1.NAME1"), sensitivity: Some("internal".into()), ..Default::default() }], "human:test").await.unwrap();
    assert!(sql(&app.engine_for(Sees::Open), "SELECT NAME1 FROM KNA1").await.is_ok());
    // A secret is only for administrators, and who may not read a column cannot open it.
    let open = [Change { iri: iri("sap.KNA1.NAME1"), sensitivity: Some("public".into()), ..Default::default() }];
    assert!(app.opens(&open, Sees::Open).is_none());
    app.write_names(&[Change { iri: iri("sap.KNA1.NAME1"), sensitivity: Some("secret".into()), ..Default::default() }], "human:test").await.unwrap();
    assert!(sql(&app.engine_for(Sees::Open), "SELECT NAME1 FROM KNA1").await.is_err() && sql(&app.engine_for(Sees::All), "SELECT NAME1 FROM KNA1").await.is_ok());
    assert!(app.opens(&open, Sees::Open).is_some() && app.opens(&open, Sees::All).is_none());
    // Taking it back leaves nothing behind.
    app.rollback(head, "human:test").unwrap();
    assert_eq!(app.descriptions(&Filter::default()).unwrap().2.suggested, before.suggested);
}

/// How many pairs of records are together, of those that belong together, and the other way round.
fn pairs(of: &BTreeMap<(String, String), String>, truth: &BTreeMap<(String, String), usize>) -> (f64, f64) {
    let count = |n: BTreeMap<String, u64>| n.values().map(|n| n * (n - 1) / 2).sum::<u64>() as f64;
    let group = |f: &dyn Fn(&(String, String)) -> String| {
        let mut n = BTreeMap::new();
        truth.keys().for_each(|k| *n.entry(f(k)).or_default() += 1);
        count(n)
    };
    let found = |k: &(String, String)| of.get(k).cloned().unwrap_or_else(|| format!("alone {k:?}"));
    let both = group(&|k| format!("{} {}", found(k), truth[k]));
    (both / group(&|k| found(k)), both / group(&|k| truth[k].to_string()))
}

#[tokio::test(flavor = "multi_thread")]
async fn messy_companies() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, truth) = connected(tmp.path()).await;
    app.find_relations().await.unwrap();
    crate::discovery::show(&app);
    assert_eq!(one_type(&app, &truth).await, "companies");
    let start = std::time::Instant::now();
    let n = app.find_entities("companies").await.unwrap();
    println!("{n:?} in {} ms", start.elapsed().as_millis());

    let real: BTreeMap<(String, String), usize> = truth.records.iter().flat_map(|(t, r)| r.iter().map(|(k, c)| ((t.to_string(), k.clone()), *c))).collect();
    let together = |app: &App| {
        let mut of = BTreeMap::new();
        for (i, c) in app.entity_groups("companies", "", false, 0, usize::MAX).unwrap().0.into_iter().enumerate() {
            for r in c.records {
                let t = invariant_semantic::semantics::table_ref_from_iri(&app.ks.iris, &r.table_iri).unwrap();
                of.insert((format!("{}.{}", t.source, t.table), r.key), i.to_string());
            }
        }
        of
    };
    let (right, complete) = pairs(&together(&app), &real);
    println!("without asking: {:.2} % right, {:.2} % found", right * 100.0, complete * 100.0);
    assert!(right > 0.999 && complete > 0.8);

    // Two things that a person knows about their data and the engine does not: which words of the
    // names say nothing, and that one of the columns has a number that only one of them has.
    let mut t = app.entity_type("companies").unwrap();
    let number = t.on().find_map(|l| l.roles.traits.iter().find(|(_, c)| *c == "STCEG")).unwrap().0.clone();
    t.strategy.traits.get_mut(&number).unwrap().how = invariant_core::identity::How::Identifier;
    t.strategy.without = "GmbH, Gesellschaft, mbH, AG, SE, Co, KG, SAS, SpA, Inc, Incorporated, Ltd, Limited, BV, Fa".split(", ").map(String::from).collect();
    app.choose_entity_type(Some("companies"), invariant_engine::discovery::Chosen { title: None, strategy: Some(t.strategy.clone()), tables: None, off: false }).unwrap();
    app.find_entities("companies").await.unwrap();
    let (right, complete) = pairs(&together(&app), &real);
    println!("with two hints: {:.2} % right, {:.2} % found", right * 100.0, complete * 100.0);
    // What was put together without being one.
    for g in app.entity_groups("companies", "", true, 0, usize::MAX).unwrap().0 {
        let of = |r: &invariant_engine::discovery::resolution::Shown| {
            let t = invariant_semantic::semantics::table_ref_from_iri(&app.ks.iris, &r.table_iri).unwrap();
            real.get(&(format!("{}.{}", t.source, t.table), r.key.clone())).copied()
        };
        if g.records.iter().filter_map(of).collect::<BTreeSet<_>>().len() > 1 {
            println!("wrongly together: {:?}", g.records.iter().map(|r| (of(r), &r.name, r.traits.values().collect::<Vec<_>>())).collect::<Vec<_>>());
        }
    }
    // The questions, answered by somebody who knows.
    let (open, total) = app.entity_questions("companies", None, 0, usize::MAX).unwrap();
    let key = |s: &invariant_engine::discovery::resolution::Shown| {
        let t = invariant_semantic::semantics::table_ref_from_iri(&app.ks.iris, &s.table_iri).unwrap();
        real.get(&(format!("{}.{}", t.source, t.table), s.key.clone())).copied()
    };
    let (yes, no): (Vec<_>, Vec<_>) = open.iter().filter(|q| key(&q.a).is_some() && key(&q.b).is_some()).partition(|q| key(&q.a) == key(&q.b));
    let mut why: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    yes.iter().for_each(|q| why.entry(&*q.why).or_default().0 += 1);
    no.iter().for_each(|q| why.entry(&*q.why).or_default().1 += 1);
    for (l, y) in [(&yes, "same"), (&no, "other")] {
        for q in l.iter().step_by(l.len() / 25 + 1) {
            println!("  {y}: {} | {} | {:.2} {} | {:?} {:?}", q.a.name, q.b.name, q.score, q.why, q.a.traits.values().collect::<Vec<_>>(), q.b.traits.values().collect::<Vec<_>>());
        }
    }
    println!("{total} questions, {} of them are one company: {why:#?}", yes.len());
    for (l, same) in [(&yes, true), (&no, false)] {
        let l: Vec<_> = l.iter().map(|q| ((q.a.table_iri.clone(), q.a.key.clone()), (q.b.table_iri.clone(), q.b.key.clone()))).collect();
        app.decide_entities("companies", &l, same, "human:test").await.unwrap();
    }
    let (right, complete) = pairs(&together(&app), &real);
    println!("with answers: {:.2} % right, {:.2} % found", right * 100.0, complete * 100.0);

    let start = std::time::Instant::now();
    crate::review::publish_entities(&app, "companies").await.unwrap();
    println!("published {:?} in {} ms", app.published_entities("companies"), start.elapsed().as_millis());
    assert!(right > 0.995 && complete > 0.97);
    let missed: Vec<_> = {
        let of = together(&app);
        let mut first: BTreeMap<usize, (&(String, String), &String)> = BTreeMap::new();
        real.iter()
            .filter_map(|(k, c)| {
                let g = of.get(k)?;
                let f = first.entry(*c).or_insert((k, g));
                (f.1 != g).then(|| (truth.companies[*c].name.clone(), f.0.clone(), k.clone()))
            })
            .take(12)
            .collect()
    };
    println!("missed: {missed:#?}");
    assert!(crate::review::publish_entities(&app, "companies").await.is_err(), "the same again changes nothing");

    // One question over two systems, with the name of the company instead of its numbers. The
    // orders only point at the vendors.
    app.find_relations().await.unwrap();
    let ids: Vec<String> = app.waiting_relations(None).into_iter().map(|p| p.id).collect();
    app.accept_relations(&ids, "human:test").await.unwrap();
    let sql = async |sql: &str| app.engine.sql(sql, &Default::default(), 20, false).await.unwrap().rows;
    let rows = sql("SELECT LABEL(e.\"LIFNR\") AS company, count(*) AS orders FROM \"sap\".\"main\".\"EKKO\" e GROUP BY 1 ORDER BY 2 DESC LIMIT 3").await;
    println!("{rows:?}");
    let known = sql("SELECT count(DISTINCT LABEL(\"SUPPL_NO\")), count(LABEL(\"SUPPL_NO\")) FROM \"buying\".\"main\".\"SUPPL\"").await;
    println!("{known:?}");
    let typed = sql("SELECT count(*), count(LABEL(\"sap_kd_nr\")) FROM \"crm\".\"main\".\"accounts\" WHERE \"sap_kd_nr\" IS NOT NULL").await;
    println!("{typed:?}");
    assert!(rows.len() == 3 && rows.iter().all(|r| r[0].is_string()) && known[0][1].as_i64() > known[0][0].as_i64() && typed[0][1].as_i64().unwrap() > 340);
    // Whatever way it is written, it is found, and by its number of any system.
    let name = rows[0][0].as_str().unwrap();
    let hits = app.search(&name.to_uppercase(), 3).unwrap();
    println!("{hits:?}");
    assert_eq!(hits[0].title, name);
    let places = app.places_of(&hits[0].iri, 10);
    println!("{places:#}");
    assert!(places["values_total"].as_u64() > Some(1));
    // Asked in words, over a table that only has the number.
    let asked = app.ask(&app.engine, &format!("how many EKKO for {name}"), true).await.unwrap();
    println!("{:?}\n{:?} {:?}", asked.plan, asked.note, asked.result.as_ref().map(|r| &r.rows));
    assert!(asked.plan.unwrap().query.contains("EKKO"));
    // A table that nothing connects to a company gives no number of another table.
    let asked = app.ask(&app.engine, &format!("how many MARA for {name}"), true).await.unwrap();
    assert!(asked.plan.is_none() && asked.note.as_ref().is_some_and(|n| n.contains("MARA")), "{:?} {:?}", asked.plan, asked.note);
    // By its description, and never a number of something else.
    let asked = app.ask(&app.engine, &format!("how many purchase orders for {name}"), true).await.unwrap();
    println!("{:?} {:?}", asked.plan, asked.note);
    assert!(asked.plan.map_or_else(|| asked.note.is_some(), |p| p.query.contains("EKKO")));
    for q in ["how many unicorns for", "total WRBTR for"] {
        let asked = app.ask(&app.engine, &format!("{q} {name}"), true).await.unwrap();
        assert!(asked.plan.is_none() && asked.note.as_ref().is_some_and(|n| n.contains("is called")), "{:?} {:?}", asked.plan, asked.note);
    }
    assert!(app.ask(&app.engine, &format!("show me {name}"), true).await.unwrap().result.is_some_and(|r| !r.rows.is_empty()));
    let asked = app.ask(&app.engine, "how many MARA", true).await.unwrap();
    assert!(asked.plan.is_some_and(|p| p.query.contains("MARA")), "{:?}", asked.note);

    // A record that was put to the wrong company is taken out, and stays out.
    let c = app.entity_groups("companies", "", true, 0, 1).unwrap().0.remove(0);
    let r = (c.records[0].table_iri.clone(), c.records[0].key.clone());
    app.take_out("companies", &r, "human:test").await.unwrap();
    crate::review::publish_entities(&app, "companies").await.unwrap();
    app.find_entities("companies").await.unwrap();
    assert_eq!(
        app.entity_groups("companies", &r.1, false, 0, 50).unwrap().0.iter().filter(|c| c.records.iter().any(|x| x.key == r.1 && x.table_iri == r.0)).map(|c| c.records.len()).collect::<Vec<_>>(),
        [1]
    );
    // Only what was read now for the first time is new; after that nothing is.
    let _ = crate::review::publish_entities(&app, "companies").await;
    app.find_entities("companies").await.unwrap();
    if let Ok(p) = app.propose_entities("companies", "human:test") {
        let c = app.review.whole(&p).unwrap().changeset().unwrap();
        panic!("something changes again: {:#?} {:#?}", c.added.iter().take(12).map(|q| q.to_string()).collect::<Vec<_>>(), c.removed.iter().take(12).map(|q| q.to_string()).collect::<Vec<_>>());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn many_companies() {
    use invariant_core::identity::{Decided, Record, Strategy, group};
    // As many as a large group has, each written in its own way.
    let n: usize = std::env::var("INVARIANT_COMPANIES").ok().and_then(|n| n.parse().ok()).unwrap_or(20_000);
    let mut d = world::Dice(3);
    let real: Vec<world::Company> = (0..n / 3)
        .map(|i| world::Company {
            name: format!(
                "{}{}{} {}",
                ["Al", "Be", "Cor", "Dra", "El", "Fi", "Gra", "Hu"][d.next(8)],
                ["mar", "nix", "to", "ven", "lis", "ka", "dor", "pel", "ris", "gon"][d.next(10)],
                ["tec", "berg", "son", "ini", "ova", "eau", "wick", "mann", "ski", "ez"][d.next(10)],
                ["Chemie", "Pumpen", "Logistik", "Trading", "Services"][d.next(5)]
            ),
            form: "GmbH",
            city: ["Köln", "Bonn", "Ulm", "Hof", "Trier", "Jena", "Kiel"][d.next(7)],
            zip: format!("{:05}", 10_000 + i % 80_000),
            country: ["DE", "AT", "CH", "PL"][d.next(4)],
            vat: format!("DE{:09}", 100_000_000 + i * 7),
        })
        .collect();
    let records: Vec<Record> = (0..n)
        .map(|i| {
            let c = &real[d.next(real.len())];
            Record {
                table: i % 4,
                key: i.to_string(),
                name: world::written(c, &mut d),
                traits: {
                    let vat = if d.percent(40) { c.vat.clone() } else { String::new() };
                    vec![c.city.into(), c.country.into(), vat, if d.percent(70) { c.zip.clone() } else { String::new() }]
                },
                ..Default::default()
            }
        })
        .collect();
    let start = std::time::Instant::now();
    let g = group(&records, &Strategy { repeats: true, ..Default::default() }, &Decided::default());
    println!("{n} records in {} ms: {} groups, {} questions", start.elapsed().as_millis(), g.of.iter().collect::<BTreeSet<_>>().len(), g.open.len());
}

/// Thousands of tables with cryptic names, and long lists of companies. A folder keeps the
/// databases, to open them in the app.
#[tokio::test(flavor = "multi_thread")]
async fn large_company() {
    let number = |name: &str, small: usize| std::env::var(name).ok().and_then(|n| n.parse().ok()).unwrap_or(small);
    let (tables, records) = (number("INVARIANT_TABLES", 300), number("INVARIANT_COMPANIES", 3_000));
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::env::var("INVARIANT_WORLD").map(std::path::PathBuf::from).unwrap_or(tmp.path().to_path_buf());
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("large.db");
    let mut d = world::Dice(11);
    if !path.exists() {
        let mut db = rusqlite::Connection::open(&path).unwrap();
        let t = db.transaction().unwrap();
        let fields = [
            "MANDT", "BUKRS", "KUNNR", "LIFNR", "MATNR", "WERKS", "KOSTL", "ERDAT", "ERNAM", "WAERS", "DMBTR", "MENGE", "MEINS", "GJAHR", "BELNR", "LGORT", "PRCTR", "AUFNR", "KZ_AKT", "BEZ_TXT",
            "CUST_NO", "QTY_OLD", "XBLNR", "SGTXT",
        ];
        for i in 0..tables {
            let columns: Vec<String> = (0..20).map(|c| format!("{}{} TEXT", fields[(c + i) % fields.len()], if c % 7 == 6 { format!("_{}", d.next(40)) } else { String::new() })).collect();
            t.execute_batch(&format!("CREATE TABLE Z{}_{i:05} (ID INTEGER PRIMARY KEY, {})", ["FI", "CO", "MM", "SD", "PM", "HR"][i % 6], columns.join(", "))).unwrap();
        }
        for list in ["CUSTOMERS", "SUPPLIERS"] {
            t.execute_batch(&format!("CREATE TABLE {list} (NR TEXT PRIMARY KEY, NAME TEXT, CITY TEXT, COUNTRY TEXT, VAT_ID TEXT)")).unwrap();
            let mut insert = t.prepare(&format!("INSERT INTO {list} VALUES (?, ?, ?, ?, ?)")).unwrap();
            for i in 0..records / 2 {
                let n = d.next(records * 2 / 3);
                let c = world::Company {
                    name: format!(
                        "{}{}{} {}",
                        ["Al", "Be", "Cor", "Dra", "El", "Fi", "Gra", "Hu", "Ime", "Jo"][n % 10],
                        ["mar", "nix", "to", "ven", "lis", "ka", "dor", "pel", "ris", "gon"][n / 10 % 10],
                        ["tec", "berg", "son", "ini", "ova", "eau", "wick", "mann", "ski", "ez"][n / 100 % 10],
                        ["Chemie", "Pumpen", "Logistik", "Trading", "Services"][n % 5]
                    ),
                    form: "GmbH",
                    city: ["Köln", "Bonn", "Ulm", "Hof", "Trier", "Jena", "Kiel"][n / 1000 % 7],
                    country: "DE",
                    zip: format!("{:05}", n % 99_999),
                    vat: format!("DE{:09}", 100_000_000 + n),
                };
                insert.execute((format!("{i:07}"), world::written(&c, &mut d), c.city, c.country, if d.percent(70) { c.vat.clone() } else { String::new() })).unwrap();
            }
        }
        t.commit().unwrap();
    }
    let kept = tempfile::tempdir().unwrap();
    let app = App::open(Some(kept.path()), "https://example.test/").unwrap();
    let clock = std::cell::Cell::new(std::time::Instant::now());
    let step = |what: &str| println!("{:>7} ms  {what}", clock.replace(std::time::Instant::now()).elapsed().as_millis());
    let config = serde_json::from_value(json!({"id": "large", "kind": "sqlite", "title": "Large", "domain": "large", "settings": {"path": path}})).unwrap();
    let st = app.upsert_source(config, None).await.unwrap();
    assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    step("connected");
    let ready = app.descriptions(&Default::default()).unwrap().2;
    step(&format!("names understood: {ready:?}"));
    for _ in 0..10 {
        app.descriptions(&Default::default()).unwrap();
    }
    step("ten pages of the sheet");
    app.unknown_words(None);
    step("unknown short forms");
    let revision = app.write_names(&app.suggested(None, None).unwrap(), "human:test").await.unwrap();
    step("all accepted");
    let after = app.descriptions(&Default::default()).unwrap().2;
    assert_eq!((after.suggested, after.clear), (0, ready.clear + ready.suggested));
    step("sheet afterwards");
    // Who buys and who sells is the same kind of thing only for a person who says so.
    let tables = app
        .entity_types()
        .into_iter()
        .filter(|t| ["customers", "suppliers"].contains(&t.slug.as_str()))
        .flat_map(|t| t.tables)
        .map(|mut l| {
            l.roles.traits.clear();
            l
        })
        .collect();
    app.choose_entity_type(
        None,
        invariant_engine::discovery::Chosen {
            title: Some("Companies".into()),
            strategy: Some(invariant_core::identity::Strategy { repeats: true, ..Default::default() }),
            tables: Some(tables),
            off: false,
        },
    )
    .unwrap();
    let n = app.find_entities("companies").await.unwrap();
    step(&format!("companies compared: {n:?}"));
    // Whoever asks in the meantime does not wait for it.
    let (asking, done) = (app.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let stop = done.clone();
    let longest = tokio::task::spawn_blocking(move || {
        let mut longest = std::time::Duration::ZERO;
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            let start = std::time::Instant::now();
            drop(asking.ks.read());
            longest = longest.max(start.elapsed());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        longest
    });
    crate::review::publish_entities(&app, "companies").await.unwrap();
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    step(&format!("companies published; a reader waited at most {} ms", longest.await.unwrap().as_millis()));
    app.engine.sql("SELECT ID FROM ZFI_00000 LIMIT 1", &Default::default(), 5, false).await.unwrap();
    step("a query");
    app.engine.sql("SELECT LABEL(NR), count(*) FROM CUSTOMERS GROUP BY 1 LIMIT 5", &Default::default(), 5, false).await.unwrap();
    step("a query with names of companies");
    app.ask(&app.engine, "how many customers", true).await.unwrap();
    step("a question");
    app.rollback(revision, "human:test").unwrap();
    step("rolled back");
}
