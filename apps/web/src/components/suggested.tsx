// What Invariant or a model found and nobody has answered yet, on the tab it belongs to. Review
// has all of it as well.
import { ChevronDown, Lightbulb } from 'lucide-react';
import { lazy, Suspense, useState } from 'react';
import { kindsAt } from '@/app/nav';
import { useSession } from '@/app/session';
import { Button } from '@/components/ui/button';
import { Skeleton } from '@/components/ui/skeleton';
import { Item, ItemActions, ItemContent, ItemDescription, ItemMedia, ItemTitle } from '@/components/ui/item';
import { count } from '@/lib/format';

// Only loaded when somebody opens it.
const ProposalQueue = lazy(() => import('@/components/proposals').then((m) => ({ default: m.ProposalQueue })));
const PublishBar = lazy(() => import('@/components/proposals').then((m) => ({ default: m.PublishBar })));

const ABOUT: Record<string, string> = {
  '/tables': 'Names, descriptions and changes of tables and columns.',
  '/extraction': 'Values that no dictionary explains, or columns that could be read with one.',
  '/entities': 'Other names of entities, and the same things elsewhere.',
  '/concepts': 'Terms and what they are about.',
};

export function Suggested({ tab }: { tab: string }) {
  const { status } = useSession();
  const [open, setOpen] = useState(false);
  // Relationships have a list of their own on their page.
  const kinds = kindsAt(tab).filter((k) => k !== 'relationship');
  const n = kinds.reduce((sum, k) => sum + (status.review.kinds[k] ?? 0), 0);
  if (!n) return null;
  return (
    <section aria-label="Suggestions" className="flex min-w-0 flex-col gap-4">
      <Item variant="outline" size="sm" className="bg-card">
        <ItemMedia variant="icon"><Lightbulb /></ItemMedia>
        <ItemContent className="min-w-0"><ItemTitle>{count(n, 'suggestion')}</ItemTitle><ItemDescription className="line-clamp-none">{ABOUT[tab] ?? 'Found in your data or proposed by a model.'}</ItemDescription></ItemContent>
        <ItemActions><Button title={open ? 'Close the suggestions' : 'Decide on them here'} size="sm" variant="outline" aria-expanded={open} onClick={() => setOpen(!open)}>{open ? 'Close' : 'Look at them'}<ChevronDown className={open ? 'rotate-180' : undefined} /></Button></ItemActions>
      </Item>
      {open && <Suspense fallback={<Skeleton className="h-60 rounded-xl" />}><PublishBar /><ProposalQueue status="pending" found kinds={kinds} empty="Nothing is open" /></Suspense>}
    </section>
  );
}
