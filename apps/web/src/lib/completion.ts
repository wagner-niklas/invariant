// What the editor offers while a query is written: the tables, columns, metrics and values that
// exist here, and how tables join.
import type { Completion, CompletionContext, CompletionResult } from '@codemirror/autocomplete';
import { get, url } from '@/lib/api';
import type { Language } from '@/lib/query-store';
import { ident } from '@/lib/relations';
import type { NamedColumn, NamedColumns, NamedTable, Vocabulary } from '@/lib/types';
import { loadColumns, property, termName } from '@/lib/vocabulary';

type Found = CompletionResult | null;
/** A query, or the part of it in the other language. `at` is where that part starts. */
interface Place { language: Language; text: string; cursor: number; at: number; explicit: boolean; v: Vocabulary; /** The columns of the tables it names, by the table's IRI. */ known: Map<string, NamedColumns> }

const words = (text: string, detail: string, boost = -1): Completion[] => text.split('|').map((label) => ({ label, detail, boost }));
const SQL_WORDS = words('SELECT|FROM|WHERE|GROUP BY|GROUP BY ALL|ORDER BY|HAVING|LIMIT|JOIN|LEFT JOIN|ON|AND|OR|NOT|IN|IS NULL|IS NOT NULL|LIKE|ILIKE|BETWEEN|AS|DISTINCT|CASE WHEN|THEN|ELSE|END|DESC|ASC|WITH|UNION ALL|OVER|PARTITION BY|TRUE|FALSE|NULL', '');
const call = (label: string, detail: string, boost = 0): Completion => ({ label: `${label}()`, detail, boost, apply: (view, _, from, to) => view.dispatch({ changes: { from, to, insert: `${label}()` }, selection: { anchor: from + label.length + 1 }, userEvent: 'input.complete' }) });
const SQL_CALLS = [
  call('LABEL', 'what a value means', 1), call('ENTITY', 'the IRI a value denotes'), call('COUNT', 'rows'), call('SUM', ''), call('AVG', ''), call('MIN', ''), call('MAX', ''), call('ROUND', ''), call('COALESCE', 'first value that is there'),
  { label: "DATE_TRUNC('month', )", detail: 'start of the month', apply: "DATE_TRUNC('month', " }, call('EXTRACT', 'part of a date'), call('LOWER', ''), call('UPPER', ''), call('LENGTH', ''), call('CAST', ''),
  { label: "SPARQL_TABLE('')", detail: 'rows from the graph', apply: "SPARQL_TABLE('" },
];
const SPARQL_WORDS = [
  ...words('SELECT|WHERE|OPTIONAL|FILTER|FILTER NOT EXISTS|BIND|VALUES|UNION|GRAPH|GROUP BY|ORDER BY|HAVING|LIMIT|DISTINCT|ASK|CONSTRUCT|DESCRIBE|COUNT|SUM|AVG|MIN|MAX|AS|DESC|a', ''),
  { label: 'SQL_TABLE("")', detail: 'rows from SQL', apply: 'SQL_TABLE("' },
];

