//! Links of a value dictionary to Wikidata, against a small copy of the matching service on
//! this machine: what is sent, which thing is meant, and what one accepted change publishes.

use invariant_core::graph::Lookup;
use invariant_engine::app::App;
use invariant_engine::linking::{Accept, Choice, Job, Search, State};
use invariant_query::sources::SourceConfig;
use invariant_semantic::model::SourceKind;
use invariant_semantic::review::ProposalKind;
use invariant_semantic::store::RevisionKind;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// (item, name, other names by language, kind, country, population)
const WORLD: &[(&str, &str, &[(&str, &str)], &str, &str, f64)] = &[
    ("Q1726", "Munich", &[("de", "München"), ("es", "Múnich")], "Q515", "Q183", 1505036.0),
    ("Q64", "Berlin", &[("de", "Berlin"), ("it", "Berlino")], "Q1549591", "Q183", 3677472.0),
    ("Q9001", "Berlin", &[], "Q11446", "Q183", 0.0),
    ("Q36647", "Cork", &[("de", "Cork")], "Q515", "Q27", 222333.0),
    ("Q49444", "cork", &[], "Q214609", "", 0.0),
    ("Q1010", "Cowes", &[], "Q515", "Q145", 14370.0),
    ("Q1011", "Cowes", &[], "Q515", "Q408", 6593.0),
    ("Q6106", "Portland", &[], "Q515", "Q30", 652503.0),
    ("Q49201", "Portland", &[], "Q515", "Q30", 68408.0),
    ("Q84", "London", &[("fr", "Londres")], "Q515", "Q145", 8799728.0),
    ("Q92561", "London", &[], "Q515", "Q16", 422324.0),
    ("Q500", "Margarita", &[], "Q23442", "Q29", 489917.0),
];
const LABELS: &[(&str, &str)] = &[
    ("Q183", "Germany"),
    ("Q27", "Ireland"),
    ("Q145", "United Kingdom"),
    ("Q408", "Australia"),
    ("Q30", "United States"),
    ("Q16", "Canada"),
    ("Q29", "Spain"),
    ("Q515", "city"),
    ("Q1549591", "big city"),
    ("Q11446", "ship"),
    ("Q214609", "material"),
    ("Q23442", "island"),
    ("Q486972", "human settlement"),
    ("Q35120", "entity"),
    ("P17", "country"),
    ("P1082", "population"),
    ("P625", "coordinate location"),
    ("P31", "instance of"),
    ("P279", "subclass of"),
    ("P131", "located in"),
    ("P495", "country of origin"),
    ("P159", "headquarters"),
];
const BROADER: &[(&str, &str)] = &[("Q1549591", "Q515"), ("Q515", "Q486972"), ("Q486972", "Q35120"), ("Q11446", "Q35120"), ("Q214609", "Q35120"), ("Q23442", "Q35120")];

fn label(id: &str) -> &str {
    LABELS.iter().find(|l| l.0 == id).map_or(id, |l| l.1)
}
fn item(id: &str) -> Value {
    json!({"id": id, "name": label(id)})
}
fn named(name: &str) -> impl Iterator<Item = &'static (&'static str, &'static str, &'static [(&'static str, &'static str)], &'static str, &'static str, f64)> {
    let name = name.to_lowercase();
    WORLD.iter().filter(move |w| w.1.to_lowercase() == name || w.2.iter().any(|n| n.1.to_lowercase() == name))
}

