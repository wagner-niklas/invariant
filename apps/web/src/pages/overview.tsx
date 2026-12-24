// The first page: the live knowledge as one coloured bar, what was found, then what waits for a
// person. How the server is doing is below. Query and the search in the bar are for questions.
import type { FileRouteTypes } from '@/routeTree.gen';
import type { AppLink } from '@/lib/iri';
import { ArrowRight, Boxes, Database, Plug, RefreshCw, Waypoints, type LucideIcon } from 'lucide-react';
import { Suspense, type ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { Discover, DiscoverySteps } from '@/components/discover';
import { GetStarted } from '@/components/get-started';
import { KnowledgeMap } from '@/components/knowledge-map';
import { ListRows, Loading } from '@/components/loading';
import { NextSteps } from '@/components/next-steps';
import { Page, PageHeader, Panel } from '@/components/page';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Item, ItemContent, ItemDescription, ItemGroup, ItemTitle } from '@/components/ui/item';
import { layerColor } from '@/graph/color';
import { post, useApis } from '@/lib/api';
import { count, fmtNum, fmtTime } from '@/lib/format';
import type { Layer } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const SHOWN = 6;

export default function Overview() {
  const { can } = useSession();
  const [{ layers }, activity] = useApis<[{ layers: Layer[] }, { at: string; kind: string; message: string }[]]>('/api/layers', '/api/activity');
  return (
    <Page>
      <PageHeader title="Overview" description="What your data means, how it belongs together, and what needs a decision." actions={can('review') && (
        <ActionButton variant="outline" icon={<RefreshCw />} title="Look at every source again, read changed columns and check external links"
          ask={{ title: 'Run maintenance?', description: 'Every source is looked at again, changed columns are read and external links are checked. What is found waits in Review.', confirmLabel: 'Run maintenance' }}
          action={() => post<{ sources: unknown[]; stale_links: number }>('/api/maintain')}
          success={(r) => `Maintenance done: ${count(r.sources.length, 'source')} checked, ${count(r.stale_links || 0, 'stale link')}`}>Run maintenance</ActionButton>
      )} />
      <GetStarted />
      <Live layers={layers} />
      <Discover />
      {can('review') && <Suspense fallback={<Loading><Panel title="Needs your attention"><ListRows rows={4} /></Panel></Loading>}><NextSteps /></Suspense>}
      <Path layers={layers} />
      <div className="grid items-start gap-6 lg:grid-cols-2">
        <DiscoverySteps />
        <Panel title="Activity" actions={<Button title="Everything that was published" asChild variant="ghost" size="sm"><Link to="/revisions">All revisions<ArrowRight /></Link></Button>}>
          {activity.length === 0 && <p className="text-muted-foreground">Nothing has happened yet.</p>}
          <ItemGroup className="gap-3!">
            {activity.slice(0, SHOWN).map((a, i) => (
              <Item key={i} role="listitem" size="xs" className="p-0"><ItemContent className="min-w-0"><ItemTitle className="line-clamp-none font-normal wrap-anywhere">{a.message}</ItemTitle><ItemDescription className="text-xs"><Tip text={new Date(a.at).toLocaleString('en-GB')}><time dateTime={a.at}>{fmtTime(a.at)}</time></Tip></ItemDescription></ItemContent></Item>
            ))}
          </ItemGroup>
        </Panel>
      </div>
    </Page>
  );
}

/** The layers of the graph as one band. Each has its colour in the middle and runs into the next. */
function band(layers: Layer[]) {
  const filled = layers.filter((l) => l.items > 0);
  if (!filled.length) return `linear-gradient(90deg, ${[0, 2, 3].map(layerColor).join(', ')})`;
  if (filled.length === 1) return layerColor(filled[0]!.index);
  // A small layer next to a very large one is still seen.
  const all = filled.reduce((n, l) => n + l.items, 0), wide = filled.map((l) => Math.max(l.items / all, 0.07)), sum = wide.reduce((a, b) => a + b, 0);
  let at = 0;
  const stops = filled.flatMap((l, i) => {
    const width = (wide[i]! / sum) * 100, from = at, soft = Math.min(width * 0.35, 6);
    at += width;
    return [`${layerColor(l.index)} ${(i ? from + soft : 0).toFixed(2)}%`, `${layerColor(l.index)} ${(i < filled.length - 1 ? at - soft : 100).toFixed(2)}%`];
  });
  return `linear-gradient(90deg in oklab, ${stops.join(', ')})`;
}

