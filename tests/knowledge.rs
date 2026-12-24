//! From connected sources to a first page worth reading, and what others know about the things
//! found: a vocabulary in the graph, and a SPARQL endpoint on this machine.

use crate::discovery::connect;
use crate::review::{at_rest, publish_all};
use crate::world;
use invariant_core::graph::Lookup;
use invariant_core::vocab::{inv, skos};
use invariant_engine::app::App;
use invariant_engine::discovery::alignment::{Is, Seek};
use invariant_engine::discovery::directory::EntryFilter;
use invariant_engine::discovery::extraction::{As, ExtractFilter, State as Extracted};
use invariant_engine::discovery::findings::Action;
use invariant_engine::discovery::questions::{Add, Only, Question, Want};
use invariant_engine::linking::{Accept, Choice, Search, State};
use invariant_engine::names::Sees;
use invariant_semantic::oxigraph::io::RdfFormat;
use invariant_semantic::oxigraph::sparql::{
    QueryResults, SparqlEvaluator,
    results::{QueryResultsFormat, QueryResultsSerializer},
};
use invariant_semantic::oxigraph::store::Store;
use invariant_semantic::review::Status;
use serde_json::json;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub async fn build(app: &Arc<App>) {
    app.start_building(false, "human:test").unwrap();
    assert!(app.start_building(false, "human:test").is_err(), "one at a time");
    // Relationships that were found are looked at like everything else.
    at_rest(app).await;
    let ids: Vec<String> = app.waiting_relations(None).into_iter().map(|p| p.id).collect();
    if !ids.is_empty() {
        app.accept_relations(&ids, "human:test").await.unwrap();
    }
    publish_all(app).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_page_for_chemicals() {
    first_page(world::build, &world::SYSTEMS).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_first_page_for_a_plant() {
    first_page(world::works::build, &world::works::SYSTEMS).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_first_page_for_freight() {
    first_page(world::freight::build, &world::freight::SYSTEMS).await;
}

async fn first_page(make: fn(&Path) -> world::Truth, systems: &[(&str, &str)]) {
    let tmp = tempfile::tempdir().unwrap();
    make(tmp.path());
    let app = connect(tmp.path(), systems).await;
    let mut out = String::new();
    let before = app.discover_page(Sees::Open);
    out += &format!("\n================ {systems:?}\nbefore: {:?}\n", before.findings.iter().map(|f| &f.title).collect::<Vec<_>>());
    assert!(before.findings.iter().any(|f| f.kind == "new" && f.action == Action::Build), "there is something to do: {out} {:?}", app.entity_types());
    let t = Instant::now();
    build(&app).await;
    out += &format!("built in {:?}\n", t.elapsed());
    let t = Instant::now();
    let page = app.discover_page(Sees::Open);
    let first = t.elapsed();
    let t = Instant::now();
    app.discover_page(Sees::Open);
    out += &format!("page in {first:?}, again in {:?}\n", t.elapsed());
    for x in &page.tiles {
        out += &format!("  [{} {}] {:?}\n", x.title, x.entries, x.sources);
    }
    for f in &page.findings {
        out += &format!("  * {} | {} | {:?} | {:?}\n", f.title, f.detail, f.evidence, f.action);
    }
    for s in app.discovery_stages() {
        out += &format!("  - {} {}: {} | {} | {:?}\n", s.title, s.state, s.found, s.from, s.open);
    }
    for a in app.attention() {
        out += &format!("  ! {} {}\n", a.title, a.count);
    }
    println!("{out}");
    everything_can_be_asked(&app).await;
    assert!(page.tiles.len() >= 3 && !page.findings.is_empty());
    // A second time there is nothing new.
    let head = app.ks.head();
    build(&app).await;
    assert_eq!(app.ks.head(), head, "nothing changed, so nothing is published: {:?}", app.ks.revisions().iter().filter(|r| r.number > head).map(|r| &r.message).collect::<Vec<_>>());
    columns_and_entities(&app).await;
}

/// What every column gives, and every entity in one list, with what a person can change.
async fn columns_and_entities(app: &Arc<App>) {
    let t = Instant::now();
    let (all, total, n) = app.extraction(&ExtractFilter::default());
    println!("{n:?} in {:?}", t.elapsed());
    for e in &all {
        println!("  {:<44} {:>7} {:?} {:?} {:?} | {}", format!("{}.{}", e.table, e.column), e.values.map_or("?".into(), |v| v.to_string()), e.now, e.state, e.of.as_ref().map(|o| &o.title), e.why);
    }
    assert!(all.len() == total && total == n.all && n.on > 5 && n.on + n.suggested + n.nothing <= n.all);
    for e in &all {
        assert!((e.state == Extracted::On) == (e.now != As::Nothing), "{e:?}");
        assert!(e.now == As::Nothing || e.of.is_some(), "{e:?}");
        assert!(e.state != Extracted::Suggested || e.suggested != As::Nothing && e.options.contains(&e.suggested), "{e:?}");
        assert!(e.now != As::Nothing || !e.why.is_empty() || !e.options.is_empty(), "{e:?}");
        // KG and ST are units, although both are the code of a country.
        if e.now != As::Nothing && e.of.as_ref().unwrap().title == "Countries" {
            let name = e.column.to_lowercase();
            assert!(["land", "country", "ctry", "nation"].iter().any(|w| name.contains(w)), "{e:?}");
        }
    }
    let (_, some, _) = app.extraction(&ExtractFilter { show: "on".into(), limit: Some(3), ..Default::default() });
    assert_eq!(some, n.on);

    let look = |state: &str, q: &str| app.entities(&EntryFilter { state: state.into(), q: q.into(), limit: Some(100_000), ..Default::default() }, Sees::Open);
    let t = Instant::now();
    let every = look("", "");
    println!("{:?} {:?} in {:?}", every.counts, every.kinds.iter().map(|k| (&k.0.title, k.1)).collect::<Vec<_>>(), t.elapsed());
    assert_eq!(every.counts["all"], every.counts["linked"] + every.counts["ambiguous"] + every.counts["unmatched"]);
    assert!(every.total == every.counts["all"] && every.kinds.iter().map(|k| k.1).sum::<usize>() == every.total && every.not_compared.is_empty());
    let open = look("ambiguous", "");
    assert_eq!(open.total, open.counts["ambiguous"]);
    for e in open.entries.iter().take(5) {
        println!("  ? {} {:?} {:?}", e.name, e.sources, e.doubts);
    }

    // Two that may be the same are, and two others are not. Neither is asked again.
    let pairs: Vec<(String, String)> = open.entries.iter().filter_map(|e| Some((e.iri.clone(), e.doubts.iter().find_map(|d| d.with.clone())?.iri))).collect();
    if let Some((a, b)) = pairs.first() {
        app.same_entities(&[a.clone(), b.clone()], true, "human:test").await.unwrap();
        publish_all(app).await;
        let after = look("", "");
        assert_eq!(after.total + 1, every.total, "two became one");
        assert!(!after.entries.iter().any(|e| e.iri == *a) || !after.entries.iter().any(|e| e.iri == *b));
        if let Some((c, d)) = pairs.iter().find(|(c, d)| ![a, b].contains(&c) && ![a, b].contains(&d)) {
            app.same_entities(&[c.clone(), d.clone()], false, "human:test").await.unwrap();
            publish_all(app).await;
            assert!(!app.entity_doubts(c).iter().any(|x| x.with.as_ref().is_some_and(|w| w.iri == *d)), "it is not asked again");
            assert_eq!(look("", "").total, after.total);
        }
    }
    let (one, two) = (every.kinds[0].0.list.clone(), every.kinds.iter().map(|k| &k.0.list).find(|l| **l != every.kinds[0].0.list).unwrap());
    let of = |l: &str| every.entries.iter().find(|e| e.kind.list == l).unwrap().iri.clone();
    assert!(app.same_entities(&[of(&one), of(two)], true, "human:test").await.is_err(), "a city is no company");

    // A table is left out of its type, and comes back.
    let slug = app.entity_types().into_iter().filter(|t| t.entries > 0 && !t.off && t.refused.is_none()).max_by_key(|t| t.on().count()).unwrap().slug;
    let name = all.iter().find(|e| e.now == As::Entity && e.of.as_ref().is_some_and(|o| o.slug.as_ref() == Some(&slug))).unwrap();
    let before = app.published_entities(&slug);
    app.extract_as(&name.iri, As::Nothing, "human:test").await.unwrap();
    publish_all(app).await;
    let e = app.extract_of(&name.iri).unwrap();
    println!("{} {:?} -> {:?}", name.iri, before, app.published_entities(&slug));
    assert!(e.now == As::Nothing && e.state == Extracted::LeftOut, "{e:?}");
    assert!(app.published_entities(&slug).1 < before.1);
    app.extract_as(&name.iri, As::Entity, "human:test").await.unwrap();
    publish_all(app).await;
    assert_eq!((app.extract_of(&name.iri).unwrap().now, app.published_entities(&slug).1), (As::Entity, before.1));

    // A dictionary is one of codes until somebody says that its entries are things.
    if let Some(d) = app.extraction(&ExtractFilter::default()).0.into_iter().find(|e| e.suggested == As::Dictionary && e.state == Extracted::Suggested && e.options.contains(&As::Entity)) {
        println!("dictionary {}.{}: {}", d.table, d.column, d.why);
        app.start_extraction(std::slice::from_ref(&d.iri), None, false, "human:test").unwrap();
        publish_all(app).await;
        let e = app.extract_of(&d.iri).unwrap();
        assert!(e.now == As::Dictionary, "{e:?}");
        let list = e.of.unwrap().list;
        app.extract_as(&d.iri, As::Entity, "human:test").await.unwrap();
        publish_all(app).await;
        assert!(app.extract_of(&d.iri).unwrap().now == As::Entity && look("", "").kinds.iter().any(|k| k.0.list == list));
        app.extract_as(&d.iri, As::Dictionary, "human:test").await.unwrap();
        publish_all(app).await;
        // It stays in sight under Values, as a dictionary and not as things.
        let listed = look("", "");
        assert!(app.extract_of(&d.iri).unwrap().now == As::Dictionary && listed.kinds.iter().any(|k| k.0.list == list) && listed.dictionaries.contains(&list));
        app.extract_as(&d.iri, As::Nothing, "human:test").await.unwrap();
        publish_all(app).await;
        assert_eq!(app.extract_of(&d.iri).unwrap().state, Extracted::LeftOut);
    }
}

async fn ask(app: &App, q: &Question) -> usize {
    let engine = app.engine_for(Sees::Open);
    if q.language == "sparql" {
        let a = engine.sparql_answer(&q.query, &Default::default()).await.unwrap_or_else(|e| panic!("{}: {e:#}\n{}", q.title, q.query));
        let invariant_semantic::store::SparqlOutput::Table(t) = a.out else { panic!("{}", q.title) };
        t.rows.len()
    } else {
        engine.sql(&q.query, &Default::default(), 1000, false).await.unwrap_or_else(|e| panic!("{}: {e:#}\n{}", q.title, q.query)).rows.len()
    }
}

/// Whatever is offered runs and finds something.
async fn everything_can_be_asked(app: &Arc<App>) {
    let page = app.discover_page(Sees::Open);
    let index = app.resolver.get();
    let near: Vec<String> = page
        .tiles
        .iter()
        .filter_map(|t| {
            index
                .entities()
                .iter()
                .filter(|e| e.schemes.contains(&t.list) && app.entity_page(&e.iri, Sees::Open).is_ok_and(|p| !p.held.is_empty()))
                .take(20)
                .max_by_key(|e| app.entity_page(&e.iri, Sees::Open).map_or(0, |p| p.held.len()))
                .map(|e| e.iri.clone())
        })
        .collect();
    let mut asked = 0;
    for iri in &near {
        let t = Instant::now();
        let p = app.entity_page(iri, Sees::Open).unwrap();
        println!("== {} {:?} aka {:?} ids {:?} note {:?} ({:?})", p.name, p.kinds.iter().map(|k| &k.title).collect::<Vec<_>>(), p.aliases, p.identifiers, p.note, t.elapsed());
        for r in &p.related {
            println!("   {} {} {:?}: {} {:?}", if r.incoming { "<-" } else { "->" }, r.title, r.to.as_ref().map(|k| &k.title), r.total, r.entries.iter().take(3).map(|e| &e.name).collect::<Vec<_>>());
        }
        for h in &p.held {
            println!("   {} {}.{} {:?}", if h.record { "record" } else { "named " }, h.table, h.column, h.values.iter().take(4).collect::<Vec<_>>());
        }
        assert!(!p.held.is_empty() || !p.related.is_empty());
        for r in &p.related {
            assert!(!r.from.is_empty(), "{} of {} says which column it was read from", r.title, p.name);
        }
        for q in &p.questions {
            let n = ask(app, q).await;
            println!("   ? {} = {n}", q.title);
            assert!(n > 0 || !q.tables.is_empty(), "{}", q.query);
            asked += 1;
        }
        for h in p.held.iter().take(3) {
            app.entity_rows(&app.engine_for(Sees::Open), Sees::Open, iri, &h.column_iri, 5).await.unwrap();
        }
        assert!(!app.entity_history(iri, None).unwrap().0.is_empty());
    }
    for t in &page.tiles {
        for q in app.list_questions(&t.list) {
            println!("   ? {} = {}", q.title, ask(app, &q).await);
            asked += 1;
        }
    }
    let graph = app.knowledge_graph(Sees::Open);
    for n in &graph.nodes {
        println!("  ({} {} {})", n.title, n.entries, n.state);
    }
    for e in &graph.edges {
        println!("  {} -{} {}-> {} {} {:?}", e.from.rsplit('/').next().unwrap(), e.title, e.count, e.to.rsplit('/').next().unwrap(), e.state, e.because);
    }
    for e in graph.edges.iter().filter(|e| e.state == "published") {
        for q in app.relationship_questions(&e.id) {
            let n = ask(app, &q).await;
            println!("   ? {} = {n}", q.title);
            assert!(n > 0, "{}", q.query);
            asked += 1;
        }
    }
    assert!(graph.edges.iter().any(|e| e.state == "published"));
    let company = near.iter().find(|i| i.contains("/entity/")).unwrap_or_else(|| panic!("{near:?}"));
    let other = {
        let kind = company.rsplit_once('/').unwrap().0;
        index.entities().iter().filter(|e| e.iri.starts_with(kind) && e.iri != *company).nth(7).unwrap()
    };
    let way = app.way(company, &other.iri).unwrap();
    println!(
        "way: {}",
        way.iter().map(|s| format!("{} {}[{}]{} {}", s.from.name, if s.incoming { "<" } else { "" }, s.title, if s.incoming { "" } else { ">" }, s.to.name)).collect::<Vec<_>>().join(" | ")
    );
    assert!(way.first().is_none_or(|s| s.from.iri == *company) && way.last().is_none_or(|s| s.to.iri == other.iri));
    // A question in parts, for the first table with a column that is understood.
    let (mut written, mut seen) = (0, std::collections::HashSet::new());
    for m in app.metas() {
        for t in &m.tables {
            let iri = app.ks.iris.table(&t.table).into_string();
            let parts = app.question_parts(&iri, false).unwrap();
            let Some(c) = parts.columns.iter().find(|c| c.list.is_some()) else { continue };
            // One table for each source and list says as much as all of them.
            if !seen.insert((m.id.clone(), c.list.clone())) {
                continue;
            }
            let one = index
                .entities()
                .iter()
                .find(|e| e.schemes.contains(c.list.as_ref().unwrap()) && app.entity_page(&e.iri, Sees::Open).is_ok_and(|p| p.held.iter().any(|h| h.column_iri == c.iri && h.through.is_none())))
                .map(|e| e.iri.clone());
            let Some(one) = one else { continue };
            let sum = parts.columns.iter().find(|x| x.number && x.list.is_none()).map_or("count".to_string(), |x| format!("sum:{}", x.iri));
            let mut wants = vec![
                Want { table: iri.clone(), only: vec![Only { column: c.iri.clone(), entities: vec![one] }], ..Default::default() },
                Want { table: iri.clone(), by: vec![c.iri.clone()], measure: Some(sum), ..Default::default() },
            ];
            if let Some(k) = c.knows.first() {
                wants.push(Want { table: iri.clone(), add: vec![Add { column: c.iri.clone(), property: k.0.clone() }], measure: Some("count".into()), ..Default::default() });
            }
            for (n, w) in wants.iter().enumerate() {
                let sql = app.write_question(w).unwrap();
                let r = app.engine_for(Sees::Open).sql(&sql, &Default::default(), 100_000, false).await.unwrap_or_else(|e| panic!("{e:#}\n{sql}"));
                assert!(!r.rows.is_empty(), "{sql}");
                if n == 2 {
                    // Adding what is known repeats no row and loses none.
                    let all = app.engine_for(Sees::Open).sql(&format!("SELECT COUNT(*) FROM {}", t.table.sql_name()), &Default::default(), 1, false).await.unwrap().rows[0][0].as_i64().unwrap();
                    assert_eq!(r.rows.iter().map(|r| r.last().unwrap().as_i64().unwrap()).sum::<i64>(), all, "{sql}");
                }
                let b = app.basis(&app.engine_for(Sees::Open), "sql", &sql, &Default::default()).await.unwrap();
                assert!(b.tables.len() == 1 && b.graph, "{b:?}\n{sql}");
                if written < 3 {
                    println!("{sql}\n{b:?}");
                }
                written += 1;
            }
        }
    }
    println!("{asked} questions asked, {written} written");
    assert!(asked > 20 && written > 3);
}

const ENDPOINT: &str = r#"
@prefix o: <http://data.example/ontology#> . @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> . @prefix c: <http://data.example/city/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
o:City rdfs:label "City"@en . o:Ship rdfs:label "Ship"@en . o:population rdfs:label "population"@en . o:inRegion rdfs:label "region"@en .
c:berlin a o:City ; rdfs:label "Berlin"@de ; o:population 3677472 ; o:inRegion c:be .
c:be rdfs:label "Berlin Region"@en .
<http://data.example/ship/berlin> a o:Ship ; rdfs:label "Berlin" .
c:munich a o:City ; rdfs:label "München"@de, "Munich"@en ; o:population 1505036 ; o:inRegion c:by .
c:by rdfs:label "Bavaria"@en .
c:portland1 a o:City ; rdfs:label "Portland"@en ; o:population 652503 .
c:portland2 a o:City ; rdfs:label "Portland"@en ; o:population 68408 .
c:london a o:City ; rdfs:label "London"@en ; o:population 8799728 ; o:inRegion c:en .
c:en rdfs:label "England"@en .
"#;

pub fn answer(store: &Store, query: &str) -> Vec<u8> {
    let results = SparqlEvaluator::new().parse_query(query).unwrap_or_else(|e| panic!("{e}: {query}")).on_store(store).execute().unwrap();
    let QueryResults::Solutions(rows) = results else { panic!("only tables are asked for") };
    let mut w = QueryResultsSerializer::from_format(QueryResultsFormat::Json).serialize_solutions_to_writer(Vec::new(), rows.variables().to_vec()).unwrap();
    for row in rows {
        w.serialize(&row.unwrap()).unwrap();
    }
    w.finish().unwrap()
}

/// A SPARQL endpoint with these triples. Keeps the queries it got.
async fn endpoint(turtle: &str) -> (String, Arc<Mutex<Vec<String>>>) {
    let store = Store::new().unwrap();
    store.load_from_slice(RdfFormat::Turtle, turtle).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/sparql", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(vec![]));
    let sent = log.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (sent, store) = (sent.clone(), store.clone());
            tokio::spawn(async move {
                let (mut buf, mut part) = (vec![], [0u8; 8192]);
                let body = loop {
                    let n = s.read(&mut part).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&part[..n]);
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let size: usize = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if body.len() >= size {
                        break body.to_string();
                    }
                };
                let query = reqwest::Url::parse(&format!("http://x/?{body}")).unwrap().query_pairs().find(|p| p.0 == "query").unwrap().1.into_owned();
                sent.lock().unwrap().push(query.clone());
                let out = answer(&store, &query);
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/sparql-results+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", out.len()).as_bytes()).await;
                let _ = s.write_all(&out).await;
            });
        }
    });
    (url, log)
}

