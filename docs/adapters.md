# Source adapters

An adapter connects one source. It reads the catalogue through the source's own interfaces,
keeps native identifiers, runs queries where the data lives and never writes.

## Contract

`SourceAdapter` in `crates/query/src/sources/mod.rs`:

| Method | Must do |
|---|---|
| `discover` | Return catalogues, schemas, tables, columns, types, keys, constraints, comments and lineage where the source has them. |
| `distinct_values` | Return at most `limit` distinct values of one column with counts. Never rows. |
| `table_provider` | Return a live DataFusion table that pushes projection, filters and limits to the source and records each statement it sends. |
| `marks` | Optional. Return the smallest hashes of a column's values with row counts, to find [relationships](pages.md#relationships). Never values. Tested against PostgreSQL, SQL Server, SQLite and files; MySQL, Snowflake and Databricks use the same SQL but were not run yet. |
| `permissions` | Say whether read-only access is enforced, by what, and warn about write privileges. |
| `ping` | Run a trivial read to check the connection. |

A table provider that accepts a hash join's dynamic filter must report that expression from
`ExecutionPlan::apply_expressions`. DataFusion builds the filter only if it can find it in the
probe side; a scan that hides it waits for a filter that never arrives. The filters of
`ORDER BY ... LIMIT` and `MAX` are switched off in `hybrid.rs`: they are final only when the source
has answered, so a scan that waits for them waits for itself.

Secrets are held apart from configuration, stored with mode 0600, and returned by no API.

## Adapters

| Source | State | Discovery | Execution | Notes |
|---|---|---|---|---|
| PostgreSQL | Supported | `pg_catalog`, `information_schema` | `BEGIN READ ONLY` transactions | TLS with certificate check by default, except on this machine. See below. |
| MySQL, MariaDB | Supported | `information_schema`, histograms, view definitions | `START TRANSACTION READ ONLY` in a read-only session | TLS with certificate check by default, except on this machine. |
| SQL Server, Azure SQL | Supported | `sys` catalog views, view definitions | `SELECT` only; SQL Server has no read-only transactions | TLS with certificate check by default, except on this machine. SQL Server user and password. |
| SQLite | Supported | `sqlite_schema`, PRAGMA functions, the stored values | The file, opened read-only in this process | One file on the server. |
| Snowflake | Implemented, not verified against a live account | `INFORMATION_SCHEMA`, `SHOW ... KEYS`, `OBJECT_DEPENDENCIES` or view definitions | SQL API on a warehouse | Key pair, programmatic access token or OAuth client credentials. No browser sign-in. |
| Databricks | Implemented, not verified against a live workspace | Unity Catalog REST and lineage API | SQL Statement Execution API on a warehouse | Personal access token or OAuth client credentials. No browser sign-in. |
| Lakehouse files | Supported | Folder layout and optional `_meta.json` | DataFusion over Parquet and CSV | In CSV files a column with numbers that start with a zero is text, so keys stay as they are. Delta and Iceberg metadata are not read. |
| Uploaded files (CSV, Excel, Parquet) | Supported | Column types from every value of the file | DataFusion over Delta | Stored by Invariant, on its disk or in an object storage, with their versions. See below. |
| SPARQL endpoint | Discovery only | `SELECT` sampling | Remote endpoint | Not joinable from SQL. |
| Document stores | Designed, not built | | | See below. |

## PostgreSQL

Encryption follows the setting `tls`, then `sslmode` in the connection URL. `tls_ca` or `sslrootcert`
names the file of a private CA, such as the one of Amazon RDS.

| `tls` | `sslmode` | What happens |
|---|---|---|
| `verify` | `verify-full`, `verify-ca` | Encrypted; the certificate must be valid and made for the host name |
| `unverified` | `require` | Encrypted; any certificate is accepted, and the page of the source says so |
| | `prefer`, `allow` | Encrypted if the server offers it |
| `off` | `disable` | Not encrypted |
| `auto` | none | `off` on this machine, `prefer` for a host name without a dot (another container), `verify` for all others |

The password exchange is bound to the certificate where the server supports it
(`channel_binding=require` insists on it). Client certificates are not supported.

**Pushdown.** Filters, the columns asked for, many groupings and sums, and inner and left joins between
tables of one database run in PostgreSQL. A join is handed over only where the database gives the same
answer as this server would; otherwise the rows are joined here.
[pushdown.rs](../tests/pushdown.rs) compares the answers.

**Whose rights.** By default every query runs with the rights of the role in the connection, and receipts
say "service account". With the setting `run_as` = `user`, each query runs as the role named like the
email address of the person who asks (`SET LOCAL ROLE`), so grants and row-level security of the database
hold. For each person an administrator of the database creates such a role and grants it to the role of
the connection:

```sql
CREATE ROLE "ada@example.com";
GRANT "ada@example.com" TO invariant_reader;
```

