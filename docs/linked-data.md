# Linked Data in Invariant

Set `INVARIANT_BASE_IRI` to an HTTPS namespace your organisation controls. Keep the configured namespace of an existing dataset when upgrading. Invariant uses the published IRI as the identity of each resource. This release adds HTTP resolution for existing paths and does not rewrite the graph or revision history.

For a base of `https://kg.example.org/knowledge/`, forward `/knowledge/` requests to Invariant with the path intact. Existing unprefixed requests such as `/domain/logistics` can still describe the corresponding IRI under the configured namespace. The canonical IRI remains `https://kg.example.org/knowledge/domain/logistics`. The app and its API use their existing paths.

## Resource requests

| Request | Behaviour |
|---|---|
| An RDF request with a bearer token carrying the Read scope | The published description of the resource or named graph |
| `Accept: text/html` | HTTP 303 to the resource page, which authenticates before reading the graph |
| Missing or insufficient access to a private RDF resource | HTTP 401 or 403 |
| Unknown resource for an authenticated RDF client | HTTP 404 |
| Media type the server cannot provide | HTTP 406 |
| `/ontology/geo` and `/ontology/shapes` under the namespace | The ontology and shapes descriptions, including their hash terms |
| `/api/rdf?iri=...` | A same-origin RDF download of the supplied IRI, including URLs with fragments |

JSON-LD is the default machine representation. Clients can request Turtle, RDF/XML, N-Triples, TriG or N-Quads. Use TriG or N-Quads to retain the graph name. RDF responses for existing resource URLs remain directly available with HTTP 200. Private responses are marked `private, no-store`.

The server can serve imported ontology terms from a declared `owl:Ontology` document or follow `rdfs:isDefinedBy` from terms to their namespace document. System graphs remain private to the application. Individual revision and agent descriptions are available to callers with the Read scope.

```sh
curl -H "Authorization: Bearer $INVARIANT_TOKEN" \
  -H 'Accept: text/turtle' \
  https://kg.example.org/knowledge/ontology/geo
```

## Catalogue

The base IRI itself describes what is published, as a DCAT 3 catalogue: every named graph with its title and downloads, the services below, the sources, and the revision with its date.

```sh
curl -H "Authorization: Bearer $INVARIANT_TOKEN" -H 'Accept: text/turtle' https://kg.example.org/knowledge/
```

## Standard endpoints

| Address | Standard | What it does |
|---|---|---|
| `GET /sparql?query=...`, `POST /sparql` | SPARQL 1.1 Protocol | Runs a query. Tables come as JSON, XML, CSV or TSV, graphs as Turtle, JSON-LD, N-Triples, N-Quads, TriG or RDF/XML, chosen by `Accept` |
| `GET /sparql` | SPARQL 1.1 Service Description | Describes the endpoint: formats, named graphs, extensions |
| `GET /rdf-graph-store?graph=<IRI>` | SPARQL 1.1 Graph Store Protocol | One named graph |
| `GET /rdf-graph-store?default` | the same | All published graphs together, without their names |

Queries and `?default` need the Query scope, a single graph and the descriptions the Read scope. A query without `GRAPH` reads all published graphs together. `default-graph-uri` and `named-graph-uri`, each allowed several times, replace the graphs that the query names. Nothing can be written here: SPARQL Update returns 403, and `PUT`, `POST` and `DELETE` on the graph store return 405, because changes go through review.

## RDF 1.2

Triple terms and text with a direction (`"..."@ar--rtl`) can be imported, queried and exported as TriG, N-Quads or Turtle. JSON-LD 1.1 has no triple terms; an export in that format says how many it left out.

## Invariant vocabulary

Where a standard has a term that means the same, Invariant writes the standard one:

| What is said | Terms |
|---|---|
| A table as RDF, its columns, keys and assigned properties | R2RML: `rr:TriplesMap`, `rr:predicateObjectMap`, `rr:joinCondition`, `rr:class` |
| Tables, columns, schemas, whether a value is required | `csvw:Table`, `csvw:Column`, `csvw:TableGroup`, `csvw:required` |
| Containment, identifiers, source kind, what a column is about | `dct:isPartOf`, `dct:identifier`, `dct:type`, `dct:subject` |
| Views and metrics | `rr:R2RMLView`, `rr:sqlQuery`, `dct:identifier` (name), `dct:source` (what they read) |
| Who reviewed, lineage, validity, retrieval | `prov:wasAttributedTo`, `prov:wasDerivedFrom`, `schema:validFrom`, `schema:validThrough`, `pav:retrievedOn` |
| Assertions and links | `rdf:subject`, `rdf:predicate`, `rdf:object` |
| Rule severity | `sh:severity` with `sh:Violation`, `sh:Warning`, `sh:Info` |

`inv:` names what has no such term: observed values and what they mean, metrics, profiling, the
approval record and a few others.

Every Invariant server serves the product vocabulary at `/vocab/invariant` without authentication. Browser requests get a term reference with fragment anchors. RDF clients get the same definitions in a machine-readable format. The [Turtle source](../vocab/invariant.ttl) documents the term IRIs already in use. These definitions are independent of any customer's RDF, namespace or settings.

A property of a kind of entity is an `owl:DatatypeProperty` or `owl:ObjectProperty` with `rdfs:domain` and
`rdfs:range`. Each column that says it has it as one more `rr:predicate` of its `<column>#map`, and the entities have its values. A
property that means the same elsewhere is linked with `rdfs:subPropertyOf`.

Where columns say something different about the same entity, each value is an `rdf:Statement` with
`rdf:subject`, `rdf:predicate`, `rdf:object` and `prov:wasDerivedFrom` its column. The entity itself has
the value only once `inv:preferredColumn` of the property names the column that counts.
`inv:comparedWithout` says what does not matter when values of an identifier are compared, and
`inv:aboutColumn` which identifier of its table a column describes.

A relationship is a predicate-object map of the table's triples map, with `rr:parentTriplesMap` and one
`rr:joinCondition` for each pair of columns. `inv:comparedWithout` marks one that only holds without
leading zeros, which R2RML cannot say.

An entity is a `skos:Concept` and has the class of its type.

The term namespace remains `https://w3id.org/invariant/ns#`. The server endpoint is a mirror of that vocabulary. To make the canonical URL resolve globally, first host the vocabulary at a stable public HTTPS URL and register a redirect from `https://w3id.org/invariant/ns` to that URL. Use a redirect target without a fragment so the client can retain its original term fragment. See the [w3id registration guide](https://docs.w3id.org/guides/create-an-id).
