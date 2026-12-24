# Invariant semantic contract

Invariant publishes a revisioned RDF dataset about an organisation's data and what it means. The contract below describes the target model and the guarantees implemented in the first integrity release. The conformance matrix lists the standards coverage of the running version.

## Resources and relationships

The product has three areas. In RDF these are roles that can be linked in any direction.

| Area | Resources | Responsibility |
|---|---|---|
| Sources | Connections, external systems and original collections | Discover assets and provide access. Credentials and operational settings stay in private application storage. |
| Data | Tables, columns, views, datasets, documents and extracted passages | Describe where data lives, how it is accessed and what version was used. Transaction rows remain at the source by default. |
| Intelligence | Glossary concepts, classes, properties, individuals, classification schemes, assertions and shapes | Define meaning, relate resources and establish which assertions can be published. |

- A glossary term is a SKOS concept. A class describes a set of individuals. New glossary terms use SKOS. Authors can link them to separate formal classes or properties. Existing SKOS and OWL types are preserved.
- An individual can exist independently of any data asset. A table, governed view, document passage or external dataset can supply assertions about the same individual. A classification entry has its own identity when it represents a code for that individual.
- A descriptive link says an asset is about a concept. An executable mapping defines subjects, predicates and objects produced from data. A description never becomes executable by implication.
- A document has a stable IRI and immutable versions. Each extraction records which version it used. A text selector applies to a particular extracted representation, so re-extraction or replacement can mark evidence for review. A quote supports an assertion only after an author or reviewer confirms it. Markdown and OKF can represent prose. RDF carries machine-readable relationships and provenance.
- Domain assignment is organisational metadata. It does not change resource identity or imply permission to read a graph.

## Identity and datasets

An installation supplies its HTTPS namespace and serves identifiers from that namespace to authorised clients. Published IRIs are persistent across edits and domain moves. New identifiers should use a stable allocated ID when the source has no durable ID. A detected rename can update the technical name when a person or the connector can establish continuity. Existing IRIs stay valid during migration. External IRIs are preserved.

Each named graph is a publication unit with an explicit role, owner and provenance. The existing per-domain graph names remain valid. Vocabulary, mappings, evidence and shapes may live in distinct graphs without imposing an order on the resources. The SPARQL default graph follows the published RDF dataset. Clients use `GRAPH` to query named graphs. Dataset restrictions supplied as HTTP parameters are rejected with HTTP 400. Clients can use `FROM` or `FROM NAMED` in the query.

The server provides an HTML description for browsers and a negotiated RDF representation for RDF clients. An ontology or shapes document must include the terms identified by its hash fragments. Graph URLs can expose a graph representation. TriG or N-Quads should be used when graph membership matters. The current conformance matrix tracks gaps in identifier resolution and protocol support.

## Editing and publication

1. A page edit proposes the RDF difference between the fields the editor displayed and the requested fields. It preserves unrelated predicates, other language statements and executable mappings. The current concept form writes English text fields. Imported RDF in other languages remains accessible through RDF interfaces.
2. The page APIs return a version that the web editor submits with edits. Review also compares the proposal's source snapshot with the published page. Status actions write only `inv:status`. Retiring a concept marks it deprecated and keeps its IRI and statements available.
3. Reviewed edits, discovery, extraction, document metadata, domain changes, RDF imports and rollback pass through the same revision validation. The store removes no-op operations before validating and checks the candidate under the write lock. Review publication also checks the revision used to prepare the batch. Invalid changes fail before the revision is logged.
4. Rudof runs SHACL Core over the full candidate data graph. SKOS integrity checks and configured SPARQL rules also run before publication. Newly introduced violations block publication and legacy findings remain visible. Invariant requires a preferred label and scheme on its concepts. See [Validation and publication](validation.md).
5. A successful revision records its author and approved proposal IDs. Its changes and revision marker are applied in one store transaction. Recovery replays a durable log entry if the process stopped before applying it. Rollback restores the earlier quad state as a new validated revision. This guarantee concerns RDF. File contents and connector configuration have their own lifecycles.

RDF imports require publish access, preserve graph names and scope blank nodes to that import. Imports cannot modify local system graphs or active shapes; a full export brings the shapes of its server along, which is fine if they are the same here. The HTTP API returns structured SHACL and SKOS findings, including the SHACL result graph in Turtle.

## Migration and verification

| Existing data | Migration decision |
|---|---|
| Published revisions, resource IRIs and graph names | Keep them, including old names and historical RDF types. Check a full export before changing identity or graph layout. |
| Pending edits from the previous editor that remove statements | Reject and resubmit them. Their original changesets may remove statements the editor did not display. |
| Glossary terms also typed as classes and code entries also modelled as individuals | Preserve both roles. Any split or new equivalence requires a reviewed mapping and a before-and-after query comparison. |
| Existing source, table, column and view links | Preserve descriptive links. Promote them to executable mappings only after subject identity, keys and property semantics are specified. |
| Uploaded files, extracted text and evidence links | Preserve original IDs and bytes. Add version and extraction metadata where the original is available. Report missing originals or ambiguous quotes. |
| Existing shapes and graph rules | Preserve the built-in shape identifiers and supported checks. Activate additional Core shapes explicitly as a validated revision. |

Later migrations should run first against a copy, compare RDF datasets modulo blank-node identifiers, verify representative SPARQL and SQL results, and rehearse recovery from a snapshot. Count and review any intentional additions, removals and changed meanings.

The server exposes the vocabulary and resolves existing resource IRIs as described in [Linked Data in Invariant](linked-data.md). The app also supports reviewed creation of formal classes, entities and properties. Structured mappings, document evidence and independent conformance suites follow that work. An initial mapping release should define its supported R2RML subset and verify the RDF produced from both a table and a governed SQL view. The architecture keeps Oxigraph, DataFusion and the existing revision store.
