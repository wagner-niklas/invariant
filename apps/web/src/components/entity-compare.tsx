// The records behind one kind of entity: what was put together, and the questions only a person can
// answer.
import { linkFor } from '@/lib/iri';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { Check, ChevronRight, GitMerge, SearchCheck, SlidersHorizontal, Unlink, X } from 'lucide-react';
import { Suspense, useDeferredValue, useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { WAITS } from '@/components/change-form';
import { useDiscovery, Working as Reading } from '@/components/discovery';
import { TypeSetup } from '@/components/entity-type';
import { PropertiesPanel } from '@/components/properties';
import { Choice, SidePanel } from '@/components/form';
import { ListRows, Loading } from '@/components/loading';
import { Notice, Page, PageHeader, Panel, SearchInput, Toolbar } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Skeleton } from '@/components/ui/skeleton';
import { post, query, url, useApi } from '@/lib/api';
import { onlyNamed } from '@/components/entity-types';
import { count, fmtNum, fmtTime } from '@/lib/format';
import type { EntityGroup, EntityQuestion, EntityRecord, OneType } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const STEP = 10;

export function TypeView({ slug }: { slug: string }) {
  const { can, base } = useSession();
  const path = `/api/entity-types/${encodeURIComponent(slug)}` as const;
  const { type: t, last, published, waiting } = useApi<OneType>(path);
  const { progress } = useDiscovery();
  const [setup, setSetup] = useState(false);
  const on = t.tables.filter((x) => x.on), running = progress?.running ?? false, named = onlyNamed(t);
  return (
    <Page>
      <PageHeader back={{ link: { to: '/entities', search: { list: t.list } }, label: 'Values' }} title={t.title} description={named ? 'What is known about them. Their names come from your columns.' : 'What is known about them, and which records in your sources are the same one.'}
        actions={can('review') && !named && <Button title="Which tables name these things, and in which columns" variant="outline" onClick={() => setSetup(true)}><SlidersHorizontal />Tables</Button>} />
      <Reading />
      {t.refused && <Notice tone="warning">{t.refused}</Notice>}
      {!t.off && <Suspense fallback={<Loading><Panel><ListRows /></Panel></Loading>}><PropertiesPanel type={t} /></Suspense>}
      {named ? <Panel title="Where they come from" description={t.named_by?.length ? 'No table lists them. Each different value of these columns is one.' : 'No column of your tables names them any more. What was published about them stays.'} actions={<Button title="Opens Extraction, where these columns are chosen" asChild size="sm" variant="outline"><Link to="/extraction">Change</Link></Button>}>
        {!!t.named_by?.length && <ul className="flex flex-wrap gap-1.5">{t.named_by.map((c) => <li key={c}><Badge asChild variant="secondary" className="font-mono font-normal"><Link {...linkFor(c, base)}>{c.split('/').slice(-2).map(decodeURIComponent).join('.')}</Link></Badge></li>)}</ul>}
      </Panel> : <Panel title="Records" description={`What tells them apart is compared on this server: ${Object.values(t.strategy.traits).map((x) => x.name).join(', ') || 'numbers and names'}. It is kept in memory, not stored, until you send it to review.`}
        actions={can('review') && can('query') && !running && !t.refused && (
          <ActionButton title="Reads the records of these tables and looks for the same things. What is found waits for you." size="sm" variant={last ? 'outline' : 'default'} icon={<SearchCheck />} disabled={!on.length} action={() => post('/api/entity-types/find', { types: [slug] })} success="Reading has started"
            ask={t.paid ? { title: 'Read the chosen tables?', description: 'Some of them are in a source that is paid by use. It runs one query for each table on its own warehouse, which may cost money there.', confirmLabel: 'Read them' } : undefined}>{last ? 'Compare again' : `Compare ${count(on.length, 'table')}`}</ActionButton>
        )}>
        {last && <p className="tabular-nums"><strong className="font-semibold">{fmtNum(last.records)}</strong> records are <strong className="font-semibold">{fmtNum(last.entities)}</strong> {last.entities === 1 ? 'entity' : 'entities'}.{last.several > 0 && ` ${fmtNum(last.several)} of them are in more than one record.`} <span className="text-muted-foreground">{fmtTime(last.at)}</span></p>}
        {last?.notes.map((n) => <Notice key={n} tone="warning">{n}</Notice>)}
        {published.entities > 0 && <p className="text-muted-foreground tabular-nums">Published: {count(published.entities, 'entity', 'entities')} with {count(published.records, 'record')}. <Link className="link" to="/entities" search={{ list: t.list }}>Open the list</Link></p>}
        {waiting ? <Notice action={<Button title="Opens what was sent to Review" asChild size="sm" variant="outline"><Link to="/review" search={{ id: waiting }}>Open Review</Link></Button>}>What was found waits in Review. It is live once somebody approved it.</Notice> : last && !last.published && can('review') && <ActionButton title="Sends what was put together to Review" className="self-start" variant="default" icon={<GitMerge />} action={() => post(`${path}/propose`)} success={WAITS}
          ask={last.open ? { title: 'Send to review now?', description: `${count(last.open, 'question')} are still open. Those records stay separate until you answer.`, confirmLabel: 'Send to review' } : undefined}>Send to review: {count(last.entities, 'entity', 'entities')}</ActionButton>}
      </Panel>}
      {last && last.open > 0 && can('query') && <Questions key={last.at} path={path} title={t.title} total={last.open} kinds={last.kinds} />}
      {last && can('query') && <Found key={`list ${last.at}`} path={path} together={last.several > 0} />}
      <SidePanel open={setup} onOpenChange={setSetup} title={t.title} description="Which tables list these things, and which of their columns says what. The more is known, the surer a match is.">
        <Suspense fallback={<Skeleton className="h-60" />}><TypeSetup slug={slug} onDone={() => setSetup(false)} /></Suspense>
      </SidePanel>
    </Page>
  );
}

