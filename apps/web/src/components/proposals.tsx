// Proposals: a queue on the left, the chosen one with its evidence on the right.
import { linkOptions, Link, useNavigate } from '@tanstack/react-router';
import { useQuery } from '@tanstack/react-query';
import { cn } from 'cn';
import { ArrowLeft, Check, ChevronRight, CircleCheck, GitCommitHorizontal, Plus, X } from 'lucide-react';
import { Suspense, useEffect, useRef, useState, type ReactNode } from 'react';
import { toast } from 'sonner';
import { placeOf } from '@/app/nav';
import { useSession } from '@/app/session';
import { ActionButton, SubmitButton, useAction } from '@/components/action';
import { Choice, onSubmit } from '@/components/form';
import { RawIri } from '@/components/links';
import { Markdown } from '@/components/markdown';
import { Code, CodeView } from '@/components/code';
import { Delta, EmptyState, Facts, Notice, Page, PageHeader, Panel, SearchInput, Toolbar } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Picker } from '@/components/picker';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible';
import { Input } from '@/components/ui/input';
import { CodeLines, FormFields, ListRows, Loading, TextLines } from '@/components/loading';
import { MetricValue } from '@/components/metric-value';
import { DataTable } from '@/components/data-table';
import { MeaningForm } from '@/components/value-meaning';
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from '@/components/ui/card';
import { Item, ItemContent, ItemGroup, ItemTitle } from '@/components/ui/item';
import { Progress } from '@/components/ui/progress';
import { Table, TableBody, TableCell, TableRow } from '@/components/ui/table';
import { get, post, query, url, useApi } from '@/lib/api';
import { count, fmtNum, fmtTime } from '@/lib/format';
import { isWeb, shortIri } from '@/lib/iri';
import { usePublisher, useWaits } from '@/components/change-form';
import { CorrectButton } from '@/components/edit-thing';
import type { ColumnUse, Counts, Effect, EntityList, EntitySet, Proposal, ProposalStatus } from '@/lib/types';

const KINDS: Record<string, string> = {
  semantic_resource: 'Formal resource', concept_match: 'Concept match', code_list_binding: 'Column dictionary', value_mapping: 'Column exception', alias: 'Alias', external_link: 'External link', world_links: 'Links to Wikidata',
  schema_change: 'Schema change', stale_link: 'Stale link', ambiguity: 'Value not explained', relationship: 'Relationship', names: 'Names and descriptions', knowledge: 'Concept page', asset_page: 'Asset page', entity_set: 'New value dictionary',
  unbinding: 'Dictionary off', view: 'View', metric: 'Metric', rule: 'Rule', entities: 'Entities', domain: 'Domain',
};
const publish = (ids: string[]) => post<{ number: number }>('/api/proposals/publish', { ids });
/** The kinds of change after which values are to be seen under Values. */
const OF_VALUES = ['entity_set', 'entities'];
export const STATUSES = [['pending', 'Waiting'], ['approved', 'Ready to publish'], ['rejected', 'Rejected'], ['published', 'Published']] as const;
const CONFIDENCE = [{ value: '', label: 'Any confidence' }, { value: '0.6', label: '60% or more' }, { value: '0.9', label: '90% or more' }];
const LINK_TYPES = [{ value: 'exact_match', label: 'Same concept (skos:exactMatch)' }, { value: 'close_match', label: 'Similar (skos:closeMatch)' }, { value: 'identity', label: 'Identical thing (owl:sameAs)' }];
const MAX_SHOWN = 500;
/** As many statements of one proposal as the server sends. */
const STATEMENTS = 1000;
const WAITING = <div className="grid items-start gap-6 lg:grid-cols-[minmax(20rem,2fr)_minmax(0,3fr)]"><Panel><ListRows rows={7} /></Panel><Panel className="max-lg:hidden"><TextLines lines={5} /><CodeLines /></Panel></div>;
type Reply = { proposals: Proposal[]; counts: Counts };

/** One line of the list: a proposal, or the values of one column that nothing explains. */
interface Entry { id: string; title: string; items: Proposal[] }
function entriesOf(list: Proposal[]): Entry[] {
  const out = new Map<string, Entry>();
  for (const p of list) {
    const column = p.kind === 'ambiguity' && p.status === 'pending' ? p.payload?.field : undefined;
    const entry = column ? out.get(column) : undefined;
    if (entry) entry.items.push(p); else out.set(column ?? p.id, { id: column ?? p.id, title: p.title, items: [p] });
  }
  return [...out.values()].map((e) => (e.items.length > 1 ? { ...e, title: `${count(e.items.length, 'value')} in ${e.items[0]!.payload?.place ?? 'a column'} are not explained` } : e));
}

