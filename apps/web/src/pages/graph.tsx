import { patch, type Patch } from '@/lib/search';
import { getRouteApi, Link } from '@tanstack/react-router';
import { useQuery } from '@tanstack/react-query';
import { cn } from 'cn';
import { ArrowLeft, ArrowRight, Boxes, ChevronDown, ChevronUp, ExternalLink, GitMerge, Layers, Maximize, Minus, Network, Plus, Route, Waypoints, X } from 'lucide-react';
import { Suspense, useEffect, useMemo, useRef, useState, type Ref } from 'react';
import { flushSync } from 'react-dom';
import { toast } from 'sonner';
import { useSession } from '@/app/session';
import { useAction } from '@/components/action';
import { Choice, onSubmit } from '@/components/form';
import { hasPublished, useFirstSteps } from '@/components/get-started';
import { SmartLink } from '@/components/links';
import { Details, EmptyState, Notice, SearchInput } from '@/components/page';
import { Statements } from '@/components/statements';
import { WayPicker } from '@/components/way-picker';
import { Working } from '@/components/working';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { ButtonGroup } from '@/components/ui/button-group';
import { Label } from '@/components/ui/label';
import { Switch } from '@/components/ui/switch';
import { Toggle } from '@/components/ui/toggle';
import { ListRows, Loading } from '@/components/loading';
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group';
import { Card, CardAction, CardContent, CardHeader, CardTitle } from '@/components/ui/card';
import { layerColor } from '@/graph/color';
import { fold, useFolded } from '@/graph/folded';
import { createGraphView } from '@/graph/graphview.js';
import { kindsOf, wayOf } from '@/graph/perspectives';
import { get, url, useApi, query } from '@/lib/api';
import { count, fmtNum } from '@/lib/format';
import { shortIri, linkFor, resourceLink } from '@/lib/iri';
import type { KnowledgeGraph, Resource, Severity, Step } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

export interface GraphNode { id: string; /** Of a kind of thing. */ sources?: string[]; slug?: string | null; label: string; layer: number; domain: string | null; /** Other domains that include it. */ also?: string[]; kind: string; roles?: string[]; degree: number; holds: number; /** How much is behind it that is not drawn. */ more?: number; }
export interface GraphData { revision: number; nodes: GraphNode[]; edges: [number, number, string][]; layers: { slug: string; title: string; nodes: number }[]; rules: { iri: string; title: string; severity: Severity; targets: number[] }[]; detail: 'everything' | 'tables' | 'domains'; truncated: boolean; total: number; unused: number; domains: string[] }
type Mode = 'network' | 'stacked';
interface View {
  setMode(mode: Mode): void; select(index: number): void; reframe(): void; /** What is drawn stays in place while `change` resizes the canvas. */ hold(change: () => void): void; selectId(id: string): void; setLayerVisible(layer: number, on: boolean): void; find(text: string): GraphNode | null;
  reset(): void; zoomBy(factor: number): void; setRuleOverlay(on: boolean): void; positions(): Map<string, [number, number]>; state(): State | null; destroy(): void;
}
/** Camera and selection, which the view of the same graph with more nodes goes on with. */
interface State { selected: string | null }
interface ViewOptions { covered: () => { left: number; top: number; bottom: number }; holds: (node: GraphNode) => string; mode: Mode; hidden: Set<number>; positions: Map<string, [number, number]> | null; resume: State | null; /** Whether selecting it draws more. */ grows: (node: GraphNode) => boolean; onSelect: (node: GraphNode | null) => void; /** Clicked while it is selected. */ onAgain: (node: GraphNode) => void }
const createView = createGraphView as unknown as (host: HTMLElement, data: GraphData, options: ViewOptions) => View;

const DETAILS = [{ value: '', label: 'Automatic detail' }, { value: 'domains', label: 'Domains' }, { value: 'tables', label: 'Tables and lists' }, { value: 'everything', label: 'Every column and entry' }];
const ENTITIES = 2;
/** The address holds this many opened nodes; the first ones fold again. */
const OPENED = 40;
const listed = (open: string) => open.split(' ').filter(Boolean);
/** What is folded into a node, in words. */
const holds = (n: GraphNode) => (n.kind === 'Group' ? count(n.holds, 'item') : n.layer === ENTITIES || n.kind === 'Kind' ? count(n.holds, 'entry', 'entries') : count(n.holds, 'column'));