async fn shop(root: &Path) -> Arc<App> {
    let dir = root.join("files/gold");
    std::fs::create_dir_all(&dir).unwrap();
    let rows = [
        ("München", "Germany"),
        ("Berlin", "Germany"),
        ("Munich", "Germany"),
        ("Portland", "United States"),
        ("London", "United Kingdom"),
        ("Hamburg", "DE"),
        ("Paris", "France"),
        ("Wien", "Austria"),
    ];
    std::fs::write(
        dir.join("dim_customer.csv"),
        format!("customerID,companyName,city,country\n{}", rows.iter().enumerate().map(|(i, (city, country))| format!("C{i},Secret Customer {i} Ltd,{city},{country}\n")).collect::<String>()),
    )
    .unwrap();
    std::fs::write(
        dir.join("shipments.csv"),
        format!(
            "shipment,ship_city,ship_country,currency\n{}",
            (0..40).map(|i| format!("S{i},{},{},{}\n", ["BERLIN", "London", "Paris", "Wien", "Hamburg"][i % 5], ["DE", "GB", "FR", "AT"][i % 4], ["EUR", "USD", "GBP"][i % 3])).collect::<String>()
        ),
    )
    .unwrap();
    let app = App::open(Some(&root.join("data")), "https://example.test/").unwrap();
    let cfg = serde_json::from_value(json!({"id": "shop", "kind": "lakehouse", "title": "Shop", "domain": "sales", "settings": {"path": root.join("files"), "catalog": "lake"}})).unwrap();
    let st = app.upsert_source(cfg, None).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
    app
}

