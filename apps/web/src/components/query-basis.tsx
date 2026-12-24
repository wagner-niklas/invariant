// What an answer rests on: the tables and metrics it used, what its filters mean, how the tables
// were put together, and which values nobody has explained. No source is asked for this.
import { linkFor, resourceLink } from '@/lib/iri';
import { useQuery } from '@tanstack/react-query';
import { ChevronRight } from 'lucide-react';
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { ListRows, Loading } from '@/components/loading';
import { Details, Notice } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible';
import { post } from '@/lib/api';
import { fmtNum, fmtTime } from '@/lib/format';
import type { Basis } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const last = (iri: string) => decodeURIComponent(iri.split('/').pop() ?? iri);

export function QueryBasis({ language, about }: { language: string; about: { query: string; params: unknown } }) {
  const [open, setOpen] = useState(false);
  return (
    <Collapsible open={open} onOpenChange={setOpen} className="bg-card rounded-xl border">
      <Tip text="Show or hide which tables, metrics and relationships it used"><CollapsibleTrigger className="focus-visible:ring-ring/40 flex w-full items-center gap-2 rounded-xl px-4 py-2.5 text-left outline-none focus-visible:ring-2"><ChevronRight className={open ? 'text-muted-foreground size-4 rotate-90' : 'text-muted-foreground size-4'} />What this rests on<span className="text-muted-foreground text-xs max-sm:hidden">The tables, meanings and relationships behind the answer</span></CollapsibleTrigger></Tip>
      <CollapsibleContent className="px-4 pt-1 pb-4"><Body language={language} about={about} /></CollapsibleContent>
    </Collapsible>
  );
}

function Body({ language, about }: { language: string; about: { query: string; params: unknown } }) {
  const { base, status } = useSession();
  const { data: b, error } = useQuery({ queryKey: ['query-basis', status.revision, language, about.query, JSON.stringify(about.params)], staleTime: 60_000, retry: false, queryFn: () => post<Basis>('/api/query/basis', { language, ...about }) });
  if (error) return <Notice tone="error">{error.message}</Notice>;
  if (!b) return <Loading><ListRows rows={3} /></Loading>;
  const heading = 'text-muted-foreground mb-1 text-xs font-medium';
  return (
    <div className="flex flex-col gap-5">
      {b.tables.length > 0 && <section><h3 className={heading}>Tables</h3><ul className="flex flex-col gap-1">{b.tables.map((t) => (
        <li key={t.iri} className="flex flex-wrap items-baseline gap-x-2"><Link className="link" {...linkFor(t.iri, base)}>{t.title || t.name}</Link><span className="text-muted-foreground text-xs">{t.source}, {t.live ? 'read live' : 'a copy on this server'}{t.structure_at && `, structure of ${fmtTime(t.structure_at)}`}</span></li>
      ))}</ul></section>}
      {b.metrics.length > 0 && <section><h3 className={heading}>Metrics</h3><p>{b.metrics.map((m, i) => <span key={m.iri}>{i > 0 && ', '}<Link className="link" {...linkFor(m.iri, base)}>{m.title}</Link></span>)}</p></section>}
      {b.views.length > 0 && <section><h3 className={heading}>Views</h3><p className="font-mono text-xs">{b.views.join(', ')}</p></section>}
      {b.included.length > 0 && <section><h3 className={heading}>What the filters mean</h3><ul className="flex flex-col gap-1.5">{b.included.map((f, i) => (
        <li key={i}><span className="font-mono text-xs">{f.column}</span> is {f.meanings.map(([m, raw], k) => <span key={m.iri}>{k > 0 && ' or '}<Link className="link" {...resourceLink(m.iri)}>{m.title}</Link><span className="text-muted-foreground text-xs"> (written {raw.slice(0, 8).join(', ')}{raw.length > 8 && ` and ${raw.length - 8} more`})</span></span>)}{f.plain.length > 0 && <span>{f.meanings.length > 0 && ' or '}<span className="font-mono text-xs">{f.plain.join(', ')}</span></span>}</li>
      ))}</ul></section>}
      {b.joins.length > 0 && <section><h3 className={heading}>How tables were put together</h3><ul className="flex flex-col gap-1">{b.joins.map((j, i) => <li key={i} className="flex flex-wrap items-center gap-2"><span className="font-mono text-xs wrap-anywhere">{j.from} = {j.to}</span>{j.known ? <Badge variant="secondary">Known relationship</Badge> : <Badge variant="warning" title="No published relationship says that these belong together">Not a known relationship</Badge>}</li>)}</ul></section>}
      {b.lists.length > 0 && <section><h3 className={heading}>Columns whose values have a meaning</h3><ul className="flex flex-col gap-1">{b.lists.map((l) => (
        <li key={l.column_iri} className="flex flex-wrap items-baseline gap-x-2"><span className="font-mono text-xs">{l.column}</span>{l.list && <Link className="link" {...linkFor(l.list.iri, base)}>{l.list.title || last(l.list.iri)}</Link>}<span className={l.unresolved ? 'text-warning text-xs' : 'text-muted-foreground text-xs'}>{l.unresolved ? `${fmtNum(l.unresolved)} of ${fmtNum(l.known + l.unresolved)} values are not explained, such as ${l.examples.slice(0, 3).join(', ')}` : `all ${fmtNum(l.known)} values are explained`}</span></li>
      ))}</ul></section>}
      <p className="text-muted-foreground text-xs">Published revision r{b.revision}{b.published_at && ` of ${fmtTime(b.published_at)}`}{b.graph && '. It also read the knowledge graph'}.</p>
      <Details label="As data"><pre className="bg-muted max-h-72 overflow-auto rounded-lg p-3 font-mono text-xs">{JSON.stringify(b, null, 2)}</pre></Details>
    </div>
  );
}