const route = getRouteApi('/graph');

export default function Graph() {
  const { base, status } = useSession();
  const search = route.useSearch(), navigate = route.useNavigate();
  const domain = search.domain ?? '', focus = search.focus ?? '', detail = search.detail ?? '', layer = search.layer ?? null;
  const from = search.from ?? '', to = search.to ?? '', way = !!from && !!to;
  // The model comes first. Anything that only the model has opens it, too.
  const model = !way && (search.view !== 'knowledge' || !!(domain || focus || detail || layer !== null || search.mode));
  const mode: Mode = model && search.mode === 'stacked' ? 'stacked' : 'network';
  const opened = model ? search.open ?? '' : '';
  const start = { domain, focus, detail: focus ? '' : detail };
  // With other nodes opened it is still the same graph: the view goes on from where it is.
  const around = way ? url('/api/entity/way', { from, to }) : model ? url('/api/graph', start) : '/api/graph/knowledge';
  const path = opened ? url('/api/graph', { ...start, open: opened }) : around;
  // Drawn again only for a new revision; other live events leave the canvas alone.
  const { data: answer, error, isPlaceholderData } = useQuery({ ...query<{ of: string; is: unknown }>(path, { live: false }), queryFn: async () => ({ of: around, is: await get(path) }), queryKey: ['graph', path, status.revision], placeholderData: (previous) => previous });
  const data = useMemo(() => {
    if (!answer) return undefined;
    return answer.of === '/api/graph/knowledge' ? kindsOf(answer.is as KnowledgeGraph) : answer.of.startsWith('/api/entity/way') ? wayOf((answer.is as { steps: Step[] }).steps, status.revision) : answer.is as GraphData;
  }, [answer]);
  const host = useRef<HTMLDivElement>(null);
  const legend = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const view = useRef<View | null>(null);
  const positions = useRef<Map<string, [number, number]> | null>(null);
  const before = useRef<{ of: string; state: State | null } | null>(null);
  const [selected, setSelected] = useState<GraphNode | null>(null);
  const [hidden, setHidden] = useState<Set<number> | null>(null);
  const [overlay, setOverlay] = useState(false);
  const [term, setTerm] = useState('');
  const [connecting, setConnecting] = useState(false);
  const folded = useFolded();
  const first = useFirstSteps().next;
  const { run, pending } = useAction();
  // A plane opened from the overview shows alone at first.
  const off = hidden ?? new Set(layer !== null && data ? data.layers.map((_, i) => i).filter((i) => String(i) !== layer) : []);
  const latest = useRef({ mode, off, overlay, opened });
  latest.current = { mode, off, overlay, opened };

  useEffect(() => {
    if (!host.current || !data?.nodes.length || !answer) return;
    const resume = before.current?.of === answer.of ? before.current.state : null;
    let resuming = !!resume?.selected; // what was selected stays so; that is no click on it
    const v = createView(host.current, data, { covered, holds, mode: latest.current.mode, hidden: latest.current.off, positions: positions.current, resume, grows: (n) => !resuming && grows(n), onSelect: (n) => { setSelected(n); if (n && !resuming) unfold(n); }, onAgain: (n) => unfold(n, true) });
    view.current = v;
    if (latest.current.overlay) v.setRuleOverlay(true);
    if (resume?.selected) v.selectId(resume.selected); else if (focus && !resume) v.selectId(focus);
    resuming = false;
    return () => { positions.current = v.positions(); before.current = { of: answer.of, state: v.state() }; v.destroy(); view.current = null; setSelected(null); };
  }, [data, focus]);
  useEffect(() => { view.current?.setMode(mode); }, [mode]);
  // The details now have their size, and Escape closes them.
  useEffect(() => {
    if (!selected) return;
    view.current?.reframe();
    const close = (e: KeyboardEvent) => { if (e.key === 'Escape' && !e.defaultPrevented && !(e.target as HTMLElement).closest('input, [role=dialog], [role=listbox], [role=menu]')) view.current?.select(-1); };
    document.addEventListener('keydown', close);
    return () => document.removeEventListener('keydown', close);
  }, [selected]);
  /** How much of the canvas the planes and, on small screens, the details lie over. */
  function covered() {
    const over = panel.current && !useFolded.getState().details && getComputedStyle(panel.current).position === 'absolute';
    return { top: legend.current?.offsetHeight ? legend.current.offsetHeight + 12 : 0, left: legend.current?.offsetWidth ? legend.current.offsetWidth + 12 : 0, bottom: over ? panel.current!.offsetHeight + 12 : 0 };
  }

  const update = (more: Patch<typeof search>) => void navigate({ search: (now) => patch(now, more), replace: true });
  /** A click on it for the first time draws more. */
  function grows(n: GraphNode) { return !!n.more && n.id !== focus && !listed(latest.current.opened).includes(n.id); }
  /** Draws what is behind a node next to it; once more, the next ones. */
  function unfold(n: GraphNode, again = false) {
    if (again ? n.more : grows(n)) update({ open: [...listed(latest.current.opened), n.id].slice(-OPENED).join(' ') });
  }
  function showLayer(i: number, on: boolean) { const next = new Set(off); if (on) next.delete(i); else next.add(i); setHidden(next); view.current?.setLayerVisible(i, on); }

  const foldNow = (patch: Parameters<typeof fold>[0]) => { const change = () => flushSync(() => fold(patch)); if (view.current) view.current.hold(change); else change(); if (covered().bottom) view.current?.reframe(); };

  const domains = data?.domains ?? [];
  const choices = domain && !domains.includes(domain) ? [...domains, domain] : domains;
  function open(i: number) { const l = data!.nodes[i]!.layer; if (off.has(l)) showLayer(l, true); view.current?.select(i); }

  /** Selects what is drawn, and opens the neighbourhood of what is not. */
  function find() {
    const text = term.trim();
    if (!text || view.current?.find(text)) return;
    void run(() => get<{ iri: string; label: string }[]>(url('/api/search', { q: text })), { onDone: (hits) => (hits[0] ? update({ focus: hits[0].iri, domain: null, open: null }) : toast.info(`Nothing is called “${text}”`)) });
  }

  return (
    <div className="flex h-[calc(100svh-3rem)] min-h-[32rem] flex-col">
      {/* One row; with less room the labels go first, then the search and the choices get a second row. */}
      <div className="@container border-b"><div className="flex flex-wrap items-center gap-2 px-4 py-2.5 @max-sm:px-3 @3xl:flex-nowrap">
        <div className={cn('flex min-w-0 items-center gap-2 @max-3xl:flex-1', !focus && !way && '@3xl:shrink-0')}>
        <h1 className={cn('mr-2 text-base font-semibold @max-4xl:mr-0', focus || way ? 'min-w-0 truncate' : 'shrink-0')}>{focus ? <>Around <SmartLink link={resourceLink(focus)}>{data?.nodes.find((n) => n.id === focus)?.label ?? shortIri(focus, base)}</SmartLink></> : way ? 'How they are connected' : 'Graph'}</h1>
        {(focus || way) ? <Button className="shrink-0" title="Back to the whole graph" asChild size="sm" variant="ghost"><Link to="/graph" search={mode === 'stacked' ? { mode } : {}}>Show everything</Link></Button> : (
          <ToggleGroup className="shrink-0" type="single" variant="outline" value={model ? 'model' : 'knowledge'} aria-label="What is shown" onValueChange={(v) => { if (v) { setHidden(null); void navigate({ search: v === 'model' ? {} : { view: 'knowledge' }, replace: true }); } else { view.current?.select(-1); update({ open: null }); } }}>
            <ToggleGroupItem value="model" className="px-3 @max-4xl:px-2" title="Sources, tables, entities, concepts and rules">Model</ToggleGroupItem>
            <ToggleGroupItem value="knowledge" className="px-3 @max-4xl:px-2" title="The things your tables list and how they belong together">Knowledge</ToggleGroupItem>
          </ToggleGroup>
        )}
        </div>
        <div className="flex min-w-0 items-center gap-2 @max-3xl:order-last @max-3xl:w-full @3xl:ml-auto">
          <form className="w-48 min-w-28 shrink-[99] @max-3xl:min-w-20 @max-3xl:flex-1" aria-busy={pending} onSubmit={onSubmit(find)}><SearchInput label="Find a node" value={term} onValueChange={setTerm} className="sm:w-full [&_input]:text-ellipsis" /></form>
          <Button className="shrink-0" title="Shows how two things are connected" size="sm" variant="outline" onClick={() => setConnecting(true)}><Route /><span className="@max-6xl:sr-only">Find a way</span></Button>
          {model && <><Choice className="@max-4xl:px-2.5 [&>span]:block!" title="Only this domain and what it touches" label="Domain" value={domain} onValueChange={(d) => update({ domain: d, focus: null, open: null })} options={[{ value: '', label: 'All domains' }, ...choices.map((d) => ({ value: d, label: d.replace(/^source:/, '') }))]} />
          {!focus && <Choice className="@max-4xl:px-2.5 [&>span]:block!" title="How much is folded together" label="Detail" value={detail} onValueChange={(d) => update({ detail: d, open: null })} options={DETAILS} />}</>}
        </div>
        {model && <ToggleGroup className="shrink-0 @max-3xl:ml-auto" type="single" variant="outline" value={mode} onValueChange={(m) => { if (m) update({ mode: m }); }} aria-label="Layout"><ToggleGroupItem title="Everything on one level, close to what it is connected to" value="network" className="px-3 @max-4xl:px-2"><Waypoints /><span className="@max-6xl:sr-only">Network</span></ToggleGroupItem><ToggleGroupItem title="One level for each kind of thing, above each other" value="stacked" className="px-3 @max-4xl:px-2"><Layers /><span className="@max-6xl:sr-only">Planes</span></ToggleGroupItem></ToggleGroup>}
      </div></div>
      <div className="relative flex min-h-0 flex-1">
        <div className="relative min-w-0 flex-1">
          <div ref={host} className="viz bg-background absolute inset-0 overflow-hidden" />
          {!data && !error && <div className="absolute inset-0 grid place-items-center"><Working label="Loading graph" /></div>}
          {isPlaceholderData && answer?.of !== around && <div className="bg-background/60 loading-in absolute inset-0 z-10 grid place-items-center"><Working label="Loading graph" /></div>}
          {error && <div className="p-6"><Notice tone="error">{error.message}</Notice></div>}
          {data && !data.nodes.length && <div className="absolute inset-0 grid place-items-center">{focus ? <EmptyState icon={Waypoints} title="This is not drawn in the graph" action={<Button title="Opens the page about it" asChild variant="outline"><SmartLink link={linkFor(focus, base)}>Open its page</SmartLink></Button>}>It is not published yet, or it is not a table, entity or concept.</EmptyState>
            : domain ? <EmptyState icon={Waypoints} title="Nothing in this domain yet" /> : way ? <EmptyState icon={Waypoints} title="No way between them" action={<Button title="Choose two other things" variant="outline" onClick={() => setConnecting(true)}>Choose others</Button>}>Nothing that is published connects these two.</EmptyState>
            : !hasPublished(status) && first ? <EmptyState icon={Waypoints} title="Nothing published yet" action={first.may ? <Button asChild><Link {...first.link}>{first.title}</Link></Button> : undefined}>{first.may ? first.text : first.who}</EmptyState>
            : !model ? <EmptyState icon={Waypoints} title="No entities yet" action={<Button title="Choose the columns entities are read from" asChild><Link to="/extraction">Go to Extraction</Link></Button>}>Choose which columns give entities. Then this shows the things of your business and how they belong together. The tables are under Model.</EmptyState> : <EmptyState icon={Waypoints} title="Nothing published yet">Connect a source, review the proposals and publish.</EmptyState>}</div>}
          {data && data.nodes.length > 0 && <>
            <Card ref={legend} size="sm" className={cn('bg-card/90 absolute top-3 left-3 gap-0 py-1.5 backdrop-blur', folded.legend ? 'w-auto' : 'w-48', selected && !folded.details && 'max-lg:hidden')}>
              <Button variant="ghost" size="sm" aria-expanded={!folded.legend} title={folded.legend ? 'Show the legend' : 'Minimize the legend'} onClick={() => foldNow({ legend: !folded.legend })} className="text-muted-foreground aria-expanded:not-hover:bg-transparent mx-1.5 justify-start gap-2 px-2 text-xs">
                Legend
                {folded.legend && <span aria-hidden className="flex gap-1">{data.layers.map((l, i) => (model || l.nodes > 0) && <span key={l.slug} className="size-2 rounded-full border" style={{ background: off.has(i) ? undefined : layerColor(i), borderColor: layerColor(i) }} />)}</span>}
                {folded.legend ? <ChevronDown className="ml-auto size-4" /> : <ChevronUp className="ml-auto size-4" />}
              </Button>
              {!folded.legend && <><div role="group" aria-label="Planes" className="grid px-1.5">
                {data.layers.map((l, i) => (model || l.nodes > 0) && (
                  <Toggle key={l.slug} size="sm" pressed={!off.has(i)} onPressedChange={(on) => showLayer(i, on)} title={off.has(i) ? `Show ${l.title}` : `Hide ${l.title}`}
                    className="group w-full justify-start gap-2 px-2 text-xs font-normal data-[state=off]:text-muted-foreground data-[state=on]:bg-transparent hover:data-[state=on]:bg-muted">
                    <span aria-hidden className="size-2.5 rounded-full border-2 group-data-[state=off]:bg-transparent!" style={{ background: layerColor(i), borderColor: layerColor(i) }} />
                    <span className="group-data-[state=off]:line-through">{l.title}</span><span className="text-muted-foreground ml-auto tabular-nums">{fmtNum(l.nodes)}</span>
                  </Toggle>
                ))}
              </div>
              {data.rules.some((r) => r.targets.length > 0) && <Label className="mx-3.5 mt-1.5 justify-between border-t pt-2.5 pb-1 text-xs font-normal">Where rules apply<Switch title="Marks everything that a rule is about" size="sm" checked={overlay} onCheckedChange={(on) => { setOverlay(on); view.current?.setRuleOverlay(on); }} /></Label>}
              {data.unused > 0 && !domain && !focus && <p className="text-muted-foreground mx-3.5 mt-1.5 border-t pt-2 pb-1 text-xs">{data.unused === 1 ? '1 item that connects nothing is' : `${fmtNum(data.unused)} items that connect nothing are`} not shown.</p>}
              {data.detail !== 'everything' && !detail && <p className="text-muted-foreground mx-3.5 mt-1.5 border-t pt-2 pb-1 text-xs">{data.detail === 'domains' ? 'Each dot is a domain. Click one to open it.' : 'Columns and entries are folded into their table or list. Click one to see them.'}</p>}
              {data.truncated && <p className="text-warning mx-3.5 mt-1.5 border-t pt-2 pb-1 text-xs">{focus ? `There is more around this. The closest ${fmtNum(data.nodes.length)} are shown.` : `The ${fmtNum(data.nodes.length)} most connected of ${fmtNum(data.total)} are shown.${domain ? '' : ' Choose a domain to see more of it.'}`}</p>}</>}
            </Card>
            <ButtonGroup orientation="vertical" aria-label="Zoom" className="bg-background absolute right-3 bottom-3 rounded-lg">
              <Button variant="outline" size="icon" aria-label="Zoom in" title="Zoom in" onClick={() => view.current?.zoomBy(1.5)}><Plus /></Button>
              <Button variant="outline" size="icon" aria-label="Zoom out" title="Zoom out" onClick={() => view.current?.zoomBy(1 / 1.5)}><Minus /></Button>
              <Button variant="outline" size="icon" aria-label="Show everything" title="Fit the whole graph" onClick={() => view.current?.reset()}><Maximize /></Button>
            </ButtonGroup>
          </>}
        </div>
        {way && !selected && data && data.nodes.length > 0 && <Way data={data} from={from} />}
        {selected && data && <NodePanel ref={panel} key={selected.id} node={selected} data={data} mode={mode} focus={focus} opened={listed(opened).includes(selected.id)} folded={folded.details} onFold={(on) => foldNow({ details: on })} onOpen={open} onClose={() => view.current?.select(-1)} />}
      </div>
      <WayPicker open={connecting} onOpenChange={setConnecting} from={way ? from : focus} />
    </div>
  );
}

