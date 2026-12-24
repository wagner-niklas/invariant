// What Invariant found in the connected sources: how much is known, and what is worth looking at. All of it comes from published knowledge and earlier reading; no source is asked.
import { Loading } from '@/components/loading';
import { Skeleton } from '@/components/ui/skeleton';
import { useQuery } from '@tanstack/react-query';
import { ArrowRight, Check, Circle, CircleDashed, Compass } from 'lucide-react';
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { useDiscovery, Working } from '@/components/discovery';
import { Details, Panel } from '@/components/page';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemTitle } from '@/components/ui/item';
import { Spinner } from '@/components/ui/spinner';
import { post, query } from '@/lib/api';
import { count, fmtNum } from '@/lib/format';
import { resourceLink, type AppLink } from '@/lib/iri';
import type { Discover as Found, Finding, Stage } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const TILES = 8, SHOWN = 5;

const TYPE_ACTION: Record<string, string> = { property: 'Assign', describe: 'Look', conflict: 'Decide', new: 'Look' };

/** Where a finding can be looked at. What was read and waits for approval is under what needs attention. */
function target({ kind, action: a }: Finding): [link: AppLink, label: string] {
  switch (a.do) {
    case 'entity': return [resourceLink(a.iri), 'Open'];
    case 'relationship': return [{ to: '/relationships' }, 'Look'];
    case 'list': return [{ to: '/entities', search: { list: a.list } }, 'Open'];
    case 'type': return [{ to: '/entities', search: { type: a.slug } }, TYPE_ACTION[kind] ?? 'Compare'];
    case 'enrich': return [{ to: '/linking', search: { list: a.list, provider: a.provider } }, 'Find more'];
    case 'review': return [{ to: '/review', search: { id: a.id } }, 'Review'];
    case 'build': return [{ to: '/extraction', search: { show: 'suggested' } }, 'Look'];
  }
}

