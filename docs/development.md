# Development

You need [Bun](https://bun.sh), [Rust](https://rustup.rs) and a C++ compiler (on a Mac: `xcode-select --install`; on Linux: `clang`, `libclang-dev` and `cmake`). The first build takes several minutes and needs about 10 GB of free disk space. Every command checks this first and says how to fix what is missing.

With [`just`](https://github.com/casey/just) (`brew install just`), `just --list` shows the commands that CI runs too:
`just setup`, `just dev`, `just test`, `just check`, `just build`, `just docker` and `just size`. `just dev` starts the server
and the web app side by side, in a data folder of its own, `data-dev/`, with test users: `admin@dev.test`, `publisher@dev.test`,
`reviewer@dev.test`, `analyst@dev.test` and `viewer@dev.test`. The server prints their password; `just reset` starts
fresh. Release builds cannot create them. The `bun` commands below do more: they watch the server's code and keep
the build folder small.

| Command | What it does |
|---|---|
| `bun dev` | Installs, builds and starts everything |
| `bun run test` | Checks the types of the web app and runs its tests and all Rust tests |
| `bun run test uploads` | Runs only the Rust tests with that word in their name or file name |
| `bun run typecheck` | Checks the types of the web app |
| `bun run build` | Builds the whole app as one program: `target/release/invariant` |
| `bun run clean` | Removes build output that is no longer used; `--all` empties the build folder |
| `bun run doctor` | Checks this machine and shows the disk use of the project |

`bun test` and `bun build` without `run` are commands of Bun itself and do something else.

## While `bun dev` runs

- Changes to the UI appear as you save.
- Changes to the server rebuild and restart it. While the code does not compile, the last working server keeps running. Restart by hand instead with `bun dev --no-watch`.
- Ctrl-C stops everything.

| Variable | Default | Meaning |
|---|---|---|
| `INVARIANT_ADDR` | `127.0.0.1:8080` | Address of the server |
| `INVARIANT_WEB_PORT` | `3000` | Port of the UI |
| `INVARIANT_DATA` | `data` | Data folder. Two servers cannot share one |
| `INVARIANT_TARGET_LIMIT_GB` | `15` | Size at which the build folder is tidied |
| `INVARIANT_MIN_FREE_GB` | `5` | Free disk space below which nothing is built |

To run a second copy beside the first:

```sh
INVARIANT_ADDR=127.0.0.1:8081 INVARIANT_WEB_PORT=3001 INVARIANT_DATA=data-2 bun dev
```

## On a server

These settings matter once other computers can reach Invariant. `invariant --help` lists all of them.

| Variable | Meaning |
|---|---|
| `INVARIANT_ADDR` | `0.0.0.0:8080` to be reachable from outside, as in the Docker image |
| `INVARIANT_DATA` | Folder that has to survive an update. Only one server may use it |
| `INVARIANT_PUBLIC_URL` | The HTTPS address people use |
| `INVARIANT_ADMIN_EMAIL` | The first administrator. If it is missing, the person who opens the link enters it |
| `INVARIANT_SECRET_KEY` | Encrypts stored passwords and API keys: `openssl rand -base64 32` |
| `INVARIANT_PG_ADDR` | The PostgreSQL endpoint for [Power BI and others](pages.md#power-bi-and-other-database-tools). Off without it |
| `INVARIANT_ADMIN_TOKEN` | A known administrator token for programs, for automation. Leave it out otherwise |
| `INVARIANT_SIGN_UP` | `0` lets only invited people in. Otherwise anyone may ask for an account |
| `INVARIANT_DATABASE_URL` | Keeps accounts, tokens and sign-ins in this PostgreSQL database. Without it in `users.db` in the data folder |

A new install prints a link in its log that creates the administrator account, `bun dev` too. See [signing in](sign-in.md).

## Stored data

Sources, proposals, settings and whatever was found out are named JSON documents in `state.db`, one SQLite
database in the data folder ([`crates/state`](../crates/state/src/lib.rs)). The layout has a version. To
change it, add a step to `STEPS`; never edit a released one. At the next start the database is copied to
`state.db.before-<version>` and upgraded. A build refuses data of a newer version.

The revision log, the graph, the ledger, uploads, `audit.jsonl` and `users.db` are not in `state.db`.

## Disk use

Cargo never deletes old build output, so `target/` grows with every change of dependencies and every
different build command. `bun dev`, `bun run test` and `bun run build` remember which pieces they used. When
the folder grows beyond the limit, they remove the compiled pieces that none of them used in the last week,
and the incremental cache, at first what is older than a day, then what is older than an hour. `bun run clean`
removes all of both. Without the incremental cache, the next build of Invariant's own crates takes longer;
dependencies are not compiled again. Nothing is removed while a build is running, and the data folder is not
touched.

Four choices keep it small to begin with. Please keep them:

- **One selection of packages.** Building a single package can switch off features of shared dependencies, and all of DataFusion is then compiled and stored a second time. The server depends on every crate, so it and the whole workspace use the same features.
- **The benchmark is not part of the workspace.** It needs other features of Arrow. Run it from its own folder: `cd apps/bench && cargo run --release -- --help`. Its build folder is `apps/bench/target`; empty it with `cargo clean` there. It uses `invariant-semantic` without the `validation` feature, because the SHACL libraries switch on RDF 1.2 in Oxigraph, which `rdf-fusion` 0.3.1 does not support.
- **One program for the integration tests.** `tests/all.rs` lists the files in that folder; a test fails if one is missing. One program per file would take about 270 MB each.
- **Little debug information.** Your own code keeps file and line numbers. To step through it in a debugger, set `debug = true` in the root `Cargo.toml`.

Docker keeps its own build cache. `docker builder prune` empties it, for all projects.

## Reference data and numbers

[The demo](../demo/README.md) has real public data in two databases and a file. With its databases running, this sets everything up like a person would and compares every answer of its README:

```sh
./demo/start.sh databases
INVARIANT_TEST_DEMO=1 bun run test demo_solar
```

The README is the test: a question or query that you add there is checked too. [Birds, airports and airlines](../tests/data/airports/README.md) works the same with other data, so that nothing is made to fit one of them. It needs SQL Server, whose licence `ACCEPT_EULA=Y` accepts:

```sh
ACCEPT_EULA=Y tests/data/airports/start.sh
INVARIANT_TEST_AIRPORTS=1 bun run test demo_airports
```

`tests/data/reference` has [six small datasets](../tests/data/reference/README.md) with known answers. `bun run test reference_` checks that discovery and the questions come out right; with `INVARIANT_RECORD=1` it writes the numbers to `bench-results/DISCOVERY.md`. Run it when you change how things are found or compared, and compare the file. `bun run test unfamiliar` does the same with small made-up fields. Do not change a rule to make one of those marked "no" come out right: they show how discovery does on data it was not made for.

`bun run test speed --ignored --nocapture` prints how long discovery, publishing and queries take for 1,000, 4,000 and 16,000 things, how much memory they need, and what sixteen people at once get. It checks nothing.

`bench-results/RESULTS.md` has the speed of the graph and the queries. Measure again when you change how the graph is stored, published or read, and compare before you replace the file. It takes five minutes, and nothing else should run meanwhile:

```sh
cd apps/bench
RDF_FUSION_STORAGE_DELTA_ASSUME_SINGLE_NODE=true cargo run --release -- run --out ../../bench-results
```

## Pages of the web app

A page is a file in `apps/web/src/routes` (TanStack Router). The file says what the page keeps in its
address (`validateSearch`) and what is read before it opens (`loader`); its component is in `src/pages`.
`src/routeTree.gen.ts` is written from these files by `bun dev` and `bun run build`: commit it. Links name
the page and what it asks for (`to="/entities" search={{ list }}`), so a wrong one fails the type check.
Add the new path to `is_ui_route` in `crates/api/src/web.rs` too; a test fails until it is there.

## The API and its types

`apps/web/openapi.json` is generated from the server's routes, and `apps/web/src/lib/openapi.ts` from that
file. After changing a route or what it takes, write both again; the tests fail while they are stale:

```sh
UPDATE_OPENAPI=1 bun run test openapi
```

```sh
bun run api-types
```

Most replies are not described: the handlers answer with free-form JSON.

## Vulnerable packages

`bun run test advisories` looks up every package in `Cargo.lock`, `apps/bench/Cargo.lock` and `bun.lock` in
[OSV](https://osv.dev), and fails on a known vulnerability. It is part of all tests, so it can fail without a
change here, when an advisory is published. Update the package; if no fix can be had, add it with the reason
to `ACCEPTED` in `tests/advisories.rs`. It needs the network: `INVARIANT_OFFLINE=1` leaves it out.

[Before a release](release.md) there is a list to go through by hand.

## Single sign-on

People sign in with an OpenID Connect provider next to email and password. Register Invariant there with
the redirect address `<INVARIANT_PUBLIC_URL>/api/auth/oidc/callback`, then set:

| Variable | |
|---|---|
| `INVARIANT_OIDC_ISSUER` | The issuer address of the provider |
| `INVARIANT_OIDC_CLIENT_ID`, `INVARIANT_OIDC_CLIENT_SECRET` | What the provider gave. A public client has no secret |
| `INVARIANT_OIDC_NAME` | The name on the button |
| `INVARIANT_OIDC_TRUST_EMAIL` | `1` for a provider that does not say whether it checked addresses, if only your administrators set them there |

Only people invited under Settings, Access get in; the provider creates no accounts. An account is bound to
the identity of its first sign-in. It is tested against a stand-in, not yet against a real provider.

## Try a clean install

This copies what is committed, without your data and build output, and starts it on other ports. Commit first what you want to try. The build needs about 5 GB; delete the folder afterwards.

```sh
git clone . ../invariant-clean && cd ../invariant-clean
INVARIANT_ADDR=127.0.0.1:8098 INVARIANT_WEB_PORT=3098 bun dev --no-watch
```

## Tests against real databases

These run only when the variable is set. Without it they still count as passed, and `bun run test` says so. Use an empty test server.

| Variable | Test |
|---|---|
| `INVARIANT_TEST_PG` | `shipping_proof`, with the tables of `tests/data/shipping/erp.sql` and the user `invariant_reader` |
| `INVARIANT_TEST_DEMO` | `demo_solar`, with `./demo/start.sh databases` |
| `INVARIANT_TEST_AIRPORTS` | `demo_airports`, with `tests/data/airports/start.sh` |
| `INVARIANT_TEST_PG_OWNER` | `relate`, `live_sources`, `grouped`, `pushdown`, `permissions` and the accounts in PostgreSQL, with a superuser: they create databases, schemas and roles |
| `INVARIANT_TEST_PG_TLS`, `INVARIANT_TEST_PG_CA` | `postgres_tls`, with the URL of a server that has a private certificate authority, and the file of that authority |
| `INVARIANT_TEST_MYSQL` | `live_sources` |
| `INVARIANT_TEST_MSSQL`, `INVARIANT_TEST_MSSQL_PASSWORD` | `live_sources`, with `host:port` of SQL Server and the password of `sa` |