A token that belongs to no account is refused. Discovery, samples of values and saved results still use
the connection's role or the rights of whoever saved them, and others can see those. No other kind of
source can run a query as the person yet.

## MySQL, SQL Server, SQLite and Snowflake

These share one live table, `sources/live.rs`. Databases differ in what a comparison means,
so each filter is judged by the type of its column and the database:

| Judged | What happens | Example |
|---|---|---|
| Exact | The source filters | Numbers everywhere; text in Snowflake and SQLite |
| Superset | The source filters, and DataFusion checks its rows again | `=` and `IN` on MySQL and SQL Server text: their collations find `de` for `DE` |
| No | DataFusion filters | `<>` and `<` on MySQL and SQL Server text; date and time columns in SQLite |

**MySQL and MariaDB**
- A database is a schema here: `source.database.table`.
- `TINYINT(1)` is a number, because it often holds more than 0 and 1. `BIT(1)` is a boolean.
- `'0000-00-00'` is no date and is read as NULL.
- A `BIGINT UNSIGNED` above 9,223,372,036,854,775,807 ends the query with an error.
- Settings: `host`, `port`, `database`, `user`, `tls` (`auto`, `verify`, `unverified`, `off`), `tls_ca`,
  or `url` in place of the first four. Secret: `password`.

**SQL Server and Azure SQL**
- One source is one database: `source.schema.table`. Version 2019 or later, for finding relationships.
- SQL Server has no read-only transactions. Only SELECT is generated; use a user who can only read. The
  page of the source warns about write rights it finds.
- Times are read to the microsecond. `decimal` and `money` are read as 64-bit fractions.
- Kinds of values, such as email addresses or IBANs, are not recognised: SQL Server has no regular
  expressions before 2025. Relationships are found by the values themselves.
- Not there: Windows and Microsoft Entra sign-in, named instances (give the port).
- Settings: `host`, `port`, `database`, `user`, `tls` (`auto`, `verify`, `unverified`, `off`), `tls_ca`.
  Secret: `password`.

**SQLite**
- Any column can hold any value, whatever it was declared as. Discovery looks at the values: a column
  gets a type only if all of them have it, and is read as text otherwise. In files above 1 GB it looks
  at the first 200,000 rows of each table.
- If a value of another type arrives later, the query ends with an error that says to reconnect.
- The schema is always `main`. Setting: `path`.

**Snowflake**
- One source is one database. Names are taken in capitals unless written in double quotes.
- There are no read-only transactions in Snowflake. Only SELECT and SHOW are sent; use a role that can
  only read. The page of the source warns about write privileges it finds.
- Whole numbers above 64 bits end the query with an error. `NUMBER` with decimals is read as a 64-bit
  fraction, times to the microsecond.
- A statement is cancelled when its query is given up.
- Settings: `account`, `database`, `warehouse`, `role`, `user`, `oauth_token_url`, `oauth_scope`. Secrets:
  `private_key` with `private_key_passphrase`, or `token`, or `client_id` with `client_secret`.

`tests/live_sources.rs` compares the filters of SQLite, MySQL and SQL Server with DataFusion's own, on
real databases. The MySQL part needs `INVARIANT_TEST_MYSQL`, the URL of an empty test server, and the
SQL Server part `INVARIANT_TEST_MSSQL`.
Snowflake is tested against a stand-in for its SQL API.

## Uploaded files

