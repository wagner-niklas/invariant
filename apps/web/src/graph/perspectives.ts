// Two other ways to see the graph, in the same shape as the model: the kinds of things with what
// connects them, and the way from one thing to another.
import type { KnowledgeGraph, Step } from '@/lib/types';
import type { GraphData, GraphNode } from '@/pages/graph';

const LAYERS = ['From elsewhere', '', 'Published', '', 'Found, not published', ''];
const PLANE = { external: 0, published: 2, found: 4 } as const;
const shell = (revision: number, nodes: GraphNode[], edges: GraphData['edges']): GraphData => ({
  revision, nodes, edges, layers: LAYERS.map((title, i) => ({ slug: String(i), title, nodes: nodes.filter((n) => n.layer === i).length })),
  rules: [], detail: 'everything', truncated: false, total: nodes.length, unused: 0, domains: [],
});

export function kindsOf(g: KnowledgeGraph): GraphData {
  const at = new Map(g.nodes.map((n, i) => [n.id, i]));
  const edges = g.edges.flatMap((e): GraphData['edges'] => { const a = at.get(e.from), b = at.get(e.to); return a === undefined || b === undefined ? [] : [[a, b, e.count > 0 ? `${e.title} (${e.count.toLocaleString('en-GB')})` : e.title]]; });
  return shell(g.revision, g.nodes.map((n, i) => ({ id: n.id, label: n.title, layer: PLANE[n.state], domain: null, kind: 'Kind', degree: edges.filter(([a, b]) => a === i || b === i).length, holds: n.entries, sources: n.sources, slug: n.slug })), edges);
}

export function wayOf(steps: Step[], revision: number): GraphData {
  const things = [...new Map(steps.flatMap((s) => [s.from, s.to]).map((x) => [x.iri, x])).values()], at = new Map(things.map((x, i) => [x.iri, i]));
  const edges = steps.map((s): [number, number, string] => (s.incoming ? [at.get(s.to.iri)!, at.get(s.from.iri)!, s.title] : [at.get(s.from.iri)!, at.get(s.to.iri)!, s.title]));
  return shell(revision, things.map((x) => ({ id: x.iri, label: x.name, layer: 2, domain: null, kind: 'Entity', degree: 2, holds: 0 })), edges);
}
