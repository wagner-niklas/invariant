// What is taken out of the columns: identifiers, entities and value dictionaries. This says
// nothing yet about who or what an entity is in the real world; that is done under Values.
import type { AppLink } from '@/lib/iri';
import { patch, type Patch } from '@/lib/search';
import { getRouteApi, Link } from '@tanstack/react-router';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { ArrowRight, Boxes, Pickaxe, RefreshCw, SlidersHorizontal, Tags } from 'lucide-react';
import { Suspense, useDeferredValue, useState } from 'react';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { DataTable } from '@/components/data-table';
import { useDiscovery, Working as Reading } from '@/components/discovery';
import { TypeSetup } from '@/components/entity-type';
import { onlyNamed } from '@/components/entity-types';
import { asUse, ExtractChoice, useExtract } from '@/components/extract-choice';
import { Choice, SidePanel } from '@/components/form';
import { Loading, TableRows } from '@/components/loading';
import { Notice, Panel, SearchInput, Toolbar } from '@/components/page';
import { Pager } from '@/components/pager';
import { NoTables, SectionPage } from '@/components/section-page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Skeleton } from '@/components/ui/skeleton';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { ValuesPanel } from '@/components/value-meaning';
import { post, query, url, useApi, useApis } from '@/lib/api';
import { count, fmtNum } from '@/lib/format';
import { linkFor } from '@/lib/iri';
import type { Catalog, ColumnUse, EntitySet, EntityType, EntityTypes, Extract, ExtractAs, ExtractReply } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const PAGE = 50;
const SHOW = [['', 'All', 'all'], ['suggested', 'Suggested', 'suggested'], ['on', 'Extracted', 'on'], ['nothing', 'Not extracted', 'nothing']] as const;

export default function ExtractionPage() {
  const { can } = useSession();
  const { assets } = useApi<Catalog>('/api/data');
  const usable = assets.some((a) => a.kind === 'table' && a.selected);
  return (
    <SectionPage wide tab="/extraction" description="Choose which columns give identifiers, entities and value dictionaries. Whether two entities are the same in the real world is decided under Values."
      actions={can('review') && usable && <ActionButton icon={<RefreshCw />} title="Read the distinct values of the extracted columns again" action={() => post<{ fields_extracted: number; proposals: number }>('/api/extract')} success={(r) => `Read ${count(r.fields_extracted, 'column')}, ${count(r.proposals, 'new suggestion')}`}>Read values again</ActionButton>}>
      {usable ? <><Columns /><Suspense fallback={<Loading><TableRows rows={5} columns={3} /></Loading>}><Results /></Suspense></> : <NoTables>Connect a source and choose its tables. Then Invariant suggests what each column can give.</NoTables>}
    </SectionPage>
  );
}

const route = getRouteApi('/extraction');

