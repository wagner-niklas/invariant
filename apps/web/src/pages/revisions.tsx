import { Undo2 } from 'lucide-react';
import { Suspense, useState } from 'react';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { SidePanel } from '@/components/form';
import { SmartLink } from '@/components/links';
import { CodeView } from '@/components/code';
import { DataTable } from '@/components/data-table';
import { Delta } from '@/components/page';
import { SectionPage } from '@/components/section-page';
import { Badge } from '@/components/ui/badge';
import { CodeLines, Loading, TableRows, TextLines } from '@/components/loading';
import { Button } from '@/components/ui/button';
import { Separator } from '@/components/ui/separator';
import { post, useApi } from '@/lib/api';
import { count, fmtTime } from '@/lib/format';
import { shortIri, resourceLink } from '@/lib/iri';
import type { Revision } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

export default function Revisions() {
  const { head, revisions } = useApi<{ head: number; revisions: Revision[] }>('/api/revisions');
  const [open, setOpen] = useState<Revision | null>(null);
  return (
    <SectionPage tab="/revisions" description="Every published change, newest first. Rolling back adds a new revision, so history is never rewritten.">
      <DataTable rows={revisions} rowId={(r) => String(r.number)} sort={{ id: 'number', desc: true }} rowClassName={() => 'relative'} searchLabel="Search changes" search={(r) => `r${r.number} ${r.message} ${r.author} ${r.kind}`} empty="No change matches."
        filters={[{ id: 'kind', label: 'Kind', options: [{ value: '', label: 'Any kind' }, ...[...new Set(revisions.map((r) => r.kind))].sort().map((k) => ({ value: k, label: k.charAt(0).toUpperCase() + k.slice(1) }))], match: (r, v) => r.kind === v }]}
        columns={[
          { id: 'number', title: 'Revision', className: 'tabular-nums', value: (r) => r.number, cell: (r) => <Button title="Shows what this revision changed" variant="link" className="text-foreground h-auto p-0 after:absolute after:inset-0 active:translate-none!" onClick={() => setOpen(r)}>r{r.number}</Button> },
          { id: 'change', title: 'Change', className: 'w-full min-w-52', cell: (r) => <><div className="wrap-anywhere">{r.message}</div>
            <div className="text-muted-foreground mt-1 flex flex-wrap items-center gap-2 text-xs">{r.number === head && <Badge title="What everybody sees now" variant="success">Live</Badge>}{r.rolled_back_to != null && <Badge variant="warning">Restores r{r.rolled_back_to}</Badge>}<span className="capitalize">{r.kind}</span>{r.proposals.length > 0 && <span>{count(r.proposals.length, 'proposal')}</span>}</div></> },
          { id: 'size', title: 'Statements', value: (r) => r.added + r.removed, cell: (r) => <Delta added={r.added} removed={r.removed} /> },
          { id: 'author', title: 'Author', className: 'text-muted-foreground max-md:hidden', value: (r) => r.author, cell: (r) => r.author },
          { id: 'when', title: 'When', className: 'text-muted-foreground whitespace-nowrap', value: (r) => r.created_at, cell: (r) => <Tip text={new Date(r.created_at).toLocaleString('en-GB')}><time dateTime={r.created_at}>{fmtTime(r.created_at)}</time></Tip> },
        ]} />
      <SidePanel open={!!open} onOpenChange={() => setOpen(null)} title={`Revision ${open?.number ?? ''}`} description={open?.message} className="data-[side=right]:sm:max-w-2xl">
        {open && <Suspense fallback={<Loading><TextLines lines={1} /><TableRows rows={3} columns={2} /><CodeLines /></Loading>}><Detail revision={open} head={head} onDone={() => setOpen(null)} /></Suspense>}
      </SidePanel>
    </SectionPage>
  );
}

function Detail({ revision: r, head, onDone }: { revision: Revision; head: number; onDone: () => void }) {
  const { base, can } = useSession();
  const d = useApi<{ graphs: { graph: string; added: number; removed: number }[]; added_sample: string[]; removed_sample: string[] }>(`/api/revisions/${r.number}`, { live: false });
  return (
    <div className="flex flex-col gap-6">
      <p className="text-muted-foreground"><span className="capitalize">{r.kind}</span> by {r.author}, {new Date(r.created_at).toLocaleString('en-GB')}</p>
      <DataTable rows={d.graphs} rowId={(g) => g.graph} columns={[
        { id: 'graph', title: 'Named graph', value: (g) => g.graph, cell: (g) => <SmartLink link={resourceLink(g.graph)}>{shortIri(g.graph, base)}</SmartLink> },
        { id: 'size', title: 'Statements', align: 'right', value: (g) => g.added + g.removed, cell: (g) => <Delta added={g.added} removed={g.removed} /> },
      ]} />
      {([['Added', d.added_sample], ['Removed', d.removed_sample]] as const).map(([label, sample]) => sample.length > 0 && <CodeView key={label} title={`${label} (first ${sample.length})`} code={sample.join('\n')} language="turtle" change={label === 'Added' ? 'added' : 'removed'} />)}
      {can('publish') && r.number !== head && (<>
        <Separator />
        <section className="flex flex-col items-start gap-3">
          <p className="text-muted-foreground leading-relaxed">Restoring revision {r.number} publishes a new revision that undoes everything after it. SQL, SPARQL and MCP switch together.</p>
          <ActionButton title="Asks first, then publishes this state again as a new revision" icon={<Undo2 />} action={() => post<{ number: number }>('/api/rollback', { target: r.number })} success={(n) => `Revision ${n.number} restores r${r.number}`} onDone={onDone}
            ask={{ title: `Restore revision ${r.number}?`, description: 'A new revision will restore the graph to this earlier state.', confirmLabel: 'Restore revision', destructive: true }}>Restore revision {r.number}</ActionButton>
        </section>
      </>)}
    </div>
  );
}
