use super::*;
use invariant_api::auth::Scope;
use invariant_api::testing::{caller, state};
use invariant_query::sources::SourceConfig;
use invariant_semantic::metrics::MetricSpec;
use invariant_semantic::model::SourceKind;
use invariant_semantic::pages::PageSpec;
use invariant_semantic::review::Status;
use std::collections::BTreeMap;

/// What `tools/list` and `tools/call` answer, without the envelope.
async fn handle(s: &AppState, c: &Caller, method: &str, params: Value) -> Result<Value, (i32, String)> {
    let done = match method {
        "tools/list" => listed(c).map(|tools| json!({"tools": tools})),
        _ => run_tool(s, c, params["name"].as_str().unwrap_or_default(), params["arguments"].clone()).await.map(|r| json!(r)),
    };
    done.map_err(|e| (e.code.0, e.message.into_owned()))
}

async fn run(s: &AppState, c: &Caller, name: &str, args: Value) -> Value {
    let reply = handle(s, c, "tools/call", json!({"name": name, "arguments": args})).await.unwrap();
    assert_eq!(reply["isError"], false, "{name}: {}", reply["content"]);
    let data = &reply["structuredContent"];
    assert_eq!(data["revision"], s.app.ks.head(), "{name}");
    data.clone()
}

#[tokio::test]
async fn discovery_and_dispatch_share_scope_checks() {
    let s = state();
    for (scope, names, forbidden) in [(Scope::Read, &["search", "describe", "resolve"][..], "query"), (Scope::Query, &["query", "explain", "export"][..], "describe")] {
        let c = caller(&s, vec![scope]);
        let listed = handle(&s, &c, "tools/list", json!({})).await.unwrap();
        let tools = listed["tools"].as_array().unwrap();
        assert_eq!(tools.iter().map(|t| t["name"].as_str().unwrap()).collect::<Vec<_>>(), names);
        for tool in tools {
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            assert_eq!(tool["annotations"]["readOnlyHint"], true);
            assert_eq!(tool["_meta"]["securitySchemes"][0]["scopes"], json!([scope.as_str()]));
        }
        let err = handle(&s, &c, "tools/call", json!({"name":forbidden,"arguments":{}})).await.unwrap();
        assert_eq!(err["isError"], true);
        assert!(err["_meta"]["mcp/www_authenticate"][0].as_str().unwrap().contains("insufficient_scope"));
    }
    let c = caller(&s, vec![Scope::Query]);
    let (code, hint) = handle(&s, &c, "tools/call", json!({"name":"ask","arguments":{"question":"How many purchases?"}})).await.unwrap_err();
    assert_eq!(code, -32602);
    assert!(hint.contains("use query"));
    for args in [
        json!({"language": "hybrid", "query": "SELECT 1"}),
        json!({"language": "sql", "query": "SELECT 1", "max_rows": 0}),
        json!({"language": "sql", "query": "DELETE FROM example"}),
        json!({"language": "sparql", "query": "SELECT * WHERE { SQL_TABLE(\"DELETE FROM example\") }"}),
        json!({"language": "sparql", "query": "CLEAR ALL"}),
    ] {
        assert!(call(&s, &c, "query", args.clone()).await.is_err(), "{args}");
    }
}