#[tokio::test(flavor = "multi_thread")]
async fn cities_are_one_list_and_an_endpoint_says_more_about_them() {
    let tmp = tempfile::tempdir().unwrap();
    let app = shop(tmp.path()).await;
    build(&app).await;
    let page = app.discover_page(Sees::Open);
    for t in &page.tiles {
        println!("[{} {}] {}", t.title, t.entries, t.list);
    }
    for f in &page.findings {
        println!("* {} | {} | {:?}", f.title, f.detail, f.action);
    }
    // Nobody knows that cities are things until somebody says so. Then the other column fits.
    let column = |name: &str| app.columns().into_iter().find(|c| c.column == name).unwrap().iri;
    app.extract_as(&column("city"), As::Entity, "human:test").await.unwrap();
    publish_all(&app).await;
    app.find_relations().await.unwrap();
    let other = app.extract_of(&column("ship_city")).unwrap();
    println!("{other:?}");
    app.extract_as(&column("ship_city"), other.suggested, "human:test").await.unwrap();
    publish_all(&app).await;
    let page = app.discover_page(Sees::Open);
    for t in &page.tiles {
        println!("[{} {}] {}", t.title, t.entries, t.list);
    }
    // "DE" and "Germany" are one country, and "BERLIN" is no second Berlin.
    let tile = |title: &str| page.tiles.iter().find(|t| t.title.starts_with(title)).unwrap_or_else(|| panic!("no {title}")).clone();
    assert_eq!((tile("Customer city").entries, tile("Countries").entries), (8, 5));
    let cities = tile("Customer city").list;
    assert!(app.ks.read().store.iri(&cities, inv::ENTITY_CLASS).is_some());

    // "DE" is Germany and Delaware. A code that two lists share by chance links nothing.
    let countries = tile("Countries").list;
    let states = format!("list:{}", app.ks.iris.code_list("iso3166-2-us").as_str());
    let plan = app.link_plan(&countries, &states).unwrap();
    assert_eq!(plan.title, "Countries (ISO 3166-1)");
    app.find_links(&countries, &states, &Search { names: plan.names.iter().map(|n| n.0.clone()).collect(), ..Default::default() }, "human:test").unwrap();
    let job = loop {
        let j = app.link_job(&countries).unwrap();
        if j.state != "running" {
            break j;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let found = job.found.unwrap_or_else(|| panic!("{:?}", job.error));
    assert!(found.kind.is_none() && found.matches.len() == 5 && found.matches.iter().all(|m| m.state == State::None), "{:?}", found.matches);

    // The endpoint is one more source of knowledge.
    let (url, sent) = endpoint(ENDPOINT).await;
    let cfg = serde_json::from_value(json!({"id": "places", "kind": "rdf_endpoint", "title": "Places", "domain": "shared", "settings": {"endpoint": url, "licence": "https://example.test/licence"}}))
        .unwrap();
    let st = app.upsert_source(cfg, None).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
    sent.lock().unwrap().clear();
    let known = app.providers();
    println!("{known:#?}");
    assert!(known.iter().any(|p| p.id == "source:places" && p.host.as_deref() == Some("127.0.0.1")));
    let offers = app.opportunities(&app.entity_types());
    assert!(offers.iter().any(|o| o.list == cities && o.provider == "source:places" && o.open == 8), "{offers:?}");
    assert!(offers.iter().all(|o| !["Customers", "Dim customers"].contains(&o.title.as_str())), "the names of customers are not offered to anybody");
    let plan = app.link_plan(&cities, "source:places").unwrap();
    assert!(plan.refused.is_none() && plan.names.len() == 8, "{plan:?}");
    assert!(sent.lock().unwrap().is_empty(), "looking sends nothing");

    let names: Vec<String> = plan.names.iter().filter(|n| n.1 != "Hamburg").map(|n| n.0.clone()).collect();
    app.find_links(&cities, "source:places", &Search { names, ..Default::default() }, "human:test").unwrap();
    let job = loop {
        let j = app.link_job(&cities).unwrap();
        if j.state != "running" {
            break j;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let found = job.found.unwrap_or_else(|| panic!("{:?}", job.error));
    let all = sent.lock().unwrap().join("\n");
    assert!(!all.contains("Hamburg") && !all.contains("Secret"), "only what was allowed");
    let of = |name: &str| found.matches.iter().find(|m| m.label == name).unwrap();
    assert_eq!(found.kind.as_ref().unwrap().1, "City");
    // The ship is no city. Two cities of one name are a question.
    assert_eq!((of("Berlin").state, of("Portland").state, of("Paris").state), (State::Sure, State::Choose, State::None));
    println!("{:?}", found.facts);
    let pop = "http://data.example/ontology#population".to_string();
    let links = found.matches.iter().filter(|m| m.state == State::Sure).map(|m| Choice { entry: m.entry.clone(), item: m.options[0].id.clone() }).collect();
    let p = app.accept_links(&Accept { list: cities.clone(), links, facts: vec![pop.clone(), "http://data.example/ontology#inRegion".into()], names: false }, "human:test").unwrap();
    app.publish_now(&p.id, "human:test").await.unwrap();
    let facts = app.linked_facts(&cities);
    println!("{}", serde_json::to_string_pretty(&facts).unwrap());
    let text = serde_json::to_string(&facts).unwrap();
    assert!(text.contains("population") && text.contains("Bavaria") && text.contains("3677472"));
    assert_eq!(app.ks.read().store.iris(&of("Berlin").entry, skos::EXACT_MATCH), vec!["http://data.example/city/berlin".to_string()]);
    assert!(app.providers().iter().any(|p| p.id == "source:places" && p.linked >= 3));

    // Reading a fact again asks for the things that are linked, and for no name.
    sent.lock().unwrap().clear();
    app.find_links(&cities, "source:places", &Search { facts: vec![pop.clone()], ..Default::default() }, "human:test").unwrap();
    let again = crate::linking::finished(&app, &cities).await.found.unwrap();
    assert!(again.again && again.changes.is_empty() && again.facts.len() == 1 && again.facts[0].id == pop, "{again:?}");
    let all = sent.lock().unwrap().join("\n");
    assert!(all.contains("city/berlin") && !all.contains("\"Berlin\"") && !all.contains("Paris"), "{all}");
    // Its classes and properties are read as a whole, so it does not learn what is looked for.
    sent.lock().unwrap().clear();
    let slug = app.entity_types()[0].slug.clone();
    let seek = |is, words: &str| Seek { provider: "source:places".into(), is, words: words.into(), ..Default::default() };
    let found = app.find_meanings(&slug, &seek(Is::Property, "inhabitants or population"), "human:test").await.unwrap();
    assert!(found.iter().any(|f| f.meaning.iri == pop && f.meaning.label == "population"), "{found:?}");
    assert!(app.find_meanings(&slug, &seek(Is::Class, "Cities"), "human:test").await.unwrap()[0].meaning.iri.ends_with("#City"));
    assert!(!sent.lock().unwrap().join("\n").contains("inhabitants"));
}

/// The built-in countries are suggested first. A list of the company that is imported later fits
/// the same columns, and everything that waits has to be publishable together.
#[tokio::test(flavor = "multi_thread")]
async fn a_column_waits_for_one_dictionary_only() {
    let tmp = tempfile::tempdir().unwrap();
    let names = ["Germany", "France", "Italy", "Austria", "Denmark", "Netherlands", "Switzerland"];
    let db = rusqlite::Connection::open(tmp.path().join("shop.db")).unwrap();
    db.execute_batch("CREATE TABLE orders (id INTEGER PRIMARY KEY, amount REAL, country TEXT)").unwrap();
    for i in 0..70 {
        db.execute("INSERT INTO orders VALUES (?,?,?)", (i as i64 + 1, i as f64 * 1.7, names[i % 7])).unwrap();
    }
    let app = connect(tmp.path(), &[("shop", "Shop")]).await;
    app.find_relations().await.unwrap();
    app.start_building(false, "human:test").unwrap();
    at_rest(&app).await;
    let fits = |app: &App| -> Vec<String> { app.review.list().into_iter().filter(|p| p.status == Status::Pending && p.key.starts_with("fits:")).map(|p| p.subject).collect() };
    assert!(matches!(&fits(&app)[..], [list] if list.contains("iso3166-1")), "{:?}", fits(&app));

    let mut own = String::from("<https://own.test/countries> a <http://www.w3.org/2004/02/skos/core#ConceptScheme> ; <http://purl.org/dc/terms/title> \"Countries\"@en .\n");
    for (i, n) in names.iter().enumerate() {
        own += &format!(
            "<https://own.test/c{i}> a <http://www.w3.org/2004/02/skos/core#Concept> ; <http://www.w3.org/2004/02/skos/core#inScheme> <https://own.test/countries> ; <http://www.w3.org/2004/02/skos/core#prefLabel> \"{n}\"@en .\n"
        );
    }
    app.import_rdf(invariant_semantic::export::read_any(own.as_bytes(), "own.ttl").unwrap(), "human:test", "Our countries").unwrap();
    app.find_relations().await.unwrap();
    app.start_building(false, "human:test").unwrap();
    at_rest(&app).await;
    assert_eq!(fits(&app), ["https://own.test/countries"]);
    publish_all(&app).await;
}

/// Two systems and a vocabulary that somebody brings along. The vocabulary's countries stay the
/// countries, tables are read by whichever of their numbers a column has, and what follows from a
/// publication is found without asking again.
#[tokio::test(flavor = "multi_thread")]
async fn a_vocabulary_that_is_imported_becomes_the_things_in_the_tables() {
    let tmp = tempfile::tempdir().unwrap();
    let countries = [
        ("DE", "Germany", "Deutschland"),
        ("FR", "France", "Frankreich"),
        ("IT", "Italy", "Italien"),
        ("AT", "Austria", "Österreich"),
        ("DK", "Denmark", "Dänemark"),
        ("NL", "Netherlands", "Niederlande"),
        ("CH", "Switzerland", "Schweiz"),
        ("ES", "Spain", "Spanien"),
        ("PL", "Poland", "Polen"),
        ("MM", "Myanmar", "Myanmar"),
        ("CN", "China", "China"),
    ];
    let towns = ["Ahlen", "Borken", "Coburg", "Dresden", "Erfurt", "Fulda", "Gotha", "Husum"];
    let db = rusqlite::Connection::open(tmp.path().join("geo.db")).unwrap();
    db.execute_batch("CREATE TABLE countries (id INTEGER PRIMARY KEY, code TEXT, name TEXT); CREATE TABLE airports (id INTEGER PRIMARY KEY, ident TEXT, name TEXT, iso_country TEXT)").unwrap();
    for (i, (code, name, _)) in countries.iter().enumerate() {
        db.execute("INSERT INTO countries VALUES (?,?,?)", (302_600 + i as i64, code, name)).unwrap();
    }
    let ident = |i: usize| format!("E{}{}{}", (b'A' + (i % 7) as u8) as char, (b'B' + (i % 11) as u8) as char, (b'C' + (i / 8) as u8) as char);
    let airport = |i: usize| format!("{} {} Airport", towns[i % 8], ["North", "South", "East", "West", "City", "Regional", "Municipal"][i / 8]);
    for i in 0..56 {
        db.execute("INSERT INTO airports VALUES (?,?,?,?)", (2_100 + 3 * i as i64, ident(i), airport(i), countries[i % 11].0)).unwrap();
    }
    let db = rusqlite::Connection::open(tmp.path().join("log.db")).unwrap();
    db.execute_batch("CREATE TABLE strikes (id INTEGER PRIMARY KEY, airport_id TEXT, speed REAL)").unwrap();
    for i in 0..300 {
        let at = if i % 20 == 0 { "N/A".to_string() } else { ident(i * 5 % 56) };
        db.execute("INSERT INTO strikes VALUES (?,?,?)", (i as i64 + 1, at, i as f64 * 0.7)).unwrap();
    }

    // Another system has half of the airports and four of its own, and writes countries out.
    let db = rusqlite::Connection::open(tmp.path().join("old.db")).unwrap();
    db.execute_batch("CREATE TABLE airports (id INTEGER PRIMARY KEY, code TEXT, name TEXT, country TEXT)").unwrap();
    for i in 28..60 {
        db.execute("INSERT INTO airports VALUES (?,?,?,?)", (9_000 + 7 * i as i64, ident(i), airport(i % 56).replace("Airport", if i < 56 { "Airport" } else { "Airfield" }), countries[i % 11].1))
            .unwrap();
    }

    let app = connect(tmp.path(), &[("geo", "Geo"), ("log", "Log"), ("old", "Old")]).await;
    let mut own = String::from(
        "@prefix skos: <http://www.w3.org/2004/02/skos/core#> .\n<https://own.test/countries> a skos:ConceptScheme ; <http://purl.org/dc/terms/title> \"Countries\"@en .\n\
         <https://own.test/terms> a skos:ConceptScheme ; <http://purl.org/dc/terms/title> \"Terms\"@en .\n\
         <https://own.test/t1> a skos:Concept ; skos:inScheme <https://own.test/terms> ; skos:prefLabel \"Wildlife strike\"@en ; skos:definition \"An aircraft hits an animal.\"@en .\n",
    );
    for (code, en, de) in countries {
        // The table calls it differently, but it has the same code.
        let en = if code == "CN" { "People's Republic" } else { en };
        own += &format!("<https://own.test/{code}> a skos:Concept ; skos:inScheme <https://own.test/countries> ; skos:notation \"{code}\" ; skos:prefLabel \"{en}\"@en, \"{de}\"@de .\n");
    }
    // The list has one of them twice.
    own += "<https://own.test/CH-2> a skos:Concept ; skos:inScheme <https://own.test/countries> ; skos:notation \"CH\" ; skos:prefLabel \"Switzerland\"@en ; skos:altLabel \"Helvetia\"@en .\n";
    app.import_rdf(invariant_semantic::export::read_any(own.as_bytes(), "own.ttl").unwrap(), "human:test", "Our countries").unwrap();
    app.find_relations().await.unwrap();
    let ids: Vec<String> = app.waiting_relations(None).into_iter().map(|p| p.id).collect();
    app.accept_relations(&ids, "human:test").await.unwrap();
    app.start_building(false, "human:test").unwrap();
    // Everything that is offered, as often as something new is.
    for _ in 0..8 {
        at_rest(&app).await;
        let ids: Vec<String> = app.review.list().into_iter().filter(|p| p.status == Status::Pending).map(|p| p.id).collect();
        if ids.is_empty() {
            break;
        }
        app.approve_and_publish(&ids, "human:test", None).await.unwrap();
    }
    let open: Vec<String> = app.review.list().into_iter().filter(|p| p.status == Status::Pending).map(|p| p.title).collect();
    assert!(open.is_empty(), "nobody is asked what N/A is: {open:?}");

    let one = async |sql: &str| app.engine.sql(sql, &Default::default(), 10, false).await.unwrap_or_else(|e| panic!("{sql}: {e:#}")).rows;
    assert_eq!(one("SELECT DISTINCT ENTITY(iso_country), LABEL(iso_country) FROM geo.main.airports WHERE iso_country = 'MM'").await, [[json!("https://own.test/MM"), json!("Myanmar")]]);
    assert_eq!(one("SELECT DISTINCT ENTITY(iso_country) FROM geo.main.airports WHERE iso_country = 'CN'").await, [[json!("https://own.test/CN")]]);
    assert_eq!(one("SELECT COUNT(DISTINCT ENTITY(iso_country)) FROM geo.main.airports").await, [[json!(11)]]);
    assert_eq!(one("SELECT ENTITY(id) FROM geo.main.countries WHERE code = 'AT'").await, [[json!("https://own.test/AT")]]);
    assert_eq!(one(&format!("SELECT DISTINCT LABEL(airport_id) FROM log.main.strikes WHERE airport_id = '{}'", ident(5))).await, [[json!(airport(5))]]);

    let asked = app.ask(&app.engine, "How many strikes per airport?", true).await.unwrap();
    assert_eq!(asked.result.expect("an answer").rows.len(), 57, "56 airports and N/A");
    let asked = app.ask(&app.engine, &format!("How many strikes were at {}?", airport(5)), true).await.unwrap();
    assert!(asked.result.is_some_and(|r| r.rows.len() == 1), "{:?}", asked.note);
    // Both tables list airports. Each is one, however many tables have it.
    let number = async |q: &str| {
        let asked = app.ask(&app.engine, q, true).await.unwrap();
        asked.result.unwrap_or_else(|| panic!("{q}: {:?}", asked.note)).rows
    };
    assert_eq!(number("How many airports are there?").await, [[json!(60)]]);
    let italian = (0..60).filter(|i| countries[i % 11].0 == "IT").count();
    assert_eq!(number("How many airports are in Italy?").await, [[json!(italian)]]);
    let each = number("How many airports are in each country?").await;
    assert_eq!((each.len(), each.iter().map(|r| r[1].as_u64().unwrap()).sum::<u64>()), (11, 60), "{each:?}");
    // A strike is in the country of its airport, and either system may know that airport.
    let country = |i: usize| countries[i % 11].0;
    let at = |i: i32| (i % 20 != 0).then_some(i as usize * 5 % 56);
    let there = (0..300).filter_map(at).filter(|a| country(*a) == "IT").count();
    assert_eq!(number("How many strikes were in Italy?").await, [[json!(there)]]);
    assert_eq!(number("How many strikes at airports in Italy?").await, [[json!(there)]], "strikes are counted, not airports");
    let each = number("How many strikes per country?").await;
    assert_eq!(each.iter().map(|r| r[1].as_u64().unwrap()).sum::<u64>(), 300, "no row is lost or doubled: {each:?}");
    assert!(each.contains(&vec![json!("Italy"), json!(there)]) && each.contains(&vec![json!("not known"), json!(15)]), "{each:?}");
    // A number of airports would look like the answer.
    let asked = app.ask(&app.engine, "How many casualties per airport?", true).await.unwrap();
    assert!(asked.result.is_none() && asked.note.as_ref().is_some_and(|n| n.contains("casualties")), "{:?}", asked.note);
    let asked = app.ask(&app.engine, "What is a wildlife strike?", true).await.unwrap();
    assert_eq!(asked.note.as_deref(), Some("Wildlife strike: An aircraft hits an animal."));
}

#[tokio::test]
async fn a_column_that_writes_names_differently_is_read_with_their_list() {
    let tmp = tempfile::tempdir().unwrap();
    let known = ["Germany", "France", "Italy", "Austria", "Denmark", "Netherlands", "Switzerland", "Portugal"];
    let db = rusqlite::Connection::open(tmp.path().join("log.db")).unwrap();
    db.execute_batch("CREATE TABLE trips (id INTEGER PRIMARY KEY, goes_to TEXT, unit TEXT)").unwrap();
    let written = ["Germany*", "France", "Italy", "Austria", "Denmark", "Netherlands", "Switzerland", "Republic of Portugal", "Atlantis"];
    for i in 0..90 {
        db.execute("INSERT INTO trips VALUES (?,?,?)", (i as i64 + 1, written[i % 9], ["kg", "km", "ge", "xq", "zz"][i % 5])).unwrap();
    }
    let app = connect(tmp.path(), &[("log", "Log")]).await;
    let mut own = String::from("@prefix skos: <http://www.w3.org/2004/02/skos/core#> .\n<https://own.test/lands> a skos:ConceptScheme ; <http://purl.org/dc/terms/title> \"Lands\"@en .\n");
    for (i, name) in known.iter().enumerate() {
        own += &format!("<https://own.test/{i}> a skos:Concept ; skos:inScheme <https://own.test/lands> ; skos:notation \"{}\" ; skos:prefLabel \"{name}\"@en .\n", name[..2].to_uppercase());
    }
    app.import_rdf(invariant_semantic::export::read_any(own.as_bytes(), "own.ttl").unwrap(), "human:test", "Our lands").unwrap();
    app.start_building(false, "human:test").unwrap();
    let mut why = String::new();
    for _ in 0..6 {
        at_rest(&app).await;
        let waiting: Vec<_> = app.review.list().into_iter().filter(|p| p.status == Status::Pending && p.kind != invariant_semantic::review::ProposalKind::Ambiguity).collect();
        if waiting.is_empty() {
            break;
        }
        why += &waiting.iter().flat_map(|p| &p.evidence).map(|e| format!("{}: {}\n", e.label, e.detail)).collect::<String>();
        let ids: Vec<String> = waiting.into_iter().map(|p| p.id).collect();
        app.approve_and_publish(&ids, "human:test", None).await.unwrap();
    }
    assert!(why.contains("6 of 9 values") && why.contains("\"Germany*\" is Germany"), "it says how many fit: {why}");
    let one = async |sql: &str| app.engine.sql(sql, &Default::default(), 10, false).await.unwrap_or_else(|e| panic!("{sql}: {e:#}")).rows;
    assert_eq!(one("SELECT DISTINCT LABEL(goes_to) FROM log.main.trips WHERE goes_to = 'Germany*'").await, [[json!("Germany")]]);
    // One unit is the code of a land too, by chance.
    let unit = app.engine.sql("SELECT COUNT(ENTITY(unit)) FROM log.main.trips", &Default::default(), 10, false).await;
    assert!(unit.is_err_and(|e| format!("{e:#}").contains("no value dictionary")));
    // What is left is asked, with what it may mean.
    let asked = |value: &str| app.review.list().into_iter().find(|p| p.status == Status::Pending && p.payload["value"] == value).unwrap_or_else(|| panic!("{value} is asked")).payload;
    assert_eq!(asked("Republic of Portugal")["candidates"], json!([["https://own.test/7", "Portugal"]]));
    assert_eq!(asked("Atlantis")["candidates"], json!([]));
}

#[tokio::test]
async fn a_question_goes_several_steps_and_says_when_there_are_several_ways() {
    let tmp = tempfile::tempdir().unwrap();
    let lands = ["Germany", "France", "Italy", "Austria", "Denmark", "Spain", "Poland", "Portugal"];
    let db = rusqlite::Connection::open(tmp.path().join("shop.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE countries (id INTEGER PRIMARY KEY, name TEXT);
         CREATE TABLE ports (id INTEGER PRIMARY KEY, name TEXT, country_id INTEGER REFERENCES countries(id));
         CREATE TABLE voyages (id INTEGER PRIMARY KEY, start_port INTEGER REFERENCES ports(id), end_port INTEGER REFERENCES ports(id), days REAL);
         CREATE TABLE containers (id INTEGER PRIMARY KEY, weight REAL, port_id INTEGER REFERENCES ports(id));
         CREATE TABLE seals (id INTEGER PRIMARY KEY, broken INTEGER, container_id INTEGER REFERENCES containers(id))",
    )
    .unwrap();
    for (i, land) in lands.iter().enumerate() {
        db.execute("INSERT INTO countries VALUES (?,?)", (i as i64 + 1, land)).unwrap();
    }
    let port = |i: usize| format!("{} {}", ["Alma", "Brisa", "Corda", "Delfin", "Estrela"][i % 5], ["Harbour", "Quay", "Docks", "Terminal", "Wharf", "Pier", "Landing", "Basin"][i / 5]);
    for i in 0..40 {
        db.execute("INSERT INTO ports VALUES (?,?,?)", (101 + i as i64, port(i), (i % 8) as i64 + 1)).unwrap();
    }
    let (from, to) = (|i: usize| i * 7 % 40, |i: usize| i * 11 % 40 + usize::from(i.is_multiple_of(3)));
    for i in 0..200 {
        db.execute("INSERT INTO voyages VALUES (?,?,?,?)", (5_001 + i as i64, 101 + from(i) as i64, 101 + (to(i) % 40) as i64, i as f64 * 0.3)).unwrap();
        db.execute("INSERT INTO containers VALUES (?,?,?)", (70_001 + i as i64, i as f64 * 1.7, 101 + (i * 3 % 40) as i64)).unwrap();
    }
    for i in 0..500 {
        db.execute("INSERT INTO seals VALUES (?,?,?)", (900_001 + i as i64, i as i64 % 2, 70_001 + (i % 200) as i64)).unwrap();
    }
    let app = connect(tmp.path(), &[("shop", "Shop")]).await;
    app.find_relations().await.unwrap();
    app.start_building(false, "human:test").unwrap();
    for _ in 0..8 {
        at_rest(&app).await;
        let relations: Vec<String> = app.waiting_relations(None).into_iter().map(|p| p.id).collect();
        if !relations.is_empty() {
            app.accept_relations(&relations, "human:test").await.unwrap();
        }
        let ids: Vec<String> = app.review.list().into_iter().filter(|p| p.status == Status::Pending && p.kind != invariant_semantic::review::ProposalKind::Ambiguity).map(|p| p.id).collect();
        if ids.is_empty() {
            break;
        }
        app.approve_and_publish(&ids, "human:test", None).await.unwrap();
    }
    let asked = async |q: &str| {
        let a = app.ask(&app.engine, q, true).await.unwrap();
        (a.result.map(|r| r.rows).unwrap_or_default(), a.note.unwrap_or_default())
    };
    let is = |p: usize, land: usize| p % 40 % 8 == land;
    // From a table that is no thing itself: a seal is on a container, which is in a port.
    let seals = (0..500).filter(|i| is(i % 200 * 3 % 40, 1)).count();
    assert_eq!(asked("How many seals are in France?").await, (vec![vec![json!(seals)]], String::new()));
    let (each, _) = asked("How many seals per country?").await;
    assert_eq!((each.len(), each.iter().map(|r| r[1].as_u64().unwrap()).sum::<u64>()), (8, 500), "{each:?}");
    // Grouped by one thing and only those that lead to another.
    let (each, note) = asked("How many containers per port in France?").await;
    assert_eq!((each.len(), each.iter().map(|r| r[1].as_u64().unwrap()).sum::<u64>()), (5, 25), "{each:?} {note}");
    let (each, note) = asked("How many seals per broken at ports in France?").await;
    assert_eq!(each.iter().map(|r| r[1].as_u64().unwrap()).sum::<u64>(), seals as u64, "{each:?} {note}");
    assert!(each.len() <= 2, "by broken and not by port: {each:?}");
    // Where a voyage starts is not where it ends.
    let (rows, note) = asked("How many voyages are in France?").await;
    assert!(rows.is_empty() && note.contains("several ways") && note.contains("start_port") && note.contains("end_port"), "{rows:?} {note}");
    let start = (0..200).filter(|i| is(from(*i), 1)).count();
    let end = (0..200).filter(|i| is(to(*i), 1)).count();
    assert_eq!(asked("How many voyages have a start in France?").await, (vec![vec![json!(start)]], String::new()));
    assert_eq!(asked("How many voyages have their end in France?").await, (vec![vec![json!(end)]], String::new()));
    // The same for a port that both columns hold.
    let (rows, note) = asked(&format!("How many voyages with {}?", port(7))).await;
    assert!(rows.is_empty() && note.contains("start_port") && note.contains("end_port"), "{rows:?} {note}");
    assert_eq!(asked(&format!("How many voyages end at {}?", port(7))).await, (vec![vec![json!((0..200).filter(|i| to(*i) % 40 == 7).count())]], String::new()));
    // A word that names a column but says nothing about the answer is not passed over.
    let (rows, note) = asked("How many broken seals are in France?").await;
    assert!(rows.is_empty() && note.contains("broken"), "{rows:?} {note}");
    // The vocabulary has more names for a kind of things. They count more than a name in the data that
    // is only a part of them: this is no question about the port.
    let words = format!(
        r#"@prefix owl: <http://www.w3.org/2002/07/owl#> . @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> . @prefix skos: <http://www.w3.org/2004/02/skos/core#> .
        <https://words.test/Voyage> a owl:Class ; rdfs:label "Voyage"@en ; skos:altLabel "Sailing"@en, "{} trip"@en ; rdfs:comment "A ship goes from one port to another."@en ."#,
        port(0)
    );
    app.import_rdf(invariant_semantic::export::read_any(words.as_bytes(), "words.ttl").unwrap(), "human:test", "Words").unwrap();
    assert_eq!(asked("How many sailings are there?").await, (vec![vec![json!(200)]], String::new()));
    assert_eq!(asked(&format!("How many {} trips are there?", port(0))).await, (vec![vec![json!(200)]], String::new()));
    let (_, note) = asked("What is a sailing?").await;
    assert_eq!(note, "Voyage: A ship goes from one port to another.");
    // "By" can go before a name too, and then it does not group.
    let (each, note) = asked(&format!("How many containers by {} per country?", port(0))).await;
    assert_eq!(each, vec![vec![json!("Germany"), json!((0..200).filter(|i| i * 3 % 40 == 0).count())]], "{note}");
}
