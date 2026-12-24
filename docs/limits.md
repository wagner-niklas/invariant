# Limits

Invariant sets no fixed maximum on the number of rows, columns or tables it works with. How much it can
handle depends on your machine, your sources and your settings. When something could not be read to its
end, the answer, the page or the log says so, and nothing already published is removed because of it.

## Server settings

Set these as environment variables of the server.

| Variable | Sets | If unset |
|---|---|---|
| `INVARIANT_MEMORY_MB` | Memory for all queries together | Half of the machine's or container's memory |
| `INVARIANT_QUERY_SECONDS` | How long a query may run | Until it is done, or nobody is waiting for it |
| `INVARIANT_LOOK_SECONDS` | How long a search for relationships reads one table | 30 seconds |
| `INVARIANT_CACHE_MB` | Memory for answers that can be reused; `0` keeps none | A sixteenth of the memory |
| `INVARIANT_STORAGE_MB` | Space for all uploaded files and their earlier versions | What the disk or bucket allows |
| `INVARIANT_UPLOAD_MB` | Size of an uploaded file that is not a table | A quarter of the query memory |

An uploaded table can be as large as the disk allows.

## Source settings

Administrators set these on each source.

| Setting | Sources | Sets | If unset |
|---|---|---|---|
| `cache_seconds` | All queried | How long an answer is reused; `0` asks every time | Databricks and Snowflake: 5 minutes. PostgreSQL, MySQL and SQL Server: 30 seconds. Files: 1 hour, or until a new version arrives |
| `most_rows` | Databases, warehouses | Most rows one question may bring into Invariant; more is an error, `0` removes the limit | 10,000,000 |
| `keep_days`, `keep_versions` | Uploaded files | Which earlier versions are kept | All of them |
| `daily_minutes` | Databricks, Snowflake | Query time per day | No limit; use is counted and shown |
| `statement_minutes` | Databricks, Snowflake | Time for one statement; `0` leaves it to the source | 10 minutes |
| `search_minutes` | Databricks, Snowflake | Time for one search for relationships | No limit |
| `class_limit` | SPARQL endpoints | Number of classes read, largest first | 100 |

## Paid sources

Databricks and Snowflake cost money per query. Invariant reads no values from them until a person switches
something on, extracts, searches or asks. See
[what they may cost](adapters.md#what-databricks-and-snowflake-may-cost).

## Security and privacy

These cannot be turned off:

- Sources are only read: one statement at a time, in a read-only transaction.
- Nothing leaves the server, to a linking service or a model, before a person has seen it and agreed.

Secret columns are not extracted, matched or sent. An administrator can open a column.

## Fixed limits

### Set by other services

| Service | Limit | What Invariant does |
|---|---|---|
| PostgreSQL, MySQL | 65,535 parameters in a statement | Sends up to 20,000; beyond that it filters itself |
| SQL Server | 2,100 parameters in a statement | Sends up to 2,000 |
| Snowflake | `SHOW … KEYS` returns at most 10,000 keys | Warns on the source page |
| Databricks | 25 MB in one answer | Fetches larger answers as files |
| Databricks | A warehouse takes time to start | Waits up to 5 minutes |
| Public linking services | Shared by everyone | Sends 6 requests at once, 8 to 40 names in each |
| Language models | Limited context | Sends up to 40,000 characters of names, and says beforehand what is left out |

### How data is examined

Some tasks look at part of the data to finish in reasonable time.

- **Relationships:** two columns are compared using their first 20,000 rows and 2,048 hashes each. Keys are
  compared using all values. The page says how many tables were sampled. Approved relationships are not affected.
- **Questions in several steps:** *Ask* goes up to three steps from the rows it counts. A query can go further.
- **Joins on several columns:** where only the values suggest one, up to 8 partners and 20 combinations are
  tried. You can add other joins by hand.
- **Common words:** a word shared by more than 200 records is not a reason to compare them. The same name or
  number is always compared.
- **Files without column types:** types are taken from the first 200,000 or 100,000 rows. A later value
  that does not fit ends the query with an error; it is never silently left out.
- **Suggestions:** dates, amounts, long texts and columns with very few values are not suggested. You can
  still choose them yourself.

## What a page shows

These limit only what is on screen, never what is stored, searched or exported. Where there is more, the
page says so or has a button for it.

| Place | Shows |
|---|---|
| Query | 5,000 rows; *Download all* for the rest |
| Saved result | Up to 50,000 rows; anything larger belongs in a database |
| Entity | 12 related things of each kind and 5 values, then *Show more* |
| Graph | 400 to 2,000 nodes, depending on what you look at |
| Review | 500 proposals and 1,000 statements of one; the revision has all |
| Overview | 24 findings, the most useful first |
| Statements of an IRI | 500, plus 200 that refer to it; the RDF download has all |
| MCP `search` | 100 per page (continue with `next_offset`); 50 joins of a table, with `joins_total` |
| `log.md` in an OKF export | The last 200 changes and the number of older ones |

The list of tables that [Power BI and other tools](pages.md#power-bi-and-other-database-tools) see can be
up to 30 seconds old.

## Known gaps

- A stopped SPARQL query ends when it next reads the graph. A very large join can take a while to do so.
- An interrupted extraction of entities starts again from the beginning.
- Databricks, Snowflake and MySQL have been tested against stand-ins, not live servers.
