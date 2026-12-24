//! The reference datasets of `tests/data/reference`: six fields that have nothing to do with each other,
//! with known answers. First what the app finds by itself is counted, then a person says the rest,
//! and the questions have to come out right.
//!
//! `INVARIANT_RECORD=1 bun run test reference_` writes the numbers to `bench-results/DISCOVERY.md`.

use crate::knowledge::build;
use crate::properties::{agree, property};
use crate::review::{at_rest, publish_all};
use invariant_core::identity::Ignore;
use invariant_core::vocab::ColumnRef;
use invariant_engine::app::App;
use invariant_engine::discovery::properties::{PropertyRole, Spec};
use invariant_query::uploads::UploadRequest;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn folder(name: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/data/reference")).join(name)
}

fn list(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().map(|x| x.as_str().unwrap().to_string()).collect()
}

/// Every system is one source with uploaded files, like somebody with spreadsheets would do it.
async fn open(name: &str) -> (tempfile::TempDir, Arc<App>, Value) {
    let expected: Value = serde_json::from_slice(&std::fs::read(folder(name).join("expected.json")).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    for id in list(&expected["systems"]) {
        let config = serde_json::from_value(json!({"id": id, "kind": "csv", "title": id, "domain": "general", "selected_tables": []})).unwrap();
        assert!(app.upsert_source(config, None).await.unwrap().connected);
        let mut files: Vec<_> = std::fs::read_dir(folder(name).join(&id).join("files")).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        for f in files {
            let r = app
                .upload_csv(&id, std::fs::read(&f).unwrap(), UploadRequest { name: f.file_name().unwrap().to_str().unwrap(), replace: None, sheet: None, accept: false, who: "test" })
                .await
                .unwrap();
            assert!(r.applied, "{f:?}");
        }
    }
    (dir, app, expected)
}

fn short(c: &ColumnRef) -> String {
    format!("{}.{}.{}", c.table.source, c.table.table, c.column)
}

/// The IRI of `system.table.column`.
fn iri(app: &App, name: &str) -> String {
    app.metas()
        .iter()
        .flat_map(|m| &m.tables)
        .flat_map(|t| t.columns.iter().map(|c| t.column_ref(&c.name)))
        .find(|c| short(c) == name)
        .map(|c| app.ks.iris.column(&c).into_string())
        .unwrap_or_else(|| panic!("{name}"))
}

/// Of two sets: how many are in both, only found, only true.
fn against(found: &BTreeSet<(String, String)>, truth: &BTreeSet<(String, String)>) -> (usize, usize, usize) {
    (found.intersection(truth).count(), found.difference(truth).count(), truth.difference(found).count())
}

fn relationships(app: &App) -> BTreeSet<(String, String)> {
    let pair = |a: String, b: String| if a < b { (a, b) } else { (b, a) };
    app.relations().iter().map(|r| pair(short(&r.from), short(&r.to))).collect()
}

/// Records that belong together, by the key of the table and the group they are in.
fn grouped(app: &App, slug: &str) -> BTreeMap<(String, String), usize> {
    let mut of = BTreeMap::new();
    for (i, c) in app.entity_groups(slug, "", false, 0, usize::MAX).unwrap().0.into_iter().enumerate() {
        for r in c.records {
            let t = invariant_semantic::semantics::table_ref_from_iri(&app.ks.iris, &r.table_iri).unwrap();
            of.insert((format!("{}.{}", t.source, t.table), r.key), i);
        }
    }
    of
}

#[derive(Default)]
struct Score {
    seconds: f64,
    relationships: (usize, usize, usize),
    /// Types whose identifier columns were all found, and all types.
    types: (usize, usize),
    /// Columns of the listing tables that are suggested as a property, and all that are one.
    properties: (usize, usize),
    /// Pairs of records: right, wrongly together, missed, waiting as a question.
    pairs: Option<(usize, usize, usize, usize)>,
    questions: usize,
    /// Types that are none.
    wrong: Vec<String>,
    /// Values of the identifier columns that lead to an entity, and all of them.
    values: (usize, usize),
}

async fn measured(name: &str) -> Score {
    let (_dir, app, expected) = open(name).await;
    let mut score = Score::default();
    let start = Instant::now();
    // What is found while the sources connect counts as well.
    at_rest(&app).await;
    app.find_relations().await.unwrap();
    build(&app).await;
    score.seconds = start.elapsed().as_secs_f64();

    let pairs = |v: &Value| -> BTreeSet<(String, String)> {
        v.as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                let [a, b] = [0, 1].map(|i| p[i].as_str().unwrap().to_string());
                if a < b { (a, b) } else { (b, a) }
            })
            .collect()
    };
    let truth = pairs(&expected["relationships"]);
    let found = relationships(&app);
    // Columns with the same numbers of a third party, such as VAT numbers: right to find, and no
    // miss where the app leaves it to the entities.
    let also = pairs(&expected["also_true"]);
    let found: BTreeSet<_> = found.difference(&also).cloned().collect();
    score.relationships = against(&found, &truth);
    println!("\n==== {name}\nfound {found:#?}\nmissed {:?}\nwrong {:?}", truth.difference(&found).collect::<Vec<_>>(), found.difference(&truth).collect::<Vec<_>>());
    for t in app.entity_types() {
        println!("  type {} {} {:?}", t.title, t.entries, t.on().map(|l| format!("{} {:?}", l.table.rsplit('/').next().unwrap(), l.roles)).collect::<Vec<_>>());
    }

    let types = expected["types"].as_array().unwrap();
    let keys: BTreeSet<String> = types.iter().flat_map(|t| list(&t["identifiers"])).map(|c| iri(&app, &c)).collect();
    score.wrong = app.entity_types().into_iter().filter(|t| !t.off && !t.on().any(|l| keys.contains(&format!("{}/{}", l.table, l.roles.key)))).map(|t| t.title).collect();
    for t in types {
        let ids: BTreeSet<String> = list(&t["identifiers"]).iter().map(|c| iri(&app, c)).collect();
        let columns = |t: &invariant_engine::discovery::EntityType| t.on().map(|l| format!("{}/{}", l.table, l.roles.key)).collect::<BTreeSet<_>>();
        // A column that points at a key of the type, or at another one that does, leads there.
        let leads = |t: &invariant_engine::discovery::EntityType| {
            let mut there = columns(t);
            loop {
                let more: Vec<String> =
                    app.relations().iter().map(|r| [&r.from, &r.to].map(|c| app.ks.iris.column(c).into_string())).filter(|[a, b]| there.contains(a) != there.contains(b)).flatten().collect();
                if more.is_empty() {
                    return there;
                }
                there.extend(more);
            }
        };
        let by_itself = app.entity_types().into_iter().find(|t| !t.on().all(|l| l.because.is_empty()) && ids.is_subset(&leads(t)));
        score.types.1 += 1;
        score.types.0 += usize::from(by_itself.is_some());
        if let Some(records) = t["records"].as_object() {
            // The same companies in several systems: only what the app does by itself is counted.
            let slug = by_itself.expect("the companies are found").slug;
            let real: BTreeMap<(String, String), u64> = records.iter().flat_map(|(t, r)| r.as_object().unwrap().iter().map(move |(k, c)| ((t.clone(), k.clone()), c.as_u64().unwrap()))).collect();
            let of = grouped(&app, &slug);
            let all: Vec<_> = real.iter().collect();
            let (mut right, mut wrong, mut missed) = (0, 0, 0);
            for (i, (a, x)) in all.iter().enumerate() {
                for (b, y) in &all[i + 1..] {
                    match (x == y, of.contains_key(*a) && of.get(*a) == of.get(*b)) {
                        (true, true) => right += 1,
                        (false, true) => {
                            wrong += 1;
                            println!("wrongly together: {a:?} {b:?}");
                        }
                        (true, false) => {
                            missed += 1;
                            println!("left apart: {a:?} {b:?}");
                        }
                        _ => {}
                    }
                }
            }
            for q in app.entity_questions(&slug, None, 0, usize::MAX).unwrap().0 {
                println!("asked: {q:?}");
            }
            score.pairs = Some((right, wrong, missed, app.entity_questions(&slug, None, 0, usize::MAX).unwrap().1));
            continue;
        }

        // What a person says: the type, how its identifier is compared, and its properties.
        let title = t["title"].as_str().unwrap();
        let ids: Vec<String> = list(&t["identifiers"]).iter().map(|c| iri(&app, c)).collect();
        let label = t["label"].as_str().map(|l| iri(&app, l));
        // A key that somebody writes without its zeros is suggested, and says that.
        if let (Some(t), true) = (&by_itself, t["ignore"].is_array()) {
            publish_all(&app).await;
            let key = app.properties(&t.slug).unwrap().into_iter().find(|p| p.role == PropertyRole::Identifier).unwrap();
            let fit = |c: &str| key.fits.iter().find(|f| f.column == iri(&app, c)).unwrap_or_else(|| panic!("{key:#?}"));
            assert!(fit("company.locations.gemeindeschluessel").zeros && !fit("market.regions.regional_key").zeros, "{key:#?}");
        }
        // The columns that say something about each: how many of them the app suggests, and why.
        if let Some(t) = &by_itself {
            let found = app.properties(&t.slug).unwrap();
            for c in expected["types"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|x| x["title"] == title)
                .flat_map(|t| t["properties"].as_array().into_iter().flatten())
                .filter(|p| p["role"] != "relationship")
                .flat_map(|p| list(&p["columns"]))
            {
                let c = iri(&app, &c);
                // Only what a table that lists them says is sure to be about them.
                if !t.on().any(|l| !l.roles.identifies && c.starts_with(&format!("{}/", l.table))) {
                    continue;
                }
                score.properties.1 += 1;
                score.properties.0 += usize::from(found.iter().any(|p| !p.because.is_empty() && p.columns.iter().any(|x| x.column == c)));
            }
        }
        // Where the app found the type by itself, a person has nothing to do.
        let slug = by_itself.map_or_else(|| app.new_type(title, &ids, label.as_deref()).unwrap(), |t| t.slug);
        app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
        publish_all(&app).await;
        if t["ignore"].is_array() {
            let ignore: Vec<Ignore> = serde_json::from_value(t["ignore"].clone()).unwrap();
            let p = app
                .propose_property(&slug, Spec { title: format!("{title} key"), role: PropertyRole::Identifier, columns: ids.clone(), ignore: Some(ignore), ..Default::default() }, "human:test")
                .await
                .unwrap();
            agree(&app, p).await;
            app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
            publish_all(&app).await;
        }
        assert_eq!(app.entity_type(&slug).unwrap().entries as u64, t["entities"].as_u64().unwrap(), "{name}: {title}");
        for p in t["properties"].as_array().into_iter().flatten() {
            let relationship = p["role"] == "relationship";
            let made = app
                .propose_property(
                    &slug,
                    Spec {
                        title: p["title"].as_str().unwrap().into(),
                        role: if relationship { PropertyRole::Relationship } else { PropertyRole::Attribute },
                        datatype: p["datatype"].as_str().map(Into::into),
                        to: relationship.then(|| app.entity_type(&slug).unwrap().list),
                        external: p["external"].as_str().map(Into::into),
                        columns: list(&p["columns"]).iter().map(|c| iri(&app, c)).collect(),
                        ..Default::default()
                    },
                    "human:test",
                )
                .await
                .unwrap();
            agree(&app, made).await;
            publish_all(&app).await;
            let now = property(&app, &slug, p["title"].as_str().unwrap());
            assert_eq!(now.values as u64, p["values"].as_u64().unwrap(), "{name}: {}: {now:#?}", p["title"]);
            assert_eq!(now.differing as u64, p["differing"].as_u64().unwrap_or(0), "{name}: {}", p["title"]);
            assert_eq!(now.external.map(|e| e.iri).as_deref(), p["external"].as_str(), "{name}");
            if let Some(key) = p["sample"][0].as_str() {
                let column = list(&t["identifiers"])[0].clone();
                let (table, column) = column.rsplit_once('.').unwrap();
                let r = app
                    .engine
                    .sql(
                        &format!("SELECT PROPERTY({column}, {}) FROM {} WHERE {column} = '{key}'", format_args!("'{}'", p["title"].as_str().unwrap()), table.replacen('.', ".files.", 1)),
                        &Default::default(),
                        5,
                        false,
                    )
                    .await
                    .unwrap();
                assert_eq!(r.rows[0][0], p["sample"][1], "{name}: {}", p["title"]);
            }
        }
        // Looking again changes nothing.
        let head = app.ks.head();
        app.start_entities(vec![slug.clone()], Some("human:test".into())).unwrap();
        publish_all(&app).await;
        assert_eq!(app.ks.head(), head, "{name}: {:?}", app.ks.revisions().iter().filter(|r| r.number > head).map(|r| &r.message).collect::<Vec<_>>());
    }
    publish_all(&app).await;
    for c in types.iter().flat_map(|t| list(&t["identifiers"])) {
        let (table, column) = c.rsplit_once('.').unwrap();
        let r = app
            .engine
            .sql(&format!("SELECT {column}, ENTITY({column}) FROM {} WHERE {column} IS NOT NULL", table.replacen('.', ".files.", 1)), &Default::default(), 10_000, false)
            .await
            .unwrap_or_else(|e| panic!("{c}: {e:#}"));
        let of: BTreeMap<String, bool> = r.rows.iter().map(|r| (r[0].to_string(), !r[1].is_null())).collect();
        score.values.0 += of.values().filter(|x| **x).count();
        score.values.1 += of.len();
        if of.values().any(|x| !x) {
            println!("{name}: {c}: {} of {} lead nowhere", of.values().filter(|x| !**x).count(), of.len());
        }
    }
    for q in expected["questions"].as_array().unwrap() {
        let r = app.engine.sql(q["sql"].as_str().unwrap(), &Default::default(), 100, false).await.unwrap_or_else(|e| panic!("{name}: {}: {e:#}", q["sql"]));
        assert_eq!(json!(r.rows), q["rows"], "{name}: {}", q["sql"]);
        score.questions += 1;
    }
    score
}

