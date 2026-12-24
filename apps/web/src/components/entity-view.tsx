// The page of one entity, the same from wherever it is opened: what is known, how it is connected,
// which rows are about it, what that rests on and what changed.
import { linkFor, resourceLink } from '@/lib/iri';
import { patch } from '@/lib/search';
import { getRouteApi, Link } from '@tanstack/react-router';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { ArrowLeft, ArrowRight, GraphStar, Check, Code2, Download, Globe, RotateCcw, X } from 'lucide-react';
import { Suspense, useState, type ReactNode } from 'react';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { CopyLine } from '@/components/code';
import { ThingActions, useThing } from '@/components/edit-thing';
import { SmartLink } from '@/components/links';
import { ListRows, Loading, TableRows } from '@/components/loading';
import { Delta, Details, EmptyState, Facts, Notice, Page, PageHeader, Panel, SearchInput } from '@/components/page';
import { askLink, QuestionList } from '@/components/questions';
import { PreviewTable } from '@/components/result-table';
import { Statements } from '@/components/statements';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Skeleton } from '@/components/ui/skeleton';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { get, post, query, request, url, useApi } from '@/lib/api';
import { count, download, fmtNum, fmtTime } from '@/lib/format';
import type { Counted, EntityChange, EntityHeld, EntityPage, EntityRelated, Named, Observed, Origin, QueryResult, Resource } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const TABS = [['overview', 'Overview'], ['relationships', 'Relationships'], ['data', 'Data'], ['evidence', 'Evidence'], ['history', 'History']] as const;
const ABOUT: Record<(typeof TABS)[number][0], string> = { overview: 'The most important facts', relationships: 'Everything it is connected to', data: 'The columns and rows that name it', evidence: 'Why this is known, and from where', history: 'What changed, and when' };
const RELATION: Record<string, string> = { exactMatch: 'the same', sameAs: 'the same', closeMatch: 'nearly the same', broadMatch: 'something broader', narrowMatch: 'something narrower', relatedMatch: 'related' };
const NONE = <span className="text-muted-foreground">—</span>;

const route = getRouteApi('/resource');