function Columns() {
  const { can, base } = useSession();
  const { sources } = useApi<Catalog>('/api/data');
  const search = route.useSearch(), navigate = route.useNavigate();
  const show = search.show ?? '', source = search.source ?? '', table = search.table ?? '';
  const [text, setText] = useState('');
  const [offset, setOffset] = useState(0);
  const [viewing, setViewing] = useState<ColumnUse | null>(null);
  const { progress } = useDiscovery();
  const { busy, choose } = useExtract();
  const { data, error, isPlaceholderData } = useQuery({ ...query<ExtractReply>(url('/api/extraction', { show, source, table, q: useDeferredValue(text.trim()), offset: String(offset), limit: String(PAGE) })), placeholderData: keepPreviousData });
  const set = (more: Patch<typeof search>) => { setOffset(0); void navigate({ search: (now) => patch(now, more), replace: true, resetScroll: false }); };
  const rows = data?.columns ?? [], counts = data?.counts;
  const running = progress?.running ?? false;
  const may = can('review') && !running && !busy, reader = can('query');

  const free = counts ? counts.suggested - counts.paid : 0;
  const start = (paid: boolean) => post('/api/extraction', { columns: [], paid });
  return (
    <>
      <Reading />
      <Toolbar>
        <div role="group" aria-label="Show" className="flex flex-wrap gap-1.5">
          {SHOW.map(([v, label, key]) => <Button title={`${label}: show only these`} key={v} size="sm" variant={show === v ? 'secondary' : 'ghost'} aria-pressed={show === v} onClick={() => set({ show: v })}>{label}{counts && <span className="text-muted-foreground tabular-nums">{fmtNum(counts[key])}</span>}</Button>)}
        </div>
        {sources.length > 1 && <Choice title="Only columns from this source" label="Source" value={source} onValueChange={(v) => set({ source: v, table: '' })} options={[{ value: '', label: 'All sources' }, ...sources.map((s) => ({ value: s.config.id, label: s.config.title || s.config.id }))]} />}
        <SearchInput label="Find a table or column" value={text} onValueChange={(v) => { setText(v); setOffset(0); }} />
        {table && <Badge variant="secondary" asChild><Tip text="Remove this filter"><button type="button" onClick={() => set({ table: '' })}>{rows[0]?.table_title ?? 'One table'} ×</button></Tip></Badge>}
        {reader && can('review') && !!counts?.suggested && !running && (
          <div className="ml-auto flex flex-wrap gap-2">
            {free > 0 && <ActionButton title="Asks first, then reads the values of the suggested columns" size="sm" variant="default" icon={<Pickaxe />} action={() => start(false)} success="Reading has started"
              ask={{ title: `Extract ${count(free, 'suggested column')}?`, description: `Their distinct values are read on this server. Records that are surely the same are put together, the rest becomes a question under Values.${counts.paid ? ` ${count(counts.paid, 'column')} of sources that are paid by use ${counts.paid === 1 ? 'is' : 'are'} left out.` : ''} The result waits in Review.`, confirmLabel: 'Extract them' }}>Extract {fmtNum(free)} suggested</ActionButton>}
            {counts.paid > 0 && <ActionButton title="Asks first. These sources cost money for each query." size="sm" action={() => start(true)} success="Reading has started"
              ask={{ title: `Read ${count(counts.paid, 'column')} from paid sources too?`, description: 'Each needs a query on a warehouse that is paid by use, so this may cost money there. The daily limit of the source still applies.', confirmLabel: 'Read them' }}>Also {fmtNum(counts.paid)} from paid sources</ActionButton>}
          </div>
        )}
      </Toolbar>
      {error ? <Notice tone="error">{error.message}</Notice> : !data ? <Loading><TableRows rows={8} /></Loading> : (
        <Panel flush>
          <Table className="md:table-fixed">
            <TableHeader><TableRow className="hover:bg-transparent"><TableHead className="md:w-[26%]">Column</TableHead><TableHead className="w-32 text-right max-md:hidden">Distinct values</TableHead><TableHead className="md:w-[18rem]">Extract as</TableHead><TableHead className="max-xl:hidden">Why</TableHead></TableRow></TableHeader>
            <TableBody className={isPlaceholderData ? 'opacity-60' : undefined}>
              {rows.map((e, i) => <Row key={e.iri} e={e} first={rows[i - 1]?.table_iri !== e.table_iri} busy={busy === e.iri} disabled={!may} base={base} onChoose={(as) => void choose(e, as)}
                onValues={() => setViewing(asUse(e))} />)}
              {!rows.length && <TableRow className="hover:bg-transparent"><TableCell colSpan={4} className="text-muted-foreground py-10 text-center">{show === 'suggested' && !text ? 'Every suggestion is answered.' : 'No column matches.'}</TableCell></TableRow>}
            </TableBody>
          </Table>
          <Pager offset={offset} size={PAGE} total={data.total} onOffset={setOffset} />
        </Panel>
      )}
      <ValuesPanel column={viewing} onClose={() => setViewing(null)} />
    </>
  );
}

function Row({ e, first, busy, disabled, base, onChoose, onValues }: { e: Extract; first: boolean; busy: boolean; disabled: boolean; base: string; onChoose: (as: ExtractAs) => void; onValues: () => void }) {
  return (
    <>
      {first && <TableRow className="bg-muted/40 hover:bg-muted/40"><TableCell colSpan={4} className="py-1.5 text-xs whitespace-normal"><Link className="link font-mono" {...linkFor(e.table_iri, base)}>{e.table}</Link>{e.table_title && e.table_title !== e.table.split('.').pop() && <span className="text-muted-foreground"> · {e.table_title}</span>}</TableCell></TableRow>}
      <TableRow className="[&>td]:align-middle">
        <TableCell className="whitespace-normal"><span className="font-mono text-xs wrap-anywhere">{e.column}</span>{e.title && e.title.toLowerCase() !== e.column.toLowerCase() && <span className="text-muted-foreground block text-xs">{e.title}</span>}</TableCell>
        <TableCell className="text-right tabular-nums max-md:hidden">{e.now !== 'nothing' && e.values ? <Tip text="Look at the values and what they mean"><button type="button" className="link" onClick={onValues}>{fmtNum(e.values)}</button></Tip> : e.values == null ? <Tip text="Its values were not read yet"><span className="text-muted-foreground">—</span></Tip> : fmtNum(e.values)}</TableCell>
        <TableCell className="whitespace-normal">
          <ExtractChoice e={e} busy={busy} disabled={disabled} onChoose={onChoose} />
        </TableCell>
        <TableCell className="text-muted-foreground text-xs whitespace-normal max-xl:hidden">{e.state === 'left_out' ? 'You left it out' : e.why}{e.paid && e.now === 'nothing' && e.suggested !== 'nothing' && ' · paid by use'}</TableCell>
      </TableRow>
    </>
  );
}