#[tokio::test(flavor = "multi_thread")]
async fn reference_datasets() {
    let names = ["customers-and-orders", "municipalities", "industrial-sensors", "equipment-and-components", "shipping-addresses", "chemical-substances"];
    let mut out = String::from(
        "# Discovery\n\nWritten by `INVARIANT_RECORD=1 bun run test reference_`. Times are of a debug build with all datasets side by side.\n\n## Reference datasets\n\nThey are in `tests/data/reference`, with the right answers beside them. Rules were made and corrected with this data, so the numbers show that nothing got worse, and not how well it does elsewhere.\n\nA type counts as found where all its identifier columns are listed or lead there by a relationship that was found. Values are the different values of these columns that lead to an entity after everything was published.\n\n| Dataset | Relationships right / wrong / missed | Types right / wrong / missed | Properties suggested | Record pairs right / wrongly merged / missed / asked | Values with an entity | Questions right | Seconds |\n|---|---|---|---|---|---|---|---|\n",
    );
    let (mut total, mut found, mut values) = ([0; 3], [0; 3], (0, 0));
    let all = futures::future::join_all(names.map(|name| tokio::spawn(measured(name)))).await;
    for (name, s) in names.into_iter().zip(all) {
        let s = s.unwrap();
        let (a, b, c) = s.relationships;
        total = [total[0] + a, total[1] + b, total[2] + c];
        found = [found[0] + s.types.0, found[1] + s.wrong.len(), found[2] + s.types.1 - s.types.0];
        values = (values.0 + s.values.0, values.1 + s.values.1);
        let none = String::new;
        out += &format!(
            "| {name} | {a} / {b} / {c} | {} / {} / {} | {} | {} | {} of {} | {} | {:.1} |\n",
            s.types.0,
            s.wrong.len(),
            s.types.1 - s.types.0,
            if s.properties.1 > 0 { format!("{} of {}", s.properties.0, s.properties.1) } else { none() },
            s.pairs.map_or_else(none, |(r, w, m, q)| format!("{r} / {w} / {m} / {q}")),
            s.values.0,
            s.values.1,
            s.questions,
            s.seconds
        );
        assert!(s.seconds < Duration::from_secs(300).as_secs_f64(), "{name}: within five minutes");
        assert_eq!(s.properties.0, s.properties.1, "{name}: what the listing tables say is suggested");
        if let Some((right, wrong, missed, _)) = s.pairs {
            assert_eq!(wrong, 0, "different companies are never put together");
            assert!(right as f64 / (right + missed) as f64 > 0.9, "{right} {missed}");
        }
    }
    let [right, wrong, missed] = total;
    out += &format!(
        "\nRelationships together: precision {:.0} %, recall {:.0} %. Values with an entity: {:.1} %.\n",
        100.0 * right as f64 / (right + wrong).max(1) as f64,
        100.0 * right as f64 / (right + missed) as f64,
        100.0 * values.0 as f64 / values.1 as f64
    );
    println!("{out}");
    if std::env::var_os("INVARIANT_RECORD").is_some() {
        let (table, _) = crate::unfamiliar::unfamiliar().await;
        out += &format!(
            "\n## Fields no rule was made for\n\nSmall made-up datasets in `tests/unfamiliar.rs`. The right answers were written down before the first run. The first five then had 4 of 6 types right and 2 missed; two rules were changed because of that. The other three came after, and no rule was changed because of them.\n\n{table}"
        );
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/../bench-results/DISCOVERY.md"), &out).unwrap();
    }
    assert!(right >= 9 && wrong <= 1, "{out}");
    assert!(found == [6, 0, 0], "{out}");
    assert!(values.0 as f64 / values.1 as f64 > 0.95, "{out}");
}

/// The same files in a folder on the server. A key keeps its zero there too.
#[tokio::test(flavor = "multi_thread")]
async fn reference_files_in_a_folder_keep_their_zeros() {
    let app = App::open(None, "https://example.test/").unwrap();
    for id in ["registry", "company"] {
        let config = serde_json::from_value(json!({"id": id, "kind": "lakehouse", "title": id, "domain": "general", "settings": {"path": folder("municipalities").join(id)}})).unwrap();
        let st = app.upsert_source(config, None).await.unwrap();
        assert!(st.connected, "{:?}", st.error);
    }
    let r = app.engine.sql("SELECT ags, population + 0 AS n FROM registry.files.municipalities WHERE ags = '01002000'", &Default::default(), 5, false).await.unwrap();
    assert!(r.rows.len() == 1 && r.rows[0][0] == "01002000" && r.rows[0][1].is_i64(), "{:?}", r.rows);
    // What is a number stays one.
    let r = app.engine.sql("SELECT sum(staff) > 0 AS staff, max(gemeindeschluessel) AS k FROM company.files.locations", &Default::default(), 5, false).await.unwrap();
    assert!(r.rows[0][0] == true && r.rows[0][1].is_i64(), "{:?}", r.rows);
}
