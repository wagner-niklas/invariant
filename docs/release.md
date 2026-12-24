# Before a release

Every commit runs the tests in [`ci.yml`](../.github/workflows/ci.yml). Power BI Desktop cannot run there,
so try it by hand before each release, on Windows, against the version you are about to release.

## Power BI

Start Invariant with `INVARIANT_PG_ADDR=127.0.0.1:5433` and the demo data, and publish one view that uses
a metric. Set up the connection as in [Power BI and other database tools](pages.md#power-bi-and-other-database-tools).

| # | Do | Expect |
|---|---|---|
| 1 | Connect with a token that has the `query` scope | The sources appear as schemas, with their tables and views |
| 2 | Connect with a wrong token | Refused, with no list of tables |
| 3 | Load a table in import mode | As many rows as the same `SELECT count(*)` in the app |
| 4 | Load the published view and sum its measure | The number the app shows for the metric |
| 5 | Load two related tables and open the model view | The published relationship is detected |
| 6 | DirectQuery: a visual with a filter, a grouping and a top 10 | The same numbers as in the app |
| 7 | Connect with a token of an account that may not read a column | The column is not listed, and naming it fails |
| 8 | Open Settings, Activity | Each query of the steps above is there, under the token's name |
| 9 | Revoke the token and refresh | Refused |

Write down the date, the version of Invariant and of Power BI, and every step that failed.
