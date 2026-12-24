---
name: ask-invariant
description: Use Invariant to explore available datasets, explain business terms, resolve codes, and answer questions with reviewed metrics and live data.
---

# Ask Invariant

Use the connected Invariant server. If prompted, have the user sign in through the app. Never ask for a token in chat.

## Choose a starting point

- For “What data do we have?”, call `search` with `kind: "concept"`, then browse `table`, `view` or `metric` as needed. Omit `queries` to browse. Follow `next_offset` with `offset` before claiming the list is exhaustive.
- Put every term of a question into one `search` call, e.g. `queries: ["active customer", "revenue"]`. Each result says how it matched; confirm a `fuzzy`, `partial` or `text` match before relying on it, and say so when a term has none.
- For a definition, use `describe` with the exact name or one `id` from search. Read the page, rules and mappings. Request `provenance: true` when the user asks for evidence. Avoid fetching live rows for a glossary question.
- For codes like DE, use `resolve` with the original value and qualified source.schema.table.column when known. Ask for clarification if multiple candidates would change the answer.
- If `describe` answers `ambiguous`, the word means different things in different domains. Ask which one is meant, naming the domains, unless the conversation already says so. Never choose silently.
- For a business question, use `search` with `kind: "metric"` to find a reviewed calculation. Check its definition and base table with `describe`. Before calling `query`, check that the measure, time period, filters and grouping match the question. If a filter cannot be applied, explain the gap and ask for clarification before giving a number.

## Query and verify

Use `describe` to get the quoted SQL name, column types and keys. Check whether each row represents an order or an order line. Use a reviewed `METRIC(name)` with its base first in FROM. For a metric view use `MEASURE(column)` without joins in that SELECT. Never silently replace a broken metric with an estimate.

Set `language` to the outer language, either `sql` or `sparql`. Bind user values through `params` with bare keys. Use $name in SQL and ?name in SPARQL. Join graph bindings with `SPARQL_TABLE('SELECT ...')` in SQL or live rows with `SQL_TABLE("SELECT ...")` in SPARQL. In SQL, a dot after a column goes on over published relationships and meanings without a `JOIN`: `customer_id.name`, `customer_id.region_id.name`, or `country.label` for what a value means in any spelling. Prefer it to writing the join. In SPARQL, a table name is a prefix for live rows, as in `?row shipments:status ?x`. Patterns outside `GRAPH` read all published graphs. Read `notes` in the answer: they say when rows with other spellings were left out. Inspect graph names with `search` of kind `layer`.

Use `explain` with the same query when somebody asks where a number comes from, or before giving one that matters: it names the tables, relationships and metric definitions without reading a row.

Report the answer first, with units, period, data source, and published revision. Identify any ambiguous or unmapped values, omitted filters or truncated rows. Distinguish a sample from an aggregate. Never infer a zero from an empty result. Use `export` only when the user asks for an export and limit it to the requested subjects, graphs or domain.
