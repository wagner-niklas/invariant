// The values that were switched on under Extraction: entities, each thing once with what it is linked to, and the entries of dictionaries. Being the same in the real world is decided here.
import { resourceLink } from '@/lib/iri';
import { patch, type Patch } from '@/lib/search';
import { getRouteApi, Link } from '@tanstack/react-router';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { GraphStar, Boxes, Check, Globe, ListTree, ScanSearch, SearchCheck, X } from 'lucide-react';
import { Suspense, useDeferredValue, useState } from 'react';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { CompareEntities } from '@/components/compare-entities';
import { useDiscovery, Working as Reading } from '@/components/discovery';
import { EntitySetView, NameForm } from '@/components/entity-set';
import { TypeView } from '@/components/entity-compare';
import { TypeList } from '@/components/entity-types';
import { ExtractChoice, useExtract } from '@/components/extract-choice';
import { Choice, SidePanel } from '@/components/form';
import { Loading, TableRows } from '@/components/loading';
import { EmptyState, Notice, Panel, SearchInput, Toolbar } from '@/components/page';
import { Pager } from '@/components/pager';
import { KindQuestions } from '@/components/questions';
import { SectionPage } from '@/components/section-page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { Tabs, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group';
import { post, url, useApi, query } from '@/lib/api';
import { count, fmtNum } from '@/lib/format';
import type { EntityEntry, EntityList, EntityTypes, Extract, LinkState } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const PAGE = 50;
const STATES: [value: '' | 'absent' | LinkState, label: string, about: string][] = [
  ['', 'All values', 'Everything that is live.'],
  ['unmatched', 'Unmatched', 'Not linked to anything outside your sources yet.'],
  ['ambiguous', 'Ambiguous', 'They may be the same as another one. Only a person can tell.'],
  ['linked', 'Linked', 'Also known elsewhere, with more names and facts from there.'],
  ['absent', 'Not in your data', 'Published, but no connected column names them at the moment.'],
];

const route = getRouteApi('/entities');

export default function EntitiesRoute() {
  const { set, type } = route.useSearch();
  return set ? <EntitySetView key={set} iri={set} /> : type ? <TypeView key={type} slug={type} /> : <Values />;
}

