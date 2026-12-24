# Invariant

**Everyone sells you an ontology now. Most of the time it's a YAML file with metrics in it.**

The real thing has been an open standard since RDF in 1999. Invariant is an open-source project built in Rust that brings it to the databases you already have. Join Postgres and MySQL tables that share no key, add facts from Wikidata, and query it all in SQL, SPARQL or both. And yes, before your favorite AI agent asks, there's an MCP server, too.

<a href="Cargo.toml"><img src="https://img.shields.io/badge/Rust-1.95%2B-CE422B?logo=rust" alt="Rust 1.95+"></a>
<a href="Cargo.toml"><img src="https://img.shields.io/badge/DataFusion-55-5B4B8A?logo=apache&amp;logoColor=white" alt="Apache DataFusion 55"></a>
<a href="Cargo.toml"><img src="https://img.shields.io/badge/Oxigraph-0.5-2F6F8F" alt="Oxigraph 0.5"></a>
<a href="apps/web/package.json"><img src="https://img.shields.io/badge/React-19-61DAFB?logo=react" alt="React 19"></a>
<a href="apps/web/package.json"><img src="https://img.shields.io/badge/TypeScript-7-3178C6?logo=typescript&amp;logoColor=white" alt="TypeScript 7"></a>
<a href="apps/web/package.json"><img src="https://img.shields.io/badge/Tailwind-4-06B6D4?logo=tailwindcss" alt="Tailwind 4"></a>
<a href="https://www.apache.org/licenses/LICENSE-2.0"><img src="https://img.shields.io/badge/license-Apache%202.0-green?logo=apache&amp;logoColor=white" alt="Apache 2.0 license"></a>

![Invariant switches from Network to Planes, opens the Countries panel and runs a SPARQL query for Wikidata matches.](docs/demo.gif)

## Try the demo

With [Docker](https://docs.docker.com/get-started/get-docker/), one script starts Invariant and the databases of a solar company: 705,147 real solar systems in PostgreSQL, the specifications of their parts in MySQL, and no key between the two. You need neither Bun nor Rust.

Clone the repository, go into it and run the script:

```sh
git clone https://github.com/wagner-niklas/invariant.git
cd invariant
./demo/start.sh
```

Give Docker 8 GB of memory. The first start takes ten minutes or more, then the script prints a link to create your account.

[The demo](demo/README.md) then takes you through it: connect the sources, upload [`ontology.ttl`](demo/ontology.ttl) from the `demo` folder, publish what was found, and ask questions with known answers.

## Docker

To connect your own sources. This uses port 8080, like `bun dev`, so stop that first or change the first `8080` in the port mapping and set `INVARIANT_PUBLIC_URL` to the new address:

```sh
docker build -t invariant .
docker run -d --name invariant -p 127.0.0.1:8080:8080 -v invariant:/data invariant
docker logs invariant            # prints a link to create your account
```

As usual, everything is kept in the volume `invariant`, so a new container started with the same command carries on where the last one stopped. The link works once; every start prints a new one until you have an account. `127.0.0.1` keeps the app reachable from this computer only.

## Deploy

On a server with Docker and a domain that points to it:

```sh
cd deploy
cp .env.example .env             # set your domain, your email address and a key
docker compose up --build -d
docker compose logs invariant    # prints a link to choose your password
```

Caddy gets the HTTPS certificate. Invite others under Settings, Access, where you also create tokens for programs. The stored passwords of your databases are encrypted with the key.

Anywhere else, run the image or `target/release/invariant` behind HTTPS with the [same settings](docs/development.md#on-a-server).

## For developers

With [Bun](https://bun.sh), [Rust](https://rustup.rs) and a [C++ compiler](docs/development.md) installed, one command starts Invariant from the root. The first build takes a few minutes, so sit back and enjoy your coffee. Open the setup link printed in your terminal and create your account.

```sh
bun dev
```

Issues and pull requests are welcome. Disagreements about what a "thing" is are welcome too.

## SQL beyond your schema

Your `customers` table has german town codes (`ags`), while Wikidata has population figures (`P1082`).
Wouldn't it be cool to [link the towns and publish the figures](docs/pages.md#links-to-wikidata), then query both in SQL?
The app counts live rows and reads population figures from your local graph, yet the query never calls Wikidata.


```sql
SELECT ags.label AS town,
       ags.P1082 AS population,
       COUNT(*) AS customers
FROM customers
GROUP BY ALL;
```

The dot goes on to whatever a column stands for. Where it holds the key of another table, that is
the row there, so [a dot takes the place of the join](docs/query-extensions.md#a-dot-instead-of-a-join):

```sql
SELECT customer_id.region_id.name, SUM(revenue)
FROM orders
GROUP BY ALL;
```

## Documentation

- [Choose tables and columns](docs/pages.md#data-catalog), [infer column names](docs/pages.md#how-names-are-recovered) and [discover joins across databases](docs/pages.md#relationships)
- [Upload an ontology you already have](docs/pages.md#upload-an-ontology)
- [Create and publish definitions](docs/pages.md#creating-things) and [work with Databricks metric views](docs/pages.md#views-and-metric-views)
- [Signing in: accounts, passwords, sessions and tokens](docs/sign-in.md)
- [Developer guide: commands, settings and disk use](docs/development.md)
- [Connect ChatGPT or Claude, share plugins and query Invariant over MCP](docs/mcp.md)
- [Domains, concept pages, asset pages, entities and rules](docs/pages.md)
- [SPARQL_TABLE and SQL_TABLE](docs/query-extensions.md)
- [Source adapters](docs/adapters.md)
- [Architecture decision](docs/architecture.md) and [benchmark results](bench-results/RESULTS.md)
- [Semantic contract and migration](docs/semantic-contract.md)
- [Linked Data endpoints and vocabulary](docs/linked-data.md)
- [SHACL and SKOS validation](docs/validation.md)
- [Limits: what is fixed and what you can change](docs/limits.md)
- [Roadmap: what is there, what is missing, known limits](docs/roadmap.md)
- [Standards conformance and known gaps](docs/conformance.json)

## Repo

Invariant is organized as a monorepo. The root Cargo workspace shares one lockfile and build directory across its Rust packages, except the benchmark.

- `apps/server` — starts the `invariant` executable: settings, stores, ports. Nothing else.
- `apps/web` — the web UI (Vite, React, TypeScript, Tailwind and shadcn/ui), embedded in the server at build time. Pages are in `src/pages`, shared parts in `src/components`, shadcn components in `src/components/ui` (add one with `bunx shadcn@latest add <name>` from `apps/web`), and colours in `src/index.css`.
- `apps/bench` — the benchmark, a Cargo workspace of its own.
- `crates/` — the Rust libraries. Each uses only those above it:
  - `core` — IRIs, vocabulary names and small shared types.
  - `ledger` — the append-only record of approved versions and decisions.
  - `auth` — who somebody is and what they may do: accounts, passwords, sessions and tokens.
  - `semantic` — the knowledge model: store, mappings, review, SHACL and exports.
  - `query` — the one query path: sources, SQL, SPARQL over tables, pushdown and receipts.
  - `engine` — what the app does with these: discovery, pages, domains, search.
  - `api` — the HTTP API, sign-in over HTTP and the SPARQL protocols.
  - `mcp`, `pgwire` — the MCP tools and the PostgreSQL protocol, beside `api` in the same server.
- `vocab/` — the vocabulary and the SHACL shapes.
- `tests/` — what the parts do together, with the data for it in `tests/data`.
- `demo/` — the demo: its scripts, databases, ontology and README.
- `deploy/` — a server with HTTPS.
- `docs/` — the documentation.