/** The way in words, from the first to the last. */
function Way({ data, from }: { data: GraphData; from: string }) {
  let at = data.nodes.findIndex((n) => n.id === from);
  const steps = data.edges.map(([a, b, name]) => { const out = a === at, next = out ? b : a; at = next; return { out, name, next }; });
  const link = (i: number) => <SmartLink link={resourceLink(data.nodes[i]!.id)} className="wrap-anywhere">{data.nodes[i]!.label}</SmartLink>;
  return (
    <Card size="sm" role="complementary" aria-label="The way" className="absolute inset-x-3 bottom-3 z-10 max-h-[45%] gap-3 lg:static lg:m-3 lg:ml-0 lg:max-h-none lg:w-88 lg:shrink-0">
      <CardHeader><CardTitle role="heading" aria-level={2}>{count(steps.length, 'step')}</CardTitle></CardHeader>
      <CardContent className="min-h-0 overflow-y-auto"><ol className="flex flex-col gap-2">
        <li>{link(data.nodes.findIndex((n) => n.id === from))}</li>
        {steps.map((s, i) => <li key={i}><span className="text-muted-foreground flex items-center gap-1.5 text-xs">{s.out ? <ArrowRight aria-label="to" className="size-3" /> : <ArrowLeft aria-label="from" className="size-3" />}{s.name}</span>{link(s.next)}</li>)}
      </ol></CardContent>
    </Card>
  );
}