export function EntityView({ e }: { e: EntityPage }) {
  const { can } = useSession();
  const search = route.useSearch(), navigate = route.useNavigate();
  const thing = useThing(e.iri);
  const tab = (TABS.find(([id]) => id === search.tab) ?? TABS[0])[0], kind = e.kinds[0];
  const show = (id: string) => void navigate({ search: (now) => patch(now, { tab: id === 'overview' ? null : id }), replace: true, resetScroll: false });
  const relations = e.related.reduce((n, r) => n + r.total, 0);
  const counts: Partial<Record<(typeof TABS)[number][0], number>> = { relationships: relations, data: e.held.length + e.beyond.length };
  // What fits in a line stands in the facts; the rest is listed below them.
  const fact = (r: EntityRelated) => !r.incoming && r.total <= 3, connected = e.related.filter((r) => !fact(r));
  const known = [...e.identifiers, ...e.held.filter((h) => h.record).flatMap((h) => h.values.map((v) => `${v} (${h.table_title})`))];
  const rows = [...e.held.filter((h) => !h.record), ...e.beyond];
  const unknown = e.missing.filter((m) => m.property), link = e.missing.find((m) => !m.property);
  const sources = [...new Set([...e.held.map((h) => h.source_title), ...e.elsewhere.map((x) => x.source)])];
  // A fact from elsewhere stands next to what is said here, and alone where nothing is.
  const outside = e.elsewhere.flatMap((x) => x.facts.map((f) => ({ ...f, source: x.source })));
  const here = new Set([...e.facts, ...e.differing, ...e.related.filter(fact)].map((f) => f.property));
  const there = (property: string) => outside.filter((f) => f.own === property);
  const only = [...Map.groupBy(outside.filter((f) => !f.own || !here.has(f.own)), (f) => f.source + f.property).values()];
  const may = can('review') && can('query');
  const decide = (other: string, same: boolean) => post('/api/entities/same', { entities: [e.iri, other], same });
  return (
    <Page>
      <PageHeader back={{ link: { to: '/entities', search: { list: kind?.list } }, label: kind?.title ?? 'Values' }} title={e.name} description={e.note}
        meta={<>{e.kinds.map((k) => <Badge key={k.list} variant="secondary" asChild><Tip text={`Opens all: ${k.title}`}><Link to="/entities" search={{ list: k.list }}>{k.title}</Link></Tip></Badge>)}{[...new Set(e.elsewhere.map((x) => x.source))].map((s) => <Badge title="It is known there as well" key={s} variant="outline">{s}</Badge>)}</>}
        actions={<>
          <Button title="Shows what surrounds it in the graph" asChild variant="outline"><Link to="/graph" search={{ focus: e.iri }}><GraphStar />Explore graph</Link></Button>
          {can('query') && e.questions[0] && <Button title="Opens a query about it" asChild><Link {...askLink(e.questions[0])}><Code2 />Query data</Link></Button>}
          <ThingActions thing={thing} />
        </>} />
      <Tabs value={tab} onValueChange={show} className="gap-5">
        <TabsList className="no-scrollbar max-w-full justify-start overflow-x-auto">{TABS.map(([id, label]) => <TabsTrigger title={ABOUT[id]} key={id} value={id} className="flex-none px-3">{label}{!!counts[id] && <span className="text-muted-foreground tabular-nums">{fmtNum(counts[id])}</span>}</TabsTrigger>)}</TabsList>
        <TabsContent value="overview" className="flex min-w-0 flex-col gap-5">
          {e.doubts.map((d, i) => (
            <Notice key={i} tone="warning" title={d.with ? <>May be the same as <Link className="link" {...resourceLink(d.with.iri)}>{d.with.name}</Link></> : 'Several things elsewhere have this name'}
              action={d.with ? may && <span className="flex gap-1.5"><ActionButton title="Both are one and the same. The change waits in Review." size="sm" icon={<Check />} action={() => decide(d.with!.iri, true)} success="Put together. The change waits in Review.">Same</ActionButton><ActionButton title="They are not the same. It is not asked again." size="sm" variant="ghost" icon={<X />} action={() => decide(d.with!.iri, false)} success="Kept apart. It is not asked again.">Different</ActionButton></span> : <Button title="Opens the search there, to choose the right one" asChild size="sm" variant="outline"><Link to="/linking" search={{ list: kind?.list, provider: d.provider ?? undefined }}>Choose</Link></Button>}>{d.why}</Notice>
          ))}
          <Panel title="Facts">
            <Facts items={[
              ...[...Map.groupBy(e.facts.filter((f) => !e.differing.some((d) => d.property === f.property)), (f) => f.property).values()].map((all): [string, ReactNode] => [all[0]!.title, <Fact key={all[0]!.property} from={all[0]!.from} there={there(all[0]!.property)}>{all.map(value).join(', ')}</Fact>]),
              ...e.differing.map((d): [string, ReactNode] => [d.title, <span key={d.property}><Said said={d.said} /><There of={there(d.property)} /></span>]),
              ...e.related.filter(fact).map((r): [string, ReactNode] => [r.title, <Fact key={r.property} from={r.from} there={there(r.property)}><Names of={r.entries} /></Fact>]),
              ...only.map((all): [string, ReactNode] => [all[0]!.title, <Fact key={all[0]!.property + all[0]!.source} source={all[0]!.source}>{all.map((f, i) => <span key={f.value}>{i > 0 && ', '}{f.iri ? <SmartLink href={f.iri}>{f.value}</SmartLink> : value(f)}</span>)}</Fact>]),
              ['Also called', e.aliases.length ? e.aliases.slice(0, 6).join(', ') + (e.aliases.length > 6 ? ` and ${e.aliases.length - 6} more` : '') : NONE],
              ['Identifiers', known.length ? <span className="font-mono text-xs">{known.slice(0, 6).join(', ')}{known.length > 6 && ` +${known.length - 6}`}</span> : NONE],
              ['Sources', sources.length ? <Tip text="Shows the columns and rows about it"><button type="button" className="link text-left" onClick={() => show('data')}>{sources.join(', ')}</button></Tip> : NONE],
            ]} />
          </Panel>
          {unknown.length > 0 && <Panel title="Not known" description={`Most other ${kind?.title.toLowerCase() ?? 'entries'} have it.`}>
            <ul className="flex flex-col gap-2.5">{unknown.map((m) => <li key={m.property} className="flex flex-wrap gap-x-3"><span className="w-full sm:w-52">{m.title}</span><span className="text-muted-foreground min-w-0 flex-1 max-sm:basis-full">{fmtNum(m.have)} of {fmtNum(m.of)} have one.{m.from.length > 0 && <> It would come from <Columns of={m.from} />, which {m.from.length === 1 ? 'says' : 'say'} nothing usable about this one.</>}</span></li>)}</ul>
          </Panel>}
          {rows.length > 0 && <Panel title="Connected data" description="Rows about it, counted in their sources now." actions={<Button title="Shows the columns and rows about it" size="sm" variant="ghost" onClick={() => show('data')}>All<ArrowRight /></Button>}>
            <ul className="grid gap-x-8 gap-y-3 sm:grid-cols-2">{rows.slice(0, 12).map((h) => <Rows key={h.id} iri={e.iri} h={h} />)}</ul>
          </Panel>}
          {connected.length > 0 && <Panel title="Connected knowledge" actions={<Button title="Shows everything it is connected to" size="sm" variant="ghost" onClick={() => show('relationships')}>All<ArrowRight /></Button>}>
            <ul className="flex flex-col gap-2.5">{connected.slice(0, 6).map((r) => <li key={r.property + r.incoming + r.to?.list} className="flex flex-wrap gap-x-3"><span className="text-muted-foreground flex w-full items-center gap-1.5 sm:w-52">{r.incoming && <ArrowLeft className="size-3.5" aria-label="from" />}{label(r)}</span><span className="min-w-0 flex-1 max-sm:basis-full"><Names of={r.entries.slice(0, 5)} more={r.total - Math.min(5, r.entries.length)} /></span></li>)}</ul>
          </Panel>}
          <Panel title="From elsewhere" description={e.elsewhere.length ? undefined : `Nobody has linked it to anything outside your sources.${link ? ` ${fmtNum(link.have)} of ${fmtNum(link.of)} ${link.kind.toLowerCase()} are linked.` : ''}`} actions={can('review') && !!kind && <Button title="Looks for the same thing in other sources of knowledge" asChild size="sm" variant="outline"><Link to="/linking" search={{ list: kind.list }} state={{ only: [e.iri] }}><Globe />Find more</Link></Button>}>
            {e.elsewhere.map((x) => (
              <section key={x.iri} className="flex flex-col gap-3 not-first:border-t not-first:pt-4">
                <p><SmartLink href={x.iri} className="font-medium">{x.name}</SmartLink> <span className="text-muted-foreground">in {x.source}, {RELATION[x.relation] ?? x.relation}</span></p>
                {x.old.length > 0 && kind && x.provider && <Notice tone="warning" title="May be outdated" action={can('review') && <Button title="Shows what is different there now, before anything changes" asChild size="sm" variant="outline"><Link to="/linking" search={{ list: kind.list, provider: x.provider }} state={{ refresh: [e.iri] }}><RotateCcw />Read again</Link></Button>}>{x.old.slice(0, 4).join(', ')}{x.old.length > 4 && ` and ${x.old.length - 4} more`} were read long ago.</Notice>}
                <p className="text-muted-foreground text-xs">{[new Set(x.facts.map((f) => f.property)).size > 0 && count(new Set(x.facts.map((f) => f.property)).size, 'fact'), x.retrieved && `read ${fmtTime(x.retrieved)}`, x.licence?.includes('publicdomain/zero') ? 'free to use (CC0)' : x.licence].filter(Boolean).join(' · ')}</p>
              </section>
            ))}
          </Panel>
          {can('query') && e.questions.length > 0 && <Panel title="Ask about it" description="Each opens as a query you can run or change."><QuestionList questions={e.questions} /></Panel>}
        </TabsContent>
        <TabsContent value="relationships" className="flex min-w-0 flex-col gap-5">
          {e.related.length ? e.related.map((r) => <Related key={r.property + r.incoming + r.to?.list} iri={e.iri} r={r} />) : <Panel><EmptyState icon={GraphStar} title="Not connected to other entities yet">Connections come from the columns of its tables. They are listed under Sources, Relationships.</EmptyState></Panel>}
        </TabsContent>
        <TabsContent value="data" className="flex min-w-0 flex-col gap-5">
          {e.held.length ? [...e.held, ...e.beyond].map((h) => <Held key={h.id} iri={e.iri} h={h} />) : <Panel><EmptyState icon={Code2} title="No column names it">It was added by hand, or the column that named it is not extracted any more.</EmptyState></Panel>}
        </TabsContent>
        <TabsContent value="evidence" className="flex min-w-0 flex-col gap-5"><Evidence e={e} /></TabsContent>
        <TabsContent value="history"><Suspense fallback={<Loading><Panel><ListRows /></Panel></Loading>}><History iri={e.iri} /></Suspense></TabsContent>
      </Tabs>
    </Page>
  );
}