#[tokio::test]
async fn hybrid_queries_bind_parameters_and_keep_native_results() {
    let s = state();
    let c = caller(&s, vec![Scope::Query]);
    let sql = run(
        &s,
        &c,
        "query",
        json!({
            "language": "sql", "params": {"low": 1}, "max_rows": 1,
            "query": "SELECT n FROM SPARQL_TABLE('SELECT ?n WHERE { VALUES ?n { 1 2 3 } }') WHERE n > $low ORDER BY n"
        }),
    )
    .await;
    assert_eq!(sql["rows"], json!([[2]]));
    assert_eq!(sql["row_count"], 1);
    assert_eq!(sql["truncated"], true);
    let sparql = run(
        &s,
        &c,
        "query",
        json!({
            "language": "sparql", "params": {"low": 1}, "max_rows": 1,
            "query": "SELECT ?n WHERE { SQL_TABLE(\"SELECT 1 AS n UNION ALL SELECT 2 UNION ALL SELECT 3\") FILTER(?n > ?low) } ORDER BY ?n"
        }),
    )
    .await;
    assert_eq!(sparql["result"]["results"]["bindings"][0]["n"]["value"], "2");
    assert_eq!(sparql["row_count"], 2);
    assert_eq!(sparql["returned"], 1);
    assert_eq!(sparql["truncated"], true);
    let boolean = run(&s, &c, "query", json!({"language":"sparql", "query":"ASK { GRAPH ?g { ?s ?p ?o } }"})).await;
    assert_eq!(boolean["result"]["boolean"], true);
    let graph = run(
        &s,
        &c,
        "query",
        json!({
            "language":"sparql", "query":"CONSTRUCT { <urn:s> <urn:p> ?n } WHERE { VALUES ?n { 1 2 } }", "max_rows":1
        }),
    )
    .await;
    assert_eq!(graph["result"]["nquads"].as_str().unwrap().lines().count(), 1);
    assert_eq!(graph["row_count"], 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn published_discovery_to_definition_and_live_data() {
    let s = state();
    let c = caller(&s, vec![Scope::Read, Scope::Query]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("03_gold");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("orders.csv"), "id,revenue\n1,42.0\n2,10.0\n").unwrap();
    let cfg = SourceConfig {
        id: "test".into(),
        kind: SourceKind::Lakehouse,
        title: "Demo".into(),
        domain: "sales".into(),
        schema_domains: BTreeMap::new(),
        schemas: vec![],
        selected_tables: None,
        excluded_columns: vec![],
        settings: BTreeMap::from([("path".into(), tmp.path().to_str().unwrap().into()), ("catalog".into(), "demo".into())]),
    };
    assert!(s.app.upsert_source(cfg, None).await.unwrap().connected);
    let table = s.app.source_meta("test").unwrap().tables.remove(0);
    let iri = s.app.ks.iris.table(&table.table).into_string();
    let p = s
        .app
        .propose_page(
            PageSpec {
                title: "Sales order".into(),
                definition: "An order placed by a customer.".into(),
                domain: "sales".into(),
                synonyms: vec!["Purchase".into()],
                held_in: vec![iri.clone()],
                status: "published".into(),
                ..Default::default()
            },
            "test",
        )
        .unwrap();
    let m = s
        .app
        .propose_metric(
            MetricSpec {
                title: "Total revenue".into(),
                definition: "Sum of sales revenue.".into(),
                domain: "sales".into(),
                sql: "SELECT SUM(revenue) FROM test.\"03_gold\".orders".into(),
                ..Default::default()
            },
            "test",
        )
        .await
        .unwrap();
    for id in [&p.id, &m.id] {
        s.app.decide(id, true, "test", None, None).unwrap();
    }
    s.app.publish("test", None).await.unwrap();
    let metrics = run(&s, &c, "search", json!({"kind":"metric","domain":"sales"})).await;
    assert_eq!(metrics["results"][0]["use"], "METRIC(total_revenue)");
    assert_eq!(run(&s, &c, "search", json!({"kind":"metric","domain":"hr"})).await["total"], 0);
    let first = run(&s, &c, "search", json!({"kind":"concept", "limit":1})).await;
    let second = run(&s, &c, "search", json!({"kind":"concept", "limit":1, "offset":first["next_offset"]})).await;
    assert_ne!(first["results"][0]["id"], second["results"][0]["id"]);
    // Several things at once, each said to match as well as it does.
    let found = run(&s, &c, "search", json!({"queries":["sales orders", "purchase", "totl revenu", "unicorn"]})).await;
    let hit = |asked: &str| found["results"].as_array().unwrap().iter().find(|r| r["query"] == asked).unwrap();
    assert_eq!((&hit("sales orders")["match"], &hit("purchase")["match"], &hit("purchase")["matched"]), (&json!("spelling"), &json!("synonym"), &json!("Purchase")), "{found}");
    assert_eq!((&hit("totl revenu")["match"], &hit("totl revenu")["use"], &hit("totl revenu")["can_query"]), (&json!("fuzzy"), &json!("METRIC(total_revenue)"), &json!(true)), "{found}");
    assert_eq!(found["queries"][3], json!({"query":"unicorn","total":0}));
    let by_id = run(&s, &c, "describe", json!({"id": hit("purchase")["id"]})).await;
    assert_eq!(by_id["page"]["title"], "Sales order");
    let reader = caller(&s, vec![Scope::Read]);
    assert_eq!(run(&s, &reader, "search", json!({"queries":["purchase"]})).await["results"][0]["can_query"], false);
    let tables = run(&s, &c, "search", json!({"kind":"table", "queries":["orders"]})).await;
    assert!(iri.ends_with(tables["results"][0]["id"].as_str().unwrap()), "{tables}");
    let schema = run(&s, &c, "describe", json!({"name":"test.03_gold.orders"})).await;
    assert_eq!(schema["columns"][1]["name"], "revenue");
    let rows = run(&s, &c, "query", json!({"language":"sql", "query":format!("SELECT COUNT(*) AS n FROM {}",schema["sql_name"].as_str().unwrap())})).await;
    assert_eq!(rows["rows"], json!([[2]]));
    let page = run(&s, &c, "describe", json!({"name":"purchase", "provenance":true})).await;
    assert_eq!(page["page"]["title"], "Sales order");
    assert!(page["graphs"].is_object());
    assert_eq!(page["page"]["definition"], "An order placed by a customer.");
    let calculation = metrics["results"][0]["use"].as_str().unwrap();
    let base = schema["sql_name"].as_str().unwrap();
    let total = run(&s, &c, "query", json!({"language":"sql", "query":format!("SELECT {calculation} AS total FROM {base}")})).await;
    assert_eq!(total["rows"][0][0].as_f64(), Some(52.0));
    let why = run(&s, &c, "explain", json!({"language":"sql", "query":format!("SELECT {calculation} AS total FROM {base}")})).await;
    assert_eq!((why["tables"].as_array().unwrap().len(), why["metrics"].as_array().unwrap().len()), (1, 1), "{why}");
    // The same word in another domain: the assistant has to ask, and can name both.
    let other = s
        .app
        .propose_page(PageSpec { title: "Purchase".into(), definition: "Something the office buys.".into(), domain: "office".into(), status: "published".into(), ..Default::default() }, "test")
        .unwrap();
    s.app.decide(&other.id, true, "test", None, None).unwrap();
    s.app.publish("test", None).await.unwrap();
    let both = run(&s, &c, "describe", json!({"name":"purchase"})).await;
    let mut domains: Vec<&str> = both["candidates"].as_array().unwrap().iter().map(|c| c["domain"].as_str().unwrap()).collect();
    domains.sort_unstable();
    assert!(both["status"] == "ambiguous" && domains == ["office", "sales"], "{both}");
    // Two definitions under one name: both come first, and the assistant is told to ask.
    for (domain, definition) in [("finance", "Customer with a paid invoice in the last 90 days."), ("sales", "Customer with an order in the last 60 days.")] {
        let p =
            s.app.propose_page(PageSpec { title: "Active customer".into(), definition: definition.into(), domain: domain.into(), status: "published".into(), ..Default::default() }, "test").unwrap();
        s.app.decide(&p.id, true, "test", None, None).unwrap();
        // Published one by one: the second then sees that its address is taken.
        s.app.publish("test", None).await.unwrap();
    }
    let two = run(&s, &c, "search", json!({"queries":["active customer"]})).await;
    let mut found: Vec<(&str, &str)> = two["results"].as_array().unwrap().iter().filter(|r| r["match"] == "exact").map(|r| (r["domain"].as_str().unwrap(), r["summary"].as_str().unwrap())).collect();
    found.sort_unstable();
    assert_eq!(found, [("finance", "Customer with a paid invoice in the last 90 days"), ("sales", "Customer with an order in the last 60 days")], "{two}");
    assert!(two["hint"].as_str().is_some_and(|h| h.contains("finance") && h.contains("sales")), "{two}");
    let export = run(&s, &c, "export", json!({"subjects":[page["iri"]]})).await;
    assert_eq!(export["validation"]["ok"], true);
    assert!(run(&s, &c, "search", json!({"kind":"layer"})).await["total"].as_u64().unwrap() > 0);
    assert_eq!(run(&s, &c, "resolve", json!({"value":"DE"})).await["status"], "ambiguous");
}

/// Sends one request as a client of 2026-07-28 does; `change` may spoil it.
/// What somebody said a column means is told with the table and with the thing.
#[tokio::test(flavor = "multi_thread")]
async fn properties_are_told_with_tables_and_entities() {
    let s = state();
    let c = caller(&s, vec![Scope::Read, Scope::Query]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("raw");
    std::fs::create_dir(&dir).unwrap();
    let rows: String = (1..=12).map(|i| format!("H{i:03},Harbour {i},{}\n", i * 25)).collect();
    std::fs::write(dir.join("harbours.csv"), format!("harbour_code,name,berths\n{rows}")).unwrap();
    let cfg: SourceConfig = serde_json::from_value(json!({"id": "test", "kind": "lakehouse", "title": "Ports", "domain": "sea", "settings": {"path": tmp.path(), "catalog": "demo"}})).unwrap();
    assert!(s.app.upsert_source(cfg, None).await.unwrap().connected);
    let table = s.app.source_meta("test").unwrap().tables.remove(0);
    let iri = s.app.ks.iris.table(&table.table).into_string();
    let chosen = serde_json::from_value(json!({"title": "Harbours", "tables": [{"table": iri, "on": true, "roles": {"key": "harbour_code", "name": "name"}, "because": ""}]})).unwrap();
    let found = s.app.entity_types().into_iter().find(|t| t.tables.iter().any(|l| l.table == iri)).map(|t| t.slug);
    let slug = s.app.choose_entity_type(found.as_deref(), chosen).unwrap();
    s.app.start_entities(vec![slug.clone()], Some("test".into())).unwrap();
    while s.app.entity_progress().running {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let agree = |ids: Vec<String>| {
        let app = s.app.clone();
        async move { app.approve_and_publish(&ids, "reviewer", None).await.unwrap() }
    };
    agree(s.app.review.list().into_iter().filter(|p| p.status == Status::Pending).map(|p| p.id).collect()).await;
    let spec = serde_json::from_value(json!({"title": "Berths", "role": "attribute", "datatype": "integer", "columns": [format!("{iri}/berths")]})).unwrap();
    let p = s.app.propose_property(&slug, spec, "test").await.unwrap();
    agree(vec![p.id]).await;
    let told = run(&s, &c, "describe", json!({"name": "test.raw.harbours"})).await;
    let berths = told["columns"].as_array().unwrap().iter().find(|c| c["name"] == "berths").unwrap();
    assert_eq!(berths["maps_to"][0]["title"], "Berths", "{berths}");
    let one = run(&s, &c, "describe", json!({"name": "Harbour 3"})).await;
    assert!(one["properties"].as_array().unwrap().iter().any(|f| f["title"] == "Berths" && f["value"] == "75"), "{}", one["properties"]);
}

async fn modern(s: &AppState, c: &Caller, method: &str, mut params: Value, change: impl Fn(&mut HeaderMap, &mut Value)) -> (StatusCode, HeaderMap, Value) {
    params["_meta"] =
        json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}, "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"}});
    let mut headers = HeaderMap::new();
    headers.insert("mcp-protocol-version", "2026-07-28".parse().unwrap());
    headers.insert("mcp-method", method.parse().unwrap());
    if let Some(name) = params["name"].as_str().or_else(|| params["uri"].as_str().filter(|_| method == "resources/read")) {
        headers.insert("mcp-name", name.parse().unwrap());
    }
    let mut msg = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    change(&mut headers, &mut msg);
    let r = respond(s, c, &headers, msg.to_string().as_bytes()).await;
    let (status, headers) = (r.status(), r.headers().clone());
    let body = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
    (status, headers, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn requests_of_2026_07_28_describe_themselves() {
    let s = state();
    let c = caller(&s, vec![Scope::Query]);
    let as_is = |_: &mut HeaderMap, _: &mut Value| {};
    let (status, headers, found) = modern(&s, &c, "server/discover", json!({}), as_is).await;
    let r = &found["result"];
    assert_eq!((status, &r["resultType"], &r["cacheScope"]), (StatusCode::OK, &json!("complete"), &json!("private")));
    assert_eq!(r["supportedVersions"][0], "2026-07-28");
    assert!(r["ttlMs"].is_u64() && r["capabilities"]["tools"].is_object());
    assert_eq!(r["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "invariant");
    assert!(!headers.contains_key("mcp-session-id"));

    let (_, _, listed) = modern(&s, &c, "tools/list", json!({}), as_is).await;
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 3);
    assert!(listed["result"]["ttlMs"].is_u64());
    let one = json!({"name": "query", "arguments": {"language": "sql", "query": "SELECT 1 AS n"}});
    let (status, _, called) = modern(&s, &c, "tools/call", one.clone(), |h, _| {
        h.insert("mcp-name", "=?base64?cXVlcnk=?=".parse().unwrap());
    })
    .await;
    assert_eq!((status, &called["result"]["structuredContent"]["rows"]), (StatusCode::OK, &json!([[1]])));
    assert_eq!(called["result"]["resultType"], "complete");

    // A missing right is said in the header too.
    let (status, headers, _) = modern(&s, &c, "tools/call", json!({"name": "describe", "arguments": {}}), as_is).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(headers[header::WWW_AUTHENTICATE].to_str().unwrap().contains("scope=\"read\""));

    type Change = fn(&mut HeaderMap, &mut Value);
    let wrong: [(&str, Change, u16, i64); 8] = [
        (
            "other method",
            |h, _| {
                h.insert("mcp-method", "tools/list".parse().unwrap());
            },
            400,
            -32020,
        ),
        (
            "no name",
            |h, _| {
                h.remove("mcp-name");
            },
            400,
            -32020,
        ),
        (
            "no version header",
            |h, _| {
                h.remove("mcp-protocol-version");
            },
            400,
            -32020,
        ),
        (
            "no capabilities",
            |_, m| {
                m["params"]["_meta"].as_object_mut().unwrap().remove("io.modelcontextprotocol/clientCapabilities");
            },
            400,
            -32602,
        ),
        (
            "no _meta",
            |_, m| {
                m["params"].as_object_mut().unwrap().remove("_meta");
            },
            400,
            -32602,
        ),
        ("null id", |_, m| m["id"] = Value::Null, 400, -32600),
        ("a batch", |_, m| *m = json!([m.clone()]), 400, -32600),
        (
            "unknown tool",
            |h, m| {
                m["params"]["name"] = json!("nothing");
                h.insert("mcp-name", "nothing".parse().unwrap());
            },
            200,
            -32602,
        ),
    ];
    for (what, change, status, code) in wrong {
        let (got, _, body) = modern(&s, &c, "tools/call", one.clone(), change).await;
        assert_eq!((got.as_u16(), &body["error"]["code"]), (status, &json!(code)), "{what}: {body}");
    }
    let (status, _, body) = modern(&s, &c, "tools/list", json!({}), |h, m| {
        h.insert("mcp-protocol-version", "2099-01-01".parse().unwrap());
        m["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2099-01-01");
    })
    .await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::BAD_REQUEST, &json!(-32022)));
    assert_eq!((&body["error"]["data"]["requested"], &body["error"]["data"]["supported"][0]), (&json!("2099-01-01"), &json!("2026-07-28")));
    let (status, _, body) = modern(&s, &c, "ping", json!({}), as_is).await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::NOT_FOUND, &json!(-32601)));
    let (status, _, _) = modern(&s, &c, "notifications/cancelled", json!({}), |_, m| {
        m.as_object_mut().unwrap().remove("id");
    })
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn clients_of_earlier_versions_still_connect() {
    let s = state();
    let c = caller(&s, vec![Scope::Read]);
    let send = |version: Option<&'static str>, msg: Value| {
        let (s, c) = (&s, &c);
        async move {
            let mut headers = HeaderMap::new();
            if let Some(v) = version {
                headers.insert("mcp-protocol-version", v.parse().unwrap());
            }
            let r = respond(s, c, &headers, msg.to_string().as_bytes()).await;
            assert_eq!(r.status(), StatusCode::OK);
            serde_json::from_slice::<Value>(&axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap()).unwrap()
        }
    };
    let hello = |v: &str| json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": v, "capabilities": {}, "clientInfo": {"name": "old", "version": "1"}}});
    assert_eq!(send(None, hello("2025-06-18")).await["result"]["protocolVersion"], "2025-06-18");
    // `initialize` cannot select a version that has no `initialize`.
    assert_eq!(send(None, hello("2026-07-28")).await["result"]["protocolVersion"], "2025-11-25");
    for v in [None, Some("2025-03-26"), Some("2025-11-25")] {
        let listed = send(v, json!({"jsonrpc": "2.0", "id": "a", "method": "tools/list"})).await;
        assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 3);
        assert!(listed["result"].get("resultType").is_none());
    }
}