/** The proposals of one kind of answer: a list on the left, the open one on the right. `found`
 * tells what Invariant found from what people and agents asked for. */
export function ProposalQueue({ status, found, kinds, empty, children }: { status: ProposalStatus; found?: boolean; /** Only these kinds. */ kinds?: string[]; empty: string; children?: ReactNode }) {
  const { can } = useSession();
  const publisher = usePublisher();
  const { data, error } = useQuery(query<Reply>(url('/api/proposals', { status, found: found?.toString() })));
  const rows = (data?.proposals ?? []).filter((p) => p.status === status && (!kinds || kinds.includes(p.kind)));
  const [filter, setFilter] = useState({ kind: '', domain: '', confidence: '', term: '' });
  const [ticked, setTicked] = useState<Set<string>>(new Set());
  const [openId, setOpenId] = useState<string | null>(null);
  const detail = useRef<HTMLDivElement>(null);

  const needle = filter.term.trim().toLowerCase();
  const list = rows.filter((p) => (!filter.kind || p.kind === filter.kind) && (!filter.domain || p.domain === filter.domain) && p.confidence >= Number(filter.confidence) && `${p.title} ${p.subject} ${p.object}`.toLowerCase().includes(needle));
  const entries = entriesOf(list);
  const current = entries.find((e) => e.id === openId) ?? entries[0];
  const selected = list.filter((p) => ticked.has(p.id));
  // An unexplained value has nothing to approve, so bulk approval leaves it out.
  const approvable = selected.filter((p) => p.kind !== 'ambiguity');
  const decidable = can('review') && status !== 'published';
  const set = (patch: Partial<typeof filter>) => setFilter({ ...filter, ...patch });

  function open(id: string) {
    setOpenId(id);
    // Below the split layout the detail sits under the list.
    if (matchMedia('(max-width: 1023px)').matches) requestAnimationFrame(() => detail.current?.scrollIntoView({ behavior: 'smooth' }));
  }
  /** After a decision, the next proposal is opened. */
  function advance() {
    const i = entries.findIndex((e) => e.id === current?.id);
    setOpenId((entries[i + 1] ?? entries[i - 1])?.id ?? null);
  }
  const decideMany = (approve: boolean) => post<{ decided: number; errors: string[] }>('/api/proposals/bulk', { ids: (approve ? approvable : selected).map((p) => p.id), approve });
  const reportMany = (verb: string) => (r: { decided: number; errors: string[] }) => {
    setTicked(new Set());
    if (r.errors.length) toast.error(`${r.decided} ${verb}, ${r.errors.length} failed: ${r.errors[0]}`); else toast.success(`${r.decided} ${verb}`);
  };

  if (error) return <Notice tone="error">{error.message}</Notice>;
  if (!data) return <Loading>{WAITING}</Loading>;
  if (!rows.length) return <Panel><EmptyState icon={CircleCheck} title={empty}>{children}</EmptyState></Panel>;
  return (
    <>
      <Toolbar>
        <SearchInput label="Filter proposals" value={filter.term} onValueChange={(term) => set({ term })} className="sm:w-60" />
        <Choice title="Only changes of this kind" label="Kind" value={filter.kind} onValueChange={(kind) => set({ kind })} options={[{ value: '', label: 'All kinds' }, ...[...new Set(rows.map((p) => p.kind))].map((k) => ({ value: k, label: KINDS[k] ?? k }))]} />
        <Choice title="Only changes in this domain" label="Domain" value={filter.domain} onValueChange={(domain) => set({ domain })} options={[{ value: '', label: 'All domains' }, ...[...new Set(rows.map((p) => p.domain))].sort().map((d) => ({ value: d, label: d }))]} />
        <Choice title="Only as sure as this" label="Confidence" value={filter.confidence} onValueChange={(confidence) => set({ confidence })} options={CONFIDENCE} />
      </Toolbar>
      <div className="grid items-start gap-6 lg:grid-cols-[minmax(20rem,2fr)_minmax(0,3fr)]">
        <Card size="sm" role="region" aria-label="Proposals" className="min-w-0 gap-0 py-0 lg:sticky lg:top-18 lg:max-h-[calc(100vh-6rem)]">
          {decidable && (
            <div className="flex min-h-12 items-center gap-3 border-b px-4 py-2">
              <Checkbox title="Select or clear all that are shown" aria-label="Select all shown" checked={selected.length === 0 ? false : selected.length === list.length ? true : 'indeterminate'} onCheckedChange={(v) => setTicked(new Set(v === true ? list.map((p) => p.id) : []))} />
              <span className="text-muted-foreground flex-1 tabular-nums">{selected.length ? `${selected.length} selected` : count(entries.length, 'proposal')}</span>
              {selected.length > 0 && <>
                {publisher && approvable.length > 0 && <ActionButton title="Makes the selected ones live now" size="sm" variant="default" action={() => publish(approvable.map((p) => p.id))} success={(r) => `Live as revision ${r.number}`} onDone={() => setTicked(new Set())}
                  ask={approvable.length > 1 ? { title: `Publish ${count(approvable.length, 'change')}?`, description: 'They become one revision, which can be rolled back.', confirmLabel: 'Publish' } : undefined}>Publish{approvable.length < selected.length && ` ${approvable.length}`}</ActionButton>}
                {!publisher && status !== 'approved' && approvable.length > 0 && <ActionButton title="Approves the selected ones. They are live once published." size="sm" variant="default" action={() => decideMany(true)} onDone={reportMany('approved')}>Approve{approvable.length < selected.length && ` ${approvable.length}`}</ActionButton>}
                {status !== 'rejected' && <ActionButton title={status === 'approved' ? 'Takes the approval back' : 'Turns the selected ones down'} size="sm" action={() => decideMany(false)} onDone={reportMany(status === 'approved' ? 'withdrawn' : 'rejected')}>{status === 'approved' ? 'Withdraw' : 'Reject'}</ActionButton>}
              </>}
            </div>
          )}
          <ItemGroup className="block overflow-y-auto">
            {entries.slice(0, MAX_SHOWN).map(({ id, title, items }) => { const p = items[0]!, on = items.filter((x) => ticked.has(x.id)).length; return (
              <Item key={id} role="listitem" size="sm" className={cn('hover:bg-muted/50 border-b-border relative flex-nowrap items-start gap-3 rounded-none px-4 last:border-b-transparent', id === current?.id && 'bg-accent hover:bg-[color-mix(in_oklch,var(--accent),var(--foreground)_5%)]')}>
                {decidable && <Checkbox title={`Select ${title}`} className="relative z-10 mt-0.5" aria-label={`Select ${title}`} checked={on === 0 ? false : on === items.length ? true : 'indeterminate'} onCheckedChange={(v) => setTicked((t) => { const next = new Set(t); for (const x of items) if (v === true) next.add(x.id); else next.delete(x.id); return next; })} />}
                <ItemContent className="min-w-0">
                  <Button title="Shows what would change and why" variant="link" onClick={() => open(id)} aria-current={id === current?.id || undefined} className="text-foreground h-auto w-full shrink justify-start p-0 text-left leading-snug whitespace-normal wrap-anywhere after:absolute after:inset-0 hover:no-underline active:translate-none! focus-visible:ring-0 focus-visible:after:ring-2 focus-visible:after:ring-ring focus-visible:after:ring-inset">{title}</Button>
                  <div className="text-muted-foreground flex flex-wrap gap-x-2 text-xs"><span>{KINDS[p.kind] ?? p.kind}</span><span>{p.domain}</span>{p.kind !== 'ambiguity' && p.confidence < 1 && <span className="tabular-nums">{Math.round(p.confidence * 100)}%</span>}{p.flags.length > 0 && items.length === 1 && <span className="text-warning">{p.flags.join(', ')}</span>}</div>
                </ItemContent>
              </Item>
            ); })}
            {!list.length && <div role="listitem" className="text-muted-foreground p-8 text-center">No proposal matches these filters.</div>}
            {entries.length > MAX_SHOWN && <div role="listitem" className="text-muted-foreground p-4 text-center text-xs">Showing {MAX_SHOWN} of {fmtNum(entries.length)}. Narrow the filters to see the rest.</div>}
          </ItemGroup>
        </Card>
        <div ref={detail} className="min-w-0 scroll-mt-16">{current && (current.items.length > 1 ? <Suspense key={current.id} fallback={<Loading><Panel><ListRows rows={7} /></Panel></Loading>}><OpenValues column={current.id} title={current.title} items={current.items} decidable={decidable} /></Suspense> : <Detail key={current.items[0]!.id} p={current.items[0]!} decidable={decidable} onDecided={advance} />)}</div>
      </div>
    </>
  );
}

