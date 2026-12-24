# Connect Invariant to ChatGPT or Claude

In **Access → Connect an assistant**, select **Connect with ChatGPT** or **Connect with Claude**
if your administrator has shared a plugin. Install or enable it in the provider and sign in to
Invariant. Review the requested access before approving it. Start a conversation and ask
“What datasets and reviewed metrics are available in Invariant?”

## Set up the plugin for a team

1. Serve Invariant at an HTTPS origin reachable by the provider. Set
   `INVARIANT_PUBLIC_URL=https://data.example.com` to your own origin before starting the server.
   Forward `/mcp`, `/.well-known/`, `/oauth/`, the web app and `/api/` to that deployment.
   Setting a URL alone does not publish the server. A ZIP built on localhost points to the local
   machine and is only useful for local clients.
2. In **Access**, download the ZIP for the intended provider. Each download contains an MCP
   configuration, Invariant's icon, and the [Ask Invariant skill](../plugins/invariant/skills/ask-invariant/SKILL.md).
   No token, credentials, data or customer definitions are packaged.
3. Upload the ZIP in [ChatGPT Plugins](https://chatgpt.com/plugins) or
   [Claude Customize → Plugins](https://claude.ai/customize). Use an account with permission to
   upload plugins with custom MCP connections. The host may require additional review or sign-in.
4. Test the connection, share the plugin with the intended audience in that provider, and copy
   its share link. In **Access → Connect an assistant → Team links**, an Invariant administrator can
   save the link for all readers of this deployment. The provider enforces the audience.
   Removing a shortcut in Invariant does not revoke grants or remove the provider's plugin.
5. After changing the public origin, download fresh packages and update the provider installations.
   Saved links for a different origin are ignored. Disk-backed installations persist links in
   `plugin-links.json`. In-memory installations keep them until shutdown.

[OpenAI package format](https://developers.openai.com/plugins/build/plugins) ·
[ChatGPT workspace permissions](https://learn.chatgpt.com/docs/enterprise/apps-and-connectors) ·
[Claude plugin installation and sharing](https://support.claude.com/en/articles/13837440-use-plugins-in-claude)

## The skill comes with the server

The server offers the [Ask Invariant skill](../plugins/invariant/skills/ask-invariant/SKILL.md) itself, so a
client that connects without the plugin still learns how to work with it. It follows the MCP
[Skills extension](https://modelcontextprotocol.io/extensions/skills/overview), `io.modelcontextprotocol/skills`:
`skills/list` and `skills/get` describe it, and `resources/read` returns
`skill://ask-invariant/SKILL.md` with the size and SHA-256 digest the listing names. Clients without the
extension find it in `resources/list`, and the server instructions point to it. Which clients load such
skills on their own [differs](https://modelcontextprotocol.io/extensions/client-matrix).

## MCP client contract

Send JSON-RPC requests to `POST /mcp`. The server speaks version 2026-07-28, in which each request
carries its version and the client's capabilities in `_meta` and repeats the method and tool name in the
headers `Mcp-Method` and `Mcp-Name`; `server/discover` lists what is supported. Clients of 2025-11-25,
2025-06-18 and 2025-03-26 connect with `initialize` as before. There are no sessions and no event
stream. The protocol is handled by the official Rust SDK, [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk). Use OAuth with dynamic client registration and PKCE or a
bearer token issued under Settings, Access. Use `tools/list` after authentication. Only granted tools are
listed, and calls enforce the same scopes. The plugin uses `read` and `query`. All tools are
read-only. A revision identifies the published knowledge used, while live source rows can change.

| Scope | Tool | Example arguments |
| --- | --- | --- |
| read | search | `{"queries":["active customer","revenue"],"limit":5}` |
| read | describe | `{"name":"Sales Order","provenance":true}` |
| read | resolve | `{"value":"DE","field":"erp.sales.orders.country"}` |
| query | query | `{"language":"sql","query":"SELECT 1 AS n"}` |
| query | explain | `{"language":"sql","query":"SELECT METRIC(revenue) FROM erp.sales.orders"}` |
| query | export | `{"subjects":["https://kg.example.com/concept/sales-order"],"format":"json_ld"}` |

`search` takes up to ten `queries` at once and answers like this, the best first:

```json
{"results": [{"id": "concept/active-customer", "type": "concept", "name": "Active customer",
   "domain": "finance", "status": "certified", "summary": "Customer with a paid invoice in the last 90 days",
   "can_query": true, "match": "exact"}],
 "total": 1, "next_offset": null, "revision": 12}
```

`match` is `exact`, `synonym`, `spelling` (accents, umlauts, punctuation, plural), `words`, `prefix`,
`fuzzy` (typos), `partial` (some of the words; left out where the name itself was found) or `text` (not in a name). With several queries each
result says in `query` which it answers, `queries` counts each, and `limit` and `offset` apply to each.

`explain` reads no row. It says which tables, columns, relationships, dictionaries and metric definitions
an answer rests on. When a name means several things, `describe` answers `ambiguous` with the domain of
each, and the assistant is told to ask which one is meant.

Secret columns need the scope `admin`. Without it they are left out of `SELECT *`, and a query
that names one is refused. `describe` gives a table its given name, its
columns with their meaning, and its joins; `and` in a join lists more columns that must be the
same. For an entity it gives its keys in every system, its facts with the column each comes from, and
what it is related to.

A column that says something about a kind of entity has `maps_to`: the property, and what it is a
property of. An entity has `properties`: its published values, such as its key or its population.
A value counts only if the sources agree or someone chose which column counts. `not_known` lists what most
others of its kind have and it does not. `ready_queries` has one that counts all rows that belong to it.

### Migrating from the earlier tools

- Replace `ask` with `search` and `describe` to find the relevant metric and its base table.
  Use `resolve` for values in context. Check filters and grouping before calling `query`.
- Replace `concepts`, `metrics` and `list_layers` with `search` of kind `concept`, `metric` or
  `layer`. Omit `queries` to browse. A metric is also a concept. Use `domain` for business
  concepts and metrics. Other kinds include `entity`, `table`, `view` and `document`. Read
  `results` and pass `next_offset` as `offset` until null. The default limit is 10, maximum 100.
- Replace `page` with `describe` using either `name` or `id`. Choose an id if a name is ambiguous.
  Request `provenance: true` for the raw statements and incoming links returned by the former
  IRI lookup. Use a table's `sql_name` to preserve quoting.
- Replace `sql` and `sparql` with `query`. Send the outer language in `language`, the statement
  in `query` and values in `params`. SQL returns `columns`, `types` and `rows`. SPARQL returns
  native bindings, a boolean or N-Quads under `result`. Both report `row_count`,
  `returned` and `truncated`. SPARQL counts all rows; SQL stops at the cap, so if it is `truncated`
  nobody counted the rest. The default `max_rows` is 500. It can be as high as you like. Use LIMIT in the
  query to constrain the work itself. See [hybrid queries](query-extensions.md) for both directions.