fn answer(path: &str, args: &BTreeMap<String, String>) -> Value {
    if path.ends_with("/suggest/entity") {
        return json!({"result": named(&args["prefix"]).map(|w| json!({"id": w.0, "name": w.1, "description": label(w.3)})).collect::<Vec<_>>()});
    }
    if path.ends_with("/propose_properties") {
        return json!({"properties": [{"id": "P17", "name": "country"}, {"id": "P18", "name": "image"}, {"id": "P131", "name": "located in"}, {"id": "P1082", "name": "population"}, {"id": "P625", "name": "coordinate location"}, {"id": "P227", "name": "GND ID"}]});
    }
    if let Some(q) = args.get("queries") {
        let q: Value = serde_json::from_str(q).unwrap();
        return q
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, q)| {
                assert_eq!(q["type"], "Q515");
                let found: Vec<Value> = named(q["query"].as_str().unwrap())
                    .filter(|w| ["Q515", "Q1549591"].contains(&w.3))
                    .map(|w| json!({"id": w.0, "name": w.1, "description": label(w.3), "score": 100.0, "match": false}))
                    .collect();
                (k.clone(), json!({"result": found}))
            })
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    let q: Value = serde_json::from_str(&args["extend"]).unwrap();
    let ids = |v: &Value| v.as_array().unwrap().iter().map(|x| x.as_str().or(x["id"].as_str()).unwrap().to_string()).collect::<Vec<_>>();
    let (items, properties) = (ids(&q["ids"]), ids(&q["properties"]));
    let value = |id: &str, p: &str| -> Value {
        if p == "P279" {
            return BROADER.iter().filter(|b| b.0 == id).map(|b| item(b.1)).collect();
        }
        let Some(w) = WORLD.iter().find(|w| w.0 == id) else { return json!([]) };
        match p {
            "P31" => json!([item(w.3)]),
            "P17" if !w.4.is_empty() => json!([item(w.4)]),
            // One city in two regions.
            "P131" if id == "Q64" => json!([item("Q9100"), item("Q9101")]),
            "P131" => json!([item("Q9100")]),
            "P1082" if w.5 > 0.0 => json!([{"float": w.5}]),
            "P625" => json!([{"str": "48.1375,11.575"}]),
            "Len" => json!([{"str": w.1}]),
            l if l.starts_with('L') => w.2.iter().filter(|n| n.0 == &l[1..]).map(|n| json!({"str": n.1})).collect(),
            _ => json!([]),
        }
    };
    json!({
        "meta": properties.iter().map(|p| item(p)).collect::<Vec<_>>(),
        "rows": items.iter().map(|i| (i.clone(), properties.iter().map(|p| (p.clone(), value(i, p))).collect::<serde_json::Map<_, _>>().into())).collect::<serde_json::Map<String, Value>>(),
    })
}

/// Answers like the service, and keeps everything it was sent.
async fn service() -> (String, Arc<Mutex<Vec<String>>>) {
    serve(answer).await
}
pub async fn serve(answer: fn(&str, &BTreeMap<String, String>) -> Value) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/en/api", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(vec![]));
    let sent = log.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let sent = sent.clone();
            tokio::spawn(async move {
                let (mut buf, mut part) = (vec![], [0u8; 8192]);
                let (head, body) = loop {
                    let n = s.read(&mut part).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&part[..n]);
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let size: usize = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if body.len() >= size {
                        break (head.to_string(), body.to_string());
                    }
                };
                let target = head.split(' ').nth(1).unwrap();
                let url = invariant_engine_url(&format!("http://x{target}{}{body}", if target.contains('?') { "" } else { "?" }));
                sent.lock().unwrap().push(format!("{head}\n{:?}", url.1));
                let out = answer(&url.0, &url.1).to_string();
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len()).as_bytes()).await;
            });
        }
    });
    (url, log)
}
fn invariant_engine_url(u: &str) -> (String, BTreeMap<String, String>) {
    let u = reqwest::Url::parse(u).unwrap();
    (u.path().to_string(), u.query_pairs().into_owned().collect())
}

const ROWS: [(&str, &str); 10] = [
    ("München", "Germany"),
    ("Berlin", "Germany"),
    ("Cork", "Ireland"),
    ("Cowes", "United Kingdom"),
    ("Portland", "United States"),
    ("London", "United Kingdom"),
    ("Margarita", "Spain"),
    ("Nowhereville", "Germany"),
    ("Berlin", "Germany"),
    ("London", "United Kingdom"),
];