/** One proposal on a page of its own, for links from elsewhere. */
export function OneProposal({ id }: { id: string }) {
  const { can } = useSession();
  const navigate = useNavigate();
  const p = useApi<Reply>(url('/api/proposals', { id })).proposals[0];
  const found = !!p && /^(rules$|llm:)/.test(p.proposed_by);
  const place = found ? placeOf(p.kind) : undefined;
  const back = { link: linkOptions({ to: place?.path ?? '/review' }), label: place?.title ?? 'Review' };
  if (!p) return <Page><EmptyState icon={CircleCheck} title="This proposal is gone" action={<Button title="Opens what still waits" asChild variant="outline"><Link to="/review">Go to Review</Link></Button>}>It was decided or replaced meanwhile.</EmptyState></Page>;
  return (
    <Page>
      <PageHeader back={back} title={p.title} meta={<Badge variant="secondary">{(STATUSES.find(([key]) => key === p.status) ?? [])[1] ?? p.status}</Badge>} />
      <Detail p={p} decidable={can('review') && p.status !== 'published'} onDecided={() => navigate(back.link)} />
    </Page>
  );
}

/** What is approved and not served yet, with the button that publishes it. */
export function PublishBar() {
  const { can, status } = useSession();
  const { approved } = status.review;
  const [message, setMessage] = useState('');
  const [error, setError] = useState('');
  const { run, pending } = useAction();
  const navigate = useNavigate();
  const waiting = useQuery({ ...query<Reply>(url('/api/proposals', { status: 'approved' })), enabled: !!approved });
  const values = !!waiting.data?.proposals.some((p) => p.status === 'approved' && OF_VALUES.includes(p.kind));
  if (!approved) return null;
  return (
    <div className="flex flex-col gap-3">
      <Item asChild variant="outline" className="border-primary/30 bg-primary/8"><form onSubmit={onSubmit(() => run(() => post<{ number: number; added: number; removed: number }>('/api/publish', { message }), { onDone: (r) => { setMessage(''); setError(''); toast.success(`Published revision ${r.number} (+${r.added} −${r.removed})`, values ? { duration: 9000, action: { label: 'View values', onClick: () => navigate({ to: '/entities' }) } } : undefined); }, onFail: setError }))}>
        <ItemTitle>{count(approved, 'approved change')} not served yet</ItemTitle>
        <Input className="bg-background min-w-48 flex-1" placeholder="What changed? (optional)" aria-label="Revision message" value={message} onChange={(e) => setMessage(e.target.value)} />
        <SubmitButton pending={pending} disabled={!can('publish')} title={can('publish') ? 'Validates first, then switches SQL, SPARQL and MCP together' : 'Needs the publish scope'} icon={<GitCommitHorizontal />}>Publish revision</SubmitButton>
      </form></Item>
      {error && <Notice tone="error">{error}</Notice>}
    </div>
  );
}

