//! The published graph for standard clients: the SPARQL 1.1 Protocol (`/sparql`, queries only)
//! with its Service Description, the SPARQL 1.1 Graph Store HTTP Protocol (`/rdf-graph-store`,
//! reading only) and a DCAT 3 catalogue, which describes the base IRI.

use crate::auth::Scope;
use crate::iri::{RDF_TYPES, choose, rdf_response, resource_response};
use crate::state::{ApiError, AppState, Caller};
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use invariant_core::graph::Lookup;
use invariant_core::vocab::{dcat, dct, dec, enc, rdf};
use invariant_semantic::export;
use invariant_semantic::oxigraph::io::RdfFormat;
use invariant_semantic::oxigraph::model::*;
use invariant_semantic::oxigraph::sparql::results::{QueryResultsFormat, QueryResultsSerializer};
use invariant_semantic::store::{Dataset, SparqlOutput};

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new().route("/sparql", get(sparql_get).post(sparql_post)).route("/rdf-graph-store", get(graph_store))
}

const RESULTS: [(&str, QueryResultsFormat, bool); 5] = [
    ("application/sparql-results+json", QueryResultsFormat::Json, true),
    ("application/sparql-results+xml", QueryResultsFormat::Xml, true),
    ("text/csv", QueryResultsFormat::Csv, true),
    ("text/tab-separated-values", QueryResultsFormat::Tsv, true),
    ("application/json", QueryResultsFormat::Json, false),
];

fn bad(what: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, what.into()).into_response()
}

/// Form fields in order; a field may be there more than once.
fn fields(form: &[u8]) -> Vec<(String, String)> {
    let decoded = |s: &str| dec(&s.replace('+', " "));
    String::from_utf8_lossy(form).split('&').filter(|s| !s.is_empty()).map(|p| p.split_once('=').unwrap_or((p, ""))).map(|(k, v)| (decoded(k), decoded(v))).collect()
}