function Values() {
  const { can } = useSession();
  const search = route.useSearch(), navigate = route.useNavigate();
  const { types, fits } = useApi<EntityTypes>('/api/entity-types');
  const [typing, setTyping] = useState(false);
  const open = Object.values(fits).reduce((n, f) => n + f, 0);
  const read = (search.read ?? '') as '' | 'entity' | 'dictionary';
  const state = (read === 'dictionary' ? '' : search.state ?? '') as '' | 'absent' | LinkState, list = search.list ?? '', source = search.source ?? '', q = search.q ?? '';
  const [text, setText] = useState(q);
  const [offset, setOffset] = useState(0);
  const [chosen, setChosen] = useState<Map<string, EntityEntry>>(new Map());
  const [comparing, setComparing] = useState<string[] | null>(null);
  const [naming, setNaming] = useState<EntityEntry | null>(null);
  const { progress } = useDiscovery();
  const { data, error, isPlaceholderData } = useQuery({ ...query<EntityList>(url('/api/entities', { q: useDeferredValue(text.trim()), state, list, source, read, sort: text.trim() ? '' : 'sources', offset: String(offset), limit: String(PAGE) })), placeholderData: keepPreviousData });
  const set = (more: Patch<typeof search>) => { setOffset(0); void navigate({ search: (now) => patch(now, more), replace: true, resetScroll: false }); };
  const rows = data?.entries ?? [], may = can('review') && can('query'), many = [...chosen.values()];
  const kinds = data?.kinds ?? [], kind = kinds.find(([k]) => k.list === list)?.[0] ?? types.find((t) => t.list === list);
  const codes = new Set(data?.dictionaries), isCodes = codes.has(list);
  const paid = types.filter((t) => t.paid && data?.not_compared.some(([slug]) => slug === t.slug));
  const toggle = (e: EntityEntry, on: boolean) => setChosen((all) => { const next = new Map(all); if (on) next.set(e.iri, e); else next.delete(e.iri); return next; });
  const decide = (iris: string[], same: boolean) => post('/api/entities/same', { entities: iris, same });
  const done = () => setChosen(new Map());
  const same = new Set(many.map((e) => e.kind.list)).size === 1, someCodes = many.some((e) => codes.has(e.kind.list));
  const nothing = data && !data.total && !text && !state && !list && !source && !read;
  return (
    <SectionPage wide tab="/entities" description="What you switched on under Extraction: entities, each once whatever source it is in, and the entries of dictionaries."
      actions={<>
        {list && kind?.slug && can('query') && <Button title="What is known about this kind, and from which columns" asChild variant="outline"><Link to="/entities" search={{ type: kind.slug }}><ListTree />Properties and records</Link></Button>}
        {!list && !nothing && <Button title="Which kinds there are, and what is known about each" variant="outline" onClick={() => setTyping(true)}><ListTree />Types and properties{open > 0 && <Badge variant="info">{fmtNum(open)}</Badge>}</Button>}
        {can('review') && !nothing && !isCodes && read !== 'dictionary' && <Button title="Looks for the same things elsewhere, for example in Wikidata" asChild variant="outline"><Link to="/linking" search={{ list }}><Globe />Find more about them</Link></Button>}
      </>}>
      <Reading />
      {nothing ? (types.length ? <Panel title="Nothing is live yet" description="Your tables list these kinds of things. Open one to say what is known about it and to send its entities to Review."><TypeList /></Panel> : <Panel><EmptyState icon={Boxes} title="No values yet" action={<Button title="Choose the columns entities are read from" asChild><Link to="/extraction">Go to Extraction</Link></Button>}>Values come from the columns of your tables. Choose under Extraction which columns give them.</EmptyState></Panel>) : <>
        {may && !progress?.running && !!data?.not_compared.length && (
          <Notice action={<ActionButton title="Reads the records and looks for the same things" size="sm" icon={<SearchCheck />} success="Reading has started" action={() => post('/api/entity-types/find', { types: data.not_compared.map(([slug]) => slug) })}
            ask={paid.length ? { title: 'Read their tables again?', description: `${paid.map((t) => t.title).join(', ')} are in a source that is paid by use, so this may cost money there.`, confirmLabel: 'Read them' } : undefined}>Compare</ActionButton>}>
            Not compared since the server started: {data.not_compared.slice(0, 4).map(([, title]) => title).join(', ')}{data.not_compared.length > 4 && ` and ${data.not_compared.length - 4} more kinds`}. Duplicates among them are not listed as ambiguous.
          </Notice>
        )}
        <div className="grid items-start gap-5 lg:grid-cols-[15rem_minmax(0,1fr)]">
        <aside className="flex flex-col gap-3 lg:sticky lg:top-4">
          <ToggleGroup type="single" variant="outline" size="sm" aria-label="Entities or dictionaries" value={read || 'all'} onValueChange={(v) => { if (v) { set({ read: v === 'all' ? '' : v, list: '' }); done(); } }}>
            <ToggleGroupItem value="all">All</ToggleGroupItem><ToggleGroupItem value="entity">Entities</ToggleGroupItem><ToggleGroupItem value="dictionary">Dictionaries</ToggleGroupItem>
          </ToggleGroup>
          <Lists kinds={kinds} codes={codes} list={list} title={kind?.title} onChoose={(v) => { set({ list: v }); done(); }} />
        </aside>
        <div className="flex min-w-0 flex-col gap-5">
        {list && kind && <ReadAs list={list} title={kind.title} codes={isCodes} />}
        {read !== 'dictionary' && !isCodes && <Tabs value={state || 'all'} onValueChange={(v) => { set({ state: v === 'all' ? '' : v }); done(); }}>
          <TabsList aria-label="Which entities" className="no-scrollbar max-w-full justify-start overflow-x-auto">
            {STATES.filter(([v]) => v !== 'absent' || v === state || !!data?.counts.absent).map(([v, label, about]) => <TabsTrigger key={v} value={v || 'all'} title={about || undefined} className="flex-none px-3">{label}{data && <span className="text-muted-foreground tabular-nums">{fmtNum(data.counts[v || 'all'])}</span>}</TabsTrigger>)}
          </TabsList>
        </Tabs>}
        <Toolbar>
          <SearchInput label="Search values" value={text} onValueChange={(v) => { setText(v); setOffset(0); }} />
          <Choice className="lg:hidden" title="Only the values of one list" label="List" value={list} onValueChange={(v) => { set({ list: v }); done(); }} options={[{ value: '', label: 'All lists' }, ...kinds.map(([k, n]) => ({ value: k.list, label: `${k.title} (${fmtNum(n)})` })), ...(list && !kinds.some(([k]) => k.list === list) ? [{ value: list, label: kind?.title ?? 'This type' }] : [])]} />
          {source && <Badge variant="secondary" asChild><Tip text="Remove this filter"><button type="button" onClick={() => set({ source: '' })}>{source} ×</button></Tip></Badge>}
          {STATES.find(([v]) => v === state)?.[2] && <span className="text-muted-foreground text-xs">{STATES.find(([v]) => v === state)![2]}</span>}
        </Toolbar>
        {error ? <Notice tone="error">{error.message}</Notice> : !data ? <Loading><TableRows rows={8} /></Loading> : (
          <Panel flush>
            <Table>
              <TableHeader><TableRow className="hover:bg-transparent">
                <TableHead className="w-10"><Checkbox title="Select or clear all that are shown" aria-label="Select all shown" checked={rows.length > 0 && rows.every((e) => chosen.has(e.iri)) ? true : chosen.size ? 'indeterminate' : false} onCheckedChange={(v) => setChosen(v === true ? new Map([...chosen, ...rows.map((e) => [e.iri, e] as const)]) : new Map())} /></TableHead>
                <TableHead>Value</TableHead><TableHead className="max-sm:hidden">List</TableHead><Tip text="Sources with a table or column of its names. Its page also has the rows that point to it."><TableHead className="max-md:hidden">Listed in</TableHead></Tip>{state === 'ambiguous' ? <TableHead>May be</TableHead> : <TableHead>External links</TableHead>}
              </TableRow></TableHeader>
              <TableBody className={isPlaceholderData ? 'opacity-60' : undefined}>
                {rows.map((e) => (
                  <TableRow key={e.iri} data-state={chosen.has(e.iri) ? 'selected' : undefined} className="[&>td]:align-middle">
                    <TableCell><Checkbox title={`Select ${e.name}`} aria-label={`Select ${e.name}`} checked={chosen.has(e.iri)} onCheckedChange={(v) => toggle(e, v === true)} /></TableCell>
                    <TableCell className="min-w-32 whitespace-normal"><Link className="link font-medium wrap-break-word" {...resourceLink(e.iri)}>{e.name}</Link>{e.aliases > 0 && <span className="text-muted-foreground ml-2 text-xs">{count(e.aliases, 'other name')}</span>}<span className="text-muted-foreground block text-xs sm:hidden">{e.kind.title}</span></TableCell>
                    <TableCell className="text-muted-foreground max-sm:hidden">{e.kind.title}</TableCell>
                    <TableCell className="text-muted-foreground tabular-nums max-md:hidden"><Tip text={e.sources.join('\n')}><span>{e.sources.length ? count(e.sources.length, 'source') : '—'}</span></Tip></TableCell>
                    <TableCell className="whitespace-normal">{state === 'ambiguous' ? <Doubts e={e} may={may} decide={decide} compare={setComparing} /> : e.state === 'ambiguous' ? <Badge variant="warning" asChild><Tip text="It might be the same as another one. Shows all that are not sure."><button type="button" onClick={() => set({ state: 'ambiguous' })}>Ambiguous</button></Tip></Badge> : e.links.length ? <span className="flex flex-wrap gap-1">{e.links.map((l) => <Badge key={l} variant="secondary">{l}</Badge>)}</span> : <span className="text-muted-foreground">—</span>}</TableCell>
                  </TableRow>
                ))}
                {!rows.length && <TableRow className="hover:bg-transparent"><TableCell colSpan={5} className="text-muted-foreground py-10 text-center">{state === 'ambiguous' && !text ? (data.not_compared.length ? 'Not known until they are compared.' : 'No question is open.') : state === 'linked' && !text ? 'Nothing is linked yet. Use “Find more about them”.' : 'No value matches.'}</TableCell></TableRow>}
              </TableBody>
            </Table>
            <Pager offset={offset} size={PAGE} total={data.total} onOffset={setOffset} />
          </Panel>
        )}
        </div>
        </div>
      </>}
      {list && kind && !isCodes && !many.length && !progress?.running && <KindQuestions list={list} title={kind.title} />}
      {many.length > 0 && (
        <div role="region" aria-label="Selected entities" className="bg-popover sticky bottom-4 z-10 flex max-w-full flex-wrap items-center gap-2 self-center rounded-xl border px-4 py-2.5 shadow-lg">
          <p className="mr-2 font-medium tabular-nums">{many.length === 1 ? <span className="inline-block max-w-60 truncate align-bottom">{many[0]!.name}</span> : `${fmtNum(many.length)} selected`}</p>
          {many.length > 1 && many.length <= 20 && !someCodes && <Button title="Puts the selected ones side by side" size="sm" onClick={() => setComparing(many.map((e) => e.iri))}><ScanSearch />Compare</Button>}
          {many.length === 1 && can('review') && <Button title="Adds another way this is written" size="sm" variant="outline" onClick={() => setNaming(many[0]!)}>Add name</Button>}
          {can('review') && same && !someCodes && <Button title="Looks for the selected ones elsewhere, for example in Wikidata" asChild size="sm" variant="outline"><Link to="/linking" search={{ list: many[0]!.kind.list }} state={{ only: many.map((e) => e.iri) }}><Globe />Find more</Link></Button>}
          {many.length <= 2 && <Button title="Shows them in the graph" asChild size="sm" variant="outline"><Link to="/graph" search={many.length === 1 ? { focus: many[0]!.iri } : { from: many[0]!.iri, to: many[1]!.iri }}><GraphStar />{many.length === 1 ? 'Graph' : 'How they connect'}</Link></Button>}
          <Button title="Selects nothing any more" size="sm" variant="ghost" onClick={done}>Clear</Button>
        </div>
      )}
      <SidePanel open={!!comparing} onOpenChange={() => setComparing(null)} title={`Compare ${fmtNum(comparing?.length ?? 0)} entities`} description="What each of your sources says about them." className="data-[side=right]:sm:max-w-3xl">
        {comparing && <Suspense fallback={<Loading><TableRows rows={6} columns={3} /></Loading>}><CompareEntities iris={comparing} footer={may && (!many.length || same) && <div className="flex flex-wrap gap-2">
          <ActionButton title="Puts them together. The change waits in Review." variant="default" icon={<Check />} action={() => decide(comparing, true)} success="Put together. The change waits in Review." onDone={() => { setComparing(null); done(); }}>They are the same</ActionButton>
          <ActionButton title="Keeps them apart. It is not asked again." icon={<X />} action={() => decide(comparing, false)} success="Kept apart. It is not asked again." onDone={() => { setComparing(null); done(); }}>They are different</ActionButton>
        </div>} /></Suspense>}
      </SidePanel>
      <SidePanel open={typing} onOpenChange={setTyping} title="Types and properties" description="The kinds of things in your sources. Open one to see and change what is known about it."><TypeList /></SidePanel>
      <SidePanel open={!!naming} onOpenChange={() => setNaming(null)} title={`Another name for ${naming?.name ?? ''}`}>{naming && <NameForm member={naming} onDone={() => setNaming(null)} />}</SidePanel>
    </SectionPage>
  );
}