export function Discover() {
  const { can, status } = useSession();
  const [all, setAll] = useState(false);
  const { data } = useQuery(query<Found>('/api/discover'));
  const { progress, paid } = useDiscovery();
  if (!status.sources.length) return null;
  if (!data) return <Loading><Panel title="Your knowledge"><Skeleton className="h-8 w-72 max-w-full" /><div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">{[0, 1, 2, 3].map((i) => <Skeleton key={i} className="h-24 rounded-xl" />)}</div></Panel></Loading>;
  // Kinds that were recognised but not read yet are one step, not one finding each.
  const { tiles, counts } = data.page, findings = data.page.findings.filter((f) => f.action.do !== 'build' && f.action.do !== 'review'), waiting = data.page.findings.filter((f) => f.action.do === 'build');
  const may = can('query') && can('review') && !progress?.running;
  const build = (button: { label: string; variant?: 'default' | 'outline' }) => may && (
    <ActionButton title="Reads the suggested columns again and connects what belongs together. Asks first." size="sm" variant={button.variant ?? 'outline'} icon={<Compass />} action={() => post('/api/discovery', { paid: false })} success="Reading has started"
      ask={{ title: 'Read the suggested columns?', description: `Their distinct values are read, records that are surely the same are put together, and what belongs together is connected.${paid?.length ? ` ${paid.join(', ')} ${paid.length === 1 ? 'is' : 'are'} paid by use and left out; you can add ${paid.length === 1 ? 'it' : 'them'} under Extraction.` : ''} The result waits in Review.`, confirmLabel: 'Read them' }}>{button.label}</ActionButton>
  );
  const sum = (n: number, link: AppLink, one: string, many: string, about: string) => ({ n, link, label: n === 1 ? one : many, about });
  const totals = [
    sum(counts.entities, { to: '/entities' }, 'entity', 'entities', 'Published, each once'),
    sum(counts.relationships, { to: '/relationships' }, 'relationship between entities', 'relationships between entities', `Of ${count(counts.relationship_kinds, 'kind')}`),
    sum(counts.table_relationships, { to: '/relationships' }, 'relationship between tables', 'relationships between tables', 'Columns that hold the keys of another table'),
    sum(counts.linked_entities, { to: '/entities', search: { state: 'linked' } }, 'entity linked elsewhere', 'entities linked elsewhere', `With ${count(counts.external_links, 'external link')}`),
  ];
  const absent = counts.entities - counts.in_data;
  return (
    <>
      <Working />
      <Panel title="Your knowledge" actions={tiles.length > 0 && !waiting.length && build({ label: 'Discover again' })}>
        <ul className="flex flex-wrap gap-x-8 gap-y-2">{totals.map((t) => <li key={t.label}><Tip text={t.about}><Link {...t.link} className="link"><span className="text-2xl font-semibold tracking-tight tabular-nums">{fmtNum(t.n)}</span> {t.label}</Link></Tip></li>)}</ul>
        {absent > 0 && <p className="text-muted-foreground"><Link className="link" to="/entities" search={{ state: 'absent' }}>{count(absent, 'entity', 'entities')}</Link> {absent === 1 ? 'is' : 'are'} published, but no connected column names {absent === 1 ? 'it' : 'them'} at the moment.</p>}
        {tiles.length ? (
          <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
            {tiles.slice(0, TILES).map((t) => (
              <Card key={t.list} size="sm" className="hover:bg-muted has-[a:focus-visible]:ring-ring relative transition-colors">
                <CardHeader><CardDescription><Link to="/entities" search={{ list: t.list }} className="outline-none after:absolute after:inset-0">{t.title}</Link></CardDescription><CardTitle className="text-2xl font-semibold tracking-tight tabular-nums">{fmtNum(t.entries)}</CardTitle></CardHeader>
                <Tip text={t.sources.join(', ')}><CardContent className="text-muted-foreground truncate text-xs">{t.sources.length > 1 ? `From ${t.sources.length} sources` : t.sources[0] ?? 'Not in your connected data'}</CardContent></Tip>
              </Card>
            ))}
          </div>
        ) : !waiting.length && <p className="text-muted-foreground max-w-prose">What your tables list appears here, under the names your tables and domains give it.</p>}
        {tiles.length > TILES && <Button title="Opens the list of all entities" asChild size="sm" variant="ghost" className="self-start"><Link to="/entities">All {fmtNum(tiles.length)} kinds<ArrowRight /></Link></Button>}
      </Panel>
      {(findings.length > 0 || waiting.length > 0) && (
        <Panel title="Discoveries" description="Found in your data. Nothing is published until somebody approves it.">
          <ItemGroup className="gap-2!">
            {findings.slice(0, all ? undefined : SHOWN).map((f) => {
              const to = target(f);
              return (
                <Item key={f.id} role="listitem" variant="outline" size="sm">
                  <ItemContent className="min-w-0"><ItemTitle className="line-clamp-none">{f.title}</ItemTitle><ItemDescription className="line-clamp-none">{f.detail}</ItemDescription></ItemContent>
                  <ItemActions><Button title="Opens the page where this is dealt with" asChild size="sm" variant="outline"><Link {...to[0]}>{to[1]}<ArrowRight /></Link></Button></ItemActions>
                </Item>
              );
            })}
          </ItemGroup>
          {findings.length > SHOWN && !all && <Button title="Show the rest" variant="ghost" size="sm" className="self-start" onClick={() => setAll(true)}>{findings.length - SHOWN} more</Button>}
          {waiting.length > 0 && (
            <div className="flex flex-col gap-3 rounded-xl border px-4 py-3">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <p className="min-w-0 flex-1"><span className="font-medium">{count(waiting.length, 'more thing')} in your tables {waiting.length === 1 ? 'is' : 'are'} not in your graph yet</span></p>
                <div className="flex gap-2"><Button title="Opens Extraction, where you choose what is read" asChild size="sm" variant="outline"><Link to="/extraction" search={{ show: 'suggested' }}>Choose columns</Link></Button>{build({ label: 'Discover', variant: findings.length ? 'outline' : 'default' })}</div>
              </div>
              <Details label="Which ones" className="text-xs">
                <ul className="flex flex-col gap-2 text-sm">
                  {waiting.map((f) => {
                    // Kinds of things have a page before they are published; columns that fit a dictionary do not.
                    const slug = f.id.startsWith('new:') && !f.id.startsWith('new:fits:') ? f.id.slice(4) : null;
                    return <li key={f.id}><p>{slug ? <Link className="link" to="/entities" search={{ type: slug }}>{f.title}</Link> : f.title}</p><p className="text-muted-foreground text-xs">{f.detail}</p></li>;
                  })}
                </ul>
              </Details>
            </div>
          )}
        </Panel>
      )}
    </>
  );
}

/** How far each step is, with what it used and could not decide. */
export function DiscoverySteps() {
  const { stages } = useDiscovery();
  return stages?.length ? <Panel title="How far discovery is"><Stages stages={stages} /></Panel> : null;
}

const ICON: Record<Stage['state'], typeof Check> = { done: Check, partly: CircleDashed, running: Circle, todo: Circle, none: Circle };
function Stages({ stages }: { stages: Stage[] }) {
  return (
    <ol className="flex flex-col gap-3">
      {stages.map((s) => { const Icon = ICON[s.state]; return (
        <li key={s.id} className="flex gap-3">{s.state === 'running' ? <Spinner className="mt-0.5" /> : <Icon aria-label={s.state} className={s.state === 'done' ? 'text-success mt-0.5 size-4 shrink-0' : 'text-muted-foreground mt-0.5 size-4 shrink-0'} />}
          <span className="min-w-0"><span className="font-medium">{s.title}</span> <span className="text-muted-foreground">{s.found}</span>{(s.from || s.open) && <span className="text-muted-foreground block text-xs">{[s.from, s.open].filter(Boolean).join(' · ')}</span>}</span></li>
      ); })}
    </ol>
  );
}