#[test]
fn only_this_server_and_this_machine_may_be_the_origin() {
    let s = state();
    for (origin, ok) in [
        ("https://invariant.test", true),
        ("http://localhost:5173", true),
        ("http://127.0.0.1", true),
        ("http://[::1]:80", true),
        ("http://localhost.example.com", false),
        ("http://127.0.0.1.example.com:80", false),
        ("https://example.com", false),
        ("null", false),
    ] {
        assert_eq!(origin_ok(&s, &HeaderMap::from_iter([(header::ORIGIN, origin.parse().unwrap())])), ok, "{origin}");
    }
}

/// The skill comes with the server, to clients of the extension and to those of resources only.
#[tokio::test]
async fn the_server_gives_its_skill() {
    use sha2::{Digest, Sha256};
    let s = state();
    let c = caller(&s, vec![Scope::Read]);
    let as_is = |_: &mut HeaderMap, _: &mut Value| {};
    let ask = async |method: &str, params: Value| modern(&s, &c, method, params, as_is).await.2;
    let found = ask("server/discover", json!({})).await;
    assert!(found["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/skills"].is_object(), "{found}");
    assert!(found["result"]["capabilities"]["resources"].is_object(), "{found}");
    let listed = ask("skills/list", json!({})).await;
    let skill = &listed["result"]["skills"][0];
    assert_eq!((&listed["result"]["resultType"], &listed["result"]["cacheScope"], &skill["frontmatter"]["name"]), (&json!("complete"), &json!("private"), &json!("ask-invariant")), "{listed}");
    assert!(listed["result"]["ttlMs"].is_u64() && skill["frontmatter"]["description"].as_str().is_some_and(|d| !d.is_empty()), "{listed}");
    let uri = skill["uri"].as_str().unwrap();
    assert_eq!(&ask("skills/get", json!({"uri": uri})).await["result"]["skill"], skill);
    let read = ask("resources/read", json!({"uri": uri})).await;
    let text = read["result"]["contents"][0]["text"].as_str().unwrap_or_else(|| panic!("{read}"));
    let digest: String = Sha256::digest(text).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!((&skill["resources"][0]["digest"], &skill["resources"][0]["size"]), (&json!(format!("sha256:{digest}")), &json!(text.len())));
    assert_eq!(ask("resources/list", json!({})).await["result"]["resources"][0]["uri"], uri);
    for method in ["skills/get", "resources/read"] {
        let refused = ask(method, json!({"uri": "skill://other/SKILL.md"})).await;
        assert_eq!(refused["error"]["code"], -32602, "{method}: {refused}");
    }
}

/// The tool tester of the web app asks with the session of whoever is signed in.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_takes_a_token_or_the_session_of_the_app() {
    let s = state();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}/mcp", listener.local_addr().unwrap());
    let routes = invariant_api::guarded(routes(), &s).with_state(s.clone());
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let ask = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let http = reqwest::Client::new();
    let post = || http.post(&at).json(&ask);
    assert_eq!(post().send().await.unwrap().status(), StatusCode::UNAUTHORIZED.as_u16());
    let token = s.auth.issue("program", vec![Scope::Read], "test", None, "app").unwrap().token;
    assert_eq!(post().bearer_auth(&token).send().await.unwrap().status(), StatusCode::OK.as_u16());
    assert_eq!(post().header("cookie", "invariant_session=made-up").header("sec-fetch-site", "cross-site").send().await.unwrap().status(), StatusCode::FORBIDDEN.as_u16());
}