/** Where the end of a text is: in code, in a comment, or in a string that starts at `start`. */
function ending(text: string, language: Language): { in: 'code' | 'comment' | 'string'; start: number } {
  const pattern = language === 'sql' ? /--[^\n]*(\n|$)|\/\*[^]*?(\*\/|$)|'(?:[^']|'')*('|$)|"[^"]*("|$)/g : /#[^\n]*(\n|$)|<[^\s<>"]*>|"""[^]*?("""|$)|"(?:[^"\\\n]|\\.)*("|$)|'(?:[^'\\\n]|\\.)*('|$)/g;
  for (const m of text.matchAll(pattern)) {
    const open = m.index + m[0].length === text.length;
    const comment = /^(--|#|\/\*)/.test(m[0]);
    if (open && comment && !/(\n|\*\/)$/.test(m[0])) return { in: 'comment', start: m.index };
    if (open && !comment && !m[0].startsWith('<') && !(m[0].startsWith('"') && language === 'sql') && !m.slice(1).some((end) => end)) return { in: 'string', start: m.index };
  }
  return { in: 'code', start: text.length };
}

const plain = (name: string) => name.replaceAll('"', '').toLowerCase();
const indexes = new WeakMap<Vocabulary, Map<string, NamedTable>>();
/** Every way to write a table; the shortest unique name wins where one is shared. */
function byName(v: Vocabulary) {
  let index = indexes.get(v);
  if (!index) {
    index = new Map();
    for (const t of v.tables) {
      const parts = plain(t.sql).split('.');
      for (let i = 0; i < parts.length; i++) { const name = parts.slice(i).join('.'); if (!index.has(name)) index.set(name, t); }
    }
    for (const t of v.tables) index.set(plain(t.short), t).set(plain(t.sql), t);
    indexes.set(v, index);
  }
  return index;
}

const NOT_ALIAS = /^(on|where|join|left|right|inner|full|cross|natural|group|order|having|limit|union|using|as|select|from)$/i;
/** The tables a query reads, with the name their columns go by. */
function tablesIn(text: string, v: Vocabulary) {
  const names = byName(v), out: { table: NamedTable; as: string }[] = [];
  for (const [, name, alias] of text.matchAll(/(?:\bfrom|\bjoin|,)\s+((?:"[^"]+"|\w+)(?:\.(?:"[^"]+"|\w+))*)(?:\s+(?:as\s+)?("[^"]+"|[a-z_]\w*))?/gi)) {
    const table = names.get(plain(name!));
    if (table) out.push({ table, as: alias && !NOT_ALIAS.test(alias) ? alias : ident(table.name) });
  }
  return out;
}
const about = (c: NamedColumn) => `${c.type.toLowerCase()}${c.values ? ' · has meanings' : ''}${c.to ? ` → ${c.to[0].replaceAll('"', '')}` : ''}`;
const columnsOf = (p: Place, t: NamedTable) => p.known.get(t.iri)?.columns ?? [];
/** Reads the columns of the tables a query names, in either language. */
async function read(text: string, v: Vocabulary) {
  const names = byName(v), prefixes = new Set([...text.matchAll(/([\p{L}\w-]+):/gu)].map((m) => m[1]!.toLowerCase()));
  const tables = new Set([
    ...tablesIn(text, v).map((t) => t.table), ...v.tables.filter((t) => prefixes.has(t.prefix.toLowerCase())),
    ...[...text.matchAll(/((?:"[^"]+"|\w+)(?:\.(?:"[^"]+"|\w+))*)\./g)].flatMap((m) => names.get(plain(m[1]!)) ?? []),
  ]);
  const found = await Promise.all([...tables].slice(0, 30).map((t) => loadColumns(t).catch(() => null)));
  return new Map(found.flatMap((f) => (f ? [[f.iri, f] as const] : [])));
}
const columnOf = (p: Place, used: ReturnType<typeof tablesIn>, name: string) => {
  const parts = plain(name).split('.'), column = parts.pop(), of = parts.pop();
  return used.filter((u) => !of || plain(u.as) === of || plain(u.table.name) === of).flatMap((u) => columnsOf(p, u.table)).find((c) => c.name.toLowerCase() === column);
};

/** What a path such as `customer_id.region_id` ends at: the column, and the table it leads to. */
async function behind(p: Place, used: ReturnType<typeof tablesIn>, path: string) {
  const parts = path.split('.');
  const table = parts.length > 1 ? used.find((u) => plain(u.as) === parts[0]) : undefined;
  if (table) parts.shift();
  let columns = table ? columnsOf(p, table.table) : used.flatMap((u) => columnsOf(p, u.table));
  for (;;) {
    const name = parts.shift(), column = columns.find((c) => c.name.toLowerCase() === name);
    if (!column) return null;
    const to = column.to && byName(p.v).get(plain(column.to[0]));
    const next = to ? await loadColumns(to).then((c) => c.columns, () => []) : [];
    if (!parts.length) return { column, columns: next, values: column.values ?? next.find((c) => c.name === column.to?.[1])?.values };
    columns = next;
  }
}

async function values(iri: string, typed: string, labels: boolean, from: number, quote: string, escape: (value: string) => string): Promise<Found> {
  const found = await get<string[]>(url('/api/query/values', { column: iri, q: typed, labels: String(labels) })).catch(() => []);
  return found.length ? { from, filter: false, options: found.map((value) => ({
    label: value,
    // The value ends its text: the closing quote is there already or is written as well.
    apply: (view, _, start, end) => { const closed = view.state.sliceDoc(end, end + 1) === quote, insert = escape(value) + quote; view.dispatch({ changes: { from: start, to: closed ? end + 1 : end, insert }, selection: { anchor: start + insert.length }, userEvent: 'input.complete' }); },
  })) } : null;
}

async function sql(p: Place): Promise<Found> {
  const before = p.text.slice(0, p.cursor), end = ending(before, 'sql');
  if (end.in === 'comment') return null;
  const used = tablesIn(p.text, p.v);
  if (end.in === 'string') {
    const start = end.start + 1, lead = before.slice(0, end.start);
    if (/SPARQL_TABLE\s*\(\s*$/i.test(lead)) {
      const inner = p.text.slice(start).match(/^(?:[^']|'')*/)![0];
      return complete({ ...p, language: 'sparql', text: inner, cursor: p.cursor - start, at: p.at + start });
    }
    const m = lead.match(/(LABEL\s*\(\s*)?((?:"[^"]+"|\w+)(?:\.(?:"[^"]+"|\w+))*)\s*\)?\s*(?:=|<>|!=|\bIN\s*\((?:\s*'(?:[^']|'')*'\s*,)*)\s*$/i);
    const labelled = m?.[2]!.match(/^(.+)\.label$/i)?.[1], path = labelled && await behind(p, used, plain(labelled));
    if (path && path.values) return values(path.values, before.slice(start), true, p.at + start, "'", (x) => x.replaceAll("'", "''"));
    const column = m && columnOf(p, used, m[2]!);
    return column?.values ? values(column.values, before.slice(start), !!m![1], p.at + start, "'", (x) => x.replaceAll("'", "''")) : null;
  }
  const word = before.match(/(?:"[^"]*"?|[\w$]+|\.)*$/)![0];
  if (/^[\d$]/.test(word)) return null;
  const dot = word.lastIndexOf('.');
  if (dot >= 0) {
    const base = plain(word.slice(0, dot)), from = p.at + p.cursor - word.length + dot + 1;
    const named = used.find((u) => plain(u.as) === base)?.table, path = named ? null : await behind(p, used, base);
    if (path && (path.columns.length || path.values)) return { from, validFor: /^"?\w*$/, options: [
      ...path.columns.map((c) => ({ label: c.name, apply: ident(c.name), detail: about(c) })),
      ...(path.values ? [{ label: 'label', detail: 'what a value means', boost: 5 }, { label: 'entity', detail: 'the IRI a value denotes' }] : []),
    ] };
    const table = named ?? byName(p.v).get(base);
    if (table) return { from, options: columnsOf(p, table).map((c) => ({ label: c.name, apply: ident(c.name), detail: about(c) })), validFor: /^"?\w*$/ };
    const inside = p.v.tables.filter((t) => plain(t.sql).startsWith(`${base}.`));
    return inside.length ? { from, options: inside.map((t) => { const rest = t.sql.slice(word.slice(0, dot).length + 1); return { label: rest.replaceAll('"', ''), apply: rest, detail: t.view ? 'view' : 'table' }; }), validFor: /^[\w."]*$/ } : null;
  }
  const lead = before.slice(0, before.length - word.length), from = p.at + p.cursor - word.length;
  const relation = lead.match(/\b(from|join)\s+$/i)?.[1]?.toLowerCase() ?? (/\bfrom\s+[^()]*,\s*$/i.test(lead) && !/\b(where|group|order|select)\b[^]*$/i.test(lead.slice(lead.toLowerCase().lastIndexOf('from'))) ? 'from' : undefined);
  if (relation) {
    const tables = p.v.tables.map((t): Completion => ({ label: t.short.replaceAll('"', ''), apply: t.short, detail: t.view ? 'view' : t.place }));
    // How tables belong together is known, so a join can be written as a whole.
    const joins = relation !== 'join' ? [] : used.flatMap(({ table, as }) => [
      ...columnsOf(p, table).flatMap((c) => (c.to ? [[c.to[0], c.to[1], c.name]] : [])),
      ...(p.known.get(table.iri)?.used_by ?? []),
    ].map(([other, theirs, ours]): Completion => { const o = byName(p.v).get(plain(other!)); const text = `${other} ON ${ident(o?.name ?? other!)}.${ident(theirs!)} = ${as}.${ident(ours!)}`; return { label: text.replaceAll('"', ''), apply: text, detail: 'related', boost: 50 }; }));
    return { from, options: [...joins, ...tables], validFor: /^"?\w*$/ };
  }
  if (!word && !p.explicit) return null;
  const several = used.length > 1;
  const columns = used.flatMap(({ table, as }) => columnsOf(p, table).map((c): Completion => {
    const name = several ? `${as}.${ident(c.name)}` : ident(c.name);
    return { label: c.name, apply: c.measure ? `MEASURE(${name})` : name, detail: several ? `${as} · ${about(c)}` : about(c), boost: 10 };
  }));
  const metrics = p.v.metrics.map((m): Completion => ({ label: `METRIC(${m.name})`, detail: m.title }));
  return { from, options: [...columns, ...metrics, ...SQL_CALLS, ...SQL_WORDS], validFor: /^\w*$/ };
}

function sparql(p: Place): Found | Promise<Found> {
  const before = p.text.slice(0, p.cursor), end = ending(before, 'sparql');
  if (end.in === 'comment') return null;
  const table = (prefix: string) => p.v.tables.find((t) => t.prefix.toLowerCase() === prefix.toLowerCase());
  if (end.in === 'string') {
    const start = end.start + 1, lead = before.slice(0, end.start);
    if (/SQL_TABLE\s*\(\s*$/i.test(lead)) {
      const inner = p.text.slice(start).match(/^(?:[^"\\]|\\.)*/)![0];
      return complete({ ...p, language: 'sql', text: inner, cursor: p.cursor - start, at: p.at + start });
    }
    const m = lead.match(/([\w-]+):([\w%.-]+)\s+$/), t = m && table(m[1]!);
    const column = t && columnsOf(p, t).find((c) => property(t, c).toLowerCase() === `${m![1]}:${m![2]}`.toLowerCase());
    return column?.values ? values(column.values, before.slice(start), false, p.at + start, before[end.start]!, (x) => x.replace(/["\\]/g, '\\$&')) : null;
  }
  const word = before.match(/(?:[?$]\w*|[\p{L}\w-]*:[\p{L}\w%.-]*|[\p{L}\w-]+)?$/u)![0], from = p.at + p.cursor - word.length;
  if (/^[?$]/.test(word)) {
    const names = new Set([...p.text.matchAll(/[?$](\w+)/g)].filter((m) => m.index !== p.cursor - word.length).map((m) => word[0] + m[1]!));
    return names.size ? { from, options: [...names].map((label) => ({ label })), validFor: /^[?$]\w*$/ } : null;
  }
  const lead = before.slice(0, before.length - word.length), type = /\ba\s+$/.test(lead);
  if (!word && !p.explicit && !type) return null;
  const terms = (type ? p.v.terms.classes : p.v.terms.properties).map((t, i): Completion => ({ label: termName(t.term), apply: t.term, detail: `used ${t.uses.toLocaleString('en-GB')}×`, boost: Math.max(0, 9 - i) }));
  const colon = word.indexOf(':');
  const t = colon >= 0 && table(word.slice(0, colon));
  if (t) {
    const columns = columnsOf(p, t).flatMap((c): Completion[] => {
      const name = property(t, c), to = c.to && byName(p.v).get(plain(c.to[0]));
      return [{ label: name, detail: about(c), boost: 5 }, ...(c.values ? [{ label: `${name}/skos:prefLabel`, detail: 'what it means' }] : []), ...(to ? [{ label: `${name}/${to.prefix}:`, detail: `row of ${to.name}` }] : [])];
    });
    return { from, options: columns, validFor: /^[\p{L}\w%.:/-]*$/u };
  }
  if (colon >= 0) return { from, options: terms, validFor: /^[\p{L}\w%.:-]*$/u };
  const tables = p.v.tables.filter((x) => !x.measured).map((x): Completion => ({ label: `${x.prefix}:`, detail: x.view ? 'view' : x.place, boost: 8 }));
  return { from, options: [...tables, ...terms, ...(type ? [] : SPARQL_WORDS)], validFor: /^[\p{L}\w-]*$/u };
}

const complete = (p: Place) => (p.language === 'sql' ? sql(p) : sparql(p));
export const completions = (language: Language, v: Vocabulary) => async (c: CompletionContext) => {
  const text = c.state.doc.toString();
  return complete({ language, text, cursor: c.pos, at: 0, explicit: c.explicit, v, known: await read(text, v) });
};
