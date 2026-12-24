# Concept pages and asset pages

The menu follows the work, and you can go to any step at any time.

| Menu | Tabs |
|---|---|
| **Overview** | What is live, what was found, and what needs you. Below that is the status. *Run maintenance* is at the top right |
| **Sources** | Connections, Tables & columns, Relationships, Extraction |
| **Knowledge** | Entities, Concepts, Metrics, Rules, Domains, and under Advanced classes and properties |
| **Graph** | Model or Knowledge, and the way between two things |
| **Query** | SQL and SPARQL |
| **Settings** | Access, Models, Revisions, Export, Conformance |

A suggestion is shown on the tab it belongs to: a relationship under Relationships, a value without
a meaning under Extraction. **Review** has all of them, and it is where changes from colleagues and
agents are approved and published. It is in the menu while something waits.

Each proposal says **what changes** in plain words: which entities are new or go, whose properties and
relationships change, with examples. This is worked out from the statements themselves, never from the title.
Where something is taken away, it warns and asks once more before it publishes. The statements are
below for those who want them. Looking again without new data proposes nothing, and what could not
be read is not taken as gone.

**Every number says what it counts**, and is the same on each page, in the API and for agents:

| Number | Counts |
|---|---|
| Entities | Published ones, each once. *Not in your data* are those that no connected column names |
| Entities linked elsewhere | Those with at least one link outside. One entity can have several links |
| Relationships between entities | Published statements such as "Hamburg is in Germany" |
| Relationships between tables | Columns that hold the keys of another table |

What somebody may not see is not counted for them. When a column is switched off, the entities it named
stay published and in sight.

**Extraction and linking are two steps.** Extraction says that a column holds stations, or anything
else. Whether two of them are the same one in the real world is decided under Values, and never by
itself where the data leaves a doubt.

## Domains

A domain is a part of the business (`{base}domain/{slug}`, `inv:Domain`), with at most one level
of subdomains (`dct:isPartOf`). The Domains tab creates, renames and nests them, and adds
tables, concept pages, rules, views, documents, classes, entities and properties to them,
one by one or many at once.

- Something can be in several domains. It is stored once, and one domain, its home, looks after
  it. Others include it (`dct:hasPart`, stated in their own graph) and show it in their lists,
  filters, graph and exports. The page of each table, concept or rule changes both.
- The home of a table is the domain it was mapped to (`inv:inDomain`), otherwise its source's
  default for that schema. Tables added to a source later take that default.
- Moving a table moves its value meanings and its description page to the new domain's graphs.
  Its columns follow it.
- Everything else is in the domain whose graph defines it. A form sets it, and a move takes all
  its statements along: a concept page with its metric and its "held in" links, a class with the
  links to its concepts. Identifiers do not change.
- Changes still waiting for review follow what they are about.
- Built-in rules and the geography classes stay in Shared.
- A value dictionary is shown in every domain whose columns use it.
- A domain's slug names its graphs and does not change on rename. A domain can be deleted once
  it is the home of nothing.

Changes apply at once, each as a revision, and need the `publish` scope. Exporting a domain
includes its subdomains.

## Concept page

A glossary page uses `{base}concept/{slug}` and is a `skos:Concept` in the named graph
`graph/concepts/{domain}`. Existing glossary resources keep any previously published
`owl:Class` or other type. New concept pages, including discovery and model suggestions,
start with the SKOS type alone.

| Page field | RDF |
|---|---|
| Title, synonyms | `skos:prefLabel`, `skos:altLabel` |
| Definition | `skos:definition`, `rdfs:comment` |
| Notes (Markdown) | `inv:markdown` |
| Status: draft, published, certified, deprecated | `inv:status` |
| Owner | `inv:owner` |
| Held in (columns, tables, views) | `?asset dct:subject ?page`, in `graph/mappings/{domain}` |
| Value dictionary | `inv:valuesFrom` |
| Broader, related | `skos:broader`, `skos:related` |
| Sources (documents, URLs) | `dct:source` |
| Related assets | `dct:relation` |
| Formal definitions | `inv:formalizedBy` links to an explicitly authored class or property |

`inv:` is `https://w3id.org/invariant/ns#`. Markdown stays a literal; its text is not turned
into statements. Every edit is a proposal. An edit based on an outdated published version is
refused at publish. Certification and deprecation update the status only. The older retire
action also marks a concept deprecated and preserves its statements and IRI.

## Creating things

**New** in the top bar, or `New …` in the search (⌘K), creates a concept, metric, rule, view,
document, domain, source, class or property from any page. A form asks for what is needed and
keeps the rest under **More options**. Started from a table, a column or a domain, it is filled
in with that. A metric or view can be put together by choosing a table and columns; the SQL is
shown and can be edited.

People with the `publish` scope can **Publish** in one step or **Send to review**; everyone else
sends to review. Publishing runs the same checks, and a change that fails them is not kept waiting.

## Editing things

Whatever was published can be edited where it is shown, also when a model proposed it: the
glossary itself, value dictionaries and their entries, classes, properties and entities. An edit
changes only the statements that differ, in the graph they are in, and names the version it is
based on, so two people cannot overwrite each other. A renamed glossary keeps its name when
pages are added. A proposal that still waits can be corrected before it is approved; it keeps
who proposed it and says who changed it.

## The graph view with much data

The graph never draws more than people can read. **Automatic** detail shows everything while it
is small. Then columns and dictionary entries are folded into their table or list, and after
that each dot stands for the things of one kind in a domain. Opening a dot shows what is inside.

Clicking a dot opens it where it is: a table shows its columns, a list its entries, and an entity
what it is related to. What was drawn stays, and the view moves along, so one click after the other
leads from a table to a single client and on to what that client is connected to. Up to 40 come
out at once; clicking the dot again brings the next. The address keeps what is open. **Model**, or
another detail or domain, folds everything again.

Every value dictionary that a column uses is drawn. A relation is drawn when it names what it relates or when several tables
carry it, and a property also when a column holds it. The view says how many things are left out.

**Find a node** searches everything, drawn or not, and shows what is around it. The detail can
also be chosen; the view says when there is more than it draws.

