# The demo: a solar company

Sales has a star schema in PostgreSQL: 705,147 solar systems that were really installed, by whom, where
and with what. Engineering has the specifications in MySQL: voltages and currents of 21,677 modules and
2,343 inverters. A file says at which register a device keeps which value. They were made by different
people, and no key leads from one to the other. One command starts them. You connect them, upload an
ontology, and ask questions that none of them can answer alone.

No value in the data was cleaned up or made up, and nothing in Invariant knows about solar systems.

## Set it up

You need [Docker](https://docs.docker.com/get-started/get-docker/) with 8 GB of memory (*Settings →
Resources*). The first start takes ten minutes or more, most of it to build Invariant; later ones less than one.

1. **Start everything.** This downloads the data, starts both databases and Invariant, and prints a link.

   ```bash
   ./demo/start.sh
   ```

   Open the link and create your account. It is for this demo only and stays on your computer.

2. **Connect the sources.** Under *Sources*, add these three. Keep the names: the queries use them.

   | Name | Type | Host | Port | Database | User | Password |
   | --- | --- | --- | --- | --- | --- | --- |
   | Sales | PostgreSQL | localhost | 5434 | sales | demo | demo |
   | Engineering | MySQL | localhost | 3308 | engineering | demo | demo |
   | Interfaces | Files | upload `demo/registers.csv` | | | | |

   After each database, tick all its tables and choose *Save selection*.

3. **Upload the ontology.** *Sources → Upload ontology*, and choose [`demo/ontology.ttl`](ontology.ttl).
   Invariant then looks for its terms and lists in your sources.
4. **Publish what was found.** *Review* shows which tables hold modules, inverters and installers, and
   which columns use the codes of the ontology. Publish it. The relationships between them arrive by
   themselves; publish those too, until nothing waits.

