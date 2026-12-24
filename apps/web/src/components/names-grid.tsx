// What tables and columns are called, what they mean and who may read them, as one long sheet.
// Edits are kept here until they are saved together, so a hundred changes are one revision.
import { linkFor } from '@/lib/iri';
import { patch, type Patch } from '@/lib/search';
import { getRouteApi, Link } from '@tanstack/react-router';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { Check, Download, FileSpreadsheet, Table2, Undo2, Upload } from 'lucide-react';
import { useDeferredValue, useEffect, useRef, useState, type ClipboardEvent, type KeyboardEvent } from 'react';
import { toast } from 'sonner';
import { useSession } from '@/app/session';
import { ActionButton, useAction } from '@/components/action';
import { usePublisher, WAITS } from '@/components/change-form';
import { FileDrop } from '@/components/file-drop';
import { Choice, SidePanel } from '@/components/form';
import { Loading, TableRows } from '@/components/loading';
import { Notice, Panel, SearchInput, Toolbar } from '@/components/page';
import { Pager } from '@/components/pager';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';
import { Input } from '@/components/ui/input';
import { Spinner } from '@/components/ui/spinner';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { api, post, request, url, useApi, query } from '@/lib/api';
import { count, download, errorText, fmtNum } from '@/lib/format';
import type { Catalog, NameChange, NameImport, NameRow, Ready } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const PAGE = 100;
const SHOW = [['', 'All'], ['suggested', 'Suggested'], ['unclear', 'Not clear'], ['clear', 'Understood'], ['protected', 'Protected']] as const;
const LEVELS = [{ value: 'public', label: 'Public' }, { value: 'internal', label: 'Internal' }, { value: 'secret', label: 'Secret' }];
type Field = 'title' | 'description';

const route = getRouteApi('/tables');

