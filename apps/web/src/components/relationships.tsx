// How tables belong together: foreign keys of the sources, relationships found in the data and
// those a person added. A large database has tens of thousands of them, so every list has a search
// and shows a few at a time.
import { linkFor } from '@/lib/iri';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { ArrowRight, Check, Play, Plus, SearchCheck, X } from 'lucide-react';
import { Suspense, useDeferredValue, useEffect, useState, type ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { ChangeForm, DeleteButton, usePublisher } from '@/components/change-form';
import { SidePanel } from '@/components/form';
import { Notice, Panel, SearchInput } from '@/components/page';
import { Picker } from '@/components/picker';
import { PAID } from '@/components/source-form';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Progress } from '@/components/ui/progress';
import { Skeleton } from '@/components/ui/skeleton';
import { FormFields, Loading, PanelLines, TableRows } from '@/components/loading';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { post, query, queryClient, url, useApi } from '@/lib/api';
import { count, fmtNum, fmtTime } from '@/lib/format';
import type { Catalog, ColumnUse, FoundRelationship, Relationship, RelationshipCounts, RelationSearch, Source, TableRelationships } from '@/lib/types';

const PATH = '/api/relations';
const STEP = 10;

/** Reads a path again every second while a search runs. */
function useProgress(path: string, search?: RelationSearch) {
  useEffect(() => {
    if (!search?.running) return;
    const timer = setInterval(() => void queryClient.invalidateQueries({ queryKey: [path] }), 1000);
    return () => clearInterval(timer);
  }, [search?.running, path]);
}

function AddLikely({ likely, table }: { likely: number; table?: string }) {
  return usePublisher() && likely > 1 && (
    <ActionButton title="Uses all that are almost certain" size="sm" variant="default" icon={<Check />} action={() => post(`${PATH}/accept`, { likely, table })} success={`${count(likely, 'relationship')} added`}
      ask={{ title: `Add ${count(likely, 'relationship')}?`, description: 'Each is at least 85% sure and has no competing match. They are added as one revision, which can be rolled back.', confirmLabel: 'Add them' }}>Add {fmtNum(likely)} likely</ActionButton>
  );
}

/** What the last search did, and what to do with new ones. */
export function RelationshipCount({ sources, tables }: { sources: Source[]; /** Tables in use. */ tables: number }) {
  const { can } = useSession();
  const { data, error } = useQuery(query<RelationshipCounts>(PATH));
  useProgress(PATH, data?.search);
  const search = data?.search;
  const paid = sources.filter((s) => s.connected && PAID.includes(s.config.kind)).map((s) => s.config.title || s.config.id);
  return (
    <Panel title="In all sources"
      actions={data && <>
        <AddLikely likely={data.likely} />
        {can('review') && tables > 1 && !search?.running && (
          <ActionButton title="Compares keys and values of all tables in use. What is found waits here." size="sm" icon={<SearchCheck />} action={() => post(`${PATH}/find`, {})} success="The search has started"
            ask={paid.length ? { title: 'Search for relationships?', description: data.plan?.tables ? `${paid.join(' and ')} will read ${count(data.plan.tables, 'table')} on its own warehouse, which may cost money there: one query for each, for its first ${fmtNum(data.plan.rows)} rows, and one more for keys of larger tables. ${data.plan.minutes == null ? 'It runs until it is done, and you can stop it.' : `It stops after about ${data.plan.minutes} minutes.`} No values leave the sources.` : `${paid.join(' and ')} was read less than a day ago. That is used again, so this costs little or nothing there.`, confirmLabel: 'Search' } : undefined}>Find relationships</ActionButton>
        )}
      </>}>
      <div className="flex flex-col gap-3">
        {error ? <Notice tone="error">{error.message}</Notice> : !data || !search ? <Skeleton className="h-5 w-48" /> : <>
          <p className="tabular-nums">{data.waiting > 0 && `${fmtNum(data.waiting)} suggested. `}<span className="text-muted-foreground">{search.last ? `Last search ${fmtTime(search.last.at)}, ${count(search.last.columns, 'column')} compared.` : !search.running && 'No search has run yet.'}</span></p>
          {search.running && <div className="flex flex-col gap-2"><Progress aria-label="Reading tables" value={search.of ? (search.done / search.of) * 100 : 0} /><p className="text-muted-foreground text-xs tabular-nums">Reading tables: {fmtNum(search.done)} of {fmtNum(search.of)}</p>{can('review') && <ActionButton className="self-start" title="What was read until now counts. The next search goes on there." size="sm" variant="outline" action={() => post(`${PATH}/stop`, {})} success="The search has stopped">Stop</ActionButton>}</div>}
          {search.error && <Notice tone="error">{search.error}</Notice>}
          {!search.running && search.last && search.last.skipped > 0 && <Notice tone="warning">{count(search.last.skipped, 'table')} could not be read: {search.last.why}</Notice>}
          {!search.running && search.last && search.last.left > 0 && <Notice>{count(search.last.left, 'query', 'queries')} left when the search {search.last.stopped ? 'was stopped' : 'reached its time limit'}. Search again to go on there.</Notice>}
          {!search.running && search.last && search.last.sampled > 0 && <p className="text-muted-foreground text-xs">Of {count(search.last.sampled, 'large table')} the first rows were compared, and all values of their keys.</p>}
        </>}
      </div>
    </Panel>
  );
}

