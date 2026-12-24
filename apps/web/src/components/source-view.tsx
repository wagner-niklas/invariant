// One source: which of its tables are used, and which columns of each.
import { linkFor } from '@/lib/iri';
import { Link, useBlocker, useNavigate } from '@tanstack/react-router';
import { stringifySearch } from '@/lib/search';
import { Skeleton } from '@/components/ui/skeleton';
import { useQuery } from '@tanstack/react-query';
import { ArrowRight, ChevronRight, FileQuestion, KeyRound, Pencil, RefreshCw, Table2, Trash2, Upload } from 'lucide-react';
import { useMemo, useState, type ReactNode } from 'react';
import { toast } from 'sonner';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { confirm } from '@/components/confirm';
import { fileSize } from '@/components/file-drop';
import { CsvActions, CsvUpload, filesPath, type CsvFiles } from '@/components/csv';
import { CheckLabel, SidePanel } from '@/components/form';
import { DataTable } from '@/components/data-table';
import { Details, EmptyState, Facts, Notice, Page, PageHeader, Panel } from '@/components/page';
import { KINDS, SourceForm } from '@/components/source-form';
import { overLimit, SourceState } from '@/components/tags';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { del, post, put, query, url, useApis } from '@/lib/api';
import { count, fmtNum, fmtTime } from '@/lib/format';
import { ident, isMetricView, keyOf, kindLabel } from '@/lib/relations';
import type { Catalog, Extract, ExtractReply, Metric, Source, Sources, TableMeta, TableRef } from '@/lib/types';

/** The selected tables, each with the columns left out. */
type Selection = Map<string, { ref: TableRef; out: Set<string> }>;
const same = (a: Selection, b: Selection) => a.size === b.size && [...a].every(([key, { out }]) => { const other = b.get(key)?.out; return other?.size === out.size && [...out].every((c) => other.has(c)); });
const SHOW = [{ value: '', label: 'All tables' }, { value: 'selected', label: 'Selected' }, { value: 'available', label: 'Not selected' }];

/** Warehouses that switch themselves off when nobody uses them. */
const SLEEPERS = ['databricks', 'snowflake'];