function Detail({ p, decidable, onDecided }: { p: Proposal; decidable: boolean; onDecided: () => void }) {
  const { base } = useSession();
  const publisher = usePublisher();
  const navigate = useNavigate();
  const [note, setNote] = useState('');
  const [raw, setRaw] = useState(false);
  const [linkType, setLinkType] = useState(p.payload?.link_type ?? 'exact_match');
  const full = useQuery(query<{ added: string; removed: string; effect: Effect | null }>(`/api/proposals/${p.id}`));
  const notes = p.payload?.page?.markdown || p.payload?.asset_page?.markdown;
  // An unexplained value has nothing to approve: it is explained, or left as it is.
  const question = p.kind === 'ambiguity';
  const warnings = full.data?.effect?.warnings ?? [];
  // Says where what was switched on can be seen.
  async function published(revision: number) {
    const live = `Live as revision ${revision}`;
    if (!OF_VALUES.includes(p.kind)) { toast.success(live); return; }
    // A new dictionary is about its column, and makes the list; a change of kind is about the list.
    const of = p.kind === 'entity_set' ? p.object : p.subject;
    const found = await get<EntityList>(url('/api/entities', { list: of, limit: '1' })).catch(() => null);
    const list = found?.kinds.find(([k]) => k.list === of)?.[0];
    toast.success(list ? `${count(found!.total, 'value')} in ${list.title}` : live, { duration: 9000, action: { label: 'View', onClick: () => navigate({ to: '/entities', search: list ? { list: of } : {} }) } });
  }
  const decide = (approve: boolean) => () => post(`/api/proposals/${p.id}/decide`, { approve, note: note || null, link_type: p.kind === 'external_link' ? linkType : null });
  return (
    <Card role="article" className="overflow-visible pb-0">
        <CardHeader>
          <div className="flex flex-wrap items-center gap-2"><Badge title="What kind of change it is" variant="secondary">{KINDS[p.kind] ?? p.kind}</Badge><Badge title="The domain it belongs to" variant="secondary">{p.domain}</Badge>{p.flags.map((f) => <Badge title="Look at this before you decide" key={f} variant="warning">{f}</Badge>)}</div>
          <CardTitle role="heading" aria-level={2} className="text-lg font-semibold tracking-tight wrap-anywhere">{p.title}</CardTitle>
          <CardDescription>Proposed by {p.proposed_by.replace(/^llm:/, 'model ')} {fmtTime(p.created_at)}{p.reviewed_by && <> · reviewed by {p.reviewed_by} {fmtTime(p.reviewed_at)}</>}{p.published_in && <> · published in revision {p.published_in}</>}</CardDescription>
        </CardHeader>
      <CardContent className="flex flex-col gap-5 pb-5">
        <Facts className="lg:grid-cols-2" items={[
          ['About', isWeb(p.subject) ? <RawIri iri={p.subject} /> : p.subject],
          ...(p.object ? [['Target', isWeb(p.object) && !/\s/.test(p.object) ? <RawIri iri={p.object} /> : p.object] as [string, ReactNode]] : []),
          ...(question || p.confidence >= 1 ? [] : [['Confidence', <span key="c" className="flex items-center gap-2 tabular-nums"><Progress aria-label="Confidence" value={p.confidence * 100} className="w-24" />{Math.round(p.confidence * 100)}%</span>] as [string, ReactNode]]),
          ...(p.note ? [['Note', p.note] as [string, ReactNode]] : []),
        ]} />
        {full.data?.effect && <Changes effect={full.data.effect} />}
        {p.evidence.length > 0 && (
          <section className="flex flex-col gap-2"><h3 className="font-semibold">Why</h3>
            <Card size="sm" className="py-0"><Table><TableBody>{p.evidence.map((e, i) => <TableRow key={i}><TableCell className="text-muted-foreground w-40">{e.label}</TableCell><TableCell className="wrap-anywhere">{e.detail}{e.weight ? <span className="text-muted-foreground text-xs"> (weight {e.weight})</span> : null}</TableCell></TableRow>)}</TableBody></Table></Card>
          </section>
        )}
        {p.payload?.metric && (p.status === 'pending' || p.status === 'approved') && <section className="flex flex-col gap-2"><h3 className="font-semibold">Result over all rows</h3><MetricValue compare {...p.payload.metric} /></section>}
        {notes && <section className="flex flex-col gap-2"><h3 className="font-semibold">Proposed notes</h3><Markdown>{notes}</Markdown></section>}
        {p.added_count + p.removed_count > 0 && <Collapsible open={raw} onOpenChange={setRaw} className="flex flex-col gap-2">
          <CollapsibleTrigger asChild><Button title="The same change as the graph stores it" variant="ghost" size="sm" className="-ml-3 self-start"><ChevronRight className={cn('transition-transform', raw && 'rotate-90')} />Statements <Delta added={p.added_count} removed={p.removed_count} /></Button></CollapsibleTrigger>
          <CollapsibleContent className="flex flex-col gap-2">
          {Math.max(p.added_count, p.removed_count) > STATEMENTS && <p className="text-muted-foreground text-xs">The first {fmtNum(STATEMENTS)} are shown.</p>}
          {full.isPending && <Loading><CodeLines /></Loading>}
          {full.error && <Notice tone="error">{full.error.message}</Notice>}
          {full.data?.added.trim() && <CodeView title="Added" code={full.data.added.trim()} language="turtle" change="added" contentClassName="max-h-72" />}
          {full.data?.removed.trim() && <CodeView title="Removed" code={full.data.removed.trim()} language="turtle" change="removed" contentClassName="max-h-72" />}
          </CollapsibleContent>
        </Collapsible>}
        {/* Switching a column on asked nothing, so its dictionary is chosen or renamed here. */}
        {decidable && p.status === 'pending' && (p.kind === 'entity_set' || p.kind === 'code_list_binding' && !p.payload?.thing) && <SetChooser p={p} />}
        {/* An unexplained value gets a meaning in its own column, or becomes another name of an
            entry for every column that uses the dictionary. */}
        {decidable && question && p.payload?.value && <Suspense fallback={<Loading><FormFields fields={1} /></Loading>}>
          <HereOnly value={p.payload.value} column={p.payload.field} likely={p.payload.candidates} onDone={onDecided} />
          <NameProposal value={p.payload.value} lang={p.payload.lang} base={base} />
        </Suspense>}
      </CardContent>
      {decidable && (
        <CardFooter className="bg-card sticky bottom-0 -mt-5 flex-wrap gap-2 border-t py-4!">
          <Input className="min-w-40 flex-1" placeholder="Note for the record (optional)" aria-label="Note" value={note} onChange={(e) => setNote(e.target.value)} />
          {p.kind === 'external_link' && <Choice title="How close the two are" label="Link type" value={linkType} onValueChange={setLinkType} options={LINK_TYPES} />}
          {p.status === 'pending' && <CorrectButton id={p.id} />}
          {p.status !== 'rejected' && <ActionButton title={p.status === 'approved' ? 'Takes the approval back' : question ? 'It stays unexplained and is not asked again' : 'Nothing is changed'} icon={<X />} action={decide(false)} success={p.status === 'approved' ? 'Approval withdrawn' : question ? 'Left unexplained' : 'Rejected'} onDone={onDecided}>{p.status === 'approved' ? 'Withdraw approval' : question ? 'Leave unexplained' : 'Reject'}</ActionButton>}
          {p.status !== 'approved' && !question && <ActionButton title="Approves it. It is live once it is published." variant={publisher ? 'outline' : 'default'} icon={<Check />} action={decide(true)} success="Approved. It is live once it is published." onDone={onDecided}>Approve</ActionButton>}
          {publisher && !question && <ActionButton variant="default" icon={<GitCommitHorizontal />} title="Makes it live as a revision of its own" ask={warnings.length ? { title: 'Take this away?', description: `${warnings.join('. ')}. The revision can be rolled back.`, confirmLabel: 'Publish' } : undefined} onDone={(r) => { void published(r.number); onDecided(); }}
            action={async () => { if (p.status !== 'approved' && (note || p.kind === 'external_link')) await decide(true)(); return publish([p.id]); }}>{p.status === 'approved' ? 'Publish' : 'Approve and publish'}</ActionButton>}
        </CardFooter>
      )}
    </Card>
  );
}