fn all<'a>(fields: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> {
    fields.iter().filter(move |(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// The graphs that the request names for its query, if it names any.
fn dataset(fields: &[(String, String)]) -> Result<Option<Dataset>, String> {
    let graphs = |name| all(fields, name).map(|g| NamedNode::new(g).map_err(|_| format!("{name} is not an absolute IRI: {g}"))).collect::<Result<Vec<_>, _>>();
    let d = Dataset { default: graphs("default-graph-uri")?, named: graphs("named-graph-uri")? };
    Ok((d != Dataset::default()).then_some(d))
}

async fn sparql_get(State(s): State<AppState>, c: Caller, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let fields = fields(raw.unwrap_or_default().as_bytes());
    if fields.is_empty() {
        // Without a query the endpoint describes itself (SPARQL 1.1 Service Description, 2).
        return match c.require(Scope::Read).or_else(|_| c.require(Scope::Query)) {
            Ok(()) => described(&s, &headers, &service_description(&s), &format!("{}/sparql", s.public_url)),
            Err(e) => e.into_response(),
        };
    }
    run(&s, &c, &headers, &fields, None).await
}

async fn sparql_post(State(s): State<AppState>, c: Caller, headers: HeaderMap, RawQuery(raw): RawQuery, body: Bytes) -> Response {
    let ct = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let update = || (StatusCode::FORBIDDEN, "SPARQL Update is not accepted: the graph changes only through reviewed revisions").into_response();
    let in_url = fields(raw.unwrap_or_default().as_bytes());
    match ct.as_str() {
        "application/sparql-query" => match std::str::from_utf8(&body) {
            Ok(query) => run(&s, &c, &headers, &in_url, Some(query)).await,
            Err(_) => bad("the query is not UTF-8"),
        },
        "application/x-www-form-urlencoded" => {
            let form = fields(&body);
            if all(&form, "update").next().is_some() { update() } else { run(&s, &c, &headers, &form, None).await }
        }
        "application/sparql-update" => update(),
        _ => (StatusCode::UNSUPPORTED_MEDIA_TYPE, "use application/sparql-query or application/x-www-form-urlencoded").into_response(),
    }
}

async fn run(s: &AppState, c: &Caller, headers: &HeaderMap, fields: &[(String, String)], body: Option<&str>) -> Response {
    if let Err(e) = c.require(Scope::Query) {
        return e.into_response();
    }
    let queries: Vec<&str> = body.into_iter().chain(all(fields, "query")).collect();
    let [query] = queries[..] else { return bad("send exactly one query") };
    let dataset = match dataset(fields) {
        Ok(d) => d,
        Err(e) => return bad(e),
    };
    let params = Default::default();
    if let Err(e) = s.app.ready_for(query).await {
        return (StatusCode::SERVICE_UNAVAILABLE, format!("{e:#}")).into_response();
    }
    let engine = c.engine(&s.app);
    let out = match engine.sparql_answer_in(query, &params, dataset.as_ref()).await {
        Ok(a) => a.out,
        Err(e) => {
            // 400 is for a query that cannot be right; one that is right and failed is a 500.
            let status = if engine.check_sparql(query, &params).await.is_ok() { StatusCode::INTERNAL_SERVER_ERROR } else { StatusCode::BAD_REQUEST };
            return (status, format!("{e:#}")).into_response();
        }
    };
    if let SparqlOutput::Graph { nquads, .. } = &out {
        return match invariant_semantic::store::parse_nquads(nquads) {
            Ok(quads) => described(s, headers, &quads, &format!("{}/sparql", s.public_url)),
            Err(e) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")).into_response(),
        };
    }
    let format = choose(headers, &RESULTS, QueryResultsFormat::Json).unwrap_or(QueryResultsFormat::Json);
    match written(&out, format) {
        Ok(bytes) => resource_response(([(header::CONTENT_TYPE, format.media_type())], bytes)),
        Err(e) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// An answer in one of the formats for results; a graph as N-Quads.
pub(crate) fn written(out: &SparqlOutput, format: QueryResultsFormat) -> std::io::Result<Vec<u8>> {
    let to = QueryResultsSerializer::from_format(format);
    match out {
        SparqlOutput::Graph { nquads, .. } => Ok(nquads.clone().into_bytes()),
        SparqlOutput::Boolean { value } => to.serialize_boolean_to_writer(vec![], *value),
        SparqlOutput::Table(t) => {
            let names: Vec<Variable> = t.variables.iter().map(|v| Variable::new_unchecked(v.as_str())).collect();
            let mut w = to.serialize_solutions_to_writer(vec![], names.clone())?;
            for row in &t.rows {
                w.serialize(names.iter().zip(row).filter_map(|(n, v)| Some((n, v.as_ref()?))))?;
            }
            w.finish()
        }
    }
}

/// RDF in the format the client prefers, Turtle if it does not matter.
fn described(s: &AppState, headers: &HeaderMap, quads: &[Quad], iri: &str) -> Response {
    let mut offers: Vec<_> = RDF_TYPES.iter().map(|(m, f)| (*m, *f, true)).collect();
    offers.push(("application/json", export::jsonld_format(), false));
    resource_response(rdf_response(&s.app.ks.iris, quads, choose(headers, &offers, RdfFormat::Turtle).unwrap_or(RdfFormat::Turtle), iri))
}

/// Reading named graphs and the union of all of them. Writing is answered with 405.
async fn graph_store(State(s): State<AppState>, c: Caller, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let fields = fields(raw.unwrap_or_default().as_bytes());
    let system = format!("{}graph/system/", s.app.ks.iris.base);
    let named: Vec<&str> = all(&fields, "graph").collect();
    let whole = all(&fields, "default").count();
    // One graph is a description; all of them together are an export.
    if let Err(e) = c.require(if whole > 0 { Scope::Query } else { Scope::Read }) {
        return resource_response(e);
    }
    let v = s.app.ks.read();
    let quads: Vec<Quad> = match (&named[..], whole) {
        ([], 1) => v.store.iter().flatten().filter(|q| !matches!(&q.graph_name, GraphName::NamedNode(g) if g.as_str().starts_with(&system))).collect(),
        ([g], 0) => {
            let Ok(g) = NamedNode::new(*g) else { return resource_response(bad(format!("graph is not an absolute IRI: {g}"))) };
            if g.as_str().starts_with(&system) || !v.store.contains_named_graph(&g).unwrap_or(false) {
                return resource_response(ApiError::not_found(format!("there is no graph {}", g.as_str())));
            }
            v.store.quads_for_pattern(None, None, None, Some(g.as_ref().into())).flatten().collect()
        }
        _ => return resource_response(bad("name one graph with ?graph=<IRI>, or use ?default for all of them together")),
    };
    drop(v);
    // The protocol speaks of one graph, so no graph names are sent.
    let triples: Vec<Quad> = quads.into_iter().map(|q| Triple::from(q).in_graph(GraphName::DefaultGraph)).collect();
    described(&s, &headers, &triples, &format!("{}/rdf-graph-store?{}", s.public_url, named.first().map_or("default".to_string(), |g| format!("graph={}", enc(g)))))
}

/// The published graphs with their titles.
fn graphs(s: &AppState) -> Vec<(NamedNode, String)> {
    let system = format!("{}graph/system/", s.app.ks.iris.base);
    let mut out: Vec<_> = s.app.ks.graphs().into_iter().filter(|g| !g.as_str().starts_with(&system)).collect();
    out.sort();
    let v = s.app.ks.read();
    out.into_iter()
        .map(|g| {
            let title = v.store.text(g.as_str(), dct::TITLE).unwrap_or_else(|| g.as_str().to_string());
            (g, title)
        })
        .collect()
}

fn text(s: &str) -> String {
    Literal::new_simple_literal(s).to_string()
}

const PREFIXES: &str = "@prefix sd: <http://www.w3.org/ns/sparql-service-description#> .\n@prefix dcat: <http://www.w3.org/ns/dcat#> .\n@prefix dct: <http://purl.org/dc/terms/> .\n@prefix inv: <https://w3id.org/invariant/ns#> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

fn turtle(body: String) -> Vec<Quad> {
    export::parse_rdf(format!("{PREFIXES}{body}").as_bytes(), RdfFormat::Turtle).unwrap_or_else(|e| {
        tracing::error!("a description is not valid Turtle: {e:#}");
        vec![]
    })
}

pub fn service_description(s: &AppState) -> Vec<Quad> {
    let formats: Vec<String> = RESULTS.iter().filter(|r| r.2).map(|r| r.1.iri()).chain(RDF_TYPES.iter().map(|r| r.1.iri())).map(|f| format!("<{f}>")).collect();
    let mut out = format!(
        "<{0}/sparql> a sd:Service ; sd:endpoint <{0}/sparql> ; sd:supportedLanguage sd:SPARQL11Query ; sd:feature sd:UnionDefaultGraph ; sd:languageExtension inv:SqlTable ; sd:resultFormat {1} ; sd:defaultDataset _:all .\n_:all a sd:Dataset ; sd:defaultGraph [ a sd:Graph ] .\n",
        s.public_url,
        formats.join(", "),
    );
    for (g, title) in graphs(s) {
        out.push_str(&format!("_:all sd:namedGraph [ a sd:NamedGraph ; sd:name {g} ; sd:graph [ a sd:Graph ; dct:title {} ] ] .\n", text(&title)));
    }
    turtle(out)
}

/// What is published here and how to get it (DCAT 3). It describes the base IRI.
pub fn catalog(s: &AppState) -> Vec<Quad> {
    let (base, url) = (&s.app.ks.iris.base, &s.public_url);
    let head = s.app.ks.revisions().last().cloned();
    let mut out = format!(
        "<{base}> a dcat:Catalog ; dct:title \"Published knowledge\" ; dcat:service <{url}/sparql>, <{url}/rdf-graph-store>, <{url}/mcp> .
<{url}/sparql> a dcat:DataService ; dct:title \"SPARQL endpoint\" ; dcat:endpointURL <{url}/sparql> ; dcat:endpointDescription <{url}/sparql> ; dct:conformsTo <https://www.w3.org/TR/sparql11-protocol/> .
<{url}/rdf-graph-store> a dcat:DataService ; dct:title \"Named graphs\" ; dcat:endpointURL <{url}/rdf-graph-store> ; dct:conformsTo <https://www.w3.org/TR/sparql11-http-rdf-update/> .
<{url}/mcp> a dcat:DataService ; dct:title \"Tools for AI agents\" ; dcat:endpointURL <{url}/mcp> ; dct:conformsTo <https://modelcontextprotocol.io/specification/{}> .
",
        "2026-07-28",
    );
    if let Some(r) = head {
        out.push_str(&format!("<{base}> dcat:version \"{}\" ; dct:modified {} .\n", r.number, Literal::new_typed_literal(&r.created_at, invariant_core::vocab::xsd_datetime())));
    }
    for (g, title) in graphs(s) {
        let file = format!("{url}/rdf-graph-store?graph={}", enc(g.as_str()));
        out.push_str(&format!(
            "<{base}> dcat:dataset {g} .\n{g} a dcat:Dataset ; dct:title {} .\n<{url}/sparql> dcat:servesDataset {g} .\n<{url}/rdf-graph-store> dcat:servesDataset {g} .\n",
            text(&title)
        ));
        for (media, _) in RDF_TYPES.iter().filter(|t| !t.1.supports_datasets() || t.0 == "application/ld+json") {
            out.push_str(&format!("{g} dcat:distribution [ a dcat:Distribution ; dcat:accessURL <{file}> ; dcat:accessService <{url}/rdf-graph-store> ; dcat:mediaType <https://www.iana.org/assignments/media-types/{media}> ] .\n"));
        }
    }
    let v = s.app.ks.read();
    for source in v.store.subjects(rdf::TYPE, dcat::CATALOG.as_str()) {
        out.push_str(&format!("<{base}> dcat:catalog <{source}> .\n<{source}> a dcat:Catalog ; dct:title {} .\n", text(&v.store.text(&source, dct::TITLE).unwrap_or_else(|| source.clone()))));
    }
    drop(v);
    turtle(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{caller, state};
    use invariant_semantic::store::{Changeset, RevisionKind};

    fn demo() -> (AppState, Caller) {
        let s = state();
        let quad = |n: &str, g: &str| {
            Quad::new(NamedNode::new_unchecked(format!("https://x/{n}")), NamedNode::new_unchecked("https://x/p"), Literal::new_language_tagged_literal_unchecked(n, "en"), NamedNode::new_unchecked(g))
        };
        let cs = Changeset { added: vec![quad("a", "https://x/g1"), quad("b", "https://x/g2")], removed: vec![] };
        s.app.ks.publish(cs, RevisionKind::Publish, "test", "two graphs", vec![]).unwrap();
        let c = caller(&s, vec![Scope::Read, Scope::Query]);
        (s, c)
    }

    fn accept(media: &str) -> HeaderMap {
        HeaderMap::from_iter([(header::ACCEPT, media.parse().unwrap())])
    }

    async fn body(r: Response) -> (StatusCode, String, String) {
        let kind = r.headers().get(header::CONTENT_TYPE).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        let status = r.status();
        (status, kind, String::from_utf8(axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap())
    }

    async fn get(s: &AppState, c: &Caller, media: &str, query: &str) -> (StatusCode, String, String) {
        body(sparql_get(State(s.clone()), Caller(c.0.clone()), accept(media), RawQuery(Some(query.into()))).await).await
    }

    const SELECT: &str = "query=SELECT+%3Fo+%7B+%3Chttps%3A%2F%2Fx%2Fa%3E+%3Fp+%3Fo+%7D";
    const COUNT: &str = "query=SELECT+(COUNT(*)+AS+%3Fn)+%7B+%3Fs+%3Chttps%3A%2F%2Fx%2Fp%3E+%3Fo+%7D";
    const NAMED: &str = "query=SELECT+(COUNT(*)+AS+%3Fn)+%7B+GRAPH+%3Fg+%7B+%3Fs+%3Chttps%3A%2F%2Fx%2Fp%3E+%3Fo+%7D+%7D";

    #[tokio::test]
    async fn results_come_in_every_standard_format() {
        let (s, c) = demo();
        for (media, kind, part) in [
            ("*/*", "application/sparql-results+json", "\"xml:lang\":\"en\""),
            ("application/sparql-results+xml", "application/sparql-results+xml", "<literal xml:lang=\"en\">a</literal>"),
            ("text/csv", "text/csv", "o\r\na"),
            ("text/tab-separated-values", "text/tab-separated-values", "?o\n\"a\"@en"),
            ("application/sparql-results+json;q=0.5, text/csv", "text/csv", "a"),
        ] {
            let (status, got, text) = get(&s, &c, media, SELECT).await;
            assert!(status == 200 && got.starts_with(kind) && text.contains(part), "{media}: {got} {text}");
        }
        let construct = "query=CONSTRUCT+WHERE+%7B+%3Chttps%3A%2F%2Fx%2Fa%3E+%3Fp+%3Fo+%7D";
        for (media, kind) in
            [("*/*", "text/turtle"), ("application/n-triples", "application/n-triples"), ("application/ld+json", "application/ld+json"), ("application/rdf+xml", "application/rdf+xml")]
        {
            let (status, got, text) = get(&s, &c, media, construct).await;
            assert!(status == 200 && got.starts_with(kind) && text.contains("https://x/"), "{media}: {got} {text}");
        }
        assert!(get(&s, &c, "application/sparql-results+xml", "query=ASK+%7B+%3Fs+%3Fp+%3Fo+%7D").await.2.contains("<boolean>true</boolean>"));
    }

    #[tokio::test]
    async fn the_request_can_name_the_graphs() {
        let (s, c) = demo();
        let n = async |q: String| get(&s, &c, "text/csv", &q).await.2.split_whitespace().last().unwrap().to_string();
        let (g1, g2) = ("https%3A%2F%2Fx%2Fg1", "https%3A%2F%2Fx%2Fg2");
        assert_eq!(n(COUNT.into()).await, "2");
        assert_eq!(n(format!("{COUNT}&default-graph-uri={g1}")).await, "1");
        assert_eq!(n(format!("{COUNT}&default-graph-uri={g1}&default-graph-uri={g2}")).await, "2");
        assert_eq!(n(format!("{COUNT}&named-graph-uri={g1}")).await, "0");
        assert_eq!(n(format!("{NAMED}&named-graph-uri={g1}")).await, "1");
        assert_eq!(n(format!("{NAMED}&default-graph-uri={g1}")).await, "0");
        // The request wins over FROM in the query.
        let from = COUNT.replace("+%7B", "+FROM+%3Chttps%3A%2F%2Fx%2Fg9%3E+%7B");
        assert_eq!(n(from.clone()).await, "0");
        assert_eq!(n(format!("{from}&default-graph-uri={g2}")).await, "1");
    }

    #[tokio::test]
    async fn wrong_requests_are_refused() {
        let (s, c) = demo();
        for q in [format!("{SELECT}&{SELECT}"), "query=SELEC".into(), "other=1".into(), format!("{SELECT}&default-graph-uri=nothing")] {
            assert_eq!(get(&s, &c, "*/*", &q).await.0, 400, "{q}");
        }
        for (kind, content, status) in [
            ("application/sparql-query", "ASK {}", 200),
            ("application/x-www-form-urlencoded; charset=utf-8", SELECT, 200),
            ("application/sparql-update", "CLEAR ALL", 403),
            ("application/x-www-form-urlencoded", "update=CLEAR+ALL", 403),
            ("text/plain", "ASK {}", 415),
        ] {
            let headers = HeaderMap::from_iter([(header::CONTENT_TYPE, kind.parse().unwrap())]);
            assert_eq!(sparql_post(State(s.clone()), Caller(c.0.clone()), headers, RawQuery(None), content.into()).await.status(), status, "{kind}");
        }
        assert_eq!(get(&s, &caller(&s, vec![Scope::Read]), "*/*", SELECT).await.0, 403);
    }

    #[tokio::test]
    async fn the_graph_store_reads_one_graph_or_all() {
        let (s, c) = demo();
        let read = async |q: &str| body(graph_store(State(s.clone()), Caller(c.0.clone()), accept("application/n-triples"), RawQuery(Some(q.into()))).await).await;
        assert_eq!(read("graph=https%3A%2F%2Fx%2Fg1").await.2.trim(), "<https://x/a> <https://x/p> \"a\"@en .");
        let all = read("default").await.2;
        assert!(all.contains("https://x/a") && all.contains("https://x/b") && !all.contains("revision/1"));
        let system = format!("graph={}", enc(s.app.ks.iris.system_graph("revisions").as_str()));
        for (q, status) in [("", 400), ("graph=x", 400), ("default&graph=https%3A%2F%2Fx%2Fg1", 400), ("graph=https%3A%2F%2Fx%2Fg9", 404), (system.as_str(), 404)] {
            assert_eq!(read(q).await.0, status, "{q}");
        }
    }

    #[tokio::test]
    async fn the_endpoint_and_the_catalogue_describe_themselves() {
        let (s, c) = demo();
        let (status, kind, text) = get(&s, &c, "text/turtle", "").await;
        assert!(status == 200 && kind.starts_with("text/turtle"));
        let mut both = export::parse_rdf(text.as_bytes(), RdfFormat::Turtle).unwrap();
        let catalog = catalog(&s);
        assert!(!catalog.is_empty());
        both.extend(catalog);
        let store = invariant_semantic::oxigraph::store::Store::new().unwrap();
        store.extend(both).unwrap();
        let ask = |q: &str| match invariant_semantic::store::run_sparql_in(&store, &s.app.ks.iris, q, &[], None).unwrap() {
            SparqlOutput::Boolean { value } => value,
            _ => false,
        };
        for q in [
            "PREFIX sd: <http://www.w3.org/ns/sparql-service-description#> ASK { ?s a sd:Service ; sd:endpoint <https://invariant.test/sparql> ; sd:supportedLanguage sd:SPARQL11Query ; sd:feature sd:UnionDefaultGraph ; sd:resultFormat <http://www.w3.org/ns/formats/SPARQL_Results_CSV>, <http://www.w3.org/ns/formats/Turtle> ; sd:defaultDataset [ a sd:Dataset ; sd:defaultGraph [ a sd:Graph ] ; sd:namedGraph [ sd:name <https://x/g1> ] ] }",
            "ASK { <https://kg.test/> a dcat:Catalog ; dcat:dataset <https://x/g1> ; dcat:service <https://invariant.test/sparql> . <https://x/g1> a dcat:Dataset ; dct:title ?t ; dcat:distribution [ a dcat:Distribution ; dcat:accessURL ?u ; dcat:mediaType <https://www.iana.org/assignments/media-types/text/turtle> ] }",
            "ASK { <https://kg.test/> dcat:version ?v ; dct:modified ?m }",
        ] {
            assert!(ask(q), "{q}\n{text}");
        }
        assert!(!text.contains("graph/system/"));
    }
}
