// Writes the countries and airlines of ontology.ttl anew from Wikidata. It reads none of the
// tables: how well the two fit is for the app to find out.
//
//   bun tests/data/airports/ontology.mjs
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const path = join(import.meta.dirname, 'ontology.ttl');
const LINE = '# ---- from Wikidata, written by ontology.mjs\n';

/** All things with a code: how they are called in English and German, and what else they are called. */
async function ask(which) {
  const query = `SELECT ?item ?code ?en ?de (GROUP_CONCAT(DISTINCT ?alt; separator="|") AS ?also) WHERE {
    ${which}
    ?item rdfs:label ?en FILTER(LANG(?en) = "en")
    OPTIONAL { ?item rdfs:label ?de FILTER(LANG(?de) = "de") }
    OPTIONAL { ?item skos:altLabel ?alt FILTER(LANG(?alt) = "en") }
  } GROUP BY ?item ?code ?en ?de ORDER BY ?code ?item`;
  const r = await fetch('https://query.wikidata.org/sparql', {
    method: 'POST',
    headers: { Accept: 'application/sparql-results+json', 'User-Agent': 'demo-ontology-script' },
    body: new URLSearchParams({ query }),
    signal: AbortSignal.timeout(60_000),
  });
  if (!r.ok) throw new Error(`Wikidata answered ${r.status}`);
  return (await r.json()).results.bindings.map((b) => Object.fromEntries(Object.entries(b).map(([k, v]) => [k, v.value])));
}

const text = (s) => JSON.stringify(s.normalize('NFC'));

function list(id, title, rows) {
  // One thing can have several codes; all of them are its own.
  const things = new Map();
  for (const r of rows) {
    const t = things.get(r.item) ?? things.set(r.item, { ...r, codes: new Set() }).get(r.item);
    t.codes.add(r.code);
  }
  const entries = [...things.values()].map((t) => {
    const q = t.item.split('/').pop();
    const also = [...new Set(t.also.split('|'))].filter((a) => a && a !== t.en && !t.codes.has(a)).sort();
    return [
      `<https://demo.example/${id}/${q}> a skos:Concept ; skos:inScheme code:${title.toLowerCase()} ; skos:notation ${[...t.codes].map(text).join(', ')} ; skos:exactMatch wd:${q}`,
      `  skos:prefLabel ${text(t.en)}@en${t.de ? `, ${text(t.de)}@de` : ''}${also.length ? ` ;\n  skos:altLabel ${also.map((a) => `${text(a)}@en`).join(', ')}` : ''} .`,
    ].join(' ;\n');
  });
  console.log(`${title}: ${entries.length}`);
  return `code:${title.toLowerCase()} a skos:ConceptScheme ; dct:title ${text(title)}@en .\n${entries.join('\n')}\n`;
}

const [countries, airlines] = await Promise.all([
  // Everything that has an ISO 3166-1 code and still exists.
  ask('?item wdt:P297 ?code . FILTER NOT EXISTS { ?item wdt:P576 ?end }'),
  // Airlines with an ICAO code that at least 15 Wikipedias write about, also those that are gone.
  ask('?item wdt:P230 ?code ; wdt:P31/wdt:P279* wd:Q46970 ; wikibase:sitelinks ?known . FILTER(?known >= 15)'),
]);
const own = readFileSync(path, 'utf8').split(LINE)[0].trimEnd();
writeFileSync(path, `${own}\n\n${LINE}\n${list('country', 'Countries', countries)}\n${list('airline', 'Airlines', airlines)}`);