interface Result { list: string; title: string; entries: number; type?: EntityType; from: string[]; things: boolean }

/** Everything the columns give: kinds of entities and dictionaries. */
function Results() {
  const { can, base } = useSession();
  const [{ types, counts }, { sets }] = useApis<[EntityTypes, { sets: EntitySet[] }]>('/api/entity-types', '/api/entity-sets');
  const [editing, setEditing] = useState<string | null>(null);
  const table = (iri: string) => decodeURIComponent(iri.split('/').pop() ?? iri);
  const seen = new Set(types.map((t) => t.list));
  const columnsOf = new Map(sets.map((s) => [s.iri, s.columns.map((c) => c[1])]));
  const rows: Result[] = [
    ...types.map((t) => ({ list: t.list, title: t.title, entries: t.entries, type: t, from: onlyNamed(t) ? columnsOf.get(t.list) ?? (t.named_by ?? []).map(table) : t.tables.filter((x) => x.on).map((x) => table(x.table) + (x.roles.identifies ? `.${x.roles.key}` : '')), things: true })),
    ...sets.filter((s) => !seen.has(s.iri)).map((s) => ({ list: s.iri, title: s.title, entries: s.values, from: s.columns.map((c) => c[1]), things: false })),
  ];
  if (!rows.length) return null;
  const linkTo = (r: Result): AppLink | null => (r.things && r.entries ? { to: '/entities', search: { list: r.list } } : r.entries ? linkFor(r.list, base) : null);
  return (
    <>
      <DataTable title="What comes out" description="Kinds of entities, and dictionaries for codes. Columns that hold the same things share one." rows={rows} rowId={(r) => r.list} sort={{ id: 'entries', desc: true }} pageSize={25} searchLabel="Find a kind or dictionary" search={(r) => [r.title, ...r.from].join(' ')}
        filters={[{ id: 'is', label: 'Show', options: [{ value: '', label: 'Entities and dictionaries' }, { value: 'things', label: 'Entities' }, { value: 'codes', label: 'Dictionaries' }], match: (r, v) => r.things === (v === 'things') }]}
        columns={[
          { id: 'title', title: 'Name', value: (r) => r.title, cell: (r) => { const link = linkTo(r), Icon = r.things ? Boxes : Tags; return <span className="inline-flex items-center gap-2 font-medium wrap-anywhere"><Icon className="text-muted-foreground size-4 shrink-0" />{link ? <Link className="link" {...link}>{r.title}</Link> : r.title}{r.type?.off && <Badge variant="secondary">Off</Badge>}{r.type?.refused && <Badge variant="warning" title={r.type.refused}>Protected</Badge>}</span>; } },
          { id: 'is', title: 'Is', className: 'text-muted-foreground', value: (r) => (r.things ? 'Entity' : 'Dictionary'), cell: (r) => (r.things ? 'Entity' : 'Dictionary') },
          { id: 'entries', title: 'Entries', align: 'right', value: (r) => r.entries, cell: (r) => (r.entries ? (r.things && (counts[r.list] ?? 0) < r.entries ? `${fmtNum(counts[r.list] ?? 0)} of ${fmtNum(r.entries)}` : fmtNum(r.entries)) : <span className="text-muted-foreground">Not yet</span>) },
          { id: 'from', title: 'From', className: 'max-md:hidden whitespace-normal', value: (r) => r.from.length, cell: (r) => <Tip text={r.from.join('\n')}><span className="text-muted-foreground font-mono text-xs wrap-anywhere">{r.from.slice(0, 2).join(', ') || '—'}{r.from.length > 2 && ` +${r.from.length - 2}`}</span></Tip> },
          { id: 'edit', title: '', className: 'text-right whitespace-nowrap', cell: (r) => r.type && !onlyNamed(r.type) ? can('review') && <Button title="Which tables name these things, and in which columns" size="sm" variant="ghost" className="-my-1.5" onClick={() => setEditing(r.type!.slug)}><SlidersHorizontal />Tables</Button> : r.entries > 0 && <Button title="Opens what was read from these columns" asChild size="sm" variant="ghost" className="-my-1.5"><Link to="/entities" search={{ set: r.list }}>Entries<ArrowRight /></Link></Button> },
        ]} />
      <SidePanel open={!!editing} onOpenChange={() => setEditing(null)} title={types.find((t) => t.slug === editing)?.title ?? ''} description="Which tables list these things, and which of their columns says what. The more is known, the surer a match is.">
        {editing && <Suspense fallback={<Skeleton className="h-60" />}><TypeSetup key={editing} slug={editing} onDone={() => setEditing(null)} /></Suspense>}
      </SidePanel>
    </>
  );
}