const amount = (n: number, what: string) => (n ? [`${fmtNum(n)} ${what}`] : []);

/** What a change does, worked out from its statements and not from its title. */
function Changes({ effect }: { effect: Effect }) {
  if (!effect.lines.length && !effect.warnings.length) return null;
  return (
    <section className="flex flex-col gap-2"><h3 className="font-semibold">What changes</h3>
      {effect.warnings.length > 0 && <Notice tone="warning">{effect.warnings.join('. ')}.</Notice>}
      {effect.lines.length > 0 && <Card size="sm" className="py-0"><Table className="table-fixed"><TableBody>{effect.lines.map((l) => (
        <TableRow key={`${l.what} ${l.title}`}>
          <TableCell className="w-2/5 align-top whitespace-normal wrap-anywhere"><span className="font-medium">{l.title}</span><span className="text-muted-foreground block text-xs">{CHANGED[l.what] ?? l.what}</span></TableCell>
          <TableCell className="align-top whitespace-normal wrap-anywhere">
            <span className="tabular-nums">{[...amount(l.added, 'new'), ...amount(l.changed, 'changed'), ...amount(l.removed, 'taken away')].join(', ')}</span>
            {l.examples.map((e) => <span key={e} className="text-muted-foreground block text-xs">{e}</span>)}
          </TableCell>
        </TableRow>
      ))}</TableBody></Table></Card>}
    </section>
  );
}
const CHANGED: Record<string, string> = { entities: 'Entities', relationships: 'Relationship between entities', properties: 'Property', names: 'Names', links: 'External links', values: 'Values that name an entity', definitions: 'Definitions' };