The graph opens with the **Model**: sources, tables, columns, entities, concepts and rules.
**Knowledge** shows the kinds of entities and how they belong together. Opening a kind or an entity
shows what is around it.
**Find a way** shows how two entities are connected, step by step.

## Classes, entities and properties

Open **Classes, entities and properties** from Concepts. The resource form proposes a new
class, individual, object property or datatype property for review. Each proposal gets its
own IRI. A class can have a parent class. An entity can exist on its own or have a published
class as its type. Object properties can specify subject and object classes. Datatype
properties can specify the subject class and value datatype. A glossary term can link to a
new formal definition through the **Formal definitions** section on its page.

The graph shows a glossary entry and its formal definition as separate nodes when they
have separate IRIs. An imported or older resource declared with several types stays one
node with those roles. An older pending proposal that automatically generates an OWL
class or property may need to be rejected and recreated before publication.

### Upload an ontology

*Sources → Upload ontology* takes classes, properties, terms and value lists you already have: RDF as Turtle,
RDF/XML (`.rdf`, `.owl`), JSON-LD, YAML-LD, TriG, N-Quads or N-Triples, or a zip of several files. The file is
published as one revision in your name and can be rolled back. This needs the Publish scope.

Leave *Then look for its terms and lists in my sources* ticked, and the sources that are connected are searched
for them. What is found waits in Review. Sources that are paid by use are left out.

The same over HTTP is `POST /api/import`, with the format as `Content-Type`. It publishes the file, but does not search.

## Asset page

A description and Markdown notes on a table, view or document (`dct:description`,
`inv:markdown`, in `graph/data/{domain}`, the domain of the table, view or document). It links back to every concept page that is held in
it, cites it or names it as related.

## Data catalog

Open **Sources → Connections** to browse sources, published views and uploaded documents.
Select a source to see its tables, then a table to see its columns.

### Select tables and columns

Administrators choose which tables to include. Selecting a table includes all its columns by
default, including columns added later. Before you save, Invariant lists any views and metrics
that will stop working if you exclude a column.

SQL rejects references to excluded columns and skips them in `SELECT *`. Excluded columns
also disappear from the graph, value dictionaries, agent access and model prompts. Invariant
removes dependent keys and constraints, the column’s collected values and its dictionary
mapping. The dictionary itself stays available.

If a mapped column disappears at the source, it stays in the graph until someone approves its
removal in **Review**.

### Refresh the catalog

Saving a selection reconnects the source and publishes the selected tables, columns and keys
as a new graph revision. This step reads schema metadata only. **Process selected** requires
the `review` scope and proposes concepts, value dictionaries and mappings separately.

Invariant checks for schema changes when you connect a source and when the server starts.
At startup it uses the last known schema for Databricks and Snowflake. Choose **Reconnect**
to refresh either one.

### Catalog API

- `GET /api/data` returns the catalog.
- `PUT /api/data/sources/{id}/selection` updates the selection. Send a JSON object with a
  `tables` array of table references. The optional `excluded_columns` array contains objects
  with `table` and `column` fields. Omit it to keep the current exclusions.

Existing configurations without `selected_tables` include all tables. Connection history
retains the 500 most recent attempts.

## Prepare data

This is done under **Sources** and **Knowledge**; Overview lists what is left.

Real systems have names like `BSEG.HKONT`, no descriptions, the same customer three times and
columns nobody should read. These tabs let you put that right for
thousands of tables and columns at once. Nothing at the source is changed. Every step is one
revision that can be rolled back.

### Names, descriptions and protection

One sheet lists every table and column. Type a name and a description, choose who may read a
column, and publish all changes together or send them to review. A name is used right away by
search, queries, exports and agents.

