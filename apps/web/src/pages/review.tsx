// Review: the changes colleagues and agents sent, and what was decided about every proposal.
import { getRouteApi, Navigate } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { Page, PageHeader } from '@/components/page';
import { OneProposal, ProposalQueue, PublishBar, STATUSES } from '@/components/proposals';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { fmtNum } from '@/lib/format';

const ABOUT: Record<(typeof TABS)[number][0], string> = { pending: 'Changes from people and agents that wait for a decision', suggested: 'Found by Invariant or a model, waiting for a decision', approved: 'Approved, but not live yet', rejected: 'Turned down', published: 'Live since they were published' };
const TABS = [['pending', 'Waiting'], ['suggested', 'Suggestions'], ...STATUSES.slice(1)] as const;
const EMPTY = { suggested: 'Nothing is suggested', pending: 'Nothing waits for review', approved: 'Nothing is ready to publish', rejected: 'Nothing was rejected', published: 'Nothing has been published from a proposal yet' };

const route = getRouteApi('/review');

export default function Review() {
  const search = route.useSearch(), navigate = route.useNavigate();
  const { found, kinds, ...counts } = useSession().status.review;
  // Relationships are answered on their own page, where many can be added at once.
  const suggested = found - (kinds.relationship ?? 0);
  const status = (TABS.find(([key]) => key === search.status) ?? TABS[0])[0];
  const id = search.id;
  if (id) return <OneProposal key={id} id={id} />;
  // Where they were before they had a place of their own.
  if (search.kind === 'relationship') return <Navigate to="/relationships" replace />;
  return (
    <Page wide>
      <PageHeader title="Review" description="Everything that changes the knowledge waits here. After you publish it, it is live in the graph, SQL, SPARQL and MCP at once." />
      <PublishBar />
      <Tabs value={status} onValueChange={(v) => void navigate({ search: { status: v }, replace: true })} className="gap-5">
        <TabsList className="no-scrollbar max-w-full justify-start overflow-x-auto">
          {TABS.filter(([key]) => key !== 'suggested' || suggested > 0 || status === key).map(([key, label]) => <TabsTrigger title={ABOUT[key]} key={key} value={key} className="flex-none px-3">{label}<span className="text-muted-foreground tabular-nums">{fmtNum(key === 'pending' ? counts.pending - found : key === 'suggested' ? suggested : counts[key])}</span></TabsTrigger>)}
        </TabsList>
        <TabsContent value={status} className="flex min-w-0 flex-col gap-5">
          {/* The same suggestions are offered on the tab they belong to. */}
          <ProposalQueue key={status} status={status === 'suggested' ? 'pending' : status} found={status === 'suggested' ? true : status === 'pending' ? false : undefined} empty={EMPTY[status]}>{status === 'pending' ? 'What people change, what agents propose and what Invariant puts together from your tables comes here first.' : status === 'suggested' ? 'Suggestions appear when values of a column are read, a source changes or a model proposes something.' : undefined}</ProposalQueue>
        </TabsContent>
      </Tabs>
    </Page>
  );
}