/** What one table (its IRI) points to, what uses it, and what was found for it. */
export function Relationships({ table }: { table: string }) {
  const { can } = useSession();
  const [text, setText] = useState('');
  const [limit, setLimit] = useState(STEP);
  const [adding, setAdding] = useState(false);
  const path = url(PATH, { table, q: useDeferredValue(text.trim()), limit: String(limit) });
  const { data, error } = useQuery({ ...query<TableRelationships>(path), placeholderData: keepPreviousData });
  useProgress(path, data?.search);
  const add = can('review') && <Button title="Say yourself which columns belong together" size="sm" variant="ghost" onClick={() => setAdding(true)}><Plus />Add</Button>;
  const frame = (children: ReactNode, actions?: ReactNode) => <Panel flush title="Relationships" description="Which columns hold the keys of another table." actions={<>{add}{actions}</>}>{children}
    <SidePanel open={adding} onOpenChange={setAdding} title="Add a relationship" description="For what a search cannot know, for example a column with an unusual name."><Suspense fallback={<Loading><FormFields fields={2} /></Loading>}><Add table={table} onDone={() => setAdding(false)} /></Suspense></SidePanel>
  </Panel>;
  if (error) return frame(<div className="px-4 pb-3"><Notice tone="error">{error.message}</Notice></div>);
  if (!data) return <Loading><PanelLines /></Loading>;
  const { points_to, used_by, waiting, search } = data, total = points_to.total + used_by.total + waiting.total;
  const more = (all: { rows: unknown[]; total: number }) => all.total > all.rows.length && limit < 1000 && <Button title="Show more of them" type="button" variant="outline" size="sm" className="my-2 self-center" onClick={() => setLimit(limit + 100)}>Show more ({fmtNum(all.total - all.rows.length)} left)</Button>;
  const known = (title: string, all: TableRelationships['used_by']) => all.total > 0 && <>
    <Table>
      <TableHeader><TableRow><TableHead>{title}{all.total > STEP && <span className="text-muted-foreground font-normal tabular-nums"> {fmtNum(all.total)}</span>}</TableHead><TableHead className="max-md:hidden">From</TableHead><TableHead /></TableRow></TableHeader>
      <TableBody>{all.rows.map((r) => <Known key={r.from_iri + r.to_iri + (r.join ?? '')} r={r} table={table} />)}</TableBody>
    </Table>
    {more(all)}
  </>;
  return frame(<>
    <div className="flex flex-col gap-3 px-4 pb-3 empty:hidden">
      {(total > STEP || text) && <SearchInput label="Find a table or column" value={text} onValueChange={(v) => { setText(v); setLimit(STEP); }} />}
      {!total && <p className="text-muted-foreground">{text ? 'Nothing matches.' : search.running ? 'The search is running.' : search.last ? 'None found for this table.' : <>No search has run yet. Start one in <Link className="link" to="/relationships">Relationships</Link>.</>}</p>}
    </div>
    {waiting.total > 0 && (
      <Suggested rows={waiting.rows} table={table} />
    )}
    {more(waiting)}
    {known('Points to', points_to)}
    {known('Used by', used_by)}
  </>, <AddLikely likely={data.likely} table={table} />);
}