function SetChooser({ p }: { p: Proposal }) {
  const isNew = p.kind === 'entity_set';
  const { sets } = useApi<{ sets: EntitySet[] }>('/api/entity-sets');
  const [target, setTarget] = useState(isNew ? '' : p.object);
  const [name, setName] = useState(isNew ? p.payload?.set_title || p.title.match(/"(.+?)"/)?.[1] || '' : '');
  const { run, pending } = useAction();
  return (
    <form className="flex flex-col gap-2" onSubmit={onSubmit(() => run(() => post(`/api/proposals/${p.id}/entity-set`, { set: target ? { existing: target } : { new: name.trim() } }), { success: 'Dictionary changed. It still waits for approval.' }))}>
      <h3 className="font-semibold">Value dictionary</h3>
      <div className="flex flex-wrap gap-2">
        {/* One dictionary for the code and the name of a thing is new by nature; only its name is open. */}
        {!p.payload?.thing && <Choice title="Whose entries explain these values" label="Value dictionary" value={target} onValueChange={setTarget} options={[{ value: '', label: 'New dictionary named…' }, ...sets.map((s) => ({ value: s.iri, label: s.title }))]} />}
        {!target && <Input className="min-w-40 flex-1" required maxLength={100} placeholder="Name of the dictionary" aria-label="Name of the dictionary" value={name} onChange={(e) => setName(e.target.value)} />}
        <SubmitButton title="Changes the proposal. It still waits for approval." pending={pending} variant="outline">{p.payload?.thing ? 'Rename' : 'Change dictionary'}</SubmitButton>
      </div>
    </form>
  );
}

