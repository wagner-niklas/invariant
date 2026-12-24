// The way to the first publish, shown until there is one.
import { ArrowRight, Check, Circle, CircleDot } from 'lucide-react';
import { useQuery } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { Panel } from '@/components/page';
import { Button } from '@/components/ui/button';
import { query } from '@/lib/api';
import type { AppLink } from '@/lib/iri';
import type { Catalog, Status } from '@/lib/types';

interface Step { title: string; text: string; done: boolean; may: boolean; who: string; link: AppLink; action: string }

/** Whether a reviewed change is live. The revision does not say: the starting vocabulary and the
 *  structure of a connected source are published by themselves. */
export const hasPublished = (status: Status) => status.review.published > 0;

/** The steps to the first publish, and the one that is next. */
export function useFirstSteps() {
  const { status, can } = useSession();
  const { data } = useQuery({ ...query<Catalog>('/api/data'), enabled: !hasPublished(status) });
  const connected = status.sources.length > 0;
  const chosen = status.review.pending + status.review.approved > 0 || !!data?.assets.some((a) => a.kind === 'table' && a.selected);
  const steps: Step[] = [
    { title: 'Connect a source', text: 'A database, lakehouse files or a file of your own. Invariant only reads.', done: connected, may: can('admin'), who: 'An administrator has to connect a source first.', link: { to: '/sources' }, action: 'Connect' },
    { title: 'Choose what to read', text: 'Open the source and select its tables and columns.', done: connected && chosen, may: can('admin'), who: 'An administrator has to choose the tables.', link: { to: '/sources' }, action: 'Choose' },
    { title: 'Review and publish', text: 'Approve what was found. Your graph appears after that.', done: hasPublished(status), may: can('review'), who: 'A reviewer has to approve and publish.', link: { to: '/review' }, action: 'Review' },
  ];
  return { steps, next: steps.find((s) => !s.done) };
}

export function GetStarted() {
  const { status } = useSession();
  const { steps, next } = useFirstSteps();
  if (hasPublished(status)) return null;
  return (
    <Panel title="Get started" description="Three steps to your first published knowledge.">
      <ol className="flex flex-col gap-3">
        {steps.map((s) => {
          const Icon = s.done ? Check : s === next ? CircleDot : Circle;
          return (
            <li key={s.title} className="flex flex-wrap items-center gap-3" aria-current={s === next ? 'step' : undefined}>
              <Icon aria-label={s.done ? 'done' : s === next ? 'next' : 'later'} className={s.done ? 'text-success size-4 shrink-0' : s === next ? 'text-primary size-4 shrink-0' : 'text-muted-foreground size-4 shrink-0'} />
              <div className="min-w-0 flex-1"><p className={s === next ? 'font-medium' : 'text-muted-foreground'}>{s.title}</p>{s === next && <p className="text-muted-foreground text-xs">{s.may ? s.text : s.who}</p>}</div>
              {s === next && s.may && <Button asChild size="sm"><Link {...s.link}>{s.action}<ArrowRight /></Link></Button>}
            </li>
          );
        })}
      </ol>
    </Panel>
  );
}