/** Relationships that were found, each with its reason and an answer. */
function Suggested({ rows, table }: { rows: FoundRelationship[]; table?: string }) {
  const { can } = useSession();
  const publisher = usePublisher();
  return (
    <Table>
      <TableHeader><TableRow><TableHead>Suggested</TableHead><TableHead className="max-md:hidden">Why</TableHead><TableHead /></TableRow></TableHeader>
      <TableBody>{rows.map((w) => (
        <TableRow key={w.id} className="[&>td]:align-middle">
          <TableCell className="whitespace-normal"><Pair from={w.from} to={w.to} table={table} /><More pairs={w.with} />{w.flags.length > 0 && <span className="mt-1 flex flex-wrap gap-1">{w.flags.map((f) => <Badge key={f} variant="warning">{f}</Badge>)}</span>}<Why w={w} className="mt-1 md:hidden" /></TableCell>
          <TableCell className="whitespace-normal max-md:hidden"><Why w={w} /></TableCell>
          <TableCell><div className="flex justify-end gap-1.5 max-md:flex-col max-md:items-end">
            {publisher && <ActionButton title="Uses this relationship from now on" size="sm" aria-label={`Add: ${w.title}`} action={() => post(`${PATH}/accept`, { ids: [w.id] })} success="Relationship added">Add</ActionButton>}
            {can('review') && <ActionButton size="sm" variant="ghost" icon={<X />} aria-label={`Reject: ${w.title}`} title="Reject. It is not suggested again." action={() => post(`/api/proposals/${w.id}/decide`, { approve: false, note: null, link_type: null })} success="Rejected" />}
          </div></TableCell>
        </TableRow>
      ))}</TableBody>
    </Table>
  );
}

/** Those in use between all tables, as they are in the graph. */
export function RelationshipsInUse() {
  const known = useQuery(query<RelationshipCounts>(PATH)).data?.in_use;
  const [text, setText] = useState('');
  const [limit, setLimit] = useState(STEP);
  const { data, error } = useQuery({ ...query<{ rows: Relationship[]; total: number }>(url(PATH, { in_use: 'true', q: useDeferredValue(text.trim()), limit: String(limit) })), placeholderData: keepPreviousData });
  if (known === 0) return null;
  return (
    <Panel flush title="In use" description="How the tables are connected in the graph.">
      <div className="flex flex-col gap-3 px-4 pb-3 empty:hidden">
        {((known ?? 0) > STEP || text) && <SearchInput label="Find a table or column" value={text} onValueChange={(v) => { setText(v); setLimit(STEP); }} />}
        {error && <Notice tone="error">{error.message}</Notice>}
        {data && !data.total && <p className="text-muted-foreground">{text ? 'Nothing matches.' : 'None between the tables in use.'}</p>}
      </div>
      {!data ? !error && <Loading><TableRows bare rows={5} columns={3} /></Loading> : data.rows.length > 0 && (
        <Table>
          <TableHeader><TableRow><TableHead>Relationship</TableHead><TableHead className="max-md:hidden">From</TableHead><TableHead /></TableRow></TableHeader>
          <TableBody>{data.rows.map((r) => <Known key={r.from_iri + r.to_iri + (r.join ?? '')} r={r} />)}</TableBody>
        </Table>
      )}
      {data && data.total > data.rows.length && limit < 1000 && <Button title="Show more of them" variant="outline" size="sm" className="my-2 self-center" onClick={() => setLimit(limit + 100)}>Show more ({fmtNum(data.total - data.rows.length)} left)</Button>}
    </Panel>
  );
}

