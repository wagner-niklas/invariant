# Reference datasets

Six small sets of tables with known answers. They have nothing to do with each other, and nothing in the engine knows them.

| Dataset | What is hard about it |
|---|---|
| `customers-and-orders` | The same companies in three systems, spelt differently. Some share a name but not a country |
| `municipalities` | Keys that lost the zero at the start, and two sources that disagree |
| `industrial-sensors` | Things that no table lists and that have no name |
| `equipment-and-components` | A table that points at itself |
| `shipping-addresses` | Two places in each row, and places with the same name |
| `chemical-substances` | Identifiers the engine does not know |

Each folder has one folder per system, and `expected.json` with what is true. All of it is made up, except public codes and names (municipality keys, CAS numbers, countries). Populations and other numbers are invented.

**Try one:** upload the CSV files of a dataset under *Sources*, or connect the folder of a system as lakehouse files.

**Change them:** in `scripts/reference-data.mjs`, then run `bun scripts/reference-data.mjs`. With `--check` it only compares.

**Measure:** `INVARIANT_RECORD=1 bun run test reference_` writes [the results](../../../bench-results/DISCOVERY.md).