const keyOf = (r: EntityRecord) => [r.table_iri, r.key];

function Questions({ path, title, total, kinds }: { path: `/api/entity-types/${string}`; title: string; total: number; kinds: Record<string, number> }) {
  const { can } = useSession();
  const [why, setWhy] = useState('');
  const { data, error } = useQuery({ ...query<{ questions: EntityQuestion[]; total: number }>(url(`${path}/questions`, { why, limit: String(STEP) })), placeholderData: keepPreviousData });
  const decide = (body: unknown) => post(`${path}/decide`, body);
  const seen = why ? kinds[why] ?? 0 : 0;
  return (
    <Panel flush title={`${count(total, 'question')} about ${title}`} description="Alike, but not sure. Your answers are remembered for the next time.">
      <Toolbar className="px-4 pb-3">
        <Choice title="Only questions with this reason" label="Reason" value={why} onValueChange={setWhy} options={[{ value: '', label: 'All reasons' }, ...Object.entries(kinds).map(([k, n]) => ({ value: k, label: `${k} (${fmtNum(n)})` }))]} />
        {can('review') && seen > 1 && <>
          <ActionButton title="Asks first, then puts every pair with this reason together" size="sm" icon={<Check />} action={() => decide({ why, seen, same: true })} success="Put together" ask={{ title: `Are all ${fmtNum(seen)} the same?`, description: `Each pair with the reason “${why}” becomes one entity. Look at some of them first.`, confirmLabel: 'All are the same' }}>All the same</ActionButton>
          <ActionButton title="Asks first, then keeps every pair with this reason apart" size="sm" icon={<X />} action={() => decide({ why, seen, same: false })} success="Kept apart" ask={{ title: `Are all ${fmtNum(seen)} different?`, description: 'They stay apart and are not asked again.', confirmLabel: 'All are different' }}>All different</ActionButton>
        </>}
      </Toolbar>
      {error ? <Notice tone="error" className="mx-4 mb-4">{error.message}</Notice> : !data ? <Skeleton className="mx-4 mb-4 h-24" /> : (
        <ul className="divide-y border-t">
          {data.questions.map((q) => (
            <li key={`${keyOf(q.a)} ${keyOf(q.b)}`} className="flex flex-wrap items-center gap-x-6 gap-y-3 px-4 py-3">
              <div className="grid min-w-0 flex-1 basis-96 gap-x-6 gap-y-2 sm:grid-cols-2">{[q.a, q.b].map((r, i) => <RecordText key={i} r={r} other={i ? q.a : q.b} more={q.behind[i]! - 1} />)}</div>
              <div className="flex flex-wrap items-center gap-2"><span className="text-muted-foreground w-40 text-xs">{q.why}</span>
                {can('review') && <>
                  <ActionButton title="These two are one and the same" size="sm" icon={<Check />} action={() => decide({ pairs: [[keyOf(q.a), keyOf(q.b)]], same: true })} aria-label={`${q.a.name} and ${q.b.name} are the same`}>Same</ActionButton>
                  <ActionButton title="These two are not the same. They are not asked again." size="sm" variant="ghost" icon={<X />} action={() => decide({ pairs: [[keyOf(q.a), keyOf(q.b)]], same: false })} aria-label={`${q.a.name} and ${q.b.name} are different`}>Different</ActionButton>
                </>}</div>
            </li>
          ))}
        </ul>
      )}
    </Panel>
  );
}

