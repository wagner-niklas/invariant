# Test data: birds, airports and airlines

This is a test with real data, and no second demo: [the demo](../../../demo/README.md) is about a solar company.
The test reads this page, sets everything up as it says, and compares every answer:
`INVARIANT_TEST_AIRPORTS=1 bun run test demo_airports`.

Four systems with real public data that were never made for each other: a PostgreSQL, a MySQL and a
SQL Server database, and a file. One command starts them. You connect them, upload an ontology, and
ask questions that none of them can answer alone.

Nothing in the data was cleaned up or made up, and nothing in Invariant knows about airports.

## Set it up

You need Docker with about 4 GB of memory, [Bun](https://bun.sh), and Invariant running (`bun dev`).

1. **Start the databases.** This downloads the data (25 MB) and the databases (about 1 GB, the first
   time only). `ACCEPT_EULA=Y` accepts [Microsoft's licence](https://go.microsoft.com/fwlink/?linkid=857698)
   for SQL Server.

   ```bash
   ACCEPT_EULA=Y tests/data/airports/start.sh
   ```

2. **Connect the sources.** Under *Sources*, add these four. Keep the names: the queries use them.

   | Name | Type | Host | Port | Database | User | Password |
   | --- | --- | --- | --- | --- | --- | --- |
   | Airports | PostgreSQL | localhost | 5433 | airports | demo | demo |
   | Flights | MySQL | localhost | 3307 | flights | demo | demo |
   | Strikes | SQL Server | localhost | 1434 | safety | demo | demo |
   | Safety | Files | upload `tests/data/airports/.data/airline-safety.csv` | | | | |

   After each database, tick all its tables and choose *Save selection*.

3. **Upload the ontology.** *Sources → Upload ontology*, and choose [`tests/data/airports/ontology.ttl`](ontology.ttl).
   Invariant then looks for its terms and lists in your sources.
4. **Publish what was found.** *Review* shows which columns hold airports, airlines and countries, how
   the tables are connected, and why. Publish it. What follows from it arrives by itself; publish that
   too, until nothing waits.
5. **Answer three questions.** Under *Sources → Extraction → Look at them* are values that nobody can
   be sure about, one question per column. Invariant offers what they may mean and does not guess. In
   the question about `airline_safety.airline` click the airline for these, then publish the answers
   in *Review*:

   | Value | It means |
   | --- | --- |
   | `United / Continental*` | United Airlines |
   | `American*` | American Airlines |
   | `Delta / Northwest*` | Delta Air Lines |

   The others can stay open. To answer many at once, tick them and choose what they mean: most of what
   is left in `airlines.country` has no meaning.

`tests/data/airports/start.sh stop` removes the databases and the downloaded files. The passwords are for this demo
only, and the databases answer to your own computer and nobody else.

SQL Server exists for Intel only. On a Mac with Apple silicon it runs translated and can restart now
and then; Invariant waits for it.

## What is messy

| Source | What it holds | What is wrong with it |
| --- | --- | --- |
| Airports | 9,946 airports, their runways, 249 countries | The country is a code. Many codes and names are missing |
| Flights | 6,162 airlines, 7,698 airports, 67,663 routes | Other numbers and older names for the same airports; the country in words, and for some airlines their call sign; `\N` for a missing number |
| Strikes | 56,978 reports of aircraft that hit an animal | Short names like `phase_of_flt` without a description; codes like `M?`; airlines in capitals; `NA`, `ZZZZ` and `KDEN*` among the airports; `Approach` and `approach` |
| Safety | 56 airlines and their accidents | A file without types; names like `US Airways / America West*` |

The [ontology](ontology.ttl) is Turtle: classes in OWL, terms and lists in SKOS, with links to Wikidata.
It says what a codeshare is, what `M?` stands for, and that Myanmar has the code `MM`. It does not say
where in the sources any of that is.

## Ask in your own words

These work under *Ask* without a language model. The app shows the query it built.

| Question | Answer |
| --- | --- |
| How many airports are in Germany? | 255 |
| How many airports are in each country? | United States 2326, Australia 675, Canada 555 |
| How many airlines are in Mexico? | 440 |
| How many strikes were at Denver International Airport? | 2249 |
| How many strikes per airline? | Southwest Airlines 17970, United Airlines 15116, American Airlines 14887 |
| How many strikes per phase of flight? | Approach 20654, Take-off run 8271 |
| How many routes per airline? | Ryanair 2484, American Airlines 2354, United Airlines 2180 |
| How many runways per airport? | Chicago O'Hare International Airport 11 |
| How many runways are in Germany? | 180 |
| How many runways per country? | United States 3792, Australia 808, Canada 603 |
| How many strikes at airports in Canada? | 147 |
| How many strikes with United Airlines at airports in Canada? | 57 |
| How many strikes per phase of flight at airports in Canada? | Approach 58, Take-off run 41, Landing Roll 22 |
| How many routes per country of the airline? | United States 12957, People's Republic of China 7262, United Kingdom 3336 |
| How many strikes per country? | in several ways |
| What is a codeshare? | A flight that one airline sells and another one operates |
| How many fatalities per airline? | nothing here says how to count "fatalities" |

Two systems list German airports, one 111 and the other 249. Most are the same, so there are 255.

No runway says in which country it is. Its airport does, and for a strike that is in another database.
The systems disagree about some airports: Flights has Emporia in Kansas as Kempten in Germany. The
answer says so, and counts what either system says.

Two of the answers are no numbers, and that is right. A strike leads to a country by its airport and by
its airline, so you are asked which one you mean. And no table or metric is called "fatalities": a
number of something else would look like an answer.

These need a language model, in the app or over [MCP](../../../docs/mcp.md). The queries below hold the
answers, so you can check what a model says.

- At which airport is a bird strike most likely, for the traffic it has? *(query 2)*
- Do airlines that hit more birds have more incidents? *(query 3)*
- Which animal should a pilot fear most? *(query 4)*
- Which airports have been renamed? *(query 5)*
- Which country has the most routes for its inhabitants? *(query 8)*

## Queries

`LABEL()` gives the name of what a value means, and `ENTITY()` what makes two values the same.

### 1. Where aircraft hit animals

The reports only have codes. The names come from another database.

```sql
SELECT LABEL(airport_id) AS airport, COUNT(*) AS strikes
FROM strikes.dbo.strikes
WHERE LABEL(airport_id) IS NOT NULL
GROUP BY ENTITY(airport_id), LABEL(airport_id)
ORDER BY strikes DESC
LIMIT 5
```

| airport | strikes |
| --- | --- |
| Dallas Fort Worth International Airport | 2455 |
| Denver International Airport | 2249 |
| Chicago O'Hare International Airport | 1968 |
| Sacramento International Airport | 1651 |
| Orlando International Airport | 1067 |

### 2. Where they do for the traffic there is

SQL Server knows an airport as `KSLC`, MySQL as `3536`.

```sql
WITH s AS (
  SELECT ENTITY(airport_id) AS a, LABEL(airport_id) AS airport, COUNT(*) AS strikes
  FROM strikes.dbo.strikes GROUP BY 1, 2
), r AS (
  SELECT ENTITY(src_apt_id) AS a, COUNT(*) AS routes FROM flights.flights.routes GROUP BY 1
)
SELECT airport, strikes, routes, ROUND(strikes / CAST(routes AS DOUBLE), 1) AS per_route
FROM s JOIN r USING (a)
WHERE routes >= 100
ORDER BY per_route DESC
LIMIT 3
```

| airport | strikes | routes | per_route |
| --- | --- | --- | --- |
| Salt Lake City International Airport | 1052 | 141 | 7.5 |
| Baltimore/Washington International Thurgood Marshall Airport | 1051 | 142 | 7.4 |
| St Louis Lambert International Airport | 722 | 114 | 6.3 |

### 3. Airlines in three systems

`UNITED AIRLINES`, `5209` and `United / Continental*` are one airline.

```sql
WITH s AS (
  SELECT ENTITY(operator) AS a, COUNT(*) AS strikes,
    COUNT(*) FILTER (WHERE LABEL(damage) <> 'none') AS damaging
  FROM strikes.dbo.strikes GROUP BY 1
), r AS (
  SELECT ENTITY(airline_id) AS a, COUNT(*) AS routes FROM flights.flights.routes GROUP BY 1
)
SELECT LABEL(f.airline) AS airline, strikes, damaging, routes, f.incidents_00_14 AS incidents
FROM safety.files.airline_safety f
JOIN s ON s.a = ENTITY(f.airline)
JOIN r ON r.a = ENTITY(f.airline)
ORDER BY strikes DESC
```

| airline | strikes | damaging | routes | incidents |
| --- | --- | --- | --- | --- |
| Southwest Airlines | 17970 | 1039 | 1146 | 8 |
| United Airlines | 15116 | 1287 | 2180 | 14 |
| American Airlines | 14887 | 891 | 2354 | 17 |
| Delta Air Lines | 9005 | 787 | 1981 | 24 |

### 4. The animals that do damage

The ontology says what the codes `N`, `M`, `M?` and `S` mean.

```sql
SELECT species, COUNT(*) AS strikes,
  ROUND(100.0 * COUNT(*) FILTER (WHERE LABEL(damage) <> 'none') / COUNT(*), 1) AS damaging
FROM strikes.dbo.strikes
WHERE species NOT LIKE '%nknown%' AND species <> 'NA'
GROUP BY species
HAVING COUNT(*) >= 100
ORDER BY damaging DESC
LIMIT 3
```

| species | strikes | damaging |
| --- | --- | --- |
| Canada goose | 258 | 45.7 |
| Turkey vulture | 159 | 37.1 |
| Mallard | 166 | 28.9 |

### 5. Airports that were renamed

The same place under two names in two databases.

```sql
SELECT f.icao, f.name AS old_name, o.name AS new_name
FROM flights.flights.airports f
JOIN airports.public.airports o ON ENTITY(o.id) = ENTITY(f.airport_id)
WHERE f.icao IN ('BGTL', 'DIAP', 'EGKA', 'FAPE')
ORDER BY f.icao
```

| icao | old_name | new_name |
| --- | --- | --- |
| BGTL | Thule Air Base | Pituffik Space Base |
| DIAP | Port Bouet Airport | Félix-Houphouët-Boigny International Airport |
| EGKA | Shoreham Airport | Brighton City Airport |
| FAPE | Port Elizabeth Airport | Chief Dawid Stuurman International Airport |

### 6. Following the connections

No join: the dots go from the report to its airport and on to the country.

```sql
SELECT airport_id.municipality AS town, airport_id.iso_country.name AS country, COUNT(*) AS strikes
FROM strikes.dbo.strikes
WHERE airport_id.municipality IS NOT NULL
GROUP BY ALL
ORDER BY strikes DESC
LIMIT 3
```

| town | country | strikes |
| --- | --- | --- |
| Chicago | United States | 2708 |
| Dallas-Fort Worth | United States | 2455 |
| Denver | United States | 2249 |

### 7. The same in SPARQL, in German

MySQL has the countries in English. The German names are from the ontology.

```sparql
PREFIX skos: <http://www.w3.org/2004/02/skos/core#>
SELECT ?country (COUNT(?airport) AS ?airports) WHERE {
  ?airport flights_airports:country/skos:prefLabel ?country .
  FILTER(LANG(?country) = "de")
}
GROUP BY ?country
ORDER BY DESC(?airports)
LIMIT 3
```

| country | airports |
| --- | --- |
| Vereinigte Staaten | 1512 |
| Kanada | 430 |
| Australien | 334 |

### 8. Together with open data

Asks Wikidata for the inhabitants, so the numbers change with it. An administrator has to allow
`query.wikidata.org` first.

```sql
SELECT LABEL(r.src_apt_id.country) AS country, COUNT(*) AS routes,
  ROUND(COUNT(*) * 1000000.0 / MAX(w.people)) AS per_million
FROM flights.flights.routes r
JOIN SPARQL_TABLE('
  SELECT ?country (MAX(?p) AS ?people) WHERE {
    ?country skos:notation ?code ; skos:exactMatch ?item .
    SERVICE <https://query.wikidata.org/sparql> {
      VALUES ?item { wd:Q189 wd:Q20 wd:Q408 wd:Q30 wd:Q183 }
      ?item <http://www.wikidata.org/prop/direct/P1082> ?p
    }
  } GROUP BY ?country') w ON ENTITY(r.src_apt_id.country) = w.country
GROUP BY ALL
ORDER BY per_million DESC
```

In December 2026, Iceland led with 146 routes per million inhabitants, before Norway with 115.

## Where the data is from

| Data | By | Licence |
| --- | --- | --- |
| Airports, runways, countries | [OurAirports](https://ourairports.com/data/) | Public domain |
| Airlines, airports, routes | [OpenFlights](https://openflights.org/data.php) | [ODbL](https://opendatacommons.org/licenses/odbl/1-0/) |
| Strikes | [FAA Wildlife Strike Database](https://wildlife.faa.gov), as in [TidyTuesday](https://github.com/rfordatascience/tidytuesday) | Public domain |
| Accidents | [FiveThirtyEight](https://github.com/fivethirtyeight/data/tree/master/airline-safety) | [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) |
| Names and codes in the ontology | [Wikidata](https://www.wikidata.org) | CC0 |

The script always loads the same version of each file. Of the airports it leaves out heliports and
fields that no airline uses. `bun tests/data/airports/ontology.mjs` writes the lists of the ontology anew.