/** The lists, with how many values each has here. A wide screen shows them; a narrow one has the choice above the table. */
function Lists({ kinds, codes, list, title, onChoose }: { kinds: EntityList['kinds']; codes: Set<string>; list: string; title?: string; onChoose: (list: string) => void }) {
  const all = kinds.reduce((n, [, found]) => n + found, 0);
  const rows: [string, string, number][] = [['', 'All values', all], ...kinds.map(([k, n]): [string, string, number] => [k.list, k.title, n]), ...(list && !kinds.some(([k]) => k.list === list) ? [[list, title ?? 'This list', 0] as [string, string, number]] : [])];
  return (
    <nav aria-label="Lists" className="hidden max-h-[65svh] flex-col gap-0.5 overflow-y-auto lg:flex">
      {rows.map(([id, name, n]) => (
        <Button key={id} title={codes.has(id) ? 'A dictionary' : undefined} variant={id === list ? 'secondary' : 'ghost'} size="sm" aria-current={id === list ? 'true' : undefined} className="w-full shrink-0 justify-between gap-3 font-normal" onClick={() => onChoose(id)}>
          <span className="truncate">{name}</span><span className="text-muted-foreground tabular-nums">{fmtNum(n)}</span>
        </Button>
      ))}
    </nav>
  );
}