/** A record; what the other one has differently stands out. */
function RecordText({ r, other, more }: { r: EntityRecord; other?: EntityRecord; more?: number }) {
  const traits = Object.entries(r.traits).filter(([, v]) => v);
  return (
    <div className="min-w-0">
      <p className="font-medium wrap-anywhere">{r.name}</p>
      <p className="text-muted-foreground text-xs wrap-anywhere">{traits.length ? traits.map(([k, v], i) => <span key={k}>{i > 0 && ' · '}<span className={other?.traits[k] && other.traits[k]!.toLowerCase() !== v.toLowerCase() ? 'text-warning' : undefined}>{v}</span></span>) : 'Nothing else is known'}</p>
      <p className="text-muted-foreground font-mono text-xs wrap-anywhere">{r.table.split('.').filter((x) => x !== 'main').join('.')} {r.key}{!!more && more > 0 && <span className="font-sans"> and {count(more, 'more record')}</span>}</p>
    </div>
  );
}

function Found({ path, together }: { path: `/api/entity-types/${string}`; together: boolean }) {
  const { can } = useSession();
  const [text, setText] = useState('');
  const [several, setSeveral] = useState(together);
  const [limit, setLimit] = useState(STEP);
  const [open, setOpen] = useState('');
  const { data, error } = useQuery({ ...query<{ groups: EntityGroup[]; total: number }>(url(`${path}/groups`, { q: useDeferredValue(text.trim()), several: several ? 'true' : null, limit: String(limit) })), placeholderData: keepPreviousData });
  return (
    <Panel flush title={together ? 'What was put together' : 'What was found'} description={together ? 'Open one to see its records. Take one out that does not belong there.' : 'Each one has a record of its own.'}>
      <Toolbar className="px-4 pb-3">
        <SearchInput label="Find by name or number" value={text} onValueChange={(v) => { setText(v); setLimit(STEP); }} />
        <Choice title="Only what has several records, or everything" label="Which" value={several ? '' : 'all'} onValueChange={(v) => { setSeveral(!v); setLimit(STEP); }} options={[{ value: '', label: 'In several records' }, { value: 'all', label: 'All' }]} />
      </Toolbar>
      {error ? <Notice tone="error" className="mx-4 mb-4">{error.message}</Notice> : !data ? <Skeleton className="mx-4 mb-4 h-40" /> : (
        <ul className="divide-y border-t">
          {data.groups.map((c) => {
            const id = keyOf(c.records[0]!).join(' ');
            return (
              <li key={id} className="px-4 py-2">
                <Tip text="Show or hide its records"><button type="button" aria-expanded={open === id} onClick={() => setOpen(open === id ? '' : id)} className="flex w-full items-center gap-2 py-1 text-left">
                  <ChevronRight aria-hidden className={`text-muted-foreground size-4 shrink-0 transition-transform ${open === id ? 'rotate-90' : ''}`} />
                  <span className="min-w-0 flex-1 font-medium wrap-anywhere">{c.name}</span>
                  <span className="text-muted-foreground text-xs tabular-nums">{count(c.records.length, 'record')} in {count(c.systems, 'table')}</span>
                </button></Tip>
                {open === id && <ul className="flex flex-col gap-3 py-2 pl-6">{c.records.map((r, i) => <li key={keyOf(r).join(' ')} className="flex items-start justify-between gap-3"><div className="min-w-0"><RecordText r={r} />{c.because.filter((x) => Math.max(x.a, x.b) === i).map((x) => <p key={`${x.a} ${x.b}`} className="text-muted-foreground text-xs wrap-anywhere">Same as {c.records[Math.min(x.a, x.b)]!.key}: {x.why}</p>)}</div>{can('review') && c.records.length > 1 && <ActionButton title="This record does not belong here. It stands alone from now on." size="sm" variant="ghost" icon={<Unlink />} action={() => post(`${path}/decide`, { take_out: keyOf(r) })} success="Taken out. It counts once it is published." aria-label={`Take out ${r.key}`}>Take out</ActionButton>}</li>)}</ul>}
              </li>
            );
          })}
          {!data.groups.length && <li className="text-muted-foreground px-4 py-6 text-center">Nothing matches.</li>}
        </ul>
      )}
      {data && data.total > data.groups.length && limit < 200 && <Button title="Show more of them" variant="outline" size="sm" className="my-2 self-center" onClick={() => setLimit(Math.min(200, limit + 50))}>Show more ({fmtNum(data.total - data.groups.length)} left)</Button>}
    </Panel>
  );
}