/** What was found in all sources, the surest first. */
export function FoundRelationships() {
  const relationships = useSession().status.review.connections;
  const [text, setText] = useState('');
  const [limit, setLimit] = useState(25);
  const { data, error } = useQuery({ ...query<{ rows: FoundRelationship[]; total: number }>(url(PATH, { waiting: 'true', q: useDeferredValue(text.trim()), limit: String(limit) })), enabled: relationships > 0, placeholderData: keepPreviousData });
  if (!relationships) return null;
  return (
    <Panel flush title="Found" description="The surest first. A rejected one is not suggested again.">
      <div className="flex flex-col gap-3 px-4 pb-3 empty:hidden">
        {(relationships > STEP || text) && <SearchInput label="Find a table or column" value={text} onValueChange={(v) => { setText(v); setLimit(25); }} />}
        {error && <Notice tone="error">{error.message}</Notice>}
        {data && !data.total && <p className="text-muted-foreground">Nothing matches.</p>}
      </div>
      {!data ? !error && <Loading><TableRows bare rows={5} columns={3} /></Loading> : data.rows.length > 0 && <Suggested rows={data.rows} />}
      {data && data.total > data.rows.length && limit < 1000 && <Button title="Show more of them" variant="outline" size="sm" className="my-2 self-center" onClick={() => setLimit(limit + 100)}>Show more ({fmtNum(data.total - data.rows.length)} left)</Button>}
    </Panel>
  );
}

function Known({ r, table }: { r: Relationship; table?: string }) {
  const { can } = useSession();
  return (
    <TableRow className="[&>td]:align-middle">
      <TableCell className="whitespace-normal"><Pair from={r.from_iri} to={r.to_iri} table={table} /><More pairs={r.with} /></TableCell>
      <TableCell className="text-muted-foreground max-md:hidden">{r.declared ? 'Foreign key' : 'Added here'}</TableCell>
      <TableCell><div className="flex justify-end gap-1.5 max-md:flex-col max-md:items-end">
        {can('query') && <Button title="Opens a query that joins the two tables" asChild size="sm" variant="ghost"><Link to="/query" state={{ sql: r.sql }}><Play />Query both</Link></Button>}
        {!r.declared && can('review') && <DeleteButton size="sm" path={`${PATH}/remove`} body={{ from: r.from_iri, to: r.to_iri, join: r.join }} name="this relationship" effect="The tables are no longer connected in the graph. Data stays as it is." />}
      </div></TableCell>
    </TableRow>
  );
}

/** Two columns by their IRIs. The table is named only where it is not the one of this page. */
function Pair({ from, to, table }: { from: string; to: string; table?: string }) {
  const { base } = useSession();
  const source = (iri: string) => decodeURIComponent(iri.slice(`${base}source/`.length).split('/')[0]!);
  const column = (iri: string) => {
    const at = iri.lastIndexOf('/'), of = iri.slice(0, at), name = decodeURIComponent(iri.slice(at + 1));
    if (of === table) return <span className="font-mono text-xs wrap-anywhere">{name}</span>;
    return <span className="font-mono text-xs wrap-anywhere"><Link className="link" {...linkFor(of, base)}>{decodeURIComponent(of.slice(of.lastIndexOf('/') + 1))}</Link>.{name}{(!table || source(of) !== source(table)) && <span className="text-muted-foreground font-sans"> {source(of)}</span>}</span>;
  };
  return <span className="flex flex-wrap items-center gap-x-2 gap-y-1">{column(from)}<ArrowRight aria-label="points to" className="text-muted-foreground size-3.5 shrink-0" />{column(to)}</span>;
}

/** The other columns of a key that needs several to be exact. */
function More({ pairs }: { pairs?: [string, string][] | null }) {
  return pairs?.length ? <span className="text-muted-foreground mt-0.5 block font-mono text-xs wrap-anywhere">and {pairs.map(([a, b]) => (a === b ? a : `${a} = ${b}`)).join(', ')}</span> : null;
}