const label = (r: EntityRelated) => (r.incoming && r.to ? `${r.to.title} (${r.title.toLowerCase()})` : r.title);

/** Large amounts are easier to read in groups; 1987 may be a year. */
const value = (f: { value: string; number: boolean }) => { const n = Number(f.value); return f.number && Number.isFinite(n) && Math.abs(n) >= 10000 ? n.toLocaleString('en-GB', { maximumFractionDigits: 6 }) : f.value; };
type Outside = EntityPage['elsewhere'][number]['facts'][number] & { source: string };

function Columns({ of }: { of: Origin[] }) {
  const { base } = useSession();
  return <>{of.map((o, i) => <span key={o.column}>{i > 0 && ', '}<Link className="link" {...linkFor(o.column, base)}>{o.name}</Link></span>)}</>;
}

/** A value and who says it. */
function Fact({ from = [], source, there = [], children }: { from?: Origin[]; source?: string; there?: Outside[]; children: ReactNode }) {
  const said = source ?? [...new Set(from.map((o) => o.source_title))].join(', ');
  return <span className="flex flex-col gap-0.5"><span>{children}</span>{said && <Tip text={from.map((o) => o.name).join(', ') || undefined}><span className="text-muted-foreground text-xs">{said}</span></Tip>}<There of={there} /></span>;
}