async fn demo(root: &Path) -> Arc<App> {
    let dir = root.join("files/gold");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("dim_customer.csv"),
        format!("customerID,companyName,city,country\n{}", ROWS.iter().enumerate().map(|(i, (city, country))| format!("C{i},Secret Customer {i},{city},{country}\n")).collect::<String>()),
    )
    .unwrap();
    let app = App::open(Some(&root.join("data")), "https://example.test/").unwrap();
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
    app
}
fn column(app: &App, name: &str) -> invariant_engine::catalog::ColumnInfo {
    app.columns().into_iter().find(|c| c.column == name).unwrap()
}
async fn list(app: &Arc<App>, name: &str) -> String {
    crate::review::switch(app, &column(app, name).iri, true).await.unwrap();
    column(app, name).scheme.unwrap().0
}
pub async fn finished(app: &App, list: &str) -> Job {
    for _ in 0..200 {
        let j = app.link_job(list).unwrap();
        if j.state != "running" {
            return j;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the search does not end");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_list_is_linked_with_the_help_of_the_data() {
    let tmp = tempfile::tempdir().unwrap();
    let app = demo(tmp.path()).await;
    let (url, sent) = service().await;
    app.links.use_service(&url);

    // The countries are linked already.
    let countries = list(&app, "country").await;
    let links: String = app
        .entity_set(&countries)
        .iter()
        .filter_map(|e| {
            LABELS
                .iter()
                .find(|l| l.1 == e.label)
                .map(|l| format!("<{}> <{}> <http://www.wikidata.org/entity/{}> <https://example.test/graph/links/by-hand> .\n", e.iri, invariant_core::vocab::skos::EXACT_MATCH.as_str(), l.0))
        })
        .collect();
    app.import_rdf(invariant_semantic::store::parse_nquads(&links).unwrap(), "human:test", "Link the countries").unwrap();
    let cities = list(&app, "city").await;

    // Looking at what would be sent sends nothing.
    let plan = app.link_plan(&cities, "wikidata").unwrap();
    assert_eq!((plan.names.len(), plan.known.len(), plan.beside.len()), (8, 0, 1), "{plan:?}");
    assert_eq!(plan.beside[0].beside, "country");
    assert!(plan.refused.is_none() && plan.own_things.is_none());
    assert!(sent.lock().unwrap().is_empty());

    // Only what was agreed to: one name is left out.
    let agreed: Vec<String> = plan.names.iter().filter(|n| n.1 != "Nowhereville").map(|n| n.0.clone()).collect();
    app.find_links(&cities, "wikidata", &Search { names: agreed, ..Default::default() }, "human:test").unwrap();
    let job = finished(&app, &cities).await;
    assert_eq!(job.state, "done", "{:?}", job.error);
    let found = job.found.unwrap();
    assert_eq!(found.kind.as_ref().map(|k| k.1.as_str()), Some("city"));
    let state = |name: &str| found.matches.iter().find(|m| m.label == name).map(|m| (m.state, m.options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>())).unwrap();
    for (name, id) in [("München", "Q1726"), ("Berlin", "Q64"), ("Cork", "Q36647"), ("Cowes", "Q1010"), ("London", "Q84")] {
        assert_eq!(state(name), (State::Sure, vec![id]), "{name}");
    }
    assert_eq!(state("Portland"), (State::Choose, vec!["Q6106", "Q49201"]), "two in one country: a person decides");
    assert_eq!(state("Margarita"), (State::Choose, vec!["Q500"]), "an island in a list of cities is only suggested");
    let why = |name: &str| found.matches.iter().find(|m| m.label == name).unwrap().options[0].why.join("; ");
    assert!(why("Cowes").contains("Country is United Kingdom, as in dim_customer.country"), "{}", why("Cowes"));
    assert!(why("Margarita").contains("Not listed as city"));
    let mut offered: Vec<(&str, bool)> = found.facts.iter().map(|f| (f.label.as_str(), f.suggested)).collect();
    offered.sort_unstable();
    assert_eq!(offered, [("coordinate location", true), ("country", true), ("located in", true), ("population", true)]);

    // Neither the countries of the customers nor their names nor the unticked city left.
    let all = sent.lock().unwrap().join("\n");
    for private in ["Secret", "Germany", "Nowhereville", "dim_customer", "C1,"] {
        assert!(!all.contains(private), "{private} was sent");
    }

    // One change, one revision.
    let link = |m: &str, id: &str| Choice { entry: found.matches.iter().find(|x| x.label == m).unwrap().entry.clone(), item: id.into() };
    let mut links: Vec<Choice> = ["München", "Berlin", "Cork", "Cowes", "London", "Margarita"].iter().map(|n| link(n, state(n).1[0])).collect();
    assert!(app.accept_links(&Accept { list: cities.clone(), links: vec![link("Cork", "Q64")], facts: vec![], names: false }, "human:test").is_err(), "only what was suggested");
    links.push(link("Portland", "Q6106"));
    let p = app.accept_links(&Accept { list: cities.clone(), links, facts: ["P1082", "P17", "P625", "P131"].map(String::from).to_vec(), names: true }, "human:proposer").unwrap();
    assert_eq!(p.kind, ProposalKind::WorldLinks);
    let head = app.ks.head();
    app.publish_now(&p.id, "human:reviewer").await.unwrap();
    assert_eq!(app.ks.head(), head + 1);
    let entry = |name: &str| app.entity_set(&cities).into_iter().find(|e| e.label == name).unwrap();
    let munich = entry("München");
    assert!(munich.links.iter().any(|l| l.0 == "http://www.wikidata.org/entity/Q1726"));
    let names: Vec<&str> = munich.labels.iter().map(|l| l.0.as_str()).collect();
    assert!(names.contains(&"Munich") && names.contains(&"Múnich"), "{names:?}");
    let reviewed = app
        .engine
        .sparql("ASK { GRAPH ?g { ?a a inv:LinkAssertion ; rdf:object <http://www.wikidata.org/entity/Q1726> ; prov:wasAttributedTo ?r . ?r rdfs:label \"human:reviewer\" } }", &Default::default())
        .await
        .unwrap()
        .0;
    assert!(matches!(reviewed, invariant_semantic::store::SparqlOutput::Boolean { value: true }), "the reviewer is who approved");
    assert_eq!(app.check_stale_links().unwrap(), 0, "every target is described");

    // The facts answer SQL, next to the live rows.
    let known = app.linked_facts(&cities);
    assert_eq!((known.linked, known.facts.len()), (7, 4));
    let sql = known.query.unwrap();
    let r = app.engine.sql(&sql, &Default::default(), 100, false).await.unwrap_or_else(|e| panic!("{e:#}\n{sql}"));
    assert_eq!(r.rows.len(), ROWS.len(), "as many rows as the table has: {sql}");
    let text = serde_json::to_string(&r).unwrap();
    assert!(text.contains("1505036") && text.contains("Point(11.575 48.1375)") && text.contains("Germany"), "{text}");

    // Searching again sends identifiers of what is linked, and the rest by name.
    let plan = app.link_plan(&cities, "wikidata").unwrap();
    assert_eq!((plan.names.len(), plan.known.len()), (1, 7));
    app.find_links(&cities, "wikidata", &Search { names: vec![plan.names[0].0.clone()], ..Default::default() }, "human:test").unwrap();
    let again = finished(&app, &cities).await.found.unwrap();
    assert_eq!(again.kind.map(|k| k.1).as_deref(), Some("city"), "the linked entries say what the list is about");
    assert_eq!(again.matches.iter().filter(|m| m.state == State::Linked).count(), 7);
    assert_eq!(again.matches.iter().filter(|m| m.state == State::None).count(), 1);
    assert!(!app.ks.read().store.iris(&munich.iri, invariant_core::vocab::skos::EXACT_MATCH).is_empty());

    // Rolling back takes all of it away again.
    app.rollback(head, "human:test").unwrap();
    assert_eq!(app.linked_facts(&cities).linked, 0);
    assert_eq!(app.ks.revisions().last().map(|r| r.kind.clone()), Some(RevisionKind::Rollback));
}

#[tokio::test(flavor = "multi_thread")]
async fn own_lists_are_not_sent_unasked() {
    let tmp = tempfile::tempdir().unwrap();
    let app = demo(tmp.path()).await;
    let customers = list(&app, "companyName").await;
    // They are the organisation's own: nothing is sent unless somebody names each of them.
    let plan = app.link_plan(&customers, "wikidata").unwrap();
    assert!(plan.own_things.is_some() && plan.refused.is_none() && !plan.names.is_empty(), "{plan:?}");

    // A service that cannot be reached is an error a person can read, and nothing else.
    app.links.use_service("http://127.0.0.1:9/en/api");
    assert!(app.find_links(&customers, "wikidata", &Default::default(), "human:test").is_err(), "nothing agreed to");
    let head = app.ks.head();
    app.find_links(&customers, "wikidata", &Search { names: vec![plan.names[0].0.clone()], ..Default::default() }, "human:test").unwrap();
    let job = finished(&app, &customers).await;
    assert_eq!(job.state, "failed");
    assert!(job.error.unwrap().contains("cannot be reached"));
    assert_eq!(app.ks.head(), head);
}

/// Facts are copies. Those that were read long ago are shown, and only the chosen ones are read
/// again, for the things that are linked and without a name being sent.
#[tokio::test(flavor = "multi_thread")]
async fn old_facts_are_read_again_one_by_one() {
    let tmp = tempfile::tempdir().unwrap();
    let app = demo(tmp.path()).await;
    let (url, sent) = service().await;
    app.links.use_service(&url);
    let cities = list(&app, "city").await;
    let entry = |name: &str| app.entity_set(&cities).into_iter().find(|e| e.label == name).unwrap().iri;
    let (wd, wdt, g) = ("http://www.wikidata.org/entity/", "http://www.wikidata.org/prop/direct/", "<https://example.test/graph/entities/wikidata> .");
    let mut quads = String::new();
    for (name, id, people) in [("München", "Q1726", "1400000"), ("Berlin", "Q64", "3677472"), ("Cork", "Q36647", "222333")] {
        quads += &format!("<{}> <http://www.w3.org/2004/02/skos/core#exactMatch> <{wd}{id}> <https://example.test/graph/links/by-hand> .\n", entry(name));
        quads += &format!(
            "<{wd}{id}> <http://www.w3.org/2000/01/rdf-schema#label> \"{name}\"@en {g}\n<{wd}{id}> <{wdt}P1082> \"{people}\"^^<http://www.w3.org/2001/XMLSchema#decimal> {g}\n<{wd}{id}> <{wdt}P17> <{wd}Q183> {g}\n<{wd}{id}> <http://purl.org/pav/retrievedOn> \"2020-01-01\"^^<http://www.w3.org/2001/XMLSchema#date> {g}\n"
        );
    }
    quads += &format!("<{wd}Q1726> <{wdt}P227> \"4127793-4\" {g}\n");
    for (p, name) in [("P1082", "population"), ("P17", "country"), ("P227", "GND ID")] {
        quads += &format!("<{wdt}{p}> <http://www.w3.org/2000/01/rdf-schema#label> \"{name}\"@en {g}\n");
    }
    app.import_rdf(invariant_semantic::store::parse_nquads(&quads).unwrap(), "human:test", "As it was published years ago").unwrap();

    let of = |app: &App, name: &str| app.linked_facts(&cities).facts.into_iter().find(|f| f.label == name).unwrap();
    let people = of(&app, "population");
    assert_eq!((people.entries, people.old, people.read.as_deref(), people.provider.as_str()), (3, 3, Some("2020-01-01"), "wikidata"));
    let page = app.entity_page(&entry("München"), invariant_engine::names::Sees::Open).unwrap();
    assert!(page.elsewhere[0].old.contains(&"Population".to_string()) && page.elsewhere[0].provider.as_deref() == Some("wikidata"), "{:?}", page.elsewhere);

    // Only two facts, in two other languages, of two of the three.
    let some = |facts: &[&str], entries: &[&str]| Search {
        names: vec![entry("London")],
        facts: facts.iter().map(|f| f.to_string()).collect(),
        entries: entries.iter().map(|e| entry(e)).collect(),
        languages: vec!["es".into(), "de".into()],
        ..Default::default()
    };
    assert!(app.find_links(&cities, "wikidata", &some(&["P625"], &[]), "human:test").is_err(), "it is not published");
    assert!(app.find_links(&cities, "wikidata", &Search { languages: vec!["not a tag".into()], ..some(&["P1082"], &[]) }, "human:test").is_err());
    app.find_links(&cities, "wikidata", &some(&["P1082", "P227"], &["München", "Berlin"]), "human:test").unwrap();
    let found = finished(&app, &cities).await.found.unwrap();
    assert!(found.again && found.matches.len() == 2 && found.matches.iter().all(|m| m.state == State::Linked));
    let changes: Vec<_> = found.changes.iter().map(|c| (c.label.as_str(), c.fact.as_str(), c.before.first().cloned(), !c.after.is_empty())).collect();
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert!(changes.contains(&("München", "P1082", Some(invariant_engine::linking::Fact::Number(1_400_000.0)), true)), "{changes:?}");
    assert!(changes.iter().any(|c| c.1 == "P227" && !c.3), "{changes:?}");
    let all = sent.lock().unwrap().join("\n");
    for no in ["London", "Q36647", "\"P17\"", "\"Lfr\""] {
        assert!(!all.contains(no), "{no} was sent: {all}");
    }
    assert!(all.contains("Les") && all.contains("Q1726"), "{all}");
    assert_eq!(app.languages(), ["es", "de"], "as chosen last");

    // What was chosen is new, and everything else keeps its date.
    let take = |f: &invariant_engine::linking::Found| f.matches.iter().map(|m| Choice { entry: m.entry.clone(), item: m.options[0].id.clone() }).collect::<Vec<_>>();
    let p = app.accept_links(&Accept { list: cities.clone(), links: take(&found), facts: vec!["P1082".into(), "P227".into()], names: false }, "human:test").unwrap();
    app.publish_now(&p.id, "human:test").await.unwrap();
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let read = |app: &App, name: &str| {
        let f = of(app, name);
        (f.old, f.read.unwrap())
    };
    assert_eq!(read(&app, "population"), (1, "2020-01-01".into()), "Cork was left out");
    assert_eq!(read(&app, "country"), (3, "2020-01-01".into()));
    assert_eq!(read(&app, "GND ID"), (1, "2020-01-01".into()), "what is gone there stays, with its old date");
    let numbers =
        |app: &App| app.ks.read().store.objects("http://www.wikidata.org/entity/Q1726", invariant_core::vocab::nn(&format!("{wdt}P1082")).as_ref()).map(|t| t.to_string()).collect::<Vec<_>>();
    assert!(numbers(&app).len() == 1 && numbers(&app)[0].contains("1505036"), "{:?}", numbers(&app));

    // Read once more with another fact: the first reading says nothing any more and goes away.
    app.find_links(&cities, "wikidata", &some(&["P1082", "P17"], &[]), "human:test").unwrap();
    let found = finished(&app, &cities).await.found.unwrap();
    let p = app.accept_links(&Accept { list: cities.clone(), links: take(&found), facts: vec!["P1082".into(), "P17".into()], names: false }, "human:test").unwrap();
    app.publish_now(&p.id, "human:test").await.unwrap();
    assert_eq!((read(&app, "population"), read(&app, "country")), ((0, today.clone()), (0, today)));
    let readings = app.ks.read().store.subjects(invariant_core::vocab::rdf::TYPE, invariant_core::vocab::prov::ACTIVITY.as_str()).into_iter().filter(|a| a.contains("activity/read-")).count();
    assert_eq!(readings, 1);
    let page = app.entity_page(&entry("Berlin"), invariant_engine::names::Sees::Open).unwrap();
    assert!(page.elsewhere[0].old.is_empty() && !page.elsewhere[0].facts.iter().any(|f| f.title.contains("etrieved")), "{:?}", page.elsewhere);
}
