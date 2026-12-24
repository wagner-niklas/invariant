//! Linked Data: customer-owned HTTPS IRIs resolve here when the server is deployed at the
//! base IRI's host. Content negotiation returns JSON-LD (default for machines), Turtle, TriG,
//! N-Triples or N-Quads; browsers are sent to the resource page in the app.

use crate::auth::Scope;
use crate::state::{ApiError, AppState, Caller};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use invariant_core::vocab::Iris;
use invariant_engine::app::App;
use invariant_semantic::export;
use invariant_semantic::oxigraph::io::{JsonLdProfileSet, RdfFormat, RdfSerializer};
use invariant_semantic::oxigraph::model::*;
use std::collections::BTreeMap;

const VOCABULARY: &str = include_str!("../../../vocab/invariant.ttl");
const VOCABULARY_IRI: &str = "https://w3id.org/invariant/ns";
const VOCABULARY_PATH: &str = "/vocab/invariant";

/// Strip the namespace mount once. Older clients also used unprefixed local paths.
fn local_path<'a>(base: &str, path: &'a str) -> &'a str {
    let mount = base.split_once("://").and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..])).unwrap_or("/");
    path.strip_prefix(mount).unwrap_or_else(|| path.trim_start_matches('/'))
}

pub fn is_vocabulary_path(base: &str, path: &str) -> bool {
    local_path(base, path) == VOCABULARY_PATH.trim_start_matches('/')
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Negotiated {
    Html,
    Rdf(RdfFormat),
}

/// The RDF formats offered, by media type.
pub const RDF_TYPES: [(&str, RdfFormat); 6] = [
    ("application/ld+json", RdfFormat::JsonLd { profile: JsonLdProfileSet::empty() }),
    ("text/turtle", RdfFormat::Turtle),
    ("application/trig", RdfFormat::TriG),
    ("application/n-triples", RdfFormat::NTriples),
    ("application/n-quads", RdfFormat::NQuads),
    ("application/rdf+xml", RdfFormat::RdfXml),
];

fn negotiate(headers: &HeaderMap, default: Negotiated) -> Option<Negotiated> {
    let mut offers: Vec<_> = RDF_TYPES.iter().map(|(m, f)| (*m, Negotiated::Rdf(*f), true)).collect();
    offers.push(("text/html", Negotiated::Html, true));
    // Explicit aliases accepted by earlier versions.
    offers.push(("application/json", Negotiated::Rdf(export::jsonld_format()), false));
    offers.push(("application/xhtml+xml", Negotiated::Html, false));
    choose(headers, &offers, default)
}

/// The best of the offers for the Accept header: media type, what it stands for, and whether a
/// range such as `text/*` includes it. `None` if nothing offered is acceptable.
pub fn choose<T: Copy + PartialEq>(headers: &HeaderMap, offers: &[(&str, T, bool)], default: T) -> Option<T> {
    let fields = headers.get_all(header::ACCEPT);
    let mut ranges = Vec::new();
    for field in &fields {
        for range in field.to_str().ok()?.split(',') {
            let mut pieces = range.split(';');
            let Some((kind, subtype)) = pieces.next()?.trim().split_once('/') else { continue };
            let quality = pieces
                .find_map(|parameter| {
                    let (name, value) = parameter.trim().split_once('=')?;
                    name.eq_ignore_ascii_case("q").then(|| value.trim().parse::<f32>().unwrap_or(0.0))
                })
                .unwrap_or(1.0);
            let weight = if (0.0..=1.0).contains(&quality) { (quality * 1000.0).round() as u16 } else { 0 };
            ranges.push((kind.trim(), subtype.trim(), weight));
        }
    }
    if fields.iter().next().is_none() {
        return Some(default);
    }

    let mut best = None;
    for (media, representation, in_ranges) in offers {
        let (kind, subtype) = media.split_once('/').unwrap();
        let matched = ranges
            .iter()
            .enumerate()
            .filter_map(|(index, (a, b, weight))| {
                let specificity = if a.eq_ignore_ascii_case(kind) && b.eq_ignore_ascii_case(subtype) {
                    2
                } else if *in_ranges && a.eq_ignore_ascii_case(kind) && *b == "*" {
                    1
                } else if *in_ranges && *a == "*" && *b == "*" {
                    0
                } else {
                    return None;
                };
                Some((specificity, *weight, std::cmp::Reverse(index)))
            })
            .max();
        if let Some((specificity, weight, order)) = matched {
            let rank = (weight, specificity, order, *representation == default);
            if weight > 0 && best.as_ref().is_none_or(|(previous, _)| rank > *previous) {
                best = Some((rank, *representation));
            }
        }
    }
    best.map(|(_, representation)| representation)
}

pub fn prefers_rdf(headers: &HeaderMap) -> bool {
    matches!(negotiate(headers, Negotiated::Html), Some(Negotiated::Rdf(_)))
}

pub fn resource_response(response: impl IntoResponse) -> Response {
    let mut response = response.into_response();
    response.headers_mut().insert(header::VARY, "Accept, Authorization".parse().unwrap());
    response.headers_mut().insert(header::CACHE_CONTROL, "private, no-store".parse().unwrap());
    response
}

pub fn rdf_response(iris: &Iris, quads: &[Quad], format: RdfFormat, iri: &str) -> Response {
    match serialize(iris, quads, format) {
        Ok(bytes) => {
            let content_type = if format == export::jsonld_format() { "application/ld+json" } else { format.media_type() };
            ([(header::CONTENT_TYPE, content_type.to_string()), (header::LINK, format!("<{iri}>; rel=\"canonical\""))], bytes).into_response()
        }
        Err(e) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")).into_response(),
    }
}

fn describe_response(app: &App, iri: &str, format: RdfFormat) -> Response {
    match describe(app, iri) {
        Ok(Some(quads)) => rdf_response(&app.ks.iris, &quads, format, iri),
        Ok(None) => ApiError::not_found(format!("nothing is published about {iri}")).into_response(),
        Err(e) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")).into_response(),
    }
}

pub async fn dereference(s: AppState, uri: Uri, headers: HeaderMap) -> Response {
    let base = &s.app.ks.iris.base;
    let relative = local_path(base, uri.path());
    let mut iri = format!("{base}{relative}");
    if let Some(query) = uri.query() {
        iri.push('?');
        iri.push_str(query);
    }
    let Some(representation) = negotiate(&headers, Negotiated::Rdf(export::jsonld_format())) else {
        return resource_response(StatusCode::NOT_ACCEPTABLE);
    };
    let browser_redirect = || Redirect::to(&format!("/resource?iri={}", invariant_core::vocab::enc(&iri)));
    if representation == Negotiated::Html && !headers.contains_key(header::AUTHORIZATION) {
        // The resource page authenticates before reading the graph, including existence.
        return resource_response(browser_redirect());
    }
    let mut parts = axum::http::Request::new(()).into_parts().0;
    parts.headers = headers;
    let caller = match <Caller as axum::extract::FromRequestParts<AppState>>::from_request_parts(&mut parts, &s).await {
        Ok(c) => c,
        Err(e) => return resource_response(e),
    };
    if let Err(e) = caller.require(Scope::Read) {
        return resource_response(e);
    }
    // The namespace itself is described as the catalogue of what is published here.
    let of_base = relative.is_empty() && uri.query().is_none();
    match representation {
        Negotiated::Rdf(format) if of_base => resource_response(rdf_response(&s.app.ks.iris, &crate::protocol::catalog(&s), format, &iri)),
        Negotiated::Rdf(format) => resource_response(describe_response(&s.app, &iri, format)),
        Negotiated::Html => resource_response(match describe(&s.app, &iri) {
            Ok(Some(_)) => browser_redirect().into_response(),
            Ok(None) => StatusCode::NOT_FOUND.into_response(),
            Err(error) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
        }),
    }
}

/// Same-origin RDF downloads also work when the organisation's namespace is on another host.
pub async fn resource_rdf(State(s): State<AppState>, caller: Caller, headers: HeaderMap, axum::extract::Query(params): axum::extract::Query<super::api::IriQ>) -> Response {
    if let Err(e) = caller.require(Scope::Read) {
        return resource_response(e);
    }
    let Some(Negotiated::Rdf(format)) = negotiate(&headers, Negotiated::Rdf(export::jsonld_format())) else {
        return resource_response(StatusCode::NOT_ACCEPTABLE);
    };
    resource_response(describe_response(&s.app, &params.iri, format))
}

/// Describe resources by their published RDF, including graph names and hash namespaces.
pub fn describe(app: &App, iri: &str) -> anyhow::Result<Option<Vec<Quad>>> {
    use invariant_core::vocab::{Layer, owl, rdf};

    let Ok(node) = NamedNode::new(iri) else { return Ok(None) };
    let iris = &app.ks.iris;
    let view = app.ks.read();
    let store = view.store;
    let system = format!("{}graph/system/", iris.base);
    if iri.starts_with(&system) {
        return Ok(None);
    }
    let revisions = iris.system_graph("revisions");
    let public_revision_subject = iris.is_local(iri) && ["revision/", "agent/"].iter().any(|prefix| iri[iris.base.len()..].starts_with(prefix));
    let published = |graph: &GraphName| !matches!(graph, GraphName::NamedNode(g) if g.as_str().starts_with(&system));
    let subject = Some(node.as_ref().into());
    let is_graph = store.contains_named_graph(node.as_ref())?;
    if is_graph {
        return Ok(Some(store.quads_for_pattern(None, None, None, Some(node.as_ref().into())).collect::<Result<_, _>>()?));
    }

    let mut out = Vec::new();
    for quad in store.quads_for_pattern(subject, None, None, None) {
        let quad = quad?;
        if published(&quad.graph_name) || (public_revision_subject && quad.graph_name.as_ref() == GraphNameRef::NamedNode(revisions.as_ref())) {
            out.push(quad);
        }
    }
    let ontology_prefix = format!("{}ontology/", iris.base);
    if !iri.contains('#') {
        let term_prefix = format!("{iri}#");
        let mut graphs: std::collections::HashSet<_> =
            out.iter().filter(|q| q.predicate == rdf::TYPE && q.object == Term::NamedNode(owl::ONTOLOGY.into_owned())).map(|q| q.graph_name.clone()).collect();
        if let Some(domain) = iri.strip_prefix(&ontology_prefix).filter(|domain| !domain.contains('/')) {
            let domain = invariant_core::vocab::dec(domain);
            let graph = if domain == "shapes" { iris.graph(Layer::Rules, "shapes") } else { iris.graph(Layer::Concepts, &domain) };
            graphs.insert(GraphName::NamedNode(graph));
            // Terms keep their identifier when they move to another domain's graph.
            for kind in [owl::CLASS, owl::OBJECT_PROPERTY, owl::DATATYPE_PROPERTY, owl::ANNOTATION_PROPERTY, owl::NAMED_INDIVIDUAL] {
                for quad in store.quads_for_pattern(None, Some(rdf::TYPE), Some(kind.into()), None) {
                    let quad = quad?;
                    if matches!(&quad.subject, NamedOrBlankNode::NamedNode(term) if term.as_str().starts_with(&term_prefix)) && published(&quad.graph_name) {
                        graphs.insert(quad.graph_name);
                    }
                }
            }
        }
        for graph in graphs {
            for quad in store.quads_for_pattern(None, None, None, Some(graph.as_ref())) {
                let quad = quad?;
                if matches!(&quad.subject, NamedOrBlankNode::NamedNode(term) if term.as_str().starts_with(&term_prefix)) {
                    out.push(quad);
                }
            }
        }
    }
    // A publisher may link hash terms to a namespace document with rdfs:isDefinedBy.
    let defined_by = NamedNodeRef::new_unchecked("http://www.w3.org/2000/01/rdf-schema#isDefinedBy");
    for predicate in [rdf::SUBJECT, defined_by] {
        for quad in store.quads_for_pattern(None, Some(predicate), Some(node.as_ref().into()), None) {
            let quad = quad?;
            if published(&quad.graph_name) {
                out.extend(store.quads_for_pattern(Some(quad.subject.as_ref()), None, None, Some(quad.graph_name.as_ref())).collect::<Result<Vec<_>, _>>()?);
            }
        }
    }
    if out.is_empty() && iris.is_local(iri) {
        // A locally named resource may be published only as the object of a link.
        for quad in store.quads_for_pattern(None, None, Some(node.as_ref().into()), None) {
            let quad = quad?;
            if published(&quad.graph_name) {
                out.push(quad);
            }
        }
    }
    // Keep anonymous structures such as SHACL property shapes and RDF lists intact.
    let mut seen = std::collections::HashSet::new();
    out.retain(|quad| seen.insert(quad.clone()));
    let mut index = 0;
    while let Some(quad) = out.get(index) {
        if let Term::BlankNode(blank) = &quad.object {
            let adjacent = store.quads_for_pattern(Some(blank.as_ref().into()), None, None, Some(quad.graph_name.as_ref())).collect::<Result<Vec<_>, _>>()?;
            for q in adjacent {
                if seen.insert(q.clone()) {
                    out.push(q);
                }
            }
        }
        index += 1;
    }
    out.sort_by_cached_key(ToString::to_string);
    Ok((!out.is_empty()).then_some(out))
}

pub async fn vocabulary(headers: HeaderMap) -> Response {
    let mut response = match negotiate(&headers, Negotiated::Rdf(RdfFormat::Turtle)) {
        Some(Negotiated::Rdf(RdfFormat::Turtle)) => ([(header::CONTENT_TYPE, "text/turtle")], VOCABULARY).into_response(),
        Some(representation) => match invariant_semantic::export::parse_rdf(VOCABULARY.as_bytes(), RdfFormat::Turtle) {
            Ok(quads) => match representation {
                Negotiated::Html => axum::response::Html(vocabulary_html(&quads)).into_response(),
                Negotiated::Rdf(format) => rdf_response(&Iris::new("https://w3id.org/invariant/"), &quads, format, VOCABULARY_IRI),
            },
            Err(e) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")).into_response(),
        },
        None => StatusCode::NOT_ACCEPTABLE.into_response(),
    };
    response.headers_mut().insert(header::VARY, "Accept".parse().unwrap());
    response.headers_mut().insert(header::LINK, format!("<{VOCABULARY_IRI}>; rel=\"canonical\"").parse().unwrap());
    response
}

fn vocabulary_html(quads: &[Quad]) -> String {
    use invariant_core::vocab::{INV, rdfs};
    let mut terms = BTreeMap::<&str, (&str, &str)>::new();
    for quad in quads {
        let (NamedOrBlankNode::NamedNode(subject), Term::Literal(text)) = (&quad.subject, &quad.object) else { continue };
        let Some(term) = subject.as_str().strip_prefix(INV) else { continue };
        let description = terms.entry(term).or_default();
        if quad.predicate == rdfs::LABEL {
            description.0 = text.value();
        }
        if quad.predicate == rdfs::COMMENT {
            description.1 = text.value();
        }
    }
    let mut html = format!("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Invariant vocabulary</title><main><h1>Invariant vocabulary</h1><p><code>{INV}</code></p><dl>");
    for (term, (label, comment)) in terms {
        let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
        html.push_str(&format!("<dt id=\"{id}\"><a href=\"#{id}\"><code>inv:{id}</code></a> · {label}</dt><dd>{comment}</dd>", id = escape(term), label = escape(label), comment = escape(comment)));
    }
    html.push_str("</dl></main></html>");
    html
}

fn serialize(iris: &Iris, quads: &[Quad], format: RdfFormat) -> anyhow::Result<Vec<u8>> {
    if format == export::jsonld_format() {
        return Ok(serde_json::to_vec_pretty(&export::to_jsonld(quads, iris))?);
    }
    let mut ser = RdfSerializer::from_format(format);
    // Only namespaces whose local names stay readable (no escaped slashes).
    for (p, ns) in invariant_core::vocab::PREFIXES.iter().filter(|(p, _)| !matches!(*p, "gn" | "sh")) {
        ser = ser.with_prefix(*p, *ns)?;
    }
    let mut w = ser.for_writer(Vec::new());
    let mut seen = std::collections::HashSet::new();
    for q in quads {
        if format.supports_datasets() {
            w.serialize_quad(q)?;
        } else if seen.insert(Triple::from(q.clone()).to_string()) {
            w.serialize_triple(&Triple::from(q.clone()))?;
        }
    }
    Ok(w.finish()?)
}

#[cfg(test)]
mod route_tests {
    use super::*;

    #[test]
    fn canonical_and_legacy_paths_share_the_same_namespace() {
        let base = "https://kg.example.test/catalog/team/";
        for path in ["/catalog/team/domain/sales", "/domain/sales"] {
            assert_eq!(local_path(base, path), "domain/sales");
        }
        assert_eq!(local_path(base, "/catalog/team/source/a%2Fb"), "source/a%2Fb");
        assert!(is_vocabulary_path(base, "/catalog/team/vocab/invariant"));
        assert!(is_vocabulary_path(base, "/vocab/invariant"));
    }

    #[test]
    fn negotiation_honours_weights_and_exclusions() {
        let mut headers = HeaderMap::new();
        let select = |headers: &HeaderMap| negotiate(headers, Negotiated::Rdf(export::jsonld_format()));
        headers.insert(header::ACCEPT, "text/turtle;q=0, */*;q=0.8".parse().unwrap());
        assert_eq!(select(&headers), Some(Negotiated::Rdf(export::jsonld_format())));
        headers.insert(header::ACCEPT, "text/html;q=0.8, text/turtle".parse().unwrap());
        assert!(prefers_rdf(&headers));
        headers.insert(header::ACCEPT, "text/html, application/rdf+xml;q=0.2".parse().unwrap());
        assert_eq!(select(&headers), Some(Negotiated::Html));
        headers.insert(header::ACCEPT, "image/png".parse().unwrap());
        assert_eq!(select(&headers), None);
    }

    #[test]
    fn vocabulary_defines_every_used_invariant_term() {
        let quads = export::parse_rdf(VOCABULARY.as_bytes(), RdfFormat::Turtle).unwrap();
        let definitions: std::collections::HashSet<_> = quads
            .iter()
            .filter_map(|q| match (&q.subject, &q.object) {
                (NamedOrBlankNode::NamedNode(term), Term::Literal(_)) if q.predicate == invariant_core::vocab::rdfs::COMMENT => Some(term.as_str()),
                _ => None,
            })
            .collect();
        let vocab_source = include_str!("../../../crates/core/src/vocab.rs");
        for term in vocab_source.split('"').filter(|term| term.starts_with(invariant_core::vocab::INV) && *term != invariant_core::vocab::INV) {
            assert!(definitions.contains(term), "missing definition for {term}");
        }
        assert!(definitions.contains("https://w3id.org/invariant/ns#Document"));
    }

    #[test]
    fn resolves_ontology_terms_shapes_and_revision_metadata() {
        let base = "https://kg.example.test/prefix/";
        let app = App::open(None, base).unwrap();
        let present = |path, subject: &str| {
            let quads = describe(&app, &format!("{base}{path}")).unwrap().unwrap();
            assert!(quads.iter().any(|q| q.subject.to_string() == format!("<{base}{subject}>")), "{path} does not describe {subject}");
        };
        present("ontology/geo", "ontology/geo#Country");
        present("ontology/shapes", "ontology/shapes#ConceptShape");
        present("revision/1", "revision/1");
        assert!(describe(&app, &format!("{base}graph/system/revisions")).unwrap().is_none());
        assert!(describe(&app, &format!("{base}ontology/missing")).unwrap().is_none());
    }
}
