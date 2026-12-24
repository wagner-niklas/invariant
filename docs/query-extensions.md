# Querying with SQL and SPARQL

SQL and SPARQL read the same things: live tables and the published graph.

## Names in SQL

A table is `source.schema.table`. The last part is enough when only one table or view is called so,
and upper and lower case do not matter unless two names differ only in that. The answer shows the
query with its full names. Views store the full names, so a new table never changes them.

## A dot instead of a join

A dot after a column goes on to what the column stands for.

```sql
SELECT customer_id.name, ship_country.label, SUM(revenue)
FROM orders
WHERE customer_id.region_id.name = 'North'
GROUP BY ALL
```

| After the dot | Where the column | It reads |
|---|---|---|
| a column | refers to another table, over a published relationship | the row there, any number of steps |
| `label`, `entity` | has a [value dictionary](pages.md) | the name or IRI, like `LABEL(column)` and `ENTITY(column)` |
| any other name, or a number of Wikidata | stands for something known | that property, like `PROPERTY(column, 'name')` |

- A path never adds or removes rows. A row without a partner has `NULL`. If a key is there twice, the
  query ends and says so, because rows would be counted twice. A view is checked when it is written.
- It works in every clause, next to joins you write yourself, inside `METRIC` queries and across databases.
- The answer shows the joins that were written for you. A view stores them, so it keeps its meaning.
- The column is called as it was written, `"customer_id.name"`, unless you name it with `AS`.
- Names of tables come first: with `FROM orders JOIN customer`, `customer.name` is the joined table.
- A path starts at a column of a table or view in `FROM`, not of a subquery or `WITH`. Keys of
  several columns, and the way back from one row to the many that refer to it, still need a `JOIN`.

## `LABEL(column)` and `ENTITY(column)` in SQL

What a value means, for columns with a [value dictionary](pages.md): its name, or the IRI of its entry.

```sql
SELECT LABEL(ship_country) AS country, COUNT(*) AS orders
FROM orders
WHERE LABEL(ship_country) IN ('Germany', 'France')
GROUP BY ALL
```

`DE`, `Germany` and `Deutschland` are one group here. Values without an entry give `NULL`. A
condition is sent to the source as the spellings it stands for.

## `PROPERTY(column, name)` in SQL