**Sources → Upload files** turns each CSV, Excel (`.xlsx`, `.xlsm`) or Parquet file into a table, `<source>.files.<table>`, named after the file. These files are the one kind of source data that Invariant stores itself. It keeps two things for each version: the file as it came, and the table as [Delta](https://delta.io), which Spark, Databricks and others can read too:

```
<source>/<table>/_delta_log/      the log of the Delta table
<source>/<table>/part-….parquet   the rows of one version
<source>/_originals/<table>/      the files as they came
```

- **Reading.** The first line holds the column names. The separator (comma, semicolon, tab or `|`) and the encoding (UTF-8, UTF-16, otherwise Windows-1252) are recognised. A line with too few or too many values is refused with its number. Of a workbook each sheet becomes a table; hidden sheets are left out, and a formula counts as the value that Excel saved. Old `.xls` files have to be saved as `.xlsx`. In Parquet, decimals become fractions of 64 bits, and lists and structures become text.
- **Types.** A column is a whole number, number, true/false, date or time only if all of its values are. Numbers with a leading zero, such as postcodes, stay text; so do dates with slashes, because day and month could be either way round. `1.234,56` and `31.12.2026` are understood in files that do not use the comma as separator.
- **Update.** A new version replaces all rows and keeps the table's name, so definitions, value dictionaries and queries stay attached. If columns are missing, a type changes or no rows are left, nothing is changed until you confirm. Values collected for a dictionary are read again.
- **Earlier versions** can be downloaded and [asked](query-extensions.md#earlier-states-of-a-table). All of them are kept, so that an old number can be calculated again. In the settings of the source, `keep_days` deletes them that many days after a newer one took their place (`0` keeps none) and `keep_versions` limits how many a table has; what saved results need of a deleted version is then only the rows they kept. The one in use always stays. What is too old is deleted at the next upload, once a day and when the server starts.
- **Delete.** Deleting a table or its source deletes the stored files of all versions.

### Where the files are

Without a setting they are in the data directory, under `uploads/`. With `INVARIANT_STORAGE` they are in an object storage:

| `INVARIANT_STORAGE` | Signs in with |
|---|---|
| `s3://bucket/folder` | `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and `AWS_REGION`, or the role of the machine. `AWS_ENDPOINT` for another service that speaks S3 |
| `az://container/folder` | `AZURE_STORAGE_ACCOUNT_NAME` and `AZURE_STORAGE_ACCOUNT_KEY`, or a managed identity |
| `gs://bucket/folder` | `GOOGLE_SERVICE_ACCOUNT`, or the account of the machine |

Files that were uploaded before move there at the next start. The list of them, `files.json`, stays in the data directory: back up both. One folder belongs to one server. To go back to the disk, [export everything](pages.md#move-everything) and restore it on a server without the variable. S3 is tested against a stand-in; Azure and Google Cloud are not tested.

`INVARIANT_UPLOAD_MB` limits one file, and `INVARIANT_STORAGE_MB` all files with their earlier versions together. Both hold for the whole server.

| Request | Purpose |
|---|---|
| `GET /api/sources/{id}/files` | The files of a source |
| `POST /api/sources/{id}/files?name=orders.csv` | Adds the file in the body as a table. If a workbook has several sheets, the answer names them in `sheets` and nothing is stored; ask again with `&sheet=Name` |
| `POST ...?name=orders.csv&replace=orders&accept=true` | New version of a table. Without `accept`, a version that would break something answers `applied: false` with the differences |
| `GET /api/sources/{id}/files/{table}?version=2` | The file of a version as it came; without `version`, of the one in use |
| `DELETE /api/sources/{id}/files/{table}` | Deletes a table |

Uploading and deleting need the `admin` scope.

## Document stores

The planned mapping keeps the same contract: a database is a catalogue, a collection is a
table, and JSON paths sampled from a bounded number of documents are columns with the types
seen. `distinct_values` becomes an aggregation on one path. Filters that the store can express
are pushed down and the rest are applied by DataFusion. Nothing of this is implemented, and
adding such a source is refused with a message saying so.

## What Databricks and Snowflake may cost

Both cost money for as long as their warehouse works. Invariant keeps that small:

- **What is used is always counted.** The page of the source shows the queries and minutes of today.
  Queries that run at the same time count once. It is written to `source-usage.json`, so a restart
  changes nothing.
- **A limit is yours to set.** There is none until somebody sets one in the settings of the source:
  `daily_minutes` for a day, `statement_minutes` for one query (10 if left out, 0 for the limit of the
  source itself) and `search_minutes` for one search for relationships. People, agents and searches
  share the daily one. When it is reached, running queries are cancelled and new ones refused until
  midnight UTC. A limit that was set before stays as it is.
- **Nothing by itself.** Starting the server, connecting and choosing tables read no rows. After a
  restart the catalog of Snowflake is taken from the last time; press Reconnect to read it again.
  Databricks says once for each selected metric view which columns are measures. Values are read
  when a person switches on a value dictionary, extracts values, runs a search or a query.
- **Cancelled when nobody waits.** If a page is closed or an agent leaves, the statement is
  cancelled at the source.
- **The same is not asked twice.** An answer of a source is used again for 5 minutes, whoever asks, and the
  page says how old it is. *Read again* asks anew. `cache_seconds` changes the time; `0` turns it off.
- **Little is fetched.** The source sends one row more than is shown. It counts, adds up and groups
  itself where the answer is the same as here: also calculated sums such as `SUM(price * quantity)`,
  metrics with a condition, different values, and groups by day, month or year. If a table is joined with one
  of another source, each source filters its part, and the rows are added up for each key before they come
  here to be joined.
- **Not too much.** One question brings at most 10 million rows of a source here. More ends it with
  an error that says what to do, never with a part of the answer. `most_rows` changes that; `0` is no limit.
  Large answers arrive in parts. A download of all rows and the search for relationships are not limited by this.
- **Searches** for relationships start only when a person asks, who sees before how many tables
  it reads. They can be stopped, and the next one goes on there, see [pages](pages.md#relationships).

What Invariant cannot see: a warehouse stays on for a while after a query, and that is billed too. Let
it stop itself early (auto stop in Databricks, `AUTO_SUSPEND` in Snowflake). If the server is killed
while a query runs, nobody cancels it: also set a statement timeout for the warehouse, and a budget
or resource monitor there. All of this is tested against stand-ins, not a live account.
