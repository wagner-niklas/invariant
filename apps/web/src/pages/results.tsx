// Saved results, a part of Metrics: answers that were kept. Each has its rows, its query and what the sources were asked, so
// that it can be read again, checked against today and approved.
import { getRouteApi, Link, useNavigate } from '@tanstack/react-router';
import { ArrowLeft, BadgeCheck, BookmarkCheck, GitCompareArrows, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { CodeView } from '@/components/code';
import { DataTable } from '@/components/data-table';
import { Details, EmptyState, Notice, Panel } from '@/components/page';
import { Rows } from '@/components/result-table';
import { SectionPage } from '@/components/section-page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { del, post, useApi } from '@/lib/api';
import { count, fmtTime } from '@/lib/format';
import type { QueryResult, SavedResult } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

interface Compared { same: boolean; revision: number; redefined: string[]; gone: number; new: number; now: QueryResult }
const person = (who: string) => who.replace(/^\w+:/, '');
const State = ({ result: r }: { result: SavedResult }) => (r.approved_by ? <Badge variant="success" title={`${person(r.approved_by)}, ${fmtTime(r.approved_at)}`}>Approved</Badge> : <Badge variant="secondary" title="Nobody vouches for it yet">Saved</Badge>);

const route = getRouteApi('/results');

export default function Results() {
  const { can } = useSession();
  const id = route.useSearch().id;
  return (
    <SectionPage tab="/metrics" description="Answers that were kept with all that led to them. They never change, so a number in a report can always be explained.">
      {!can('query') ? <Notice tone="error">Saved results need the query scope.</Notice> : id ? <One key={id} id={id} /> : <All />}
    </SectionPage>
  );
}

export function All() {
  const { results } = useApi<{ results: SavedResult[] }>('/api/results');
  if (!results.length) return <Panel><EmptyState icon={BookmarkCheck} title="No saved results yet" action={<Button title="Opens the query page" asChild variant="outline"><Link to="/query" search={{ lang: 'sql' }}>Go to Query</Link></Button>}>Run a query and choose “Save result” to keep its answer.</EmptyState></Panel>;
  return (
    <DataTable rows={results} rowId={(r) => r.id} searchLabel="Find a result" search={(r) => `${r.title} ${r.note} ${r.sql} ${r.saved_by}`} columns={[
      { id: 'title', title: 'Result', value: (r) => r.title, cell: (r) => <><Tip text={r.sql}><Link className="font-medium hover:underline" to="/results" search={{ id: r.id }}>{r.title}</Link></Tip>{r.note && <div className="text-muted-foreground max-w-prose truncate text-xs">{r.note}</div>}</> },
      { id: 'state', title: 'State', value: (r) => (r.approved_by ? 1 : 0), cell: (r) => <State result={r} /> },
      { id: 'rows', title: 'Rows', align: 'right', value: (r) => r.row_count, cell: (r) => r.row_count },
      { id: 'metrics', title: 'Metrics', cell: (r) => r.metrics.map((m) => m.name).join(', ') },
      { id: 'saved', title: 'Saved', value: (r) => r.saved_at, cell: (r) => <>{fmtTime(r.saved_at)}<div className="text-muted-foreground text-xs">by {person(r.saved_by)}</div></> },
    ]} />
  );
}

function One({ id }: { id: string }) {
  const { can } = useSession();
  const navigate = useNavigate();
  const r = useApi<SavedResult>(`/api/results/${encodeURIComponent(id)}`);
  const [now, setNow] = useState<Compared | null>(null);
  const path = `/api/results/${encodeURIComponent(id)}` as const;
  return (
    <>
      <Button title="All metrics and saved results" asChild variant="ghost" size="sm" className="self-start"><Link to="/metrics"><ArrowLeft />Metrics</Link></Button>
      <Panel title={<span className="flex flex-wrap items-center gap-2">{r.title}<State result={r} /></span>} description={`Saved ${fmtTime(r.saved_at)} by ${person(r.saved_by)}${r.approved_by ? ` · approved ${fmtTime(r.approved_at)} by ${person(r.approved_by)}` : ''}`}
        actions={<>
          <ActionButton size="sm" icon={<GitCompareArrows />} title="Runs the same query now and says what is different. The saved result stays as it is." action={() => post<Compared>(`${path}/compare`)} onDone={setNow}>Compare with now</ActionButton>
          {can('review') && !r.approved_by && <ActionButton size="sm" variant="default" icon={<BadgeCheck />} title="You vouch for this result. Only the owner of its metrics, a delegate or an administrator can." success="Approved" action={() => post(`${path}/approve`)}>Approve</ActionButton>}
          {can('admin') && <ActionButton size="icon-sm" variant="ghost" icon={<Trash2 />} aria-label="Delete this result" title="Asks first" success="Deleted" action={() => del(path)} onDone={() => void navigate({ to: '/metrics' })} ask={{ title: `Delete “${r.title}”?`, description: 'The rows are kept nowhere else and cannot be restored.', confirmLabel: 'Delete', destructive: true }} />}
        </>}>
        {r.note && <p className="max-w-prose">{r.note}</p>}
        <CodeView wrap language="sql" title={`Query, revision ${r.revision}`} code={r.sql} />
        {Object.keys(r.params).length > 0 && <p className="text-muted-foreground text-xs">With {Object.entries(r.params).map(([k, v]) => `$${k} = ${JSON.stringify(v)}`).join(', ')}</p>}
        <Details label="How it came about">
          <div className="flex flex-col gap-3">
            {r.metrics.map((m) => <CodeView key={m.name} wrap language="sql" title={`Metric ${m.name}, as it was defined`} code={m.sql} />)}
            {r.asked.map((a, i) => <CodeView key={i} wrap language="sql" title={`Asked of ${a.source}${a.rows ? ` · ${count(a.rows, 'row')}` : ''}`} code={a.statement} />)}
            <p className="text-muted-foreground text-xs break-all">SHA-256 {r.digest}</p>
          </div>
        </Details>
      </Panel>
      {now && <Notice tone={now.same && !now.redefined.length ? 'success' : 'warning'} title={now.same ? 'The same query gives the same answer now' : 'The same query gives another answer now'}>
        {!now.same && <p>{count(now.gone, 'saved row')} {now.gone === 1 ? 'is' : 'are'} not in it any more, {count(now.new, 'row')} {now.new === 1 ? 'is' : 'are'} new. The data or the definitions changed since.</p>}
        {now.redefined.length > 0 && <p>Calculated in another way by now: {now.redefined.join(', ')}.</p>}
      </Notice>}
      <Rows columns={r.columns} rows={r.rows} title={count(r.row_count, 'row')} description="As they were saved" />
      {now && !now.same && <Rows columns={now.now.columns} rows={now.now.rows} title={`${count(now.now.row_count, 'row')} now`} description={`Revision ${now.revision}`} />}
    </>
  );
}