/** Where the chosen list comes from, what its values are read as, and the way into the graph. */
function ReadAs({ list, title, codes }: { list: string; title: string; codes: boolean }) {
  const { can } = useSession();
  const { busy, choose } = useExtract();
  const { data } = useQuery(query<{ columns: Extract[] }>('/api/extraction'));
  const columns = (data?.columns ?? []).filter((c) => c.of?.list === list && (c.now === 'entity' || c.now === 'dictionary'));
  return (
    <Panel title={title} actions={<>
      {codes && <Button title="Names and meanings of its entries" size="sm" variant="outline" asChild><Link to="/entities" search={{ set: list }}><ListTree />Edit entries</Link></Button>}
      <Button title="Shows the list with the tables that use it" size="sm" variant="outline" asChild><Link to="/graph" search={{ focus: list }}><GraphStar />Show in graph</Link></Button>
    </>}>
      {!!columns.length && <ul className="flex flex-col gap-2">{columns.map((c) => (
        <li key={c.iri} className="flex flex-wrap items-center gap-x-4 gap-y-1">
          <span className="font-mono text-xs">{c.table_title}.{c.column}</span>
          <span className="flex items-center gap-2"><span className="text-muted-foreground text-xs">Read as</span><ExtractChoice bare e={c} busy={busy === c.iri} disabled={!can('review') || !!busy} onChoose={(as) => choose(c, as)} /></span>
        </li>
      ))}</ul>}
    </Panel>
  );
}

