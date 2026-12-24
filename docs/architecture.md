# Architecture

## The model is RDF

Everything Invariant knows about your data is RDF: physical metadata, mappings, entities,
concept pages, rules, domains. It lives in named graphs, `{base}graph/{layer}/{domain}`, with
the layers sources, data, entities, concepts, mappings and rules. Transaction rows are not
copied into the graph; they stay at the source and are read when a query asks for them.

```
 sources ──── SourceAdapter ──┐
 PostgreSQL, MySQL, SQLite,   │ discovery, bounded distinct values
 SQL Server, Snowflake,       │ live read-only scans
 Databricks, files, SPARQL    │
                              ▼
 proposals ── review ──▶ revision log (N-Quads, written first) ──▶ Oxigraph (published state)
                                                                      │
                                         resolver index (in memory) ◀─┤ rebuilt after publish
                                         search index (tantivy)     ◀─┤
                                                                      ▼
                         SQL (DataFusion)  ⇄  Arrow  ⇄  SPARQL (Oxigraph)
                         served over HTTP, MCP and the web app
```

- A publish appends a changeset to the revision log, then applies it to Oxigraph in one
  transaction that also records the revision number. After a crash, the store replays what it
  is missing. Rollback publishes the inverse as a new revision.
- Readers hold a shared lock while a query runs, so SQL and SPARQL see a publish all at once.
  The resolver index is rebuilt right after it and then swapped in. Until then name lookups
  answer from the previous revision; every lookup answer says which revision it used.
- Proposals are kept outside the graph until they are published.
- Name lookups ("Deutschland in this column") are answered by a resolver index derived from
  the published graph. No model is called on that path.

## What is recorded

- **Approved versions.** Beside the published graph is a second Oxigraph store, the *ledger*, which is only
  added to. A publication writes one named graph for each definition it changes, holding all that is said
  about it from then on, and a PROV-O activity says who approved which statements. A change is checked
  with SHACL before it can be approved, and publishing refuses a proposal whose record does not fit it.
- **Data versions.** An uploaded file becomes a version of a Delta table, written with delta-rs, and the
  file itself is kept. PostgreSQL names the snapshot that was read. Other sources name no version.
- **Receipts.** Each query of a person leaves one record: who and when, the query, the revision, the
  versions of the definitions, what was sent to each source, its data version and with whose account.
  *Explain*, the audit log (`audit.jsonl`, `GET /api/audit`) and saved results use it. A saved result keeps
  its rows, and `POST /api/results/{id}/reproduce` asks again with the metric definitions and upload
  versions of then, and says which sources could not be held still.
- **One query path.** The app, HTTP, MCP, the PostgreSQL protocol and assistants go through the same
  engine, which checks rights, plans, pushes down, runs and records. A test fails if a part of the server
  reaches the tables another way.

How tables, columns, keys and assigned properties are read is kept in the graph as R2RML
([mapping.rs](../crates/semantic/src/mapping.rs)). Dot paths, SPARQL over live tables, relationship
discovery and the R2RML export read those statements. SQL is planned from what a source reports about its
tables, and views and metrics from their `rr:sqlQuery`.

The limit of this: the wording of entity types and relationships that wait for review is not RDF.

## Which component does what

| Component | Role considered | Decision |
|---|---|---|
| Oxigraph 0.5 (RocksDB) | Graph store and SPARQL 1.1 | Used |
| Apache DataFusion | SQL, federation over live sources, joins with graph bindings | Used |
| RDF Fusion 0.3.1 | SPARQL compiled to DataFusion plans over Delta Lake | Benchmarked as design B, not used |
| Ontop 5.5 | Virtual knowledge graph: SPARQL rewritten to SQL over mappings | Not used |

**Ontop** ([guide](https://ontop-vkg.org/guide/), Apache 2.0, Java) answers SPARQL by
rewriting it to SQL against the source, using R2RML or its own mapping language, with RDFS and
OWL 2 QL reasoning. It supports PostgreSQL and Databricks. It was evaluated from its
documentation and was not benchmarked here. It solves a different problem: it keeps the graph
virtual, while Invariant materialises the reviewed, revisioned semantic graph and queries only
the transaction rows live. Using it would add a JVM service and a second mapping language next
to the review workflow. An existing Ontop endpoint can be connected as a SPARQL endpoint
source, which today supports discovery only and cannot be joined from SQL.

## Two designs, measured

Design A is Oxigraph with DataFusion (what ships). Design B is RDF Fusion on Delta Lake. Both
ran the same SPARQL over the same 1,000,120 synthetic quads and gave the same answers, on an
Apple M4 Pro (12 cores, 24 GiB), release build, one run, taken before aliases were added to each
entry's list of names (which makes the index slightly larger). Full tables:
[bench-results/RESULTS.md](../bench-results/RESULTS.md).

| p95 unless stated | A | B |
|---|---:|---:|
| Point lookup | 1.5 ms | 37.1 ms |
| Aggregate over mappings | 16.2 ms | 36.7 ms |
| Graph bindings joined with 1,000,000 live rows | 10.1 ms | 37.1 ms |
| Selective `FILTER` in the graph | 5.3 ms | 2.3 ms |
| Keys pushed to the source as `IN` | 2.4 ms | 2.9 ms |
| Load 1,000,000 quads | 25.5 s, in one transaction | 1.9 s |
| Insert 100 quads | 54.1 ms, plus 2.1 s index rebuild | 10.2 ms |
| Delete 100 quads | 48.0 ms, plus 2.1 s index rebuild | 5.1 ms |
| First correct answer after reopening | 2.3 s with index | 1.8 s |
| Peak memory, fresh process, one query | 60 MiB (235 MiB with index) | 934 MiB |
| Size on disk | 489 MiB | 13 MiB |

**A is the simplest winner for this product.** It is faster on point lookups, aggregates and
the mixed join, needs far less memory, and is one embedded store with no table format to
operate. B is the better choice where disk size, write latency or selective filters matter
most. Here B also needed `RDF_FUSION_STORAGE_DELTA_ASSUME_SINGLE_NODE=true`, because the
local object store has no conditional writes.

### Repeated lookups

20,000 lookups (field mappings, code-list aliases and unknown values) against the equivalent
uncached SPARQL on the same store and revision, one thread, no permission check on either side:

| | p50 | p95 | p99 |
|---|---:|---:|---:|
| SPARQL | 1.70 ms | 35.1 ms | 35.7 ms |
| Resolver index | 1.33 µs | 1.71 µs | 2.00 µs |

That is 20,510 times faster at p95 and 1,279 times at p50, above the 100 times target. The p95
comes from the slower of the two SPARQL queries, the alias search over a code list; a better
written query would narrow that figure. The price of the index: 2.2 s to the first answer on a
cold start, 235 MiB peak memory, and a full rebuild of about 2.1 s after every publish at this
size. An incremental update of the index is not built.

## What can be replaced

- **Sources** are behind one trait, `SourceAdapter`. Adding a kind of source does not change
  the rest.
- **The data** is portable: the revision log is N-Quads and every revision exports as
  JSON-LD, TriG or N-Quads. An [archive](pages.md#move-everything) has all of it, with reviews and
  sources, for another server.
- **The graph and SQL engines are not behind an interface yet.** The core crate and the server
  call Oxigraph's store directly, and the federation code calls DataFusion directly. Changing
  either engine means changing that code; the data would carry over.

See [query extensions](query-extensions.md) for `SPARQL_TABLE` and `SQL_TABLE`, and
[adapters](adapters.md) for what each source supports.
