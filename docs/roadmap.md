# Roadmap

What Invariant should become: a semantic query engine you host yourself, that discovers, connects, maintains and enriches knowledge across your sources. This page says where each phase stands, compared with the code on 2026-12-23. Change a line together with the code that changes it.

| Milestone | Phases | State |
|---|---|---|
| M0 Stability | 0 | Done. Nothing warns by itself when it gets slower |
| M1 Knowledge foundation | 1 | Done |
| M2 Automatic knowledge graph | 2, 3, 4 | Phase 2 done; gaps in 3 and 4 below |
| M3 Usable infrastructure | 5, 6 | Not started, apart from semantic functions and change checks on connecting |
| M4 Public release | 10 | Docker and one program work; no published releases |
| M5 Technical differentiation | 7, 8 | Partly |
| M6 Developer ecosystem | 9 | HTTP API without a version; no SDK |
| M7 Hosted product | 11 | Not started |

## Phase 0: baseline

- Tests, clean install and [demo](../demo/README.md): see [development](development.md). Six [reference datasets](../tests/data/reference/README.md) with known answers.
- Numbers: [speed](../bench-results/RESULTS.md) and [discovery](../bench-results/DISCOVERY.md).

## Phase 1: generic knowledge engineering

Done, and tested with municipalities, machines, chemical substances, railway stations, manufacturing processes, sensors and places, without code for any of them:

- Types from any columns, with or without a table that lists them and with or without a label. Lists found by themselves are types like all others.
- Properties with several columns, any external property, the same mappings on the page of a table and of a type.
- Original values are kept. What does not matter when identifiers are compared is said per property.
- Several numbering systems for one type. `2002` can be one thing as an asset number and another as a tag.
- Numbers that contradict each other name nothing, and Review lists them. Values that differ are all kept with their source, and none counts before a person chose.

No kind of thing has code of its own: companies, people, countries, products and ownership are types, properties and relationships like all others. Knowledge that earlier versions published about them stays. What is still built in:

- Patterns of values that belong to no industry: dates, units, languages, web addresses, phone numbers, IBAN.
- Words in the name of a column that make it secret. They only ever hide something.
- Frequent abbreviations in German and English, as suggestions for names.

The price: names of organisations are no longer compared by rules made for them. Over five messy systems with 3,460 records everything that was put together by itself was right, but it was 83 % of what belongs together, 98 % before. Naming the words that do not matter gives 91 %; the rest are questions.

## Phase 2: discovery

Done:

- One workflow from connecting to Review. Types are also suggested where no table lists the things, and with each type the properties its tables give. Every suggestion has its reason, and no model is needed.
- What you reject stays away until the evidence changes. What you confirmed is where the next search starts.
- The Overview shows what is published, what was found and what waits for you. The status is below.
- Being in one row is no reason to take two numbers for the same thing. Small numbers that happen to be equal are not suggested.
- One way of counting for every page, the API and agents.
- Looking again without new data proposes nothing. A source that fails or is read in part takes nothing away, and Review says in words what a proposal changes.
- [Measured](../bench-results/DISCOVERY.md) on six reference datasets, and on eight made-up fields no rule was made for. Tests fail when a wrong type, property or merge appears.

Known gaps:

- Numbers in columns with different names, such as `vessel_imo` and `imo_number`, are not recognised as one type when no table lists the things. A person creates it.
- Tables with a number but no name, such as orders, are not suggested as types.
- A key that lost its zeros at the start needs a person to say so.
- Names of suggested types are made with English grammar: `Filiale` becomes "Filiales".
- All measurements are on made-up data.

## Phase 3: Semantic Web

Done:

- Classes and properties of other vocabularies are suggested from the graph, looked up in Wikidata, a SPARQL endpoint or an imported ontology, or pasted. They come with description, datatype and rules, and your values are compared with them here.
- Known numbers find the same thing elsewhere, also when nothing but the number is known. Without them, your own properties decide between things of one name. What stays unclear or contradicts goes to a person.
- Every fact keeps its source, licence and the day it was read. Old ones are marked, and only the chosen ones are read again, with the differences shown first.
- Each source of knowledge says what it can be asked for and what it would get to know. Wikidata also says when it answered last.
- The languages of names can be chosen.

Known gaps:

- Classes and properties are suggested for entity types, not for a dictionary made from a single column.
- Nothing is read again by itself. A person starts it.
- Of the rules of SHACL, patterns, ranges, lists of values, datatypes and at most one value are read, and only for shapes with a plain path.
- Measured with stand-ins on this machine and with the public descriptions of single Wikidata properties, not with a large search there.

## Phase 4: entity page

Done:

- One list of facts. What your columns say and what was accepted from elsewhere stand together, each with who says it. Where both say the same property, they stand side by side, and a clear difference is marked.
- *Connected data* says how many rows belong to it, also by way of one other table: the orders of the customers of a town. The number is worked out when the page opens. A source that is paid by use is counted only when somebody presses *Count*.
- *Not known* lists what at least half of the others of its kind have and this one does not, with the columns that should say it.
- The rows, ready queries and evidence cover the tables by way of another one as well. Columns somebody may not read lead nowhere, not even to a number.
- Relationships in both directions, differing values, history and the graph around it were there before.

Known gaps:

- One table between is the most. The lines of the orders of the customers of a town are not counted.
- For rows by way of another table, the keys that join the two are read, not only a number. With millions of them the page says that it takes too long, after 15 seconds.
- Rows are counted, amounts are not added up. That is what metrics and Query are for.

## Phase 5: database connectivity

There: `LABEL`, `ENTITY` and `PROPERTY` in SQL, over HTTP and MCP. Also the PostgreSQL protocol, read-only, for [Power BI and others](pages.md#power-bi-and-other-database-tools). It is tested with a PostgreSQL client and with the statements that Power BI, psql and DBeaver send, not with these programs themselves. Missing: entity types as tables, `METRIC` where a tool writes its own sums, cursors, `COPY`, and cancelling from the tool (closing the connection stops the query).

## Phase 6: incremental maintenance

There: schema changes are found on connecting and wait in Review; decisions survive reading again; only what changed is published, and types whose records did not change are not compared again. One changed record compares its whole type again. Missing: polling, change tracking, a map from a source to all that depends on it, and an index that is updated in part. Today each publication builds the whole lookup index again: about 2.1 seconds at a million statements.

## Phase 7: explanation and impact

There: source statements, graph queries, revision and plan of each query. Results can be [saved](pages.md#saved-results) with all of it, compared with today and approved. Missing: left-out records of an answer, and a preview of what a change does to a number.

## Phase 8: query engine

There: filters, columns, limits and join keys are sent to the sources; Databricks and Snowflake statements that nobody waits for are cancelled. Queries share a memory limit, sort and group on the disk, and can have a time limit; counts and sums are worked out at the source where the answer is the same, also below a join with another source. Answers are used again for a while, and tables can be asked for earlier states. Missing: statistics for join order, measured `EXPLAIN ANALYZE`. The rows of `SQL_TABLE` have to fit into memory. An import of a million statements takes about 25 seconds, because it is checked and published in one transaction.

## Phase 9: developers

There: an HTTP API with typed errors for queries, exports in open formats, rollback. Missing: a version and a description of the API, a Python package, a command for validation and publication in CI.

## Phase 10: deployment

There: one program with UI and storage inside, a Dockerfile, a demo, a setup for a server with HTTPS, a link for the first administrator, an archive of everything and a command to restore it. Missing: published programs and images, Windows, backups by schedule, a version of the stored data and steps to upgrade it.

## Phase 11: governance

There: owners of domains and concepts, who alone approve what is theirs, accounts with email and password or OpenID Connect, tokens with scopes, OAuth for MCP clients, encrypted credentials, secrets that only administrators read, a log of what was sent outside, a log of who asked what, queries in PostgreSQL with the person's own rights. Missing: more than one workspace and so any separation between organisations, groups, two-factor sign-in, rights per source, table and domain, a log of administrative actions. Do not share one server between organisations.

## Known limits

[Limits](limits.md) says what you can change and what is fixed.

| What | Limit |
|---|---|
| Records, values and links of a type | What fits into memory. If not all did, the page of the type says so and nothing published is taken away |
| Rows of `SQL_TABLE` | What fits into memory |
| `ORDER BY` with `LIMIT` | Worked out here: all rows that pass the filters are read from the source |
| A stopped SPARQL query | Ends the next time it reads the graph or finds a row. A very large join of related patterns can go on for a while |
| Memory for a publication | About 5 KiB for each new statement, until it is published |
| Snowflake and Databricks | Tested against stand-ins, not a live account |
| Delta and Iceberg metadata | Not read |
| SPARQL endpoints | Discovery and links, no joins from SQL |
