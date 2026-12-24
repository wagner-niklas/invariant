// Tables and views as something to choose from and to write SQL about.
import { get, url, useApis } from '@/lib/api';
import type { Catalog, Domain, DomainTable, Sources, TableRef } from '@/lib/types';

export const keyOf = (ref: TableRef) => JSON.stringify([ref.source, ref.catalog, ref.schema, ref.table]);

const RESERVED = new Set('all and any as asc between by case cast check column constraint create cross current_date current_time current_timestamp current_user default desc distinct do drop else end except exists false fetch filter for foreign from full grant group having in inner insert intersect interval into is join leading left like limit natural not null offset on or order outer over partition primary references right select set some table then to trailing true union unique update user using values when where window with year month day hour minute second'.split(' '));
/** A name as SQL reads it: quoted only where it has to be. */
export const ident = (name: string) => (/^[a-z_][a-z0-9_]*$/.test(name) && !RESERVED.has(name) ? name : `"${name.replaceAll('"', '""')}"`);
export const tableSql = (ref: TableRef) => [ref.source, ref.schema, ref.table].filter((x) => x != null).map((x) => ident(x!)).join('.');
/** A name for SQL made from a title. */
export const nameFrom = (title: string) => title.normalize('NFKD').toLowerCase().replace(/[\u0300-\u036f]/g, '').replace(/[^a-z0-9]+/g, '_').replace(/^[^a-z]+|_+$/g, '').slice(0, 63);

/** A title made from a name in SQL. */
export const titleFrom = (name: string) => { const words = name.replaceAll('_', ' ').trim(); return words.charAt(0).toUpperCase() + words.slice(1); };

export const isNumeric = (type: string) => /^(u?(big|small|tiny|medium)?int(eger)?\d*\b|numeric|decimal|double|real|float|long|short|byte|money)/i.test(type);

const KIND: Record<string, string> = { VIEW: 'View', MATERIALIZED_VIEW: 'Materialized view', METRIC_VIEW: 'Metric view', STREAMING_TABLE: 'Streaming table', FOREIGN: 'Foreign table', FOREIGN_TABLE: 'Foreign table', RDF_CLASS: 'Class' };
/** What a relation is called when it is more than a plain table. */
export const kindLabel = (kind: string): string | undefined => KIND[kind.toUpperCase().replaceAll(' ', '_')];
export const isMetricView = (kind: string) => kind === 'METRIC_VIEW';

interface RelationColumn { name: string; type: string; measure: boolean }
export interface Relation { iri: string; label: string; sql: string; hint: string; domain: string; metricView: boolean }

/** Every selected table and published view. Their columns are read when one is chosen. */
export function useRelations(): Relation[] {
  return relationsOf(...useApis<[Catalog, Sources]>('/api/data', '/api/sources'));
}

function relationsOf(catalog: Catalog, { metadata }: Sources): Relation[] {
  const found = new Map(Object.values(metadata).flatMap((m) => m.tables).map((t) => [keyOf(t.table_ref), t]));
  return [
    ...catalog.assets.flatMap((a): Relation[] => {
      const meta = a.selected && a.table_ref && found.get(keyOf(a.table_ref));
      return meta ? [{ iri: a.id, label: a.name, sql: tableSql(a.table_ref!), hint: kindLabel(meta.kind) ?? 'Table', domain: meta.domain || 'shared', metricView: isMetricView(meta.kind) }] : [];
    }),
    ...catalog.views.map((v): Relation => ({ iri: v.iri, label: `views.${v.name}`, sql: `views.${ident(v.name)}`, hint: 'View in Invariant', domain: v.domain, metricView: false })),
  ];
}

/** The usable columns of one relation; none while nothing is chosen. */
export const relationColumns = (iri: string | undefined) => ({
  queryKey: ['relation-columns', iri ?? ''] as const,
  queryFn: async (): Promise<RelationColumn[]> => {
    if (!iri) return [];
    const [{ metadata }, { views }] = await Promise.all([get<Sources>(url('/api/sources', { table: iri })), get<Catalog>('/api/data')]);
    return Object.values(metadata).flatMap((m) => m.tables).flatMap((t) => t.columns).filter((c) => c.selected).map(({ name, type, measure }) => ({ name, type, measure }))
      .concat(views.find((v) => v.iri === iri)?.columns.map((c) => ({ name: c.name, type: c.data_type, measure: false })) ?? []);
  },
  meta: { live: true },
});

/** Reads a relation: its columns, and for a metric view its measures per group. */
export function readSql(r: Relation, columns: RelationColumn[]) {
  const groups = columns.filter((c) => !c.measure).map((c) => ident(c.name)), measures = columns.filter((c) => c.measure).map((c) => `MEASURE(${ident(c.name)}) AS ${ident(c.name)}`);
  const sql = `SELECT\n  ${[...groups, ...measures].join(',\n  ')}\nFROM ${r.sql}`;
  return measures.length && groups.length ? `${sql}\nGROUP BY ${groups.join(', ')}` : sql;
}

/** The domain that looks after something; a column is where its table is. */
export function domainOf(iri: string, { domains, tables }: { domains: Domain[]; tables: DomainTable[] }) {
  const parent = iri.slice(0, iri.lastIndexOf('/'));
  const own = (x: string) => tables.find((t) => t.iri === x)?.domain ?? domains.find((d) => [...d.pages, ...d.views, ...d.documents, ...(d.semantic_resources ?? [])].some((m) => m.iri === x && !m.home))?.slug;
  return own(iri) ?? own(parent);
}