/** What is not one node each in the graph opens its own page. */
const LAYER_PAGES: Record<string, AppLink> = { entities: { to: '/entities' }, mappings: { to: '/extraction' }, rules: { to: '/rules' } };
/** What each number counts. */
const COUNTED: Record<string, string> = { sources: 'Connected systems', data: 'Tables and views in use', entities: 'Each thing once', concepts: 'With classes and properties', mappings: 'Values that are explained', rules: 'Documented' };

/** What is published, counted and coloured as in the graph. */
function Live({ layers }: { layers: Layer[] }) {
  const { status } = useSession();
  return (
    <Panel title="Live knowledge" description={`Only what somebody reviewed. The graph, SQL, SPARQL and MCP all serve revision ${status.revision}.`} actions={<Button title="Shows how everything is connected" asChild size="sm" variant="outline"><Link to="/graph" search={{ view: 'model', mode: 'stacked' }}>Open graph</Link></Button>}>
      <div aria-hidden className="h-3 rounded-full" style={{ background: band(layers) }} />
      <ItemGroup className="-mx-2.5 grid w-auto grid-cols-2 gap-1! sm:grid-cols-3 lg:grid-cols-6">
        {layers.map((l) => (
          <div role="listitem" key={l.index}>
            <Item asChild size="xs"><Tip text={`Opens what is behind this number`}><Link {...(LAYER_PAGES[l.layer] ?? { to: '/graph', search: { view: 'model', mode: 'stacked', layer: String(l.index) } })}>
              <ItemContent>
                <ItemDescription className="flex items-center gap-1.5"><span aria-hidden className="size-2 rounded-full" style={{ background: layerColor(l.index) }} />{l.title}</ItemDescription>
                <ItemTitle className="text-lg font-semibold tabular-nums">{fmtNum(l.items)}</ItemTitle>
                <ItemDescription className="text-xs">{l.items ? COUNTED[l.layer] : 'Empty'}</ItemDescription>
              </ItemContent>
            </Link></Tip></Item>
          </div>
        ))}
      </ItemGroup>
      <KnowledgeMap />
    </Panel>
  );
}

/** From a source to the tools, in four steps. */
function Path({ layers }: { layers: Layer[] }) {
  const { status } = useSession();
  const connected = status.sources.filter((s) => s.connected).length;
  const names = (list: typeof status.sources) => list.map((s) => s.config.title || s.config.id).join(', ');
  const connecting = status.sources.filter((s) => !s.connected && s.connecting), offline = status.sources.filter((s) => !s.connected && !s.connecting);
  const trouble = [connecting.length && `Connecting: ${names(connecting)}`, offline.length && `Not connected: ${names(offline)}`].filter(Boolean).join(' · ');
  return (
    <ol className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
      <Step icon={Database} to="/sources" label="Connect and upload" value={status.sources.length ? `${connected} of ${count(status.sources.length, 'source')}` : 'No source yet'} note={trouble || 'Databases, lakehouses and files. Only read, never changed.'} />
      <Step icon={Boxes} to="/extraction" label="Recognise values" value={count(status.resolver.field_values, 'value')} note={`With ${count(status.resolver.aliases, 'other name')} they lead to entities and entries of dictionaries.`} />
      <Step icon={Waypoints} to="/conformance" label="Linked data" value={count(status.quads, 'statement')} note={`${layers.filter((l) => l.quads).map((l) => `${l.title} ${fmtNum(l.quads)}`).join(', ')}. In RDF, with SKOS, OWL, SHACL and PROV.`} />
      <Step icon={Plug} to="/access" label="Serve to tools" value={`Revision ${status.revision}`} note="The same answer over MCP, SQL and SPARQL." />
    </ol>
  );
}

function Step({ icon: Icon, to, label, value, note }: { icon: LucideIcon; to: FileRouteTypes['to']; label: string; value: ReactNode; note: ReactNode }) {
  return (
    <li className="contents">
      <Card size="sm" className="hover:bg-muted has-[a:focus-visible]:ring-ring relative transition-colors">
        <CardHeader>
          <CardDescription className="flex items-center gap-1.5"><Icon aria-hidden className="size-4" /><Link to={to} className="outline-none after:absolute after:inset-0">{label}</Link></CardDescription>
          <CardTitle className="text-xl font-semibold tracking-tight tabular-nums">{value}</CardTitle>
        </CardHeader>
        <CardContent className="text-muted-foreground text-xs">{note}</CardContent>
      </Card>
    </li>
  );
}