function There({ of }: { of: Outside[] }) {
  return [...Map.groupBy(of, (f) => f.source)].map(([source, all]) => <span key={source} className={all[0]!.agrees === false ? 'text-warning text-xs' : 'text-muted-foreground text-xs'}>{source} says {all.map(value).join(', ')}{all[0]!.agrees === false && '. That is very different.'}</span>);
}

const readable = (table: string) => (/^[a-z][a-z_]*$/.test(table) ? table[0]!.toUpperCase() + table.slice(1).replaceAll('_', ' ') : table);

/** How many rows of a table belong to it. Its source counts them; one that costs money only when asked. */
function Rows({ iri, h }: { iri: string; h: EntityHeld }) {
  const { can } = useSession();
  const [pay, setPay] = useState(false);
  const { data, error } = useQuery({ ...query<Counted>(url('/api/entity/count', { iri, of: h.id, pay: pay ? 'true' : undefined }), { live: false }), enabled: can('query') && (!h.paid || pay), retry: false });
  const how = h.way && !h.way.record ? `by way of ${readable(h.way.title)}` : (h.way?.column ?? h.column).replaceAll('_', ' ');
  return (
    <li className="flex items-baseline justify-between gap-3">
      <span className="min-w-0"><Tip text="Opens the table"><Link className="link" {...resourceLink(h.table_iri)}>{readable(h.table_title)}</Link></Tip><span className="text-muted-foreground block truncate text-xs">{how} · {h.source_title}</span></span>
      {can('query') && <span className="shrink-0 text-base tabular-nums">{
        error ? <Tip text={error.message}><span className="text-muted-foreground text-xs">not available</span></Tip>
          : data?.state === 'rows' ? fmtNum(data.rows)
          : data?.state === 'slow' ? <Tip text="The source needed more than 15 seconds. Open it as a query to wait for it."><span className="text-muted-foreground text-xs">takes too long</span></Tip>
          : h.paid && !pay ? <Button title={`Counts them once. ${h.source_title} is paid by use.`} size="xs" variant="outline" onClick={() => setPay(true)}>Count</Button>
          : <Skeleton className="inline-block h-4 w-10" />
      }</span>}
    </li>
  );
}

/** What several sources say, each with where it is from. */
function Said({ said }: { said: Observed[] }) {
  const { base } = useSession();
  return (
    <span className="flex flex-col gap-0.5">{said.map((o) => <span key={o.column + o.value} className={o.counts ? 'font-medium' : undefined}>{o.value} <span className="text-muted-foreground text-xs font-normal"><Link className="link" {...linkFor(o.column, base)}>{o.name}</Link> in {o.source_title}{o.counts && ', counts'}</span></span>)}
      {!said.some((o) => o.counts) && <span className="text-warning text-xs">The sources disagree. Choose which column counts on the page of its type.</span>}</span>
  );
}