- **Suggestions** are recovered from the data of any system, see [below](#how-names-are-recovered).
  Each has its reason. Accept one, or all that are shown.
- **Abbreviations** lists the short forms nobody has explained, the most used first. Explain
  `INBETR` once and every column that uses it gets a suggestion.
- **Spreadsheet** downloads the sheet as CSV and reads it again. A copy saved by Excel works,
  also with semicolons. You see the changes before they are published. An empty cell changes
  nothing.
- **Who may read it** is `public`, `internal` or `secret`. Until someone decides, a column whose
  name says `password`, `secret`, `token` or `api_key` is secret, and every other one internal.
  Secret columns are only for administrators: for everybody else `SELECT *` leaves them out, and
  naming one is refused, also in a filter, a join or a view that uses it. Nobody can open a column
  they may not read, also not by rolling back or importing.

### How names are recovered

`T100.F002` says nothing. What it holds and what it is connected to does. The search for
[relationships](#relationships) looks at both in the same queries, and no model is asked:

| What says it | For example |
|---|---|
| What it points at | `F002` holds the keys of `T010`, so it is a customer number |
| What points at it | `customer_number` of the web shop holds the keys in `T010.F001`, so `T010` lists customers |
| What its values look like | Dates, units, languages, web addresses, phone numbers. Countries, materials or cities are known once a published dictionary has them |
| Where the same values are | 95 % of the values are also in `customers.city` |
| A table that describes the others | Many systems keep the names of their own tables and columns. It is found by its values and read |
| Descriptions elsewhere | `CUST_SEG` with the comment "Customer segment" explains `CUST` everywhere in that source |
| Built-in lists | Frequent German and English abbreviations. No system and no industry is built in |

One name that you write goes on to everything connected to it, without reading the data again.

A suggestion counts as *sure* only if its reasons are strong and nothing as strong says something
else. Otherwise it stays under *Not clear* and says what else it may be. Quantities, amounts and
free text without a name cannot be recovered this way: a number does not say what it counts.

Measured on three made-up companies with 11 to 32 tables, without any foreign key. Run it with
`bun run test recovered`.

| Company | Joins found | Meanings right | Wrong but called sure |
|---|---|---|---|
| Carrier | 15 of 15 | 16 of 23 | 0 |
| Factory with tables like `T010.F001` | 20 of 20 | 31 of 37 | 0 |
| Group whose SAP tables are renamed to `T01.C01` | 42 of 42 | not counted | not counted |

Earlier versions got all meanings right here, with rules for companies, places and tax numbers. The
rules for joins were improved with these three, so expect a little less from data they have never seen.

### Extraction

One list has every column of the chosen tables, with the number of distinct values and what it gives:

| Extract as | For example |
|---|---|
| Identifier | `customer_no`: each value stands for one thing |
| Entity | `customer_name`, `city`: names of things |
| Dictionary | `status`: codes with a meaning, see [value dictionaries](#value-dictionaries) |
| — | Dates, amounts, free text |

Invariant suggests one for each column and says why. Accept all, or change single ones. Values are
read when you accept, on this server; paid sources are asked for separately. *What comes out* lists
the kinds of entities and the dictionaries, and *Tables* there says which column has the name, the
place or the VAT number of a kind.

### Values

What you switched on under Extraction, in one list: entities, each once whatever source it is in
(machines, substances, stations, places, companies), and the entries of dictionaries. The lists are at the
side, and *All*, *Entities* and *Dictionaries* narrow them. A chosen list says which columns it is read
from, lets you change what they are read as, and opens in the graph. The tabs show what is *Unmatched*,
*Ambiguous* or *Linked* to an outside source; dictionaries are not matched or linked. Tick entities to
compare them side by side, to find them elsewhere, or to see how they connect.

The page of an entity has its facts, relationships, rows in the tables, evidence and history. Names
that differ between sources are all kept, with where each comes from. You need to know no table for it:

- *Facts* has what your columns say and what was accepted from elsewhere in one list, each with who says it.
  If Wikidata says something very different about the same property, it stands next to it.
- *Not known* lists what at least half of the others of its kind have and this one does not, and which
  columns should say it.
- *Connected data* says how many rows belong to it in each table, also by way of one other table: the
  orders of the customers of a town. The sources count when you open the page. Databricks and Snowflake,
  which cost money for each question, count only when you press *Count*. A number that takes
  longer than 15 seconds is left out.
- *Ask about it* has the same as queries, ready to run or change. *Data* shows the rows.

Columns you may not read lead to no table, no number and no query.

**Types.** *Types and properties* has every type: those found in your tables, those that only have
names, such as cities, and your own. **New type** needs a name and one or more identifier columns:

```
Sensor         measurements.sensor_id
Municipality   statistics.ags, orders.billing_ags, orders.shipping_ags    label: statistics.town
```

Each different value is one entity. No table has to list them. Without a label column, the entity is
called by its identifier. What Invariant finds by itself is a suggestion, never the limit. Being in one
row is no reason: a sale names a customer, an employee and a shipper, and their numbers stay three
things, also where all three count from 1. It also
suggests a type that no table lists, when columns called after the same thing have the same values.

**The same thing in several systems.** This works the same way for every type:

1. Invariant proposes the tables that list the things, which column has the identifier and the name, and
   which other columns the tables have in common. Change it where it is wrong. Any column can be
   added by hand, also where nothing was found.
2. **Compare** reads those columns and keeps them in memory only. Databricks and Snowflake are paid
   by use, so you are asked first. No model is used, and every match has a reason.
3. Sure matches are put together. The rest are *Ambiguous*: *Same* or *Different*, one by one or all
   with the same reason. Answers are kept for the next run. *Take out* corrects a wrong match.
4. **Publish** makes one entry for each thing. Its keys in all systems lead to it, so
   `LABEL(customer_no)` is its name, and a search finds any of its spellings.

A name alone does not decide. How much it says depends on how rare its words are in your own data,
and on what else agrees or differs. Two things with one name stay two when another identifier
differs. The order in which sources are connected does not change the result.

One system can have in the name what another has in a column beside it, such as the maker and the model
of a product. The match is sure when the columns explain the whole name, and a question when only a part.

No kind of thing has rules of its own, so Invariant asks more often than a tool made for one kind.
Three choices of a type help:

- *Words that do not matter in their names*, such as `Ltd` or `Station`.
- *One table can list the same thing more than once*: its rows are compared with each other too.
- *They are people*: two can have the same name, so a name alone never means the same person.

**Properties** say what is known about each thing of a kind, and which columns say it. Open a kind,
then *Properties and records*. The tables give the first ones by themselves: the identifier, the name, and
what else their columns say, each with the reason. Confirm, change or decline them, or add your own:

| Part | For example |
|---|---|
| Name and description | *Population* |
| Role | *Identifier*: the same value is the same thing in every table. *Name*, *attribute*, or *relationship* to another kind |
| Values are | Text, number, date and so on. Values that do not fit are counted and left out |
| Columns | `statistics.population`, and more from any source |
| Same property elsewhere | `P1082` of Wikidata, or the address of a property of any vocabulary. Pasting it sends nothing. *Look for it* searches, see below |

```
Municipality
  Municipality key   Wikidata P439     customers.ags, locations.gemeindeschluessel
  Name                                 locations.name
  Population         Wikidata P1082    statistics.population
```

**The same elsewhere.** A kind can also be said to be a class of another vocabulary, such as
`schema.org/City`, your company's own ontology, or *municipality of Germany* on Wikidata, and each
property to be a property there.

- Invariant suggests them from what is in your graph already, and nobody is asked for that: what
  the linked things are there, which accepted facts agree with your column, and imported
  vocabularies with the same name. *No* is remembered.
- *Find a class* and *Look for it* search in a vocabulary you choose. Wikidata gets only the words you
  see and send, which needs the `admin` scope. Of a SPARQL endpoint the whole vocabulary is read, so
  it does not learn what you look for. You can also paste an address or a number such as `Q515`.
- What is found comes with its description, its datatype and its rules: a pattern, a range, a list of
  values, one value each, no value twice. Your values are compared with them on this server, and you see how
  many do not fit. This is a hint and refuses nothing.
- The choice waits in Review. It is written as `rdfs:subClassOf` and `rdfs:subPropertyOf`. No table is read
  for it.
- A chosen class decides what a search for links accepts. Chosen properties decide between things of
  one name: with the same population as yours, it is this Hamburg.

- A column of an identifier connects its rows with the things: a customer with the key `05315000` is
  in Köln.
- **Identifiers are compared exactly as they are written.** If a spreadsheet lost the zero at the start,
  tick *Leading zeros* under *Does not matter when comparing*. Case, and spaces, dots and dashes, are
  the other two. This holds for one property, and your values are never changed. Invariant says how
  many more would match.
- **A type can have several numbering systems**, one identifier each. A table with only one of the
  numbers still leads to the thing. A number that names different things in different places names
  none, and Review lists it under *Contradictions*.
- **A table can name the same type twice**, such as `billing_ags` and `shipping_ags`. Each stays its own
  reference. `billing_city` belongs to `billing_ags` by its name; where names do not say it, you choose
  which identifier a column belongs to. Invariant does not guess.
- Other columns that seem to say the same are suggested with the reason, also when a source is
  connected later. The first page tells you. *No* is remembered, and what you confirmed stays.
- The page of a table shows the property of each column and changes it there too.
- Values are read when you send the property to Review. Paid sources ask first.
- *No* and taking a column away are remembered: that column is not suggested again. You can still
  assign it by hand. Secret columns cannot be assigned.
- A relationship links the things when its table says which one a row is about. Rows with dates
  count while they are true.
- One column fills what another does not know. **Where two disagree, both values are kept with their
  source and none counts** until you choose the column that does. The page of the entity shows them all.
- With an identifier that is known elsewhere too, **Find more** can look for the number instead of the
  name. The numbers are shown and only sent if you tick them. Afterwards the property shows how
  many of your values are the same there, which differ, and which only they know.
- Agents see the property with the column and with the thing, and SQL has
  [`PROPERTY`](query-extensions.md#propertycolumn-name-in-sql).

## Relationships

Which column holds the keys of another table: `orders.customer_id` those of `customers`. Foreign
keys come from the source. The rest is found in the data, without a model, also between two
sources.

The *Relationships* tab lists all in use, starts a search and lists what was found, the surest
first. The page of a table shows what it points to, what uses it and what is suggested for it. A
large database has tens of thousands of them, so each list shows a few at a time and has a search.

1. **It searches by itself** when a source is connected, a file is uploaded or the selection
   changes. Databricks and Snowflake are paid by use, so they are only searched after a click on
   *Find relationships*.
2. **You see why.** For example "All 200 compared values of product_id are in products.id". Add
   one, or all likely ones together (at least 85% sure and without a competing match), of a table
   or everywhere, as one revision. What you reject is not suggested again.
3. **It is used** in the graph, in the export, for agents (`describe` lists up to 50 joins of a table and how many there are)
   and for value dictionaries. *Query both* opens the SQL that reads the two tables together.

How it works:

- **No value leaves its source**, except the texts of a table that describes the others. Each source makes a hash of the values and sends the 2,048
  smallest, and counts how many look like a date or an address. The same value has the same hash everywhere, so these are enough to compare two
  columns of any size. Columns that look secret are left out.
- **Little is read.** One query for each table, for its first 20,000 rows. Only keys of larger
  tables that something may point at are read once more, all of their values. What was read is
  remembered for a day, in memory only, so the next search reads what is new. Reading one table stops
  after 30 seconds (`INVARIANT_LOOK_SECONDS`), at the source too, and the page says which tables were
  left out. Tables of any width are read, 150 columns at a time. Databricks and Snowflake can have a
  time limit for one search; the tables that names connect come first. A search that was stopped, or
  whose time was over, goes on there the next time.
- **Small numbers prove nothing.** Most keys count 1, 2, 3, and any small number is found among
  them. Invariant measures that, and then asks the names to agree. Between two sources it never
  suggests such keys.
- **Keys of several columns**, such as company, year and number of a voucher, are found inside one
  source, by their names or, where each table calls them differently, by their values. Two to five
  columns are tried. With *Add* you
  can connect any others. Queries, exports and agents always get all columns of the key.
- **Limits.** A table with more than
  5 million rows can point at others, but nothing is found that points at it. On Databricks and
  Snowflake, codes of tables with more than 20,000 rows are only found where a name points at them.
  MySQL has to be version 8, MariaDB 10.2 or later. Codes that two systems count up in the same way can look like the same codes;
  the suggestion says so.

How well it works, on databases with known answers. They have the table and column names of
public examples, filled with made-up rows, and declare no keys. Run it with `bun run test relate`.

| Databases | Found | Wrong |
|---|---|---|
| Chinook, Northwind, Sakila, TPC-H, MySQL employees, a shop with its CRM | 61 of 63 | 0 |
| Stack Exchange, AdventureWorks, TPC-DS (part), first run with rules never tried on them | 40 of 45 | 5 |
| The same after two more rules | 41 of 46 | 1 |

What it misses has a name that says nothing, such as `ShipVia` for a shipper. Use *Add* for those.

## Documents

Markdown, text and PDF files. One may take a quarter of the memory of the server, or what
`INVARIANT_UPLOAD_MB` allows. The file and its extracted text are stored under
`{data}/documents`; the graph holds metadata and a SHA-256 fingerprint, and the same file is
not accepted twice. A document's text is sent to a model only after the outbound text has been
shown and approved.

## Value dictionaries

A value dictionary lists real things: countries, segments, carriers. Each entry has its own
address, codes, names per language and links to the same thing elsewhere. It is a
`skos:ConceptScheme`, and its entries are `skos:Concept`s. **The dictionary says what exists; the
table says which dictionary it uses.** A dictionary does not list its users.

A column gets one under [Extraction](#extraction), or with the same choice on its table's page. It asks nothing:

- if the column is the code or the name of a thing, both get one dictionary (see below);
- if the column's values fit an existing dictionary, that one is used. Short codes fit by chance:
  `KG` and `ST` are units and countries. So where chance could explain it, the name of the column, a
  relationship or the kind of its values has to agree;
- otherwise a new dictionary is named after the table and column.

Either choice can be changed or renamed on the proposal in Review. Only distinct values are
collected, never rows. Invariant suggests columns with up to 500 different values. A person can choose
any column of codes, whole numbers included, with as many values as fit into memory; if some did not
fit, the log says so. Sensitive columns and measures such as amounts cannot be switched on.

### One dictionary per thing

`customerID` and `companyName` in `dim_customer` are the code and the name of the same customers.
Switching on either one makes one dictionary, "Customer", that both columns use. Its entries have
the ID as their code and as their address, and the name as their name. `categoryID` and
`categoryName` in a product table work the same way. The pair is found by the column names and
then checked against the data: a code with two names, or many codes with one name, is no pair.

| Said about | RDF |
|---|---|
| Both columns | `?column inv:usesCodeList ?dictionary` |
| The table, when it has one row per thing | `?table inv:identifiedBy ?codeColumn` |
| The one concept the table describes | `?concept inv:valuesFrom ?dictionary` |

Columns elsewhere that point at the code, such as `customerID` in a fact table, are suggested
with the same dictionary. A column that only describes the thing, such as `contactName`, is
different in nearly every row. It gets no dictionary.

Where such columns already have separate dictionaries, Review proposes one that takes their
place. It lists the entries, the columns that use it and what goes away, and changes nothing
until it is approved. Names, links and exceptions that people added move over. Each old entry
says where it went with `dct:isReplacedBy`.

### Links to Wikidata

*Find more* on entities or a dictionary links them to the same things elsewhere. Lists that are part of
this app, such as subdivisions of the ISO standard, are compared on this server and nothing is sent.
For Wikidata:

1. **What is sent.** *By name*, *by identifier* or *by both*. For identifiers, a property of the entities
   says what it is called there, such as `P439` for the municipality key. Then no names are needed: a column
   with nothing but keys can be linked. Keys can have letters, and zeros in front are kept unless the
   property says that they do not matter.
   The page lists every name or identifier and the host it goes to. Nothing is sent before
   somebody with the `admin` scope presses *Send*; single names can be left out. A dictionary
   that identifies a table of your own, such as customers, starts with nothing ticked. One that
   a column marked secret uses is not sent at all. Entries that are linked already
   send only their public number.
2. **What the list is about.** A few entries are looked up first. The kind of the list is what
   most of the names mean first, and what few other things of the same names are: city,
   currency, country. Entries that are linked already count as well. Lists that Wikidata does
   not know, such as order statuses, are reported as that.
3. **Which one is meant.** If a table has another column whose dictionary is linked already, such
   as the country next to the city, the pairs are read from the source and compared **on this
   server** with where each candidate lies. Cowes with "UK" beside it is the one in England. Two real cities
   that still fit, such as Portland in Oregon and in Maine, are left for a person to choose. *Take N likely* chooses at
   once only those that Wikidata finds first and that your tables agree with.
4. **Names and facts.** Names in the languages you choose, at first English, German, French, Spanish
   and Italian, become other names of the entries, unless two entries would share one. Facts that most entries have, such as
   population, country or coordinates, are offered with how many entries have them.
   Quantities with a unit, such as area or revenue, are left out, because the service returns
   them without it.

Everything accepted is one change and one revision, and one rollback takes it back.

| Said about | RDF | Graph |
|---|---|---|
| An entry | `skos:exactMatch wd:Q1726`, `skos:altLabel "Munich"@en` | `entities/links`, `entities/aliases` |
| The link | `inv:LinkAssertion` with its evidence, licence and reviewer | `entities/links` |
| The item | `wdt:P1082 1505036`, `rdfs:label`, `pav:retrievedOn` with the day of its oldest fact, `inv:retrievedIn` | `entities/wikidata` (CC0) |
| Each reading | `prov:Activity`, `prov:endedAtTime`, `inv:retrievedProperty wdt:P1082` | `entities/wikidata` |

The facts are a copy. Queries read them here and never call Wikidata. Each one keeps the day it was
read. After a year it is marked as possibly outdated on the Overview, on the page of the entity and
here. *Read again* asks only for the facts and entries you choose, and sends only public numbers, no
names. You see what is different before anything changes. What is no longer said there stays, with its
old date. `INVARIANT_FACTS_OLD_AFTER_DAYS` changes the year, and `0` switches the notice off.

*Use facts in SQL* on the dictionary opens a query that joins them to the rows of a table.

The search uses the [Reconciliation API](https://www.w3.org/community/reports/reconciliation/CG-FINAL-specs-0.2-20230410/)
of the W3C community group. `INVARIANT_WIKIDATA_URL` names another address of the service, and
`off` switches the feature off. Classes and properties are described by Wikidata itself;
`INVARIANT_WIKIDATA_API_URL` names another address for that.

### What a value means

The meaning of a value is computed, always by the same rule:

1. If the column has an **exception** for the value, the exception decides: it means a named
   entry of the dictionary, or nothing.
2. Otherwise it means the one entry of the column's dictionary that has it as a code or name.
   Upper and lower case do not matter.
3. If no entry or several entries fit, it has no meaning yet. It is reported, never guessed.

| Said about | RDF |
|---|---|
| The column's dictionary | `?column inv:usesCodeList ?dictionary` (one at most) |
| A computed meaning | `?value inv:denotes ?entry ; inv:matchedIn ?dictionary` |
| An exception: it means an entry | `?value inv:denotes ?entry`, without `inv:matchedIn`, with the record of who decided |
| An exception: it means nothing | `?value inv:excludedFrom ?dictionary` |

Computed meanings are written in the same revision as the change that causes them, so SQL,
SPARQL and MCP never see an outdated one. A new name in a dictionary counts in every column that
uses it, once it is approved. An exception counts in its column only.

For someone with the `publish` scope a switch or an exception takes effect at once, as its own
revision. Without `publish` it waits for approval. Review also lists the values that have no
meaning yet, as one question per column: choose any number of them and give them one answer, which is
one revision. Each can get a name in the dictionary, an exception, or be left as it is. Shapes and
blocking rules still apply. Switching a column off removes the link and the computed meanings and
keeps the dictionary.

Columns that discovery proposes are marked "Suggested" and stay off until someone switches them
on or approves the proposal; a declined suggestion is not made again.

## Views and metric views

A view at the source is a table without a row count. A view written in Invariant can be edited;
its notes and its links to concepts stay.

A Databricks metric view has columns to group by and **measures**, which are calculated for the
groups asked for. A measure has no value for a single row, so:

- `SELECT *` and row samples are not available. The table page shows the measures and can
  calculate one for each value of a column.
- A query writes `MEASURE(name)`, see [query extensions](query-extensions.md#measurename-in-sql).
- Measures get no value dictionary. The other columns can have one; how often each value occurs
  is unknown.
- **Use as metric** puts a measure under a term. Databricks still calculates it.

Which columns are measures is read with `DESCRIBE TABLE EXTENDED … AS JSON` when the source
connects, for the selected metric views. This needs a running SQL warehouse. Without an answer the
page says that the measures are unknown until the source is reconnected.

## Metrics

A metric is one reviewed SQL calculation under a term, such as a margin. The term is a concept
page with its name, synonyms and definition; a term has at most one calculation. Both can be
proposed together. SQL, MCP and the exports all use the published calculation, so a measure
is always computed the same way.

```sql
SELECT SUM(revenue - cost) / SUM(revenue) FROM erp.sales.orders WHERE state <> 'cancelled'
```

- The SQL is one calculation from one table or view, with an optional `WHERE`. A join belongs in
  a view. Allowed are `sum`, `count`, `avg`, `min`, `max`, `median` and the standard deviation and
  variance functions, and `MEASURE(name)` on a Databricks metric view.
- A query writes `METRIC(margin)`. The calculation runs again on the rows of each group; results
  are never added up or averaged. See [query extensions](query-extensions.md#metricname-in-sql).
- A new or changed calculation counts only after review and publish. The Metrics and Review pages
  show the result over all rows, for a change next to the published one.
- Dividing whole numbers would drop the fraction and is refused; write `CAST(... AS DOUBLE)`.
- If a column leaves the source, the metric says that it cannot be calculated.

| Said about the metric | RDF, in the concepts graph of the term's domain |
|---|---|
| Type, name in SQL | `{base}metric/{name}` a `inv:Metric`, `dct:identifier` |
| The term | `inv:calculates` |
| The calculation, type and unit | `rr:sqlQuery`, `inv:dataType`, `inv:unit` |
| What it reads | `dct:source` (table or view), `inv:readsColumn` |

Limits: decimal numbers (`numeric`, `DECIMAL`, `NUMBER`) are calculated as 64-bit floating
point, not as exact decimals. Units and currencies are text; nothing checks that added amounts
share one. A group without any row that counts gives no value, and so does `NULLIF(x, 0)` as a
divisor of zero; without `NULLIF`, dividing by zero gives infinity or not-a-number,
which JSON and the app show as empty.

## Owners

Everybody with the right to review can propose and reject. What has an **owner** is approved only by
that owner, somebody who decides for them, or an administrator. This holds for the app, the API and
assistants alike.

- A concept names its owner on its page. If it names none, the owner of its domain counts. A metric
  belongs to the owner of its concept.
- The *published* owner counts: nobody becomes the owner by proposing to be it.
- An owner is a name, such as a team, or an email address. Under Settings, Access an administrator says who
  owns a domain and which accounts decide for an owner (`GET` and `PUT /api/owners`).
- An assistant decides for the person who connected it. A token that belongs to no account cannot
  approve what has an owner, unless it has the admin scope.
- Rolling back counts as a change of everything it touches.

Without any owner nothing changes: everybody with the right to review approves.

## Saved results

*Save result* on the Query page runs a SQL query again and keeps the answer, with up to 50,000 rows: the query and
its parameters, the revision, how its metrics were defined, what each source was asked, and a
SHA-256 digest over all of it. They are listed below the metrics. A metric is the rule; a saved result
is the number it gave on one day, and never changes.

- *Compare with now* asks the same again and says how many rows differ, and whether a metric is calculated
  in another way by now.
- `POST /api/results/{id}/reproduce` asks again as of then, where the versions still exist.
- *Approve* says that somebody vouches for it: the owner of its metrics, a delegate or an administrator.
- Who may not see a column does not see a result that has it. Only an administrator can delete one.

Sources forget how their data was, some after a day. A saved result keeps its rows for as long as you want. Until a
source forgets, it can also be [asked for an earlier state](query-extensions.md#earlier-states-of-a-table).

## Power BI and other database tools

With `INVARIANT_PG_ADDR=127.0.0.1:5433` Invariant also answers as a read-only PostgreSQL database.

| Asked for | Enter |
|---|---|
| Server | The address and port, as shown under Settings, Access |
| Database | `invariant` for all sources, or the short name of one source |
| User | Anything |
| Password | A token with the `query` scope |

- Tables, published views, column types, keys and published relationships within a database are there
  for the tool to find. In `invariant` a schema is called `source.schema`.
- `METRIC(name)`, `LABEL`, `SPARQL_TABLE` and dot paths work in a query you write yourself. What a tool sums up itself
  is its own calculation: to give an agreed number, publish a view that uses the metric.
- Columns the token may not read do not exist. Measures of metric views are left out, because they have no value in a row.
- In Power BI choose *PostgreSQL database*. Without a certificate, switch off the encrypted connection.

For other computers set `INVARIANT_PG_TLS_CERT` and `INVARIANT_PG_TLS_KEY`. Without them, tokens would cross the network unencrypted.

## Tables as RDF: R2RML

*R2RML and RML mappings* under Settings, Export writes one Turtle file per source that says how its tables
become RDF: [R2RML](https://www.w3.org/TR/r2rml/) for databases, RML for uploaded CSV files. A processor
that knows nothing of Invariant finds the same rows, properties and relationships as SPARQL over live tables here.
A test checks that. What each value of a dictionary means is in the RDF formats. Relationships into another
database, and those that ignore leading zeros, cannot be said in R2RML; the export counts them.

## Export for people and agents

An OKF 0.3 export is a folder of linked Markdown files, one per resource, with an `index.md` in
each directory. Each file says who wrote its content (`generated`) and who approved it (`verified`),
as the revision log and the review recorded it:

| Directory | One file for each |
|---|---|
| `domains/` | domain, with what belongs to it |
| `concepts/` | concept page |
| `metric_views/` | metric: its term, SQL, unit, table and columns |
| `documented_rules/` | rule, with its check |
| `tables/`, `views/` | table or view: columns, the dictionary of each, exceptions and values without a meaning |
| `value_dictionaries/` | dictionary, with all its entries |
| `documents/` | uploaded document (its description, not the file) |
| `ontology/` | class, property or individual |

A directory without content is left out. Guides do not exist in the app yet.
Ossie describes tables and the metrics calculated from them; that export counts what it leaves out,
such as metrics over views. The RDF formats carry
everything. Any export with dependencies contains whole dictionaries, because a dictionary with
missing entries could make an ambiguous value look clear.

## Move everything

**Settings → Export → Download archive** (admin scope, `GET /api/archive`) gives one zip file to go on
with another server, or to keep as a backup:

| In the file | What it is |
|---|---|
| `dataset.nq` | The published knowledge as plain RDF, for any other tool |
| `ledger.nq` | Every approved version and every decision, as RDF |
| `revisions/` | Every change as N-Quads, with who made it, when and why |
| `review.json`, `waiting-changes/` | Proposals and decisions, also what was rejected and what still waits |
| `sources.json` and its metadata | The sources and the names of their credentials, never the values |
| `uploads/` | Uploaded files with their versions, as they came and as Delta tables, also if they are in an object storage |
| `results/`, `owners.json` | Saved results with their rows, and who decides for an owner |
| `disclosures.json` | What was sent to AI models |

Accounts, tokens, passwords, the settings of AI models and the audit log of queries are not in it. The file itself is not
encrypted and has the contents of uploads and samples, so keep it as safe as the data.

```bash
invariant restore invariant-everything-r12.zip --data data
```

The folder has to be empty: nothing is ever replaced. The graph is built again from the history and
compared with `dataset.nq`; if they differ, the folder stays empty. The knowledge keeps its addresses,
so the server uses the base IRI of the archive. Then enter the credentials again. Queries give the
same numbers as long as the sources hold the same data. A test does this move on each run:
[leaving.rs](../tests/leaving.rs).

## Rules

A title, a sentence, a severity (block, warn, info), targets, and optionally a SHACL-SPARQL
`SELECT` whose rows are violations (`$this` is the target). A blocking rule needs a check, and
a violated one stops publication. Rules live in `graph/rules/{domain}`.

## Search and Query

Search is a local full-text index over pages, entities, tables, views and documents, rebuilt
when the revision changes. It never calls a model.

Query has a tab for SQL and one for SPARQL. Both read live tables and the graph; see
[the query languages](query-extensions.md).

- **Data** lists tables with their columns, views and metrics, and for SPARQL the classes and
  properties in use. A click writes the name into the query. The play button shows the rows.
- **A dot after a column** goes on to [what it stands for](query-extensions.md#a-dot-instead-of-a-join): `customer_id.name`, `country.label`.
- **Completion** knows tables, columns, what is behind a dot, metrics, prefixes and terms, whole joins along published
  relationships, and the values of columns with a dictionary.
- **Checks while you type** underline what is wrong and offer a correction. They also say when a
  condition misses rows: `country = 'DE'` leaves out rows that say `Germany`. No rows are read and
  no model is used.
- **Examples** are made from your own tables, and each one is checked before it is offered.
- **Parameters** get a field as soon as `$name` is written.
- With a part of the text selected, only that part runs. A SQL query can be saved as a view.

Recent queries are kept in this browser, with their parameter values, until you sign out.

When a model is set up, it can also **Explain** a query, and **Ask a model** helps with an error
that has no ready correction. It gets the query, the error, and the tables, definitions and names
the query touches, after you have read and allowed exactly that. Parameter values other than IRIs
and rows stay on the server, though an error message can quote a value; the preview shows it. A
fix is never run on its own.

### Ask a question

*Ask* builds a query from the names in the question, without a model, and shows it with a sentence
that says what it counts. The names are those of tables, columns, concepts, metrics and entities.

- **It knows the words of your vocabulary.** When a class is called "Solar module" and also "PV module" and
  "Solar panel", each of these asks for the table that lists them. This comes before a name in the data
  that is only a part of it, such as a company called "Solar".
- **It can take several steps.** "How many runways are in Germany?" goes from the runway to its airport
  and on to the country, over [relationships](#relationships) that are published, also when each is in
  another database. It takes up to three steps, and a row is counted once.
- **It does not choose for you.** When several ways lead there, it names them and gives no number. A
  route leads to a country by its airline, where it starts and where it ends. Name one:
  "How many routes of airlines from Germany?"
- **It says when sources disagree.** What either of them says is counted, and the sentence says about
  how many things they differ, with an example. In a list with one number for each, such a row is in both.
- **It refuses rather than guesses.** A word for what to count that nothing is called gives no number. Nor
  does a word that would leave some of them out, when nothing here says what it means.
- **It says what is not known.** In a list with one number for each, rows without a known thing are
  counted under "not known".

## MCP

Use `search` with `kind: "metric"` to find reviewed calculations, `describe` to inspect definitions
and `resolve` to identify values in context. Run SQL or SPARQL with `query` and download selected
knowledge with `export`. **Settings → Access → Try the tools** calls each of them as an assistant
would, with an entity and a table you choose from your own data, and offers what to do next with the answer. No MCP tool calls a language model. See the [MCP and plugin guide](mcp.md).

## HTTP API

| Path | Purpose |
|---|---|
| `/api/openapi.json` | This API as OpenAPI 3.1, generated from the server. Most replies are not described |
| `/api/audit` | Who asked what: the receipts of queries (admin scope) |
| `/api/domains`, `/api/domains/{slug}` | Domains: list, create, change, delete: `{title, description, parent}` |
| `/api/domains/{slug}/items` | Move tables, concept pages, rules, views, documents, classes, entities and properties here: `{items: [iri], add, leave: [iri]}` returns `{moved, left}`. With `add: true` they also stay where they are; `leave` takes things out |
| `PUT /api/places` | All domains of one thing: `{iri, home, also: [slug]}` |
| `/api/pages`, `/api/pages/get`, `/api/pages/retire` | Concept pages. `retire` marks one as deprecated |
| `/api/edit` | What can be edited about a value dictionary, entry, class, property, entity or the glossary (`?iri=`); change it with `{iri, expected, name, description, synonyms, codes, links}` |
| `/api/proposals/{id}/edit` | The same for the name and description of a proposal that still waits |
| `/api/edit/delete` | Delete a concept page, value dictionary, entry, class, property or entity: `{iri, expected}`. Refused while something else needs it |
| `/api/pages/status` | Propose a status change using `{iri, status, expected}`. The page's version is returned by `/api/pages/get` |
| `/api/semantic-resources` | List published classes, entities and properties, or propose a new one with `kind`, `label` and optional type-specific fields |
| `/api/asset-page` | Asset pages |
| `/api/documents`, `/api/documents/{id}`, `.../text`, `.../file` | Documents |
| `/api/views`, `/api/views/preview`, `/api/views/retire` | Views |
| `/api/metrics`, `/api/metrics/retire` | Metrics: list, or propose `{concept, name, sql, unit}`; for a new term `{title, synonyms, definition, domain}` instead of `concept` |
| `/api/metrics/preview` | Result over all rows now: `{sql, name}` returns `{value, current}`; needs the `query` scope |
| `?publish=true` on a change to concept pages, their status, asset pages, views, metrics, rules or semantic resources | Publish at once; needs the `review` and `publish` scopes |
| `/api/sources` | Sources and their tables. Columns come with `?source=` or `?table=` only |
| `/api/sources/{id}/files` | Uploaded files, see [adapters](adapters.md#uploaded-files) |
| `/api/columns` | `{columns, total}`, narrowed with `source`, `table`, `iri`, `q`, `matched=true` (a dictionary is on or suggested) and `limit` |
| `/api/columns/matching` | A column's switch: `{column, on}` returns `{applied, to_review}` |
| `/api/graph` | What the graph view draws: `?domain=`, `?focus=`, `?detail=` (`domains`, `tables` or `everything`; automatic when left out) and `?open=` (nodes to draw with what is behind them, a space between their IRIs) |
| `/api/columns/values` | What a column's values mean: read with `?iri=`; set an exception for one or more values with `{column, values, meaning}`, where `meaning` is `{"entry": iri}`, `"nothing"` or `"dictionary"` |
| `/api/proposals/{id}/entity-set` | Change the dictionary of a waiting column proposal |
| `/api/entity-sets`, `/api/entity-sets/members` | Value dictionaries; the entries of one with `iri`, narrowed with `q` and `limit` (1,000 when left out) |
| `/api/relations` | `GET` counts the relationships; with `table` it lists those of one table, with `in_use=true` or `waiting=true` those of all tables, narrowed with `q` and `limit` (at most 1,000). `POST` adds one |
| `/api/relations/find`, `/api/relations/accept`, `/api/relations/remove` | Start a search; accept `{ids}` or all likely ones with `{likely: <the number shown>, table}`; take one back |
| `/api/names` | Tables and columns with names, descriptions, protection and suggestions, narrowed with `source`, `table`, `q` and `limit`; change many with `{changes: [{iri, title, description, sensitivity}]}` |
| `/api/names/accept`, `/api/names/file` | Accept all suggestions of a source or table; the sheet as CSV (`GET`), or what a file would change (`POST`) |
| `/api/glossary`, `/api/readiness` | Abbreviations, explained and not; what is left to do for each source |
| `/api/discover`, `/api/discovery` | What was found, for the Overview, with `counts`: `entities`, `in_data`, `linked_entities`, `external_links`, `relationships`, `relationship_kinds`, `table_relationships` (`/api/layers` has the same); how far discovery is |
| `/api/extraction` | Every column with what it gives and what is suggested, narrowed with `show`, `source`, `table`, `q`, `offset` and `limit`; `POST {columns, as, paid}` extracts |
| `/api/entities`, `/api/entities/same` | The entities, narrowed with `state` (`linked`; `absent` for those that no connected column names), `list` and `q`; `POST {entities, same}` says that some are the same or not |
| `/api/entity`, `.../related`, `.../rows`, `.../count`, `.../history`, `.../way` | One entity by `iri`: its page, what it is related to, its rows, how many there are in one of its tables, what changed. `count` takes the `id` of a table from the page as `of`, and reads a source that is paid by use only with `pay=true`. `way` takes `from` and `to` and gives the steps between them |
| `/api/entity-types`, `.../find`, `/api/entity-types/{slug}` with `/groups`, `/questions`, `/decide` and `/publish` | Kinds of entities and their tables; compare, the result, open questions, publish |
| `/api/relationships/meaning`, `/api/relationships/wording` | How kinds of entities belong together, and the words for it |
| `/api/graph/knowledge` | The graph of the kinds of entities |
| `/api/knowledge/providers`, `/api/knowledge/links`, `.../accept` | Who knows more about a list; what would be sent and what was found, `POST` allows and starts; accept links |
| `/api/query/basis` | The tables, meanings and relationships a query rests on |
| `/api/rules`, `/api/rules/retire`, `/api/rules/check` | Rules |
| `/api/find`, `/api/ask`, `/api/llm/ask`, `/api/llm/draft` | Search, the local question matcher, drafts |
| `/api/sql`, `/api/sparql` | Run one read-only query. A `problem` in an error has its place (`range`, in UTF-16 units) and `fixes`; `notes` in an answer say what may be missing |
| `/api/query/check` | Look a query over without reading rows: `{language, query, params}` gives `problem`, `notes`, `params` and `columns` |
| `/api/query/names`, `/api/query/columns` | What a query can name. Columns come for one table (`table`), or for the first 80 tables with a column like `q` |
| `/api/query/examples`, `/api/query/values` | Examples that run here, values of a column with a dictionary |
| `/api/llm/query` | Prepare help with a query: `{provider, task, language, query, params, error}`, where `task` is `explain` or `fix`; returns the disclosure to approve |
