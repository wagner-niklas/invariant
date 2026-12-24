// What a query can name, and the text that names it in SQL and SPARQL.
import { useQuery } from '@tanstack/react-query';
import { query, queryClient, url } from '@/lib/api';
import type { Language } from '@/lib/query-store';
import { ident } from '@/lib/relations';
import type { NamedColumn, NamedColumns, NamedTable, Vocabulary } from '@/lib/types';

export const useVocabulary = () => useQuery(query<Vocabulary>('/api/query/names')).data;
// There can be thousands of tables, so columns are read for one table at a time.
const columnsQuery = (t: NamedTable) => query<NamedColumns>(url('/api/query/columns', { table: t.iri }));
export const useColumns = (t: NamedTable, enabled: boolean) => useQuery({ ...columnsQuery(t), enabled }).data?.columns;
export const loadColumns = (t: NamedTable) => queryClient.fetchQuery({ ...columnsQuery(t), staleTime: 60_000 });

/** A name after a prefix; what SPARQL does not allow there is percent-encoded. */
const local = (name: string) => encodeURIComponent(name).replace(/[!'()*~]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`);
export const property = (t: NamedTable, c: NamedColumn) => `${t.prefix}:${local(c.name)}`;
/** A term as people read it: full IRIs are shown by their last part. */
export const termName = (term: string) => (term.startsWith('<') ? decodeURIComponent(term.slice(1, -1).split(/[/#]/).filter(Boolean).at(-1) ?? term) : term);
const variable = (name: string) => `?${name.replace(/[^\p{L}\p{N}_]/gu, '_')}`;

/** A query that shows the rows of a table. */
export function rowsOf(language: Language, t: NamedTable, all: NamedColumn[]) {
  if (language === 'sql') {
    const columns = all.map((c) => (c.measure ? `MEASURE(${ident(c.name)}) AS ${ident(c.name)}` : ident(c.name)));
    return `SELECT ${columns.length ? columns.join(', ') : '*'}\nFROM ${t.short}${t.measured ? '\nGROUP BY ALL' : ''}\nLIMIT 100`;
  }
  const some = all.slice(0, 12);
  return `SELECT ${some.map((c) => variable(c.name)).join(' ') || '*'} WHERE {\n  ?row a ${t.prefix}:\n${some.map((c) => `  OPTIONAL { ?row ${property(t, c)} ${variable(c.name)} }\n`).join('')}}\nLIMIT 100`;
}
export const thingsOf = (term: string) => `SELECT ?thing ?name WHERE {\n  ?thing a ${term}\n  OPTIONAL { ?thing skos:prefLabel|rdfs:label ?name }\n}\nLIMIT 100`;
export const valuesOf = (term: string) => `SELECT ?thing ?value WHERE {\n  ?thing ${term} ?value\n}\nLIMIT 100`;

const NOT_A_VALUE = /^(select|distinct|by|and|or|not|in|as|case|when|then|else|asc|desc)$/i;
/** How a chosen name joins the text before the cursor: choosing one column after the other makes a list. */
export function insertion(language: Language, before: string, name: string, column: boolean): { drop: number; text: string } {
  const lead = before.trimEnd();
  const clause = [...lead.matchAll(/\b(select|from|where|group\s+by|order\s+by|on|having|limit)\b/gi)].at(-1)?.[1] ?? '';
  const last = lead.match(/([\w"]+|\S)$/)?.[1] ?? '';
  // Reading a meaning in the list of columns keeps the name of the column.
  const of = language === 'sql' && /^select$/i.test(clause) ? name.match(/^MEASURE\((.+)\)$|^(.+)\.label$/)?.slice(1).find(Boolean) : undefined;
  if (of) name = `${name} AS ${of}`;
  if (column && language === 'sql' && /^(select|group|order)/i.test(clause) && /[\w")*]$/.test(last) && !NOT_A_VALUE.test(last)) return { drop: before.length - lead.length, text: `, ${name}` };
  return { drop: 0, text: `${before && !/[\s(.]$/.test(before) ? ' ' : ''}${name}` };
}