function Names({ of, more = 0 }: { of: Named[]; more?: number }) {
  return <>{of.map((x, i) => <span key={x.iri}>{i > 0 && ', '}<Link className="link" {...resourceLink(x.iri)}>{x.name}</Link></span>)}{more > 0 && <span className="text-muted-foreground"> and {fmtNum(more)} more</span>}</>;
}

function Related({ iri, r }: { iri: string; r: EntityRelated }) {
  const [limit, setLimit] = useState(r.entries.length);
  const [text, setText] = useState('');
  const asked = limit > r.entries.length || !!text.trim();
  const { data, isFetching } = useQuery({ ...query<{ entries: Named[]; total: number }>(url('/api/entity/related', { iri, property: r.property, incoming: String(r.incoming), list: r.to?.list, q: text.trim(), limit: String(Math.max(limit, 25)) })), enabled: asked, placeholderData: keepPreviousData });
  const entries = asked ? data?.entries ?? r.entries : r.entries, total = asked ? data?.total ?? r.total : r.total;
  return (
    <Panel title={label(r)} description={count(total, 'entity', 'entities')} actions={r.total > 25 && <SearchInput label="Find by name" value={text} onValueChange={setText} />}>
      <ul className="grid gap-x-6 gap-y-1.5 sm:grid-cols-2 lg:grid-cols-3">{entries.map((x) => <li key={x.iri} className="min-w-0 truncate"><Tip text={x.name}><Link className="link" {...resourceLink(x.iri)}>{x.name}</Link></Tip></li>)}</ul>
      {!entries.length && <p className="text-muted-foreground">Nothing matches.</p>}
      {entries.length < total && <Button title="Show more of them" size="sm" variant="ghost" className="self-start" disabled={isFetching} onClick={() => setLimit(Math.max(limit, 25) + 75)}>Show more</Button>}
    </Panel>
  );
}

const valuesOf = (h: EntityHeld) => h.values.slice(0, 5).join(', ') + (h.values.length > 5 ? ` +${h.values.length - 5}` : '');

function Held({ iri, h }: { iri: string; h: EntityHeld }) {
  const { base, can } = useSession();
  const [open, setOpen] = useState(false);
  const { data, error } = useQuery({ ...query<{ sql: string; rows: QueryResult }>(url('/api/entity/rows', { iri, column: h.id }), { live: false }), enabled: open, retry: false });
  return (
    <Panel title={<Link className="link" {...linkFor(h.table_iri, base)}>{h.table_title}</Link>} description={h.way ? <>{h.source_title} · its <span className="font-mono">{h.column}</span> points at rows of {h.way.title} {h.way.record ? 'that are it' : <>where <span className="font-mono">{h.way.column}</span> names it</>}</> : <>{h.source_title} · <span className="font-mono">{h.column}</span> is {valuesOf(h)}</>}
      actions={can('query') && <>{data && <Button title="Opens the query behind these rows" asChild size="sm" variant="ghost"><Link to="/query" search={{ lang: 'sql' }} state={{ sql: data.sql }}><Code2 />Open in Query</Link></Button>}<Button title={open ? 'Hide the rows' : 'Reads the rows about it live from the source'} size="sm" variant="outline" aria-expanded={open} onClick={() => setOpen(!open)}>{open ? 'Hide rows' : 'Show rows'}</Button></>}>
      {open && (error ? <Notice tone="error">{error.message}</Notice> : data ? <PreviewTable result={data.rows} /> : <Loading><TableRows bare rows={3} /></Loading>)}
    </Panel>
  );
}