export function SourceView({ id }: { id: string }) {
  const { can, base } = useSession();
  const navigate = useNavigate();
  const [catalog, { metadata }] = useApis<[Catalog, Sources]>('/api/data', url('/api/sources', { source: id }));
  // What is extracted is only shown here; it is chosen under Extraction.
  const { data: extraction, isPending: counting } = useQuery(query<ExtractReply>(url('/api/extraction', { source: id, show: 'on', limit: '100000' })));
  const extracted = extraction?.columns ?? [], suggested = extraction?.counts.suggested ?? 0;
  const metrics = useQuery(query<{ metrics: Metric[] }>('/api/metrics')).data?.metrics;
  const s = catalog.sources.find((x) => x.config.id === id);
  const tables = metadata[id]?.tables ?? [];
  const csv = s?.config.kind === 'csv';
  const stored = useQuery({ ...query<CsvFiles>(filesPath(id)), enabled: csv }).data;
  const files = stored?.files;
  const [editing, setEditing] = useState(false);
  const [uploading, setUploading] = useState(false);
  const [open, setOpen] = useState<Set<string>>(new Set());
  const [draft, setDraft] = useState<Selection | null>(null);

  const saved = useMemo<Selection>(() => {
    const out = new Map<string, Set<string>>();
    for (const c of s?.config.excluded_columns ?? []) out.set(keyOf(c.table), (out.get(keyOf(c.table)) ?? new Set()).add(c.column));
    const refs = s?.config.selected_tables ?? tables.map((t) => t.table_ref);
    return new Map(refs.map((ref) => [keyOf(ref), { ref, out: out.get(keyOf(ref)) ?? new Set() }]));
  }, [s, tables]);
  const chosen = draft ?? saved;
  useWarnBeforeLeaving(!!draft);
  const isOn = (t: TableMeta) => chosen.has(keyOf(t.table_ref));
  const iris = new Map(catalog.assets.filter((a) => a.table_ref && a.source === id).map((a) => [keyOf(a.table_ref!), a.id]));
  const byTable = Map.groupBy(extracted, (e) => e.table_iri);
  const extractedOf = (t: TableMeta) => byTable.get(iris.get(keyOf(t.table_ref)) ?? '') ?? [];
  const usedOf = (t: TableMeta) => { const row = chosen.get(keyOf(t.table_ref)); return row ? t.columns.filter((c) => !row.out.has(c.name)).length : 0; };
  const toggle = (t: TableMeta) => setOpen((now) => { const next = new Set(now), key = keyOf(t.table_ref); if (!next.delete(key)) next.add(key); return next; });
  const matches = (t: TableMeta, show: string) => (show === 'selected') === isOn(t);
  if (!s) return <Page><EmptyState icon={FileQuestion} title="This source does not exist" action={<Button title="Back to all sources" asChild variant="outline"><Link to="/sources">Go to sources</Link></Button>} /></Page>;

  const change = (edit: (next: Selection) => void) => { const next = new Map(chosen); edit(next); setDraft(same(next, saved) ? null : next); };
  /** Turning on a table brings all of its columns; one that is on already keeps its choice. */
  const setTables = (targets: TableMeta[], on: boolean) => change((next) => {
    for (const t of targets) { const key = keyOf(t.table_ref); if (!on) next.delete(key); else if (!next.has(key)) next.set(key, { ref: t.table_ref, out: new Set() }); }
  });
  /** Turning on a column of an unused table uses the table for that column; without columns a table is not used. */
  const setColumns = (t: TableMeta, columns: string[], on: boolean) => change((next) => {
    const key = keyOf(t.table_ref);
    const out = new Set(next.get(key)?.out ?? t.columns.map((c) => c.name));
    for (const c of columns) if (on) out.delete(c); else out.add(c);
    if (t.columns.every((c) => out.has(c.name))) next.delete(key); else next.set(key, { ref: t.table_ref, out });
  });

  const known = new Set(tables.map((t) => keyOf(t.table_ref)));
  const missing = [...chosen.keys()].filter((key) => !known.has(key)).length;
  const history = catalog.history.filter((r) => r.source === id).slice(0, 10);
  const editable = can('admin');
  const name = s.config.title || id;

  const save = () => put<Source>(`/api/data/sources/${encodeURIComponent(id)}/selection`, {
    tables: [...chosen.values()].map((t) => t.ref),
    excluded_columns: [...chosen.values()].flatMap((t) => [...t.out].map((column) => ({ table: t.ref, column }))),
  });
  // An extracted column gives nothing any more when it is left out.
  const lost = draft ? extracted.filter((c) => {
    const table = tables.find((t) => iris.get(keyOf(t.table_ref)) === c.table_iri);
    const row = table && chosen.get(keyOf(table.table_ref));
    return table && (!row || row.out.has(c.column));
  }) : [];
  // Metrics and views stop working without what they read. Only what this change takes away counts.
  const removed = draft ? tables.flatMap((t) => {
    const key = keyOf(t.table_ref), before = saved.get(key), now = chosen.get(key), iri = iris.get(key);
    if (!before || !iri) return [];
    return [{ iri, whole: !now, columns: t.columns.map((c) => c.name).filter((c) => !before.out.has(c) && (!now || now.out.has(c))) }];
  }).filter((r) => r.whole || r.columns.length) : [];
  const mentions = (sql: string, column: string) => ident(column) === column ? new RegExp(`(^|[^\\w"])"?${column}"?(?![\\w"])`, 'i').test(sql) : sql.includes(ident(column));
  const broken = [...new Set(removed.flatMap((r) => [
    ...(metrics ?? []).filter((m) => (r.whole ? m.metric.base.iri === r.iri : m.metric.base.iri === r.iri && r.columns.some((c) => m.metric.columns.some((x) => x.iri === `${r.iri}/${encodeURIComponent(c)}`) || mentions(m.metric.sql, c)))).map((m) => `the metric ${m.title}`),
    ...catalog.views.filter((v) => v.based_on.includes(r.iri) && (r.whole || r.columns.some((c) => mentions(v.sql, c)))).map((v) => `the view ${v.title}`),
  ]))];
  const some = (names: string[]) => `${names.slice(0, 5).join(', ')}${names.length > 5 ? ` and ${names.length - 5} more` : ''}`;
  const warning = [
    broken.length ? `This stops ${some(broken)} from working.` : '',
    lost.length ? `${some(lost.map((c) => c.column))}: the collected values and what they give are removed. The dictionaries stay. After selecting a column again it has to be extracted again.` : '',
  ].filter(Boolean).join(' ');
  const waiting = s.connecting && !s.connected;
  function onSaved(r: Source) {
    setDraft(null);
    if (!r.connected) toast.error(`Selection saved, but reconnecting failed: ${r.error ?? 'Unknown error'}`);
    else if (r.graph_error) toast.error(`Selection saved, but the graph was not updated: ${r.graph_error}`);
    else toast.success('Selection saved. The graph shows it now.');
  }

  return (
    <Page>
      <PageHeader back={{ link: { to: '/sources' }, label: 'Sources' }} title={name} description={<>{KINDS[s.config.kind]?.title ?? s.config.kind} · <span className="font-mono text-xs">{id}</span> in SQL</>}
        meta={<SourceState source={s} />}
        actions={<>
          {csv && editable && <Button title="Adds files to this source, or newer versions of them" onClick={() => setUploading(true)}><Upload />Upload files</Button>}
          {can('review') && !(csv && s.connected) && <ActionButton title="Connects again and reads which tables there are now" icon={<RefreshCw />} disabled={s.connecting} action={() => post<Source>(`/api/sources/${encodeURIComponent(id)}/connect`)} onDone={(r) => (r.connected ? toast.success('Connected') : toast.error(`Still not connected: ${r.error ?? ''}`))}>Reconnect</ActionButton>}
          {can('admin') && <Button title="Change its name, address or credentials" variant="outline" onClick={() => setEditing(true)}><Pencil />Edit</Button>}
          {can('admin') && <ActionButton size="icon" variant="ghost" icon={<Trash2 />} aria-label={`Remove ${name}`} title="Remove" success="Source removed" action={() => del(`/api/sources/${encodeURIComponent(id)}`)} onDone={() => navigate({ to: '/sources' })}
            ask={{ title: 'Remove source?', description: csv ? `The uploaded files of "${name}" are deleted with all their versions and cannot be restored. Published graph data stays until you retract it.` : `The stored credentials for "${id}" will be deleted. Published graph data stays until you retract it.`, confirmLabel: 'Remove source', destructive: true }} />}
        </>} />
      {waiting ? <Notice title="Connecting">{SLEEPERS.includes(s.config.kind) ? 'Waiting for an answer. A warehouse that was asleep can take a few minutes to start.' : 'Waiting for an answer from the source.'} This page updates by itself.</Notice>
        : s.error && <Notice tone="error">{s.error}</Notice>}
      {overLimit(s) && <Notice tone="warning" title="Daily limit reached">Invariant asks this source nothing more until midnight UTC. An administrator can change the limit under Edit. It protects you from high costs.</Notice>}
      {stored && <p className="text-muted-foreground text-sm">All uploaded files with their versions take {fileSize(stored.used.bytes)}{stored.used.limit ? ` of ${fileSize(stored.used.limit)}` : ''}. They are kept {stored.place === 'this server' ? 'on this server' : `in ${stored.place}`}.</p>}
      {s.graph_error && <Notice tone="error" title="The graph does not show the selected tables">{s.graph_error}</Notice>}

      <DataTable title="Tables" description={`${fmtNum(chosen.size - missing)} of ${count(tables.length, 'table')} selected`} rows={tables} rowId={(t) => keyOf(t.table_ref)} pageSize={50} searchLabel="Find a table or column"
        search={(t) => [t.name, t.comment ?? '', ...t.columns.map((c) => c.name)].join(' ')} filters={[{ id: 'show', label: 'Show', options: SHOW, match: matches }]}
        empty={tables.length ? 'No table matches.' : csv && s.connected ? 'No files yet. Upload a CSV, Excel or Parquet file to add a table.' : s.connected ? 'This source has no tables.' : waiting ? 'The tables appear as soon as the source answers.' : 'Connect the source to see its tables.'}
        footer={missing > 0 && `${count(missing, 'selected table')} no longer available. The selection is kept.`}
        actions={draft ? <>
          <Badge title="You changed the selection. It counts once you save it." variant="warning">Not saved</Badge>
          <Button title="Back to the selection that is saved" size="sm" variant="ghost" onClick={() => setDraft(null)}>Discard</Button>
          <ActionButton title="Uses exactly these tables and columns from now on" size="sm" variant="default" action={save} onDone={onSaved}
            ask={warning ? { title: broken.length ? `${count(broken.length, 'definition')} would stop working` : `Leave out ${count(lost.length, 'column')} that ${lost.length === 1 ? 'is' : 'are'} extracted?`, description: warning, confirmLabel: 'Save anyway', destructive: true } : undefined}>Save selection</ActionButton>
        </> : can('review') && (
          <ActionButton size="sm" disabled={!s.connected || !saved.size} title={s.today ? 'Read the catalog again and propose concepts for review. No values are read, as that costs money there: choose under Extraction what they give.' : 'Read the selected tables again and propose concepts, value dictionaries and mappings for review'} success={(r) => `${count(r.tables, 'table')} processed`} action={() => post<{ tables: number }>(`/api/sources/${encodeURIComponent(id)}/discover`)}>Process selected</ActionButton>
        )}
        toolbar={suggested > 0 && <Button title="Opens the columns that could be read, to choose from" asChild size="sm" variant="outline" className="ml-auto"><Link to="/extraction" search={{ source: id, show: 'suggested' }}>{count(suggested, 'column')} to extract<ArrowRight /></Link></Button>}
        columns={[
          { id: 'use', title: '', className: 'w-10', header: (found) => { const on = found.filter(isOn).length, label = `Select all ${count(found.length, 'table')}`; return <Checkbox aria-label={label} title={label} disabled={!editable || !found.length} checked={on === 0 ? false : on === found.length ? true : 'indeterminate'} onCheckedChange={(v) => setTables(found, v === true)} />; },
            cell: (t) => <Checkbox title={`Use ${t.name}, or leave it out`} aria-label={`Use ${t.name}`} disabled={!editable} checked={!isOn(t) ? false : usedOf(t) === t.columns.length ? true : 'indeterminate'} onCheckedChange={() => setTables([t], !isOn(t))} /> },
          { id: 'table', title: 'Table', className: 'md:min-w-56', value: (t) => t.name, cell: (t) => { const file = files?.[t.table_ref.table], expanded = open.has(keyOf(t.table_ref)); return <>
            <Button title="Show or hide its columns" type="button" variant="ghost" size="sm" aria-expanded={expanded} onClick={() => toggle(t)} className="-my-1 -ml-2 h-auto min-h-7 justify-start text-left whitespace-normal wrap-anywhere"><ChevronRight className={`text-muted-foreground transition-transform ${expanded ? 'rotate-90' : ''}`} />{t.name}{kindLabel(t.kind) && <Badge variant={isMetricView(t.kind) ? 'accent' : 'secondary'} className="shrink-0">{kindLabel(t.kind)}</Badge>}</Button>
            {file && <div className="text-muted-foreground pl-5.5 text-xs wrap-anywhere">{file.name}, {fmtTime(file.uploaded_at)}</div>}
            {editable && file && <div className="pt-1.5 pl-5.5 md:hidden"><CsvActions source={id} table={t.table_ref.table} file={file} /></div>}
            {t.comment && <div className="text-muted-foreground max-w-prose pl-5.5 text-xs">{t.comment}</div>}
          </>; } },
          { id: 'rows', title: 'Rows', align: 'right', className: 'max-md:hidden', value: (t) => t.rows, cell: (t) => fmtNum(t.rows) },
          { id: 'columns', title: 'Columns', align: 'right', className: 'max-md:hidden', value: (t) => t.columns.length, cell: (t) => (isOn(t) && usedOf(t) < t.columns.length ? `${fmtNum(usedOf(t))} of ${fmtNum(t.columns.length)}` : fmtNum(t.columns.length)) },
          { id: 'gives', title: 'Extracted', value: (t) => extractedOf(t).length, cell: (t) => { if (counting) return <Skeleton className="h-4 w-20" />; const n = extractedOf(t).length, iri = iris.get(keyOf(t.table_ref)); return n && iri ? <Link className="link tabular-nums" to="/extraction" search={{ table: iri }}>{count(n, 'column')}</Link> : <span className="text-muted-foreground">—</span>; } },
          ...(csv && editable ? [{ id: 'file', title: '', className: 'max-md:hidden', cell: (t: TableMeta) => { const file = files?.[t.table_ref.table]; return file && <CsvActions source={id} table={t.table_ref.table} file={file} />; } }] : []),
        ]}
        detail={(t) => {
          const key = keyOf(t.table_ref), row = chosen.get(key), iri = iris.get(key);
          return open.has(key) && <div className="md:pl-10"><Columns table={t} out={row?.out ?? null} disabled={!editable} onChange={(columns, value) => setColumns(t, columns, value)}
            extracted={extractedOf(t)}
            link={iri && <Button title="Opens the page of this table" asChild size="sm" variant="ghost"><Link {...linkFor(iri, base)}><Table2 />Open table</Link></Button>} /></div>;
        }} />

      <Connection source={s} />
      {history.length > 0 && (
        <Details label="Connection history">
          <DataTable rows={history} rowId={(r) => r.at} sort={{ id: 'when', desc: true }} columns={[
            { id: 'when', title: 'When', className: 'text-muted-foreground w-40', value: (r) => r.at, cell: (r) => fmtTime(r.at) },
            { id: 'result', title: 'Result', value: (r) => (r.connected ? 1 : 0), cell: (r) => (r.connected ? `Connected, ${count(r.tables, 'table')}` : `Failed: ${r.error ?? 'Unknown error'}`) },
          ]} />
        </Details>
      )}
      <SidePanel open={uploading} onOpenChange={setUploading} title="Upload files"><CsvUpload source={id} onDone={() => setUploading(false)} /></SidePanel>
      <SidePanel open={editing} onOpenChange={setEditing} title={`Edit ${name}`}><SourceForm source={s} onDone={() => setEditing(false)} /></SidePanel>
    </Page>
  );
}