function Why({ w, className }: { w: FoundRelationship; className?: string }) {
  return <span className={`text-muted-foreground block text-xs ${className ?? ''}`}>{w.by === 'rules' ? w.why : `Proposed by ${w.by.replace(/^human:/, '').replace(/^llm:/, 'model ')}`}. <Link className="link whitespace-nowrap" to="/review" search={{ id: w.id ?? undefined }}>{w.by === 'rules' ? `${Math.round(w.confidence * 100)}% sure` : 'Open'}</Link></span>;
}

function Add({ table, onDone }: { table: string; onDone: () => void }) {
  const [from, setFrom] = useState({ table, column: '' });
  const [to, setTo] = useState({ table: '', column: '' });
  const [more, setMore] = useState<[string, string][]>([]);
  const name = (iri: string) => decodeURIComponent(iri.slice(iri.lastIndexOf('/') + 1));
  const set = (i: number, side: 0 | 1, iri: string) => setMore(more.map((m, at) => (at !== i ? m : side ? [m[0], iri] : [iri, m[1]])));
  return (
    <ChangeForm path={PATH} onDone={onDone} disabled={!from.column || !to.column || more.some(([a, b]) => !a || !b)} body={() => ({ from: from.column, to: to.column, with: more.map(([a, b]) => [name(a), name(b)]) })}>
      <Side label="This column" value={from} onChange={setFrom} fixed />
      <Side label="holds the keys of" value={to} onChange={(v) => { setTo(v); if (v.table !== to.table) setMore([]); }} />
      {to.table && <fieldset className="flex flex-col gap-3"><legend className="mb-1 font-medium">Together with</legend>
        <p className="text-muted-foreground text-sm">Only when one column is not enough to find the row, such as a document number that starts again in each year.</p>
        {more.map(([a, b], i) => (
          <div key={i} className="grid grid-cols-[1fr_1fr_auto] items-end gap-2">
            <Suspense fallback={<Skeleton className="h-14" />}><ColumnPicker table={table} value={a} onChange={(v) => set(i, 0, v)} label="Here" /></Suspense>
            <Suspense fallback={<Skeleton className="h-14" />}><ColumnPicker table={to.table} value={b} onChange={(v) => set(i, 1, v)} label="There" /></Suspense>
            <Button title="Remove this pair" type="button" size="icon-sm" variant="ghost" aria-label="Remove this pair" onClick={() => setMore(more.filter((_, at) => at !== i))}><X /></Button>
          </div>
        ))}
        {more.length < 7 && <Button title="For a key of several columns" type="button" size="sm" variant="outline" className="self-start" onClick={() => setMore([...more, ['', '']])}><Plus />Add a column</Button>}
      </fieldset>}
    </ChangeForm>
  );
}

function Side({ label, value, onChange, fixed }: { label: string; value: { table: string; column: string }; onChange: (value: { table: string; column: string }) => void; fixed?: boolean }) {
  const { assets } = useApi<Catalog>('/api/data');
  return (
    <fieldset className="flex flex-col gap-3"><legend className="mb-2 font-medium">{label}</legend>
      {!fixed && <Picker single label="Table" placeholder="Choose a table" value={value.table ? [value.table] : []} onValueChange={([t]) => onChange({ table: t ?? '', column: '' })} options={assets.filter((a) => a.kind === 'table' && a.selected).map((a) => ({ id: a.id, label: a.name, hint: a.source ?? undefined }))} />}
      {value.table && <Suspense fallback={<Skeleton className="h-14" />}><ColumnPicker key={value.table} table={value.table} value={value.column} onChange={(column) => onChange({ ...value, column })} /></Suspense>}
    </fieldset>
  );
}

function ColumnPicker({ table, value, onChange, label = 'Column' }: { table: string; value: string; onChange: (column: string) => void; label?: string }) {
  const { columns } = useApi<{ columns: ColumnUse[] }>(url('/api/columns', { table }));
  return <Picker single label={label} placeholder="Choose a column" value={value ? [value] : []} onValueChange={([c]) => onChange(c ?? '')} options={columns.map((c) => ({ id: c.iri, label: c.column, hint: c.data_type }))} />;
}