function Doubts({ e, may, decide, compare }: { e: EntityEntry; may: boolean; compare: (iris: string[]) => void; decide: (iris: string[], same: boolean) => Promise<unknown> }) {
  return (
    <ul className="flex flex-col gap-2">
      {e.doubts.slice(0, 3).map((d, i) => (
        <li key={i} className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <span className="min-w-0">{d.with ? <Link className="link" {...resourceLink(d.with.iri)}>{d.with.name}</Link> : <Link className="link" to="/linking" search={{ list: e.kind.list }}>One of several</Link>}<span className="text-muted-foreground block text-xs">{d.why}</span></span>
          {d.with && <span className="ml-auto flex gap-1">
            <Button title="Puts the two side by side" size="xs" variant="ghost" aria-label={`Compare ${e.name} with ${d.with.name}`} onClick={() => compare([e.iri, d.with!.iri])}><ScanSearch />Compare</Button>
            {may && <>
            <ActionButton title="Both are one and the same. The change waits in Review." size="xs" icon={<Check />} aria-label={`${e.name} and ${d.with.name} are the same`} action={() => decide([e.iri, d.with!.iri], true)} success="Put together. The change waits in Review.">Same</ActionButton>
            <ActionButton title="They are not the same. It is not asked again." size="xs" variant="ghost" icon={<X />} aria-label={`${e.name} and ${d.with.name} are different`} action={() => decide([e.iri, d.with!.iri], false)}>Different</ActionButton></>}
          </span>}
        </li>
      ))}
      {e.doubts.length > 3 && <li className="text-muted-foreground text-xs">and {e.doubts.length - 3} more</li>}
    </ul>
  );
}