/** The columns of a table: which are used, and what they give. `out` is null while the table is not used. */
function Columns({ table: t, extracted, out, disabled, onChange, link }: { table: TableMeta; extracted: Extract[]; out: Set<string> | null; disabled: boolean; onChange: (columns: string[], on: boolean) => void; link: ReactNode }) {
  const names = t.columns.map((c) => c.name);
  const used = out ? names.filter((c) => !out.has(c)).length : 0;
  const gives = new Map(extracted.map((e) => [e.column, e.of?.title]));
  return (
    <DataTable rows={t.columns} rowId={(c) => c.name} searchLabel="Filter columns" search={(c) => `${c.name} ${c.comment ?? ''}`} title={<CheckLabel title="Use all columns, or none" disabled={disabled} checked={used === 0 ? false : used === names.length ? true : 'indeterminate'} onCheckedChange={(v) => onChange(names, v)}>All columns</CheckLabel>} actions={link} columns={[
      { id: 'name', title: 'Column', value: (c) => c.name, cell: (c) => <CheckLabel title={`Use ${c.name}, or leave it out`} className="items-start" disabled={disabled} checked={!!out && !out.has(c.name)} onCheckedChange={(v) => onChange([c.name], v)}>
        <span className="min-w-0"><span className="font-mono text-xs wrap-anywhere">{c.name}</span>{t.primary_key?.includes(c.name) && <KeyRound aria-label="Primary key" className="text-muted-foreground ml-1.5 inline size-3" />}{c.comment && <span className="text-muted-foreground block text-xs">{c.comment}</span>}</span>
      </CheckLabel> },
      { id: 'type', title: 'Type', className: 'text-muted-foreground text-xs', value: (c) => c.type, cell: (c) => <span className="flex flex-wrap items-center gap-1.5">{c.measure && <Badge title="Calculated by the source, not stored in rows" variant="secondary">Measure</Badge>}{c.measure ? c.type.replace(/ measure$/, '') : c.type}</span> },
      { id: 'gives', title: 'Gives', className: 'text-muted-foreground', value: (c) => gives.get(c.name), cell: (c) => gives.get(c.name) ?? '—' },
    ]} />
  );
}