What is known about the thing a value stands for: a [property](pages.md#values) by its name or IRI,
or a fact accepted from Wikidata by its number.

```sql
SELECT LABEL(ags) AS town, PROPERTY(ags, 'Population') AS people, COUNT(*) AS customers
FROM customers
GROUP BY ALL
```

Numbers and dates keep their type. A value that stands for nothing known gives `NULL`, and so does a
property for which your sources disagree until someone chose which column counts. In SPARQL the
property is a predicate of the entity.

## Open data while a query runs

`SERVICE` asks a SPARQL endpoint elsewhere. Inside `SPARQL_TABLE`, what it answers can be joined with
tables in SQL.

```sql
SELECT c.city, MAX(w.population) AS population, COUNT(*) AS customers
FROM dim_customer c
JOIN SPARQL_TABLE('
  SELECT ?city ?population WHERE {
    SERVICE <https://query.wikidata.org/sparql> {
      ?c <http://www.wikidata.org/prop/direct/P31> <http://www.wikidata.org/entity/Q1549591> ;
         <http://www.wikidata.org/prop/direct/P1082> ?population ;
         <http://www.w3.org/2000/01/rdf-schema#label> ?city .
      FILTER(LANG(?city) = "de")
    }
  }') w ON c.city = w.city
GROUP BY c.city
```

- What stands between the braces is sent, and nothing else. It is answered on its own and joined here.
- It is sent when the query runs, not while you write it. The Query page has examples under
  **Examples**, then **Open data**.
- Only public `http` and `https` addresses are asked. A redirect is followed if its address is public too.
- A call has 60 seconds and its answer 256 MB. `SERVICE SILENT` goes on without a service that fails.
- Such an answer is not kept for the next time: the service may say something else then.

Any SPARQL 1.1 endpoint that answers in JSON can be named. These answered a small question on
2026-12-24:

| Publisher | Endpoint |
|---|---|
| Wikidata | `https://query.wikidata.org/sparql` |
| DBpedia | `https://dbpedia.org/sparql` |
| EU Publications Office | `https://publications.europa.eu/webapi/rdf/sparql` |
| data.europa.eu | `https://data.europa.eu/sparql` |
| UniProt | `https://sparql.uniprot.org/sparql` |
| Swiss government (LINDAS) | `https://lindas.admin.ch/query` |
| OpenStreetMap (QLever) | `https://qlever.dev/api/osm-planet` |
| Getty vocabularies | `https://vocab.getty.edu/sparql` |
| ZBW thesaurus for economics | `https://zbw.eu/beta/sparql/stw/query` |
| Japan statistics | `https://data.e-stat.go.jp/lod/sparql/alldata/query` |
| European Patent Office | `https://data.epo.org/linked-data/query` |
| HM Land Registry, UK | `https://landregistry.data.gov.uk/landregistry/query` |
| UK Parliament | `https://api.parliament.uk/sparql` |
| Environment Agency, England (bathing water) | `https://environment.data.gov.uk/sparql/bwq/query` |

## Tables in SPARQL

The name of a table is a prefix, its columns are properties and its rows are resources, as in the
[W3C Direct Mapping](https://www.w3.org/TR/rdb-direct-mapping/).

```sparql
SELECT ?country ?company (SUM(?revenue) AS ?total) WHERE {
  ?order orders:revenue ?revenue ;
         orders:ship_country/skos:prefLabel ?country ;
         orders:customer_id/customers:name ?company .
}
GROUP BY ?country ?company
```

- `?order a orders:` stands for every row. A missing value has no triple, so use `OPTIONAL` for it.
  `SUM`, `AVG`, `MIN` and `MAX` give nothing for a group in which a value is missing, as the standard
  says. Write `SUM(COALESCE(?revenue, 0))`, or leave the `OPTIONAL` out.
- A column that refers to another table leads to its row, over a published relationship.
- A column with a dictionary leads to its entry in the graph, and from there to everything known
  about it.
- When two tables share a name, the prefix is `schema_table` or `source_schema_table`.
- The patterns about tables become SQL with their conditions, joins, limits and, where possible,
  sums and counts. The answer shows that SQL.
- Only `/` and `^` can be used in paths over columns. Rows are not in a named graph, so these
  patterns stand outside `GRAPH`. A row can be compared or returned only when its table has a key.
- A pattern outside `GRAPH` reads all published graphs. A statement published in two graphs is
  found twice; use `DISTINCT` where that matters.

## Mixing both

Two extensions put one language inside the other. Their shape follows SAP HANA Cloud's `SPARQL_TABLE` and `SQL_TABLE`; they are
Invariant's own implementation and have not been checked for drop-in compatibility with HANA.

Both work at `POST /api/sql` and `POST /api/sparql`, on the Query page and through the
MCP [`query` tool](mcp.md). Set `language` to `sql` or `sparql` according to the outer query.
Both require the query scope.

## `SPARQL_TABLE` in SQL

A table function that takes one string literal holding a SPARQL `SELECT`, over the graph, over
[tables](#tables-in-sparql) or both.

```sql
SELECT t.shipment_id
FROM erp.sales.shipments t
JOIN SPARQL_TABLE('
  SELECT ?raw WHERE {
    GRAPH ?m { ?fv inv:field <https://kg.example.com/source/erp/erp/sales/shipments/ship_to_country> ;
                   inv:value ?raw ; inv:denotes ?e }
    GRAPH ?l { ?e skos:exactMatch <http://www.wikidata.org/entity/Q183> }
  }') g ON t.ship_to_country = g.raw;
```

- Each projected variable becomes a column of the same name.
- IRIs and literals appear as their lexical value. A column is typed as integer, decimal or
  boolean only when every value in it has such a datatype; otherwise it is text.
- The call is evaluated on the published revision while the SQL is planned. The tables it reads
  are listed with the answer like all others.
- When the result joins a source table, its keys are sent to the source as a filter
  (`= ANY($n)` for PostgreSQL, `IN (...)` for the others), so the source returns only matching
  rows. The response lists every statement sent, with that filter.

## `SQL_TABLE` in SPARQL

A graph pattern that takes one string literal holding a read-only SQL query.

```sparql
SELECT ?shipment_id WHERE {
  SQL_TABLE("SELECT shipment_id, ship_to_country AS raw FROM erp.sales.shipments")
  GRAPH ?m { ?fv inv:field <https://kg.example.com/source/erp/erp/sales/shipments/ship_to_country> ;
                 inv:value ?raw ; inv:denotes ?e }
  GRAPH ?l { ?e skos:exactMatch <http://www.wikidata.org/entity/Q183> }
}
```

- Each output column binds the SPARQL variable of the same name. Characters that are not
  letters, digits or `_` become `_`.
- `NULL` is unbound, and it joins with nothing, as in SQL. Numbers and booleans become typed literals, dates `xsd:date`, text plain
  literals. Text in a column named `iri` or ending in `_iri` becomes an IRI when it is an
  absolute `http`, `https` or `urn` IRI.
- The SQL runs first and its rows are inlined as `VALUES`. They have to fit into memory
  (`INVARIANT_MEMORY_MB`), or the query ends with an error; filter in SQL. Joins are not pushed from the graph side into this SQL.

## `METRIC(name)` in SQL

The published calculation of a [metric](pages.md#metrics).

```sql
SELECT o.region, METRIC(margin) AS margin
FROM erp.sales.orders o
JOIN erp.sales.customers c ON o.customer_id = c.id
WHERE c.segment = 'retail'
GROUP BY o.region
```

- It stands in `SELECT`, `HAVING` or `ORDER BY`. The query must start `FROM` the table or view the
  metric is calculated from. The metric's own `WHERE` is kept inside its calculation, so other
  columns of the query still see all rows.
- Other tables, views, subqueries and `SPARQL_TABLE` can be joined with `JOIN` or `LEFT JOIN` on
  equal columns. A join that repeats rows would count them twice. This is checked before the
  query runs: if the joined side has a key more than once, the query is refused.
- It also works in views and inside `SQL_TABLE` in SPARQL.

## `MEASURE(name)` in SQL

A measure of a Databricks metric view, calculated by the SQL warehouse.

```sql
SELECT region, MEASURE(revenue) AS revenue
FROM dbx.sales.revenue_metrics
WHERE order_month >= DATE '2026-01-01'
GROUP BY ALL
ORDER BY revenue DESC
```

- `WHERE` filters the columns to group by; `HAVING` filters measures.
- A measure cannot be calculated from other results, so it is never added up here. A query that
  Databricks could not calculate as a whole, for example after a join, is refused with the reason.
  Group first in a subquery or view, then join that.

## Earlier states of a table

```sql
SELECT n.id, n.amount, o.amount AS before
FROM orders n JOIN orders VERSION AS OF 3 o ON o.id = n.id;

SELECT METRIC(revenue) FROM orders TIMESTAMP AS OF '2026-12-01 08:00';
```

`FOR VERSION AS OF`, `FOR TIMESTAMP AS OF` and `FOR SYSTEM_TIME AS OF` mean the same. A time without a zone is UTC. The
state comes from the source, so it goes back as far as the source keeps it:

| Source | Version | Time | How far back |
|---|---|---|---|
| Uploaded files | yes | yes | All versions, unless [the source](adapters.md#uploaded-files) is set to delete them |
| Databricks (Delta) | yes | yes | As the table says there, usually 7 days |
| Snowflake | no | yes | `DATA_RETENTION_TIME_IN_DAYS` of the table, usually 1 day |
| Others | no | no | Save the result of a query to keep it |

A view and a metric view have no earlier states: name the state at the tables inside. Definitions are those of now.
The columns are those the table has now, except in uploaded files, where each version has its own.

## Parameters

Send values apart from the query text. They are bound, never pasted into it.

```json
{ "sql": "SELECT * FROM erp.sales.shipments WHERE ship_to_country = $code",
  "params": { "code": "DE" } }
```

In SQL a parameter is `$name`. In SPARQL it is `?name` or `$name`, and without a value it is a variable
like any other. `{"iri": "..."}` is an IRI in
SPARQL and a string in SQL.

## Read only

- Exactly one statement is accepted, and only a query (or `EXPLAIN`). DDL, DML and other
  statements are refused before anything reaches a source.
- PostgreSQL and MySQL statements run in read-only transactions and SQLite files are opened
  read-only, so the database refuses writes too.
- SPARQL Update is not offered. The graph changes only through reviewed proposals.
- `SQL_TABLE` and `SPARQL_TABLE` can nest as deep as you like. A query that reads itself, by way of a
  view, is refused.
- An answer says so when it has more rows than were asked for. `POST /api/sql/download` and
  `POST /api/sparql/download` give all of them as a file, as does *Download all* on the page.
- A query ends when nobody waits for it any more. Queries together use half of the memory of the
  machine; sorting and grouping go on on the disk. See [limits](limits.md).

Published views are queried as `views.<name>`.