function Evidence({ e }: { e: EntityPage }) {
  const { base } = useSession();
  const facts = [...Map.groupBy(e.facts, (f) => f.property).values()].map((all) => ({ key: all[0]!.property, title: all[0]!.title, value: all.map((f) => f.value).join(', '), from: all[0]!.from ?? [] }));
  const said = [...facts, ...e.related.map((r) => ({ key: r.property + r.incoming + r.to?.list, title: label(r), value: r.entries.slice(0, 3).map((x) => x.name).join(', ') + (r.total > 3 ? ` and ${fmtNum(r.total - 3)} more` : ''), from: r.from }))];
  return (
    <>
      <Panel title="Why these rows are about it">
        {e.held.length ? <ul className="flex flex-col divide-y">{e.held.map((h) => (
          <li key={h.column_iri + h.through} className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 py-2.5 first:pt-0 last:pb-0">
            <Link className="link font-mono text-xs wrap-anywhere" {...linkFor(h.table_iri, base)}>{h.table}.{h.column}</Link>
            <span className="text-muted-foreground text-xs">{h.record ? 'Each row of the table is one of them; its key was matched.' : h.through ? `It holds the key of ${h.through}, which is matched there.` : 'Its values are read with this list.'} <span className="font-mono">{valuesOf(h)}</span></span>
          </li>
        ))}</ul> : <p className="text-muted-foreground">No column names it.</p>}
      </Panel>
      {said.length > 0 && <Panel title="Where the facts come from"><ul className="flex flex-col divide-y">{said.map((f) => (
        <li key={f.key} className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 py-2.5 first:pt-0 last:pb-0">
          <span className="min-w-0 wrap-anywhere"><span className="text-muted-foreground">{f.title}</span> {f.value}</span>
          <span className="text-muted-foreground text-xs wrap-anywhere">{f.from.length ? f.from.map((o, i) => <span key={o.column}>{i > 0 && ', '}<Link className="link font-mono" {...linkFor(o.column, base)}>{o.name}</Link> in {o.source_title}</span>) : 'From a person or an import. History says who and when.'}</span>
        </li>
      ))}</ul></Panel>}
      {e.elsewhere.length > 0 && <Panel title="Linked to"><ul className="flex flex-col gap-1.5">{e.elsewhere.map((x) => <li key={x.iri} className="wrap-anywhere"><SmartLink href={x.iri}>{x.iri}</SmartLink> <span className="text-muted-foreground text-xs">{RELATION[x.relation] ?? x.relation}{x.retrieved && `, read ${fmtTime(x.retrieved)}`}</span></li>)}</ul></Panel>}
      <Details label="Technical details (RDF)"><Suspense fallback={<Loading><ListRows rows={4} /></Loading>}><Technical iri={e.iri} /></Suspense></Details>
    </>
  );
}

export const FORMATS: [name: string, accept: string, extension: string][] = [['JSON-LD', 'application/ld+json', 'jsonld'], ['Turtle', 'text/turtle', 'ttl']];
export function Downloads({ iri }: { iri: string }) {
  const { base } = useSession();
  return iri.startsWith(base) && FORMATS.map(([name, accept, ext]) => (
    <ActionButton key={ext} icon={<Download />} title={`Dereference this IRI with Accept: ${accept}`}
      action={async () => download(`${iri.split('/').filter(Boolean).pop()}.${ext}`, await (await request(url('/api/rdf', { iri }), { headers: { Accept: accept } })).arrayBuffer(), accept)}>{name}</ActionButton>
  ));
}

function Technical({ iri }: { iri: string }) {
  const r = useApi<Resource>(url('/api/resource', { iri }));
  return <div className="flex flex-col gap-4"><CopyLine label="IRI" text={iri} /><div className="flex flex-wrap gap-2"><Downloads iri={iri} /></div><Statements resource={{ ...r, iri }} /></div>;
}

function History({ iri }: { iri: string }) {
  const first = useApi<{ changes: EntityChange[]; before: number | null }>(url('/api/entity/history', { iri }));
  const [older, setOlder] = useState<{ changes: EntityChange[]; before: number | null }>();
  const changes = [...first.changes, ...(older?.changes ?? [])], before = older ? older.before : first.before;
  const more = async () => { const r = await get<{ changes: EntityChange[]; before: number | null }>(url('/api/entity/history', { iri, before: String(before) })); setOlder({ changes: [...(older?.changes ?? []), ...r.changes], before: r.before }); };
  return (
    <Panel title="Changes" description="Published revisions that changed something about it.">
      {changes.length ? <ul className="flex flex-col divide-y">{changes.map((c) => (
        <li key={c.revision} className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-0.5 py-2.5 first:pt-0 last:pb-0"><span className="min-w-0 wrap-anywhere">{c.message}<span className="text-muted-foreground block text-xs">r{c.revision} · {c.by.replace(/^human:/, '')} · <time dateTime={c.at}>{fmtTime(c.at)}</time></span></span><Delta added={c.added} removed={c.removed} /></li>
      ))}</ul> : <p className="text-muted-foreground">{before ? `Nothing since revision ${before}.` : 'No revision is kept that changed it.'}</p>}
      {before != null && before > 1 && <ActionButton title="Looks at the revisions before these" size="sm" variant="ghost" className="self-start" action={more}>Look further back</ActionButton>}
    </Panel>
  );
}
