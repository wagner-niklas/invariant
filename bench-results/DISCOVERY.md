# Discovery

Written by `INVARIANT_RECORD=1 bun run test reference_`. Times are of a debug build with all datasets side by side.

## Reference datasets

They are in `tests/data/reference`, with the right answers beside them. Rules were made and corrected with this data, so the numbers show that nothing got worse, and not how well it does elsewhere.

A type counts as found where all its identifier columns are listed or lead there by a relationship that was found. Values are the different values of these columns that lead to an entity after everything was published.

| Dataset | Relationships right / wrong / missed | Types right / wrong / missed | Properties suggested | Record pairs right / wrongly merged / missed / asked | Values with an entity | Questions right | Seconds |
|---|---|---|---|---|---|---|---|
| customers-and-orders | 3 / 0 / 0 | 1 / 0 / 0 |  | 219 / 0 / 11 / 7 | 340 of 340 | 1 | 4.2 |
| municipalities | 1 / 0 / 0 | 1 / 0 / 0 | 1 of 1 |  | 90 of 90 | 1 | 0.9 |
| industrial-sensors | 0 / 0 / 0 | 1 / 0 / 0 |  |  | 44 of 44 | 1 | 0.7 |
| equipment-and-components | 4 / 0 / 0 | 1 / 0 / 0 |  |  | 80 of 80 | 1 | 1.1 |
| shipping-addresses | 2 / 0 / 0 | 1 / 0 / 0 |  |  | 60 of 60 | 2 | 0.7 |
| chemical-substances | 2 / 0 / 0 | 1 / 0 / 0 | 1 of 1 |  | 47 of 47 | 1 | 1.0 |

Relationships together: precision 100 %, recall 100 %. Values with an entity: 100.0 %.

## Fields no rule was made for

Small made-up datasets in `tests/unfamiliar.rs`. The right answers were written down before the first run. The first five then had 4 of 6 types right and 2 missed; two rules were changed because of that. The other three came after, and no rule was changed because of them.

| Field | Looked at when rules were made | Types right / wrong / missed | Properties right / wrong / missed |
|---|---|---|---|
| library | yes | 2 / 0 / 0 | 2 / 0 / 0 |
| wind farm | yes | 1 / 0 / 0 | 0 / 0 / 0 |
| museum | yes | 1 / 0 / 0 | 3 / 0 / 0 |
| school | yes | 1 / 0 / 0 | 0 / 0 / 0 |
| laboratory | yes | 1 / 0 / 0 | 0 / 0 / 0 |
| port | no | 1 / 0 / 1 | 1 / 0 / 0 |
| german shop | no | 2 / 0 / 0 | 2 / 0 / 0 |
| beekeeper | no | 1 / 0 / 0 | 0 / 0 / 0 |