const LINKS_SHOWN = 100;
const words = (name: string) => name.replaceAll('_', ' ').replace(/([a-z])([A-Z])/g, (_, a: string, b: string) => `${a} ${b.toLowerCase()}`);

function NodePanel({ ref, node, data, mode, focus, opened, folded, onFold, onOpen, onClose }: { ref: Ref<HTMLDivElement>; node: GraphNode; data: GraphData; mode: Mode; focus: string; opened: boolean; folded: boolean; onFold: (on: boolean) => void; onOpen: (index: number) => void; onClose: () => void }) {
  const { base } = useSession();
  const kind = node.kind === 'Kind', group = node.kind === 'Group', source = node.domain?.startsWith('source:') ? node.domain.slice(7) : null;
  const index = data.nodes.findIndex((n) => n.id === node.id);
  const rules = data.rules.filter((r) => r.targets.includes(index));
  // One row per neighbour, with every relation to it.
  const byNode = new Map<number, { out: boolean; name: string }[]>();
  for (const [a, b, name] of data.edges) if ((a === index || b === index) && a !== b) { const other = a === index ? b : a; byNode.set(other, [...byNode.get(other) ?? [], { out: a === index, name }]); }
  const links = [...byNode].map(([other, relations]) => ({ other, relations }))
    .sort((x, y) => data.nodes[x.other]!.layer - data.nodes[y.other]!.layer || data.nodes[x.other]!.label.localeCompare(data.nodes[y.other]!.label));
  return (
    <Card ref={ref} size="sm" role="complementary" aria-label={node.label} className={cn('absolute bottom-3 z-10', folded ? 'bg-card/90 left-3 max-w-[calc(100%-5rem)] py-1.5! backdrop-blur lg:top-3 lg:right-3 lg:bottom-auto lg:left-auto lg:max-w-88' : 'inset-x-3 max-h-[60%] gap-3 pb-0! lg:static lg:m-3 lg:ml-0 lg:max-h-none lg:w-88 lg:shrink-0')}>
      <CardHeader className={cn(folded && 'flex items-center gap-3 [container-type:normal]!')}>
        <CardTitle role="heading" aria-level={2} className={cn('flex min-w-0 gap-2', folded ? 'items-center text-sm' : 'items-start wrap-anywhere')}><span aria-hidden className={cn('size-2.5 shrink-0 rounded-full', !folded && 'mt-1.5')} style={{ background: layerColor(node.layer) }} /><Tip text={folded ? node.label : undefined}><span className={cn(folded && 'truncate')}>{node.label}</span></Tip></CardTitle>
        <CardAction className={cn('flex', folded && 'self-center')}><Button title={folded ? 'Show the details' : 'Make this small'} variant="ghost" size="icon-sm" aria-label={folded ? 'Show details' : 'Minimize'} aria-expanded={!folded} className="aria-expanded:not-hover:bg-transparent" onClick={() => onFold(!folded)}>{folded ? <ChevronDown className="max-lg:rotate-180" /> : <ChevronUp className="max-lg:rotate-180" />}</Button><Button title="Close" variant="ghost" size="icon-sm" aria-label="Close" onClick={onClose}><X /></Button></CardAction>
      </CardHeader>
      {!folded && <><CardContent className="flex flex-wrap gap-1.5">
        <Badge title="The plane it is on" variant="secondary">{data.layers[node.layer]?.title}</Badge>
        {node.holds > 0 && <Badge variant="outline">{holds(node)}</Badge>}
        {!group && node.domain && !node.domain.startsWith('source:') && [node.domain, ...(node.also ?? [])].map((d) => <Badge title="A domain it belongs to" key={d} variant="outline">{d}</Badge>)}
        {node.sources?.map((s) => <Badge title="A source it comes from" key={s} variant="outline">{s}</Badge>)}
        {rules.map((r) => <Badge key={r.iri} variant="warning" title="A rule applies here">{r.title}</Badge>)}
      </CardContent>
      <CardContent className="flex flex-wrap gap-2">
        {group && <Button title="Opens this group" asChild size="sm"><Link to="/graph" search={{ view: 'model', mode, domain: node.domain ?? undefined }}><Network />Show what is inside</Link></Button>}
        {kind ? data.layers[node.layer]?.slug !== '0' && <>
          {node.layer === ENTITIES ? <Button title="Opens all of them as a list" asChild size="sm"><Link to="/entities" search={{ list: node.id }}><Boxes />Open the list</Link></Button> : <Button title="Opens Extraction, to read them from the data" asChild size="sm"><Link to="/extraction" search={{ show: 'suggested' }}><Boxes />Extract them</Link></Button>}
          {node.slug && <Button title="Opens the records and how they were put together" asChild size="sm" variant="outline"><Link to="/entities" search={{ type: node.slug }}><GitMerge />Records</Link></Button>}
        </> : <Button title="Opens the page about it" asChild size="sm" variant="outline"><SmartLink link={group ? source ? { to: '/sources', search: { source } } : { to: '/domains', search: { d: node.domain } } : linkFor(node.id, base)} className="hover:no-underline"><ExternalLink />Open page</SmartLink></Button>}
        {!group && (!kind || node.layer === ENTITIES) && focus !== node.id && <Button title="Shows only what surrounds it" asChild size="sm" variant="outline"><Link to="/graph" search={{ view: 'model', mode, focus: node.id }}><Network />Neighbourhood</Link></Button>}
      </CardContent>
      <CardContent className="min-h-0 flex-1 overflow-y-auto border-t py-3">
        <h3 className="text-muted-foreground mb-1 text-xs font-medium">{links.length ? `Connected to ${fmtNum(links.length)}` : 'Not connected to anything shown'}{opened && !!node.more && `. Click the dot again for more, ${fmtNum(node.more)} left`}</h3>
        <ul className="-mx-2">
          {links.slice(0, LINKS_SHOWN).map(({ other, relations }) => {
            const n = data.nodes[other]!;
            return (
              <li key={other}><Button title="Goes to it in the graph" variant="ghost" onClick={() => onOpen(other)} className="h-auto w-full justify-start gap-2 px-2 py-1.5 text-left font-normal whitespace-normal">
                <span aria-hidden className="size-2 shrink-0 rounded-full" style={{ background: layerColor(n.layer) }} />
                <span className="min-w-0 flex-1 wrap-anywhere">{n.label}<span className="text-muted-foreground flex flex-wrap gap-x-2.5 text-xs">{relations.map(({ out, name }, k) => { const Arrow = out ? ArrowRight : ArrowLeft; return <span key={k} className="flex items-center gap-1"><Arrow aria-label={out ? 'to' : 'from'} className="size-3!" />{words(name)}</span>; })}</span></span>
              </Button></li>
            );
          })}
        </ul>
        {links.length > LINKS_SHOWN && <p className="text-muted-foreground py-1 text-xs">The first {LINKS_SHOWN} are listed. Open the page to see the rest.</p>}
        {!group && !kind && <Details label="All statements" className="mt-2 border-t pt-2"><Suspense fallback={<Loading><ListRows rows={4} /></Loading>}><NodeStatements iri={node.id} /></Suspense></Details>}
      </CardContent></>}
    </Card>
  );
}

function NodeStatements({ iri }: { iri: string }) {
  const r = useApi<Resource>(url('/api/resource', { iri }));
  return <Statements compact resource={{ ...r, iri }} />;
}