Now [ask something](#ask-in-your-own-words).

`./demo/stop.sh` stops it and keeps your work, and `./demo/stop.sh all` deletes that and the downloaded
data too. The passwords are for this demo only, and everything answers to your own computer and nobody else.

**With `bun dev` instead:** `./demo/start.sh databases` starts only the databases. Then go on
from step 2 in your own app.

## What is messy

| Source | What it holds | What is wrong with it |
| --- | --- | --- |
| Sales | 705,147 systems, 5,576 modules, 1,566 inverters, 2,850 installers, 37,972 places | Short names like `cust_seg` and `tpo` without a description; `-1` for whatever nobody reported; installers called `redacted`; more than one row for the same module |
| Engineering | 21,677 modules, 2,343 inverters | The maker and the model in one name, spelled in another way; some modules twice |
| Interfaces | 3,802 registers of 112 models | A file without types; many registers without a unit; no fixed place after a part that repeats |

The same product in the two databases:

| Sales: maker | Sales: model | Engineering |
| --- | --- | --- |
| `Jinko Solar Co., Ltd` | `JKM325M-60HBL` | `Jinko Solar Co Ltd JKM325M-60HBL` |
| `Qcells North America` | `Q.PEAK DUO BLK-G6+ 340` | `Qcells North America QPEAK DUO BLK-G6+ 340` |
| `ABB` | `PVI-3.0-OUTD-S-US-A [240V]` | `ABB: PVI-30-OUTD-S-US-A {240V}` |

The [ontology](ontology.ttl) is Turtle: classes in OWL, terms and lists in SKOS. It says that a solar
panel is a module, what a string is, and what `Mono-c-Si` stands for. It does not say where in the
sources any of that is, or how they spell it.

## Ask in your own words

These work under *Ask* without a language model. The app shows the query it built.

| Question | Answer |
| --- | --- |
| How many solar systems are there? | 705147 |
| How many solar modules are there? | 24199 |
| How many systems per state? | Arizona 293541, New York 161816, Massachusetts 140908 |
| How many systems per installer? | Tesla Energy 92617, Sunrun 84296, Titan Solar 37838 |
| How many systems per customer segment? | residential 677387, commercial 5672, school 776 |
| How many systems per cell technology? | monocrystalline silicon 290735, multicrystalline silicon 122324 |
| How many systems per solar module? | not known 255760, Trina Solar TSM-260PA0510 12443 |
| How many modules per cell technology? | monocrystalline silicon 18553, thin film 232 |
| How many residential systems are there? | 677387 |
| How many solar systems of Sunrun are in Arizona? | 23391 |
| How many systems by Tesla Energy per state? | Arizona 52130, Massachusetts 23018, New York 17469 |
| How many registers are there? | 3802 |
| What is a string? | Modules in series |
| How many systems with SolarEdge inverters? | nothing here says what "solaredge inverters" means |

A system does not know its cell technology or its state. Its module and its place do. The modules of
both databases are counted together, and one that both have counts once.

The last answer is no number, and that is right. SolarEdge is only a part of the names of inverters. A
number of all systems would look like an answer.

These need a language model, in the app or over [MCP](../docs/mcp.md). The queries below hold the
answers, so you can check what a model says.

- What voltage and current do our best-selling modules have? *(query 1)*
- For how much of what we sold is there no specification? *(queries 2 and 3)*
- How many of these modules can be in series before this inverter? *(query 4)*
- How have the modules on the roofs changed? *(query 5)*
- Where do I read the DC voltage of an inverter? *(query 6)*

## Queries

`LABEL()` gives the name of what a value means, and `ENTITY()` what makes two values the same.

### 1. The best-selling modules, and what Engineering knows about them

```sql
SELECT LABEL(f.module_key) AS module, COUNT(*) AS systems,
  MAX(p.V_oc_ref) AS voltage, MAX(p.I_sc_ref) AS current
FROM sales.public.fact_system f
JOIN engineering.engineering.pv_modules p ON ENTITY(p.Name) = ENTITY(f.module_key)
GROUP BY ENTITY(f.module_key), LABEL(f.module_key)
ORDER BY systems DESC
LIMIT 3
```

| module | systems | voltage | current |
| --- | --- | --- | --- |
| Trina Solar TSM-260PA0510 | 12443 | 37.9 | 8.67 |
| Qcells North America QPEAK DUO BLK ML-G10 400 | 8596 | 45.3 | 11.14 |
| Trina Solar TSM-255PA05 | 6690 | 37.7 | 8.62 |

### 2. How much of what was sold has a specification

What is missing is shown, not left out.

```sql
SELECT CASE WHEN LABEL(f.module_key) IS NULL THEN 'module not reported'
  WHEN p.module IS NULL THEN 'no specification' ELSE 'specified' END AS module, COUNT(*) AS systems
FROM sales.public.fact_system f
LEFT JOIN (SELECT DISTINCT ENTITY(Name) AS module FROM engineering.engineering.pv_modules) p
  ON p.module = ENTITY(f.module_key)
GROUP BY 1
ORDER BY systems DESC
```

| module | systems |
| --- | --- |
| specified | 269298 |
| module not reported | 255760 |
| no specification | 180089 |

### 3. The inverters that Engineering should look up first

```sql
SELECT LABEL(f.inverter_key) AS inverter, COUNT(*) AS systems
FROM sales.public.fact_system f
LEFT JOIN (SELECT DISTINCT ENTITY(Name) AS inverter FROM engineering.engineering.inverters) i
  ON i.inverter = ENTITY(f.inverter_key)
WHERE i.inverter IS NULL AND LABEL(f.inverter_key) IS NOT NULL
GROUP BY ENTITY(f.inverter_key), LABEL(f.inverter_key)
ORDER BY systems DESC
LIMIT 3
```

| inverter | systems |
| --- | --- |
| M215-60-2LL-S2x [208V] | 18599 |
| IQ7-60-x-US [240V] | 16373 |
| IQ7PLUS-72-x-US [240V] | 13139 |

### 4. How many modules can be in series

For what was really sold together: the voltage of a module at -20 °C, which is higher than in the
specification, against the most that the inverter bears. SolarEdge and Enphase are left out: they
convert at each module, so the voltages do not add up like this. This is an example, and does not
replace the design of a system.

```sql
WITH sold AS (
  SELECT ENTITY(module_key) AS m, ENTITY(inverter_key) AS i, COUNT(*) AS systems,
    LABEL(module_key) AS module, LABEL(inverter_key) AS inverter
  FROM sales.public.fact_system GROUP BY 1, 2, 4, 5
)
SELECT module, inverter, systems, MAX(inv.Vdcmax) AS max_voltage,
  FLOOR(MAX(inv.Vdcmax) / MAX(pv.V_oc_ref - 45 * pv.beta_oc)) AS in_series
FROM sold
JOIN engineering.engineering.pv_modules pv ON ENTITY(pv.Name) = sold.m
JOIN engineering.engineering.inverters inv ON ENTITY(inv.Name) = sold.i
WHERE inverter NOT LIKE 'SolarEdge%' AND inverter NOT LIKE 'Enphase%' AND inv.Vdcmax > 200
GROUP BY 1, 2, 3
ORDER BY systems DESC
LIMIT 3
```

| module | inverter | systems | max_voltage | in_series |
| --- | --- | --- | --- | --- |
| Tesla Inc T400H | Tesla Inc: 1538000-xx-y {240V} | 1500 | 480 | 9 |
| Trina Solar TSM-260PD0518 | ABB: PVI-6000-OUTD-US-Z-A {240V} | 642 | 480 | 10 |
| Trina Solar TSM-260PD0518 | ABB: PVI-30-OUTD-S-US-Z-A {240V} | 517 | 480 | 10 |

### 5. Modules over the years

The year is from Sales, the power in watts and the current in amperes from Engineering.

```sql
SELECT d.yr AS year, COUNT(*) AS systems, ROUND(AVG(p.watts)) AS watts, ROUND(AVG(p.amps), 1) AS amps
FROM sales.public.fact_system f
JOIN sales.public.dim_date d USING (date_key)
JOIN (
  SELECT ENTITY(Name) AS module, MAX(STC) AS watts, MAX(I_sc_ref) AS amps
  FROM engineering.engineering.pv_modules GROUP BY 1
) p ON p.module = ENTITY(f.module_key)
WHERE d.yr IN (2010, 2014, 2018, 2023)
GROUP BY d.yr
ORDER BY year
```

| year | systems | watts | amps |
| --- | --- | --- | --- |
| 2010 | 347 | 204 | 7.2 |
| 2014 | 12686 | 253 | 8.7 |
| 2018 | 17705 | 310 | 9.6 |
| 2023 | 31913 | 392 | 11.8 |

### 6. Where an inverter keeps its DC voltage

Counted from the start of the model. Where `scale_point` names another register, that one holds the
power of ten to multiply by.

```sql
SELECT model_id, model, "offset", size, type, units, scale_point
FROM interfaces.files.registers
WHERE point = 'DCV' AND model LIKE 'Inverter%'
ORDER BY model_id
```

| model_id | model | offset | size | type | units | scale_point |
| --- | --- | --- | --- | --- | --- | --- |
| 101 | Inverter (Single Phase) | 29 | 1 | uint16 | V | DCV_SF |
| 102 | Inverter (Split-Phase) | 29 | 1 | uint16 | V | DCV_SF |
| 103 | Inverter (Three Phase) | 29 | 1 | uint16 | V | DCV_SF |
| 111 | Inverter (Single Phase) FLOAT | 36 | 2 | float32 | V |  |
| 112 | Inverter (Split Phase) FLOAT | 36 | 2 | float32 | V |  |
| 113 | Inverter (Three Phase) FLOAT | 36 | 2 | float32 | V |  |

### 7. Following the connections

No join: the dots go from the system to its place.

```sql
SELECT place_key.state_cd AS state, LABEL(cust_seg) AS segment, COUNT(*) AS systems
FROM sales.public.fact_system
GROUP BY 1, 2
ORDER BY systems DESC
LIMIT 3
```

| state | segment | systems |
| --- | --- | --- |
| AZ | residential | 289694 |
| NY | residential | 151656 |
| MA | residential | 130277 |

### 8. The same in SPARQL, in German

MySQL has short codes. The German names are from the ontology.

```sparql
PREFIX skos: <http://www.w3.org/2004/02/skos/core#>
SELECT ?technology (COUNT(?module) AS ?modules) WHERE {
  ?module engineering_pv_modules:Technology/skos:prefLabel ?technology .
  FILTER(LANG(?technology) = "de")
}
GROUP BY ?technology
ORDER BY DESC(?modules)
LIMIT 3
```

| technology | modules |
| --- | --- |
| monokristallines Silizium | 17411 |
| multikristallines Silizium | 3933 |
| Dünnschicht | 181 |

## Where the data is from

| Data | By | Licence |
| --- | --- | --- |
| Systems in Arizona, Colorado, Massachusetts and New York | Galen Barbose and Naïm Darghouth, [Tracking the Sun](https://data.openei.org/submissions/3), Lawrence Berkeley National Laboratory, 2024 edition | [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) |
| Modules and inverters | [System Advisor Model](https://github.com/NatLabRockies/SAM), Alliance for Energy Innovation | The repository is BSD 3-Clause. It says nothing separate about its data files |
| Registers | [SunSpec Alliance](https://github.com/sunspec/models) | Apache 2.0 |

This repository holds none of the data. The script downloads the same version of each file from its
publisher. It splits the systems into the tables of a star schema and writes the registers as one
table; no value is changed. The company is an idea: the systems are of many companies.