const valueOf = (p: Proposal) => p.payload?.value ?? '';

/** The values of one column that nothing explains. Any number of them can have one answer. */
function OpenValues({ column, title, items, decidable }: { column: string; title: string; items: Proposal[]; decidable: boolean }) {
  const [ticked, setTicked] = useState<Set<string>>(new Set());
  const [single, setSingle] = useState<string | null>(null);
  const use = useApi<{ columns: ColumnUse[] }>(url('/api/columns', { iri: column })).columns[0];
  // What was answered stays open until the answer is published.
  const waiting = useApi<Reply>(url('/api/proposals', { kind: 'value_mapping', status: 'pending' })).proposals;
  const approved = useApi<Reply>(url('/api/proposals', { kind: 'value_mapping', status: 'approved' })).proposals;
  const answers = [...waiting, ...approved].filter((p) => p.payload?.field === column);
  const answered = new Map(answers.flatMap((p) => (p.payload?.values ?? []).map((v) => [v, p] as const)));
  const waits = useWaits();
  const dictionary = use?.scheme ?? use?.set;
  const alone = items.find((p) => p.id === single);
  if (alone) return <div className="flex flex-col items-start gap-3"><Button title="Back to all values of this column" size="sm" variant="ghost" onClick={() => setSingle(null)}><ArrowLeft />All values</Button><div className="w-full min-w-0"><Detail p={alone} decidable={decidable} onDecided={() => setSingle(null)} /></div></div>;
  const chosen = items.filter((p) => ticked.has(p.id));
  const tick = (rows: Proposal[], on: boolean) => setTicked((t) => { const next = new Set(t); for (const p of rows) if (on) next.add(p.id); else next.delete(p.id); return next; });
  const clear = () => setTicked(new Set());
  // Those that a click can answer come first, then the most frequent.
  const rank = (p: Proposal) => (answered.has(valueOf(p)) ? 2 : p.payload?.candidates?.length ? 0 : 1);
  const rows = [...items].sort((a, b) => rank(a) - rank(b) || (b.payload?.rows ?? 0) - (a.payload?.rows ?? 0) || valueOf(a).localeCompare(valueOf(b)));
  return (
    <div className="flex min-w-0 flex-col gap-4">
      <DataTable title={title} rows={rows} rowId={(p) => p.id} pageSize={50} tableClassName="table-fixed" searchLabel="Find a value" search={valueOf} empty="No value matches."
        description={dictionary && <>None is an entry of <Link className="link" to="/entities" search={{ set: dictionary[0] }}>{dictionary[1]}</Link>, or several are. Choose those that mean the same, or nothing.</>}
        columns={[
          ...(decidable ? [{ id: 'tick', title: '', className: 'w-10 [td&]:align-top', header: (found: Proposal[]) => { const on = found.filter((p) => ticked.has(p.id)).length, label = `Select all ${count(found.length, 'value')}`; return <Checkbox aria-label={label} title={label} checked={on === 0 ? false : on === found.length ? true : 'indeterminate'} onCheckedChange={(v) => tick(found, v === true)} />; },
            cell: (p: Proposal) => <Checkbox title={`Select ${valueOf(p)}`} aria-label={`Select ${valueOf(p)}`} checked={ticked.has(p.id)} onCheckedChange={(v) => tick([p], v === true)} /> }] : []),
          { id: 'value', title: 'Value', value: valueOf, className: 'w-1/3 [td&]:align-top whitespace-normal', cell: (p) => <Button title="Opens this value alone, also to add it as a name everywhere" variant="link" className="h-auto max-w-full shrink p-0 text-left wrap-break-word whitespace-normal" onClick={() => setSingle(p.id)}><Code>{valueOf(p)}</Code></Button> },
          { id: 'may', title: 'It may mean', className: '[td&]:align-top whitespace-normal', cell: (p) => {
            const answer = answered.get(valueOf(p));
            if (answer) return <Link className="link" to="/review" search={{ id: answer.id }}>Answered, not published</Link>;
            return <div className="flex flex-wrap gap-1.5">{(p.payload?.candidates ?? []).map(([iri, label]) => (decidable
              ? <ActionButton key={iri} title={`Means ${label} in this column. Waits in Review. ${iri}`} size="sm" className="h-auto min-h-8 max-w-full shrink py-1 text-left whitespace-normal" action={() => post<{ proposal: string }>('/api/columns/values', { column, values: [valueOf(p)], meaning: { entry: iri } })} onDone={(r) => waits(r.proposal)}>{label}</ActionButton>
              : <Badge key={iri} variant="secondary">{label}</Badge>))}</div>;
          } },
          { id: 'rows', title: 'Rows', align: 'right', className: 'w-18 [td&]:align-top', value: (p) => p.payload?.rows, cell: (p) => (p.payload?.rows ? fmtNum(p.payload.rows) : '—') },
        ]} />
      {chosen.length > 0 && dictionary && (
        <Card size="sm" className="sticky bottom-4 shadow-lg">
          <CardHeader><CardTitle role="heading" aria-level={3}>What {chosen.length === 1 ? 'the chosen value means' : `the ${fmtNum(chosen.length)} chosen values mean`}</CardTitle></CardHeader>
          <CardContent className="flex flex-col gap-2">
            <Suspense fallback={<Loading><FormFields fields={1} /></Loading>}><MeaningForm column={column} values={chosen.map(valueOf)} dictionary={dictionary} how="open" onDone={clear} /></Suspense>
            <ActionButton title="They stay unexplained and are not asked again" size="sm" variant="ghost" className="self-start" icon={<X />} action={() => post<{ decided: number; errors: string[] }>('/api/proposals/bulk', { ids: chosen.map((p) => p.id), approve: false })} success="Left unexplained" onDone={clear}>Leave unexplained</ActionButton>
          </CardContent>
        </Card>
      )}
    </div>
  );
}