function Connection({ source: s }: { source: Source }) {
  const c = s.config;
  const schemas = Object.entries(c.schema_domains ?? {});
  const facts: [string, ReactNode][] = [
    ['Last connected', fmtTime(s.discovered_at)],
    ...(s.today ? [['Used today', <span key="u" className="tabular-nums">{fmtNum(Math.round(s.today.minutes * 10) / 10)}{s.today.limit == null ? ' minutes' : ` of ${count(s.today.limit, 'minute')}`} query time, {count(s.today.queries, 'query', 'queries')}{s.today.limit == null && ', no daily limit'}</span>] as [string, ReactNode]] : []),
    ['Domain', <>{c.domain || '—'}{schemas.length > 0 && <span className="text-muted-foreground"> ({schemas.map(([a, b]) => `${a} → ${b}`).join(', ')})</span>}</>],
    ...Object.entries(c.settings).map(([key, value]): [string, ReactNode] => [KINDS[c.kind]?.settings.find(([k]) => k === key)?.[1].replace(/ \(.*/, '') ?? key, <span key={key} className="wrap-anywhere">{value}</span>]),
  ];
  if (s.secrets_set.length) facts.push(['Stored credentials', <span key="c" className="flex items-center gap-1.5"><KeyRound className="size-3.5" />{s.secrets_set.join(', ')}</span>]);
  return (
    <Panel title="Connection">
      <Facts items={facts} />
      {s.permissions && (
        <Notice tone={s.permissions.read_only_enforced ? 'success' : 'warning'} title={s.permissions.read_only_enforced ? 'Read-only enforced' : 'Read-only not verified'}>
          {s.permissions.mechanism}
          {s.permissions.warnings.length > 0 && <ul className="mt-1 ml-4 list-disc">{s.permissions.warnings.map((w) => <li key={w}>{w}</li>)}</ul>}
        </Notice>
      )}
    </Panel>
  );
}

function useWarnBeforeLeaving(dirty: boolean) {
  useBlocker({
    shouldBlockFn: async ({ current, next }) => {
      if (!dirty || (current.pathname === next.pathname && stringifySearch(current.search) === stringifySearch(next.search))) return false;
      return !(await confirm({ title: 'Discard unsaved selection?', description: 'Your changes to the tables and columns will be lost.', confirmLabel: 'Discard changes', destructive: true }));
    },
    // Closing the tab or loading another site asks too.
    enableBeforeUnload: () => dirty,
  });
}