export function NamesGrid() {
  const { can, base } = useSession();
  const publisher = usePublisher();
  const search = route.useSearch(), navigate = route.useNavigate();
  const { sources, assets } = useApi<Catalog>('/api/data');
  const [text, setText] = useState(search.q ?? '');
  const [offset, setOffset] = useState(0);
  const [drafts, setDrafts] = useState<Record<string, NameChange>>({});
  const [importing, setImporting] = useState(false);
  const { run, pending } = useAction();
  const source = search.source ?? '', table = search.table ?? '', show = search.show ?? '', short = search.short ?? '';
  const filter = { source, table, show, short, q: useDeferredValue(text.trim()) };
  const { data, error, isPlaceholderData } = useQuery({ ...query<{ rows: NameRow[]; total: number; counts: Ready }>(url('/api/names', { ...filter, offset: String(offset), limit: String(PAGE) })), placeholderData: keepPreviousData });
  const set = (more: Patch<typeof search>) => { setOffset(0); void navigate({ search: (now) => patch(now, more), replace: true, resetScroll: false }); };
  const changed = Object.values(drafts);
  useEffect(() => {
    if (!changed.length) return;
    const warn = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [changed.length]);

  // A draft that says what is published by now is done.
  useEffect(() => {
    setDrafts((all) => {
      const done = data?.rows.filter((r) => { const d = all[r.iri]; return d && (d.title ?? r.title) === r.title && (d.description ?? r.description) === r.description && (d.sensitivity ?? r.sensitivity) === r.sensitivity && (r.decided || d.sensitivity == null); }) ?? [];
      return done.length ? Object.fromEntries(Object.entries(all).filter(([iri]) => !done.some((r) => r.iri === iri))) : all;
    });
  }, [data]);

  /** Writes into the drafts; what is as it was before is no change. */
  function edit(row: NameRow, change: Partial<Omit<NameChange, 'iri'>>) {
    setDrafts((all) => {
      const next: NameChange = { ...all[row.iri], iri: row.iri, ...change };
      if (next.title === row.title) delete next.title;
      if (next.description === row.description) delete next.description;
      if (next.sensitivity === row.sensitivity && row.decided) delete next.sensitivity;
      const { [row.iri]: _, ...rest } = all;
      return Object.keys(next).length > 1 ? { ...rest, [row.iri]: next } : rest;
    });
  }
  // Who may read a column counts at once; names and meanings are looked at first.
  const save = () => run(() => post<{ proposal?: string; revision?: number }>('/api/names', { changes: changed }), { success: (r) => [r.revision && 'Who may read it is changed', r.proposal && WAITS].filter(Boolean).join('. '), onDone: () => setDrafts({}) });
  const rows = data?.rows ?? [], counts = data?.counts;
  const mayEdit = can('review');
  const suggested = counts?.suggested ?? 0;
  const wide = !filter.q && !short;
  const tables = assets.filter((a) => a.kind === 'table' && a.selected && (!source || a.source === source));
  const tableName = table && (assets.find((a) => a.id === table)?.name ?? 'one table');

  return (
    <>
      <Toolbar>
        <Choice title="Only names from this source" label="Source" value={source} onValueChange={(v) => set({ source: v, table: '' })} options={[{ value: '', label: 'All sources' }, ...sources.map((s) => ({ value: s.config.id, label: s.config.title || s.config.id }))]} />
        {source && tables.length > 1 && tables.length <= 500 && <Choice title="Only the columns of this table" label="Table" value={table} onValueChange={(v) => set({ table: v })} options={[{ value: '', label: 'All tables' }, ...tables.map((t) => ({ value: t.id, label: t.name }))]} />}
        <SearchInput label="Find a name or meaning" value={text} onValueChange={(v) => { setText(v); setOffset(0); }} />
        {short && <Badge variant="secondary" asChild><Tip text="Remove this filter"><button type="button" onClick={() => set({ short: '' })}>uses {short} ×</button></Tip></Badge>}
        {table && (!source || tables.length > 500) && <Badge variant="secondary" asChild><Tip text="Remove this filter"><button type="button" onClick={() => set({ table: '' })}>{tableName} ×</button></Tip></Badge>}
        <div className="ml-auto flex flex-wrap gap-2">
          <DropdownMenu>
            <DropdownMenuTrigger asChild><Button title="Work on the names in a spreadsheet and bring them back" variant="outline" size="sm"><FileSpreadsheet />Spreadsheet</Button></DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-auto">
              <DropdownMenuItem title="The names shown here, as a file" onSelect={() => void request(url('/api/names/file', { ...filter })).then((r) => r.blob()).then((b) => download('names.csv', b, 'text/csv')).catch((e) => toast.error(errorText(e)))}><Download />Download as CSV</DropdownMenuItem>
              {mayEdit && <DropdownMenuItem title="Takes over names from a file. You see the changes first." onSelect={() => setImporting(true)}><Upload />Read a CSV file</DropdownMenuItem>}
            </DropdownMenuContent>
          </DropdownMenu>
          {publisher && suggested > 0 && wide && (
            <ActionButton title="Asks first, then takes over every suggested name" size="sm" variant="default" icon={<Check />} action={() => post('/api/names/accept', { source: source || null, table: table || null, seen: suggested })} success={`${count(suggested, 'name')} accepted`}
              ask={{ title: `Accept ${count(suggested, 'suggestion')}?`, description: `For ${tableName || (source ? sources.find((s) => s.config.id === source)?.config.title || source : 'all sources')}. Only names that are clear are in it. They become one revision, which can be rolled back.`, confirmLabel: 'Accept them' }}>Accept {fmtNum(suggested)} suggested</ActionButton>
          )}
        </div>
      </Toolbar>
      <div role="group" aria-label="Show" className="flex flex-wrap gap-1.5">
        {SHOW.map(([v, label]) => { const n = counts && (v ? counts[v] : counts.tables + counts.columns); return <Button title={`${label}: show only these`} key={v} size="sm" variant={show === v ? 'secondary' : 'ghost'} aria-pressed={show === v} onClick={() => set({ show: v })}>{label}{n !== undefined && <span className="text-muted-foreground tabular-nums">{fmtNum(n)}</span>}</Button>; })}
      </div>
      {error ? <Notice tone="error">{error.message}</Notice> : !data ? <Loading><TableRows rows={8} /></Loading> : (
        <Panel flush>
          <Table className="min-w-[56rem] table-fixed">
            <TableHeader><TableRow className="hover:bg-transparent"><TableHead className="w-[22%]">Name in the source</TableHead><TableHead className="w-[26%]">What it is called</TableHead><TableHead>What it means</TableHead><TableHead className="w-36">Who may read it</TableHead></TableRow></TableHeader>
            <TableBody className={isPlaceholderData ? 'opacity-60' : undefined}>
              {rows.map((r, i) => <Row key={r.iri} row={r} above={rows[i - 1]} all={rows} at={i} draft={drafts[r.iri]} disabled={!mayEdit} edit={edit} base={base} />)}
              {!rows.length && <TableRow className="hover:bg-transparent"><TableCell colSpan={4} className="text-muted-foreground py-10 text-center">{show === 'suggested' || show === 'unclear' ? 'Nothing left here.' : 'Nothing matches.'}</TableCell></TableRow>}
            </TableBody>
          </Table>
          <Pager offset={offset} size={PAGE} total={data.total} onOffset={setOffset} />
        </Panel>
      )}
      {mayEdit && !changed.length && <p className="text-muted-foreground text-xs">Type into a field and press Enter for the next row. Press Tab in an empty field to take the suggestion. A copied column of a spreadsheet can be pasted: it fills the rows below.</p>}
      {changed.length > 0 && (
        <div role="region" aria-label="Unsaved changes" className="bg-popover sticky bottom-4 z-10 flex flex-wrap items-center gap-2 self-center rounded-xl border px-4 py-2.5 shadow-lg">
          <p className="mr-2 font-medium tabular-nums">{count(changed.length, 'change')} not saved</p>
          <Button title="Sends everything you changed here to Review" size="sm" disabled={pending} onClick={() => void save()}>{pending && <Spinner />}Send to review</Button>
          <Button title="Throws away what you typed here" size="sm" variant="ghost" disabled={pending} onClick={() => setDrafts({})}><Undo2 />Discard</Button>
        </div>
      )}
      <SidePanel open={importing} onOpenChange={setImporting} title="Read a CSV file" description="Download the sheet, let somebody fill it in and bring it back. You see what would change first.">
        <Import onRead={(changes) => { setDrafts((all) => ({ ...all, ...Object.fromEntries(changes.map((c) => [c.iri, { ...all[c.iri], ...c }])) })); setImporting(false); }} />
      </SidePanel>
    </>
  );
}

function Row({ row: r, above, all, at, draft, disabled, edit, base }: { row: NameRow; above?: NameRow; all: NameRow[]; at: number; draft?: NameChange; disabled: boolean; edit: (row: NameRow, change: Partial<NameChange>) => void; base: string }) {
  const isTable = !r.column;
  const s = r.state === 'clear' ? undefined : r.suggestion;
  const open = s && (draft?.title === undefined || draft.title === s.name) && draft?.title !== s.name;
  const cell = (field: Field) => ({
    'data-cell': `${field}:${at}`, disabled, value: draft?.[field] ?? r[field],
    onChange: (e: { target: { value: string } }) => edit(r, { [field]: e.target.value }),
    onKeyDown: (e: KeyboardEvent<HTMLInputElement>) => {
      const suggestion = field === 'title' ? s?.name : s?.description;
      if (e.key === 'Tab' && !e.shiftKey && !e.currentTarget.value && suggestion) edit(r, { [field]: suggestion });
      const step = e.key === 'Enter' || e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
      if (!step) return;
      e.preventDefault();
      document.querySelector<HTMLInputElement>(`[data-cell="${field}:${at + step}"]`)?.focus();
    },
    // A column of a spreadsheet goes into this row and those below.
    onPaste: (e: ClipboardEvent<HTMLInputElement>) => {
      const lines = e.clipboardData.getData('text/plain').replace(/\r/g, '').replace(/\n$/, '').split('\n').map((l) => l.split('\t'));
      if (lines.length < 2 && lines[0]!.length < 2) return;
      e.preventDefault();
      lines.slice(0, all.length - at).forEach(([first, second], i) => edit(all[at + i]!, { [field]: first!.trim(), ...(field === 'title' && second !== undefined ? { description: second.trim() } : {}) }));
      if (lines.length > all.length - at) toast.info(`${count(all.length - at, 'row')} of this page filled; ${count(lines.length - all.length + at, 'line')} did not fit.`);
    },
  });
  return (
    <>
      {!isTable && above?.table_iri !== r.table_iri && <TableRow className="bg-muted/40 hover:bg-muted/40"><TableCell colSpan={4} className="py-1.5 text-xs"><Link className="link font-mono" {...linkFor(r.table_iri, base)}>{r.table}</Link></TableCell></TableRow>}
      <TableRow className={isTable ? 'bg-muted/40 hover:bg-muted/40' : undefined} data-changed={!!draft || undefined}>
        <TableCell className={isTable ? 'font-medium' : 'pl-6'}>
          <span className="flex items-center gap-1.5 font-mono text-xs">{isTable && <Table2 aria-hidden className="text-muted-foreground size-3.5 shrink-0" />}<Tip text={r.column ?? r.table}><span className="truncate">{isTable ? <Link className="link" {...linkFor(r.iri, base)}>{r.table}</Link> : r.column}</span></Tip>{draft && <span className="bg-primary size-1.5 shrink-0 rounded-full" aria-label="Not saved" />}</span>
          <span className="text-muted-foreground block truncate text-xs">{isTable ? (r.rows == null ? 'Table' : count(r.rows, 'row')) : r.data_type}</span>
        </TableCell>
        <TableCell>
          <div className="flex items-center gap-1">
            <Input aria-label={`Name of ${r.column ?? r.table}`} className="h-8" placeholder={s ? s.name || 'Unknown' : ''} {...cell('title')} />
            {open && s.name && !disabled && <Button size="icon-sm" variant="ghost" aria-label={`Take the suggestion ${s.name}`} title={`Take “${s.name}”. ${s.because}`} onClick={() => edit(r, { title: s.name, ...(s.description && !r.description && !draft?.description ? { description: s.description } : {}) })}><Check className={r.state === 'suggested' ? 'text-primary' : 'text-muted-foreground'} /></Button>}
          </div>
          {s && <Tip text={s.because}><p className="text-muted-foreground mt-0.5 line-clamp-2 px-1 text-xs wrap-anywhere">{r.state === 'unclear' && !(s.name && s.because) ? (s.unknown.length ? <>Unknown: {s.unknown.map((u, i) => <span key={u}>{i > 0 && ', '}<Link className="link font-mono" to="/tables" search={{ view: 'words', short: u }}>{u}</Link></span>)}</> : 'Not sure') : s.because}</p></Tip>}
        </TableCell>
        <TableCell><Tip text={draft?.description ?? (r.description || r.comment)}><Input aria-label={`Meaning of ${r.column ?? r.table}`} className="h-8" placeholder={r.comment || s?.description || ''} {...cell('description')} /></Tip></TableCell>
        <TableCell>
          {!isTable && <Choice title={`How sensitive ${r.column} is. That decides who may read it.`} size="sm" className="w-full" label={`Who may read ${r.column}`} disabled={disabled} value={draft?.sensitivity ?? r.sensitivity} options={LEVELS} onValueChange={(v) => edit(r, { sensitivity: v })} />}
          {!isTable && !r.decided && !draft?.sensitivity && r.sensitivity === 'secret' && <Tip text="Agree with how sensitive it looks"><button type="button" disabled={disabled} className="link mt-0.5 px-1 text-xs" onClick={() => edit(r, { sensitivity: r.sensitivity })}>Looks {r.sensitivity}. Confirm</button></Tip>}
        </TableCell>
      </TableRow>
    </>
  );
}

function Import({ onRead }: { onRead: (changes: NameChange[]) => void }) {
  const [files, setFiles] = useState<File[]>([]);
  const [found, setFound] = useState<NameImport | null>(null);
  const [error, setError] = useState('');
  const last = useRef(0);
  async function read(f: File[]) {
    const turn = ++last.current;
    setFiles(f); setFound(null); setError('');
    if (!f[0]) return;
    try { const r = await api<NameImport>('/api/names/file', { method: 'POST', body: await f[0].arrayBuffer() }); if (turn === last.current) setFound(r); } catch (e) { if (turn === last.current) setError(errorText(e)); }
  }
  return (
    <div className="flex flex-col gap-4">
      <FileDrop single files={files} onFiles={(f) => void read(f)} accept={{ 'text/csv': ['.csv'], 'text/plain': ['.txt', '.tsv'] }} maxSize={50 << 20} hint="The downloaded sheet, or a file with the columns table, column, name and description. A saved copy from Excel works." />
      {error && <Notice tone="error" title="Could not be read">{error}</Notice>}
      {found && <>
        <p className="tabular-nums">{count(found.changes.length, 'change')}, {fmtNum(found.same)} already as in the file.</p>
        {found.unknown.length > 0 && <Notice tone="warning" title={`${count(found.unknown.length, 'line')} name nothing that is connected`}>{found.unknown.slice(0, 5).join(', ')}{found.unknown.length > 5 && ' …'}</Notice>}
        <Button title="Puts them into the table. You still send them to review." className="self-start" disabled={!found.changes.length} onClick={() => onRead(found.changes)}>Take {count(found.changes.length, 'change')} over</Button>
      </>}
    </div>
  );
}