function HereOnly({ value, column, likely, onDone }: { value: string; column?: string; likely?: [string, string][]; onDone: () => void }) {
  const c = useApi<{ columns: ColumnUse[] }>(url('/api/columns', { iri: column ?? 'none' })).columns[0];
  const dictionary = c?.scheme ?? c?.set;
  if (!c || !dictionary) return null;
  return <section className="flex flex-col gap-3"><h3 className="font-semibold">Only in {c.column}, “{value}” means</h3><MeaningForm column={c.iri} values={[value]} dictionary={dictionary} how="open" likely={likely} onDone={onDone} /></section>;
}

function NameProposal({ value, lang, base }: { value: string; lang?: string; base: string }) {
  const [term, setTerm] = useState('');
  const [entity, setEntity] = useState<string[]>([]);
  const [asked, setAsked] = useState('');
  useEffect(() => { const timer = setTimeout(() => setAsked(term.trim()), 200); return () => clearTimeout(timer); }, [term]);
  const { data, isFetching } = useQuery({ ...query<{ iri: string; label: string; layer: string }[]>(url('/api/search', { q: asked })), enabled: asked.length > 1, placeholderData: (previous) => previous });
  const { run, pending } = useAction();
  const options = (data ?? []).filter((r) => r.layer === 'entities').map((r) => ({ id: r.iri, label: r.label, hint: shortIri(r.iri, base) }));
  return (
    <form className="flex flex-col gap-3" onSubmit={onSubmit(() => run(() => post('/api/aliases', { entity: entity[0], alias: value, lang: lang || 'und' }), { success: `Proposed "${value}" as another name`, onDone: () => { setEntity([]); setTerm(''); } }))}>
      <h3 className="font-semibold">Everywhere, “{value}” is another name of</h3>
      <Input placeholder="Find an entity" aria-label="Find an entity" value={term} onChange={(e) => setTerm(e.target.value)} />
      {asked.length > 1 && <Picker single label="Entity" options={options} value={entity} onValueChange={setEntity} placeholder={options.length ? `Choose from ${count(options.length, 'match', 'matches')}` : isFetching ? 'Searching…' : 'No match'} />}
      <SubmitButton title="Sends the name to Review" pending={pending} disabled={!entity.length} variant="outline" icon={<Plus />} className="self-start">Propose name</SubmitButton>
    </form>
  );
}
