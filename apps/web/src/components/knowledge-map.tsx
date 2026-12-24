// A small, still picture of the kinds of things and how they connect. The graph page has the rest.
import { useQuery } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { useMemo, useState } from 'react';
import { cn } from 'cn';
import { useSession } from '@/app/session';
import { hasPublished } from '@/components/get-started';
import { Skeleton } from '@/components/ui/skeleton';
import { layerColor } from '@/graph/color';
import { createLayout } from '@/graph/layout.js';
import { query } from '@/lib/api';
import { count, fmtNum } from '@/lib/format';
import type { KnowledgeGraph } from '@/lib/types';

const SHOWN = 20;
const ENTITIES = 2;

/** The best connected kinds, each at a place in percent of the box. */
function arrange(g: KnowledgeGraph) {
  const own = g.nodes.filter((n) => n.state !== 'external');
  const links = (id: string) => g.edges.filter((e) => e.from === id || e.to === id).length;
  const kinds = own.map((n) => ({ ...n, degree: links(n.id) })).sort((a, b) => b.degree - a.degree || b.entries - a.entries).slice(0, SHOWN);
  const at = new Map(kinds.map((n, i) => [n.id, i]));
  // One line for each pair of kinds, dashed until one of its relationships is published.
  const lines = new Map<string, { a: number; b: number; found: boolean }>();
  for (const e of g.edges) {
    const a = at.get(e.from), b = at.get(e.to);
    if (a === undefined || b === undefined || a === b) continue;
    const key = `${Math.min(a, b)} ${Math.max(a, b)}`;
    lines.set(key, { a, b, found: e.state === 'found' && (lines.get(key)?.found ?? true) });
  }
  const edges = [...lines.values()].map(({ a, b }): [number, number] => [a, b]);
  const adj = kinds.map((_, i) => edges.flatMap(([a, b]) => (a === i ? [b] : b === i ? [a] : [])));
  const layout = createLayout({ nodes: kinds.map((n) => ({ ...n, layer: ENTITIES, kind: 'Kind' })), edges, adj, byDegree: kinds.map((_, i) => i), positions: null, aspect: 1.7 });
  while (layout.tick());
  const axis = (offset: number, from: number, to: number) => {
    const values = kinds.map((_, i) => layout.pos[i * 2 + offset]!), low = Math.min(...values), span = Math.max(...values) - low;
    return values.map((v) => (span ? from + ((v - low) / span) * (to - from) : (from + to) / 2));
  };
  const x = axis(0, 10, 90), y = axis(1, 12, 80), largest = Math.max(1, ...kinds.map((n) => n.entries));
  return { nodes: kinds.map((n, i) => ({ ...n, x: x[i]!, y: y[i]!, size: 10 + 18 * Math.sqrt(n.entries / largest), near: new Set(adj[i]) })), lines: [...lines.values()], more: own.length - kinds.length };
}

const FRAME = 'flex h-56 items-center justify-center rounded-xl border border-dashed px-4 text-center text-muted-foreground';

export function KnowledgeMap() {
  const { status } = useSession();
  const published = hasPublished(status);
  const { data } = useQuery({ ...query<KnowledgeGraph>('/api/graph/knowledge'), enabled: published });
  const map = useMemo(() => data && arrange(data), [data]);
  const [over, setOver] = useState<number | null>(null);
  if (!published) return <div className={FRAME}>Your graph appears here after the first publish.</div>;
  if (!map) return <Skeleton className="h-56 rounded-xl" />;
  if (!map.nodes.length) return <p className={FRAME}><span>The things of your business appear here once <Link className="link" to="/extraction">columns that give entities</Link> are published.</span></p>;
  const dashed = map.nodes.some((n) => n.state === 'found') || map.lines.some((l) => l.found);
  const lit = (i: number) => over === null || over === i || map.nodes[over]?.near.has(i);
  return (
    <figure className="flex flex-col gap-1">
      <div className="relative h-56">
        <svg aria-hidden className="text-muted-foreground absolute inset-0 size-full">
          {map.lines.map(({ a, b, found }, i) => <line key={i} strokeDasharray={found ? '4 4' : undefined} x1={`${map.nodes[a]!.x}%`} y1={`${map.nodes[a]!.y}%`} x2={`${map.nodes[b]!.x}%`} y2={`${map.nodes[b]!.y}%`} stroke="currentColor" strokeOpacity={over === null ? 0.35 : over === a || over === b ? 0.9 : 0.1} />)}
        </svg>
        {map.nodes.map((n, i) => {
          const found = n.state === 'found';
          return (
            <Link key={n.id} {...(found ? { to: '/entities', search: { type: n.slug ?? undefined } } : { to: '/graph', search: { focus: n.id } })}
              title={found ? `${n.title}: found, not published` : `${n.title}: ${count(n.entries, 'entry', 'entries')}`}
              onPointerEnter={() => setOver(i)} onPointerLeave={() => setOver(null)} onFocus={() => setOver(i)} onBlur={() => setOver(null)}
              className={cn('group absolute flex size-8 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full outline-none transition-opacity focus-visible:ring-2 focus-visible:ring-ring', !lit(i) && 'opacity-25')} style={{ left: `${n.x}%`, top: `${n.y}%` }}>
              <span aria-hidden className={cn('rounded-full', found && 'border-2 border-dashed bg-background')} style={{ width: n.size, height: n.size, ...(found ? { borderColor: layerColor(ENTITIES) } : { background: layerColor(ENTITIES) }) }} />
              <span className="pointer-events-none absolute top-full flex gap-1 text-xs whitespace-nowrap group-hover:underline"><span className="max-w-44 truncate">{n.title}</span>{!found && <span className="text-muted-foreground">{fmtNum(n.entries)}</span>}</span>
            </Link>
          );
        })}
      </div>
      {(map.more > 0 || dashed) && <figcaption className="text-muted-foreground text-xs">{[dashed && 'Dashed: found, not published', map.more > 0 && `${count(map.more, 'more kind')} in the graph`].filter(Boolean).join(' · ')}</figcaption>}
    </figure>
  );
}
