// Links entities to the same things that others describe: Wikidata, a published vocabulary, or
// another list of your own. Shows what would be sent, how far the search is, and what was found,
// to be checked before it is published in one step.
import { getRouteApi, useRouterState, Link, useNavigate } from '@tanstack/react-router';
import { useQuery } from '@tanstack/react-query';
import { ArrowRight, Check, Globe, HelpCircle, Lock, RotateCcw, SearchCheck, Send } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { CheckLabel, Choice } from '@/components/form';
import { Picker } from '@/components/picker';
import { SmartLink } from '@/components/links';
import { EmptyState, Notice, Page, PageHeader, Panel, SearchInput, Toolbar } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { Progress } from '@/components/ui/progress';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { Toggle } from '@/components/ui/toggle';
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group';
import { Working } from '@/components/working';
import { post, url, useApi, useApis, query } from '@/lib/api';
import { count, fmtFact, fmtNum, fmtTime } from '@/lib/format';
import type { EntityTypes, KnowledgeProvider, KnownFact, Links, Proposal, LinkOption, LinkJob, LinkMatch, LinkPlan } from '@/lib/types';

type Found = NonNullable<LinkJob['found']>;

// The languages with the most readers. Any other tag that was chosen before stays in the list.
const LANGUAGES = 'en de fr es it pt nl pl sv da nb fi cs sk hu ro bg el tr uk ru ar he fa hi bn ur id ms vi th zh ja ko ca eu gl hr sl sr lt lv et ga is sw af'.split(' ');
const languageName = (tag: string) => { try { return new Intl.DisplayNames(['en'], { type: 'language' }).of(tag) ?? tag; } catch { return tag; } };
const inWords = (all: string[]) => (all.length > 1 ? `${all.slice(0, -1).join(', ')} and ${all.at(-1)}` : all[0] ?? '');

const route = getRouteApi('/linking');

export default function LinkingRoute() {
  const { list, provider } = route.useSearch();
  return list && provider ? <LinkView key={list + provider} list={list} provider={provider} /> : <Choose list={list ?? ''} />;
}

/** Which entities, and who may know more about them. */
function Choose({ list }: { list: string }) {
  const navigate = route.useNavigate();
  const state = useRouterState({ select: (s) => s.location.state });
  const [{ types }, { providers }] = useApis<[EntityTypes, { providers: KnowledgeProvider[] }]>('/api/entity-types', '/api/knowledge/providers');
  const kinds = types.filter((t) => t.entries > 0 && !t.off).map((k) => ({ value: k.list, label: `${k.title} (${fmtNum(k.entries)})` }));
  return (
    <Page>
      <PageHeader back={{ link: { to: '/entities', search: { list } }, label: 'Values' }} title="Find more about your entities" description="Others describe the same things. A link brings their names in other languages, and facts you can join in SQL and SPARQL. Nothing is sent before you see and allow it." />
      {!kinds.length ? <Panel><EmptyState icon={Globe} title="No entities yet" action={<Button title="Choose the columns entities are read from" asChild><Link to="/extraction">Go to Extraction</Link></Button>}>Choose first which columns give entities.</EmptyState></Panel> : <>
        <Toolbar><Choice title="Which of your entities to look for" label="Which entities" value={list} placeholder="Choose the entities" onValueChange={(v) => void navigate({ search: { list: v }, replace: true })} options={kinds} /></Toolbar>
        <div className="grid gap-4 md:grid-cols-2">
          {providers.filter((p) => p.id !== `list:${list}`).map((p) => (
            <Panel key={p.id} title={p.title} description={p.description} actions={!p.refused && (list ? <Button title="Shows what would be compared or sent before anything starts" asChild size="sm"><Link to="/linking" search={{ list, provider: p.id }} state={{ only: state.only, refresh: state.refresh }}>Choose<ArrowRight /></Link></Button> : <Button size="sm" disabled title="Choose the entities first">Choose</Button>)}>
              <ul className="text-muted-foreground flex flex-col gap-1 text-xs">
                <li className="flex items-center gap-1.5">{p.host ? <><Send className="size-3.5" />Names or identifiers you allow are sent to {p.host}</> : <><Lock className="size-3.5" />{p.refused ? 'Nothing is sent' : 'Compared on this server; nothing is sent'}</>}</li>
                {!p.refused && p.can.includes('facts') && <li>Has facts{p.can.includes('languages') && ', names in other languages'}{p.can.includes('meanings') && ', and a vocabulary with classes and properties'}</li>}
                {p.last && <li className={p.last[1] ? 'text-warning' : undefined}>{p.last[1] ? `Did not answer ${fmtTime(p.last[0])}: ${p.last[1]}` : `Answered ${fmtTime(p.last[0])}`}</li>}
                {(p.entries || p.version || p.licence) && <li>{[p.entries && count(p.entries, 'entry', 'entries'), p.version && `version ${p.version}`, p.licence?.includes('publicdomain/zero') ? 'free to use (CC0)' : p.licence].filter(Boolean).join(' · ')}</li>}
                {p.linked + p.linked_values > 0 && <li>Linked to it: {[p.linked && count(p.linked, 'entity', 'entities'), p.linked_values && `${count(p.linked_values, 'entry', 'entries')} of dictionaries`].filter(Boolean).join(' and ')}.</li>}
                {p.refused && <li className="text-warning">{p.refused}</li>}
              </ul>
            </Panel>
          ))}
        </div>
      </>}
    </Page>
  );
}

function LinkView({ list, provider }: { list: string; provider: string }) {
  const path = url('/api/knowledge/links', { list, provider });
  const first = useApi<Links>(path);
  // The search goes on when this page is left; it is looked at again every moment.
  const { plan, job: latest, known } = useQuery({ ...query<Links>(path), refetchInterval: (q) => (q.state.data?.job?.state === 'running' ? 700 : false) }).data ?? first;
  // A search with somebody else is not about this one.
  const job = latest?.provider === plan.provider ? latest : null;
  // Who comes to read facts again did not come for what was found before.
  const refresh = !!useRouterState({ select: (s) => s.location.state.refresh });
  const [again, setAgain] = useState(refresh);
  const found = !again && job?.state === 'done' ? job.found : null;
  return (
    <Page className={found ? 'pb-28' : undefined}>
      <PageHeader back={{ link: { to: '/linking', search: { list } }, label: 'Find more' }} title={`${plan.title} in ${plan.provider_title}`}
        description="Links your entities to the same things there. You get their names, and facts you can join in SQL and SPARQL."
        actions={found && <Button title="Starts over with other choices" variant="outline" onClick={() => setAgain(true)}><RotateCcw />Start again</Button>} />
      {latest?.state === 'running' && !job && <Notice>Another search for {plan.title} is running. Wait until it is done.</Notice>}
      {job?.state === 'running' ? <Running job={job} /> : found ? (found.again ? <Changes key={found.at} plan={plan} found={found} /> : <Results key={found.at} plan={plan} found={found} />) : <>
        {job?.state === 'failed' && <Notice tone="error" title="The search stopped">{job.error}</Notice>}
        <Ask plan={plan} known={known.facts.filter((f) => f.provider === plan.provider)} onStarted={() => setAgain(false)} />
      </>}
    </Page>
  );
}

/** So many are ticked for a service elsewhere, and shown at once. The others are one click away. */
const SOME = 500;

type By = 'name' | 'identifier' | 'both';
const BY: [By, string, string][] = [['name', 'By name', 'Only their names are used'], ['identifier', 'By identifier', 'Only their identifiers are used. The same one is the same thing, whatever it is called there.'], ['both', 'By both', 'The identifier decides, and the name finds the others']];

/** Exactly what would leave the server, to be allowed or not. */
function Ask({ plan, known, onStarted }: { plan: LinkPlan; known: KnownFact[]; onStarted: () => void }) {
  const { can } = useSession();
  // Those that were selected in the list of entities.
  const { only, refresh } = useRouterState({ select: (s) => s.location.state });
  const [languages, setLanguages] = useState(plan.languages);
  // The organisation's own things are only sent when somebody ticks them. Here nothing leaves.
  const type = useApi<EntityTypes>('/api/entity-types').types.find((t) => t.list === plan.list)?.slug;
  const everything = [...plan.names, ...plan.numbered];
  // Somebody else's service gets one question for each, and a person looks at what comes back: some at a time.
  const [chosen, setChosen] = useState(() => new Set((only ? everything.filter(([iri]) => only.includes(iri)) : plan.own_things && plan.host ? [] : plan.host ? everything.slice(0, SOME) : everything).map(([iri]) => iri)));
  const [listed, setListed] = useState(SOME);
  const [by, setBy] = useState<By>(plan.names.length || !plan.numbered.length ? 'name' : 'identifier');
  const [term, setTerm] = useState('');
  if (plan.refused) return <Notice tone="warning" title="These are not looked for">{plan.refused.charAt(0).toUpperCase() + plan.refused.slice(1)}. Nothing was sent.</Notice>;
  if (!everything.length && !plan.known.length) return <Notice title="They have no names here" action={type && <Button title="Opens what is known about this kind" size="sm" variant="outline" asChild><Link to="/entities" search={{ type }}>Properties</Link></Button>}>They can be found by their identifier. Open the property that holds it and say which one it is there, such as “P439” in Wikidata.</Notice>;
  // Exactly what is used for the search: the names, the identifiers, or both.
  const numbersOf = (iri: string) => plan.identifiers.flatMap((i) => i.values[iri] ?? []);
  const pool = by === 'name' ? plan.names : everything.filter(([iri]) => by === 'both' || numbersOf(iri).length);
  const unnamed = new Set(plan.numbered.map(([iri]) => iri));
  const text = ([iri, name]: [string, string]) => (by === 'name' ? name : [...(by === 'both' && !unnamed.has(iri) ? [name] : []), ...numbersOf(iri)].join(' · '));
  const picked = pool.filter(([iri]) => chosen.has(iri)).map(([iri]) => iri);
  const what = by === 'name' ? 'name' : by === 'identifier' ? 'identifier' : 'entity', whats = by === 'name' ? 'names' : by === 'identifier' ? 'identifiers' : 'entities by name and identifier';
  const beside = [...new Set(plan.beside.map((b) => `${b.column.split('.').at(-2)}.${b.beside}`))];
  // An identifier that is sent does not stay here.
  const compared = plan.compared.filter((c) => by === 'name' || !plan.host || !plan.identifiers.some((i) => i.title === c));
  const shown = pool.filter((e) => `${e[1]} ${text(e)}`.toLowerCase().includes(term.trim().toLowerCase()));
  const toggle = (iri: string, on: boolean) => { const next = new Set(chosen); if (on) next.add(iri); else next.delete(iri); setChosen(next); };
  const set = (on: boolean) => { const next = new Set(chosen); for (const [iri] of shown) if (on) next.add(iri); else next.delete(iri); setChosen(next); };
  const left = [plan.not_in_data && `${count(plan.not_in_data, 'entry', 'entries')} not found in your data`, plan.without_name && `${count(plan.without_name, 'entry', 'entries')} without a name or an identifier that is known there`].filter(Boolean);
  const again = known.length > 0 && plan.known.length > 0 && <ReadAgain plan={plan} known={known} entries={refresh ?? []} onStarted={onStarted} />;
  // Whoever comes to read facts again came for nothing else.
  if (refresh && again) return again;
  return (
    <>
      {again}
      {plan.own_things && plan.host && <Notice tone="warning" title={`These are your own ${plan.own_things}`}>If they are people or anything else confidential, do not send them. Nothing is ticked; choose them only if they are public.</Notice>}
      <div className="grid gap-5 lg:grid-cols-[2fr_1fr]">
        <Panel title={!everything.length ? 'All entries are linked already' : `${by === 'identifier' ? 'Identifiers' : by === 'both' ? 'Names and identifiers' : 'Names'} to ${plan.host ? 'send' : 'compare'}`} description={everything.length ? 'What is crossed out is left out. Click one to change it.' : plan.host ? 'Only their public numbers are sent, to get facts and names.' : 'Their facts and names are read again.'}
          actions={everything.length > 0 && <div className="flex gap-1"><Button title="Look for all of them" size="sm" variant="ghost" onClick={() => set(true)}>All</Button><Button title="Look for none of them" size="sm" variant="ghost" onClick={() => set(false)}>None</Button></div>}>
          {plan.identifiers.length > 0 && <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <ToggleGroup type="single" variant="outline" size="sm" aria-label="Look for them by" value={by} onValueChange={(v) => v && setBy(v as By)}>{BY.filter(([k]) => k === 'identifier' || plan.names.length > 0).map(([k, label, title]) => <ToggleGroupItem title={title} key={k} value={k}>{label}</ToggleGroupItem>)}</ToggleGroup>
            {by !== 'name' && <span className="text-muted-foreground text-xs">{plan.identifiers.map((i) => `${i.title} (${i.id.split('/').pop()})`).join(', ')}{plan.identifiers.some((i) => i.ignore.includes('leading_zeros')) ? ', also with and without zeros in front' : ', exactly as written'}</span>}
          </div>}
          {pool.length > 40 && <SearchInput label={`Filter ${by === 'identifier' ? 'identifiers' : 'names'}`} value={term} onValueChange={setTerm} />}
          <div className="flex max-h-80 flex-wrap gap-1.5 overflow-y-auto">
            {shown.slice(0, listed).map((e) => { const [iri, name] = e; return <Toggle title={chosen.has(iri) ? `${name} is looked for. Click to leave it out.` : `${name} is left out. Click to look for it.`} key={iri} size="sm" variant="outline" className="data-[state=off]:text-muted-foreground tabular-nums data-[state=off]:line-through" pressed={chosen.has(iri)} onPressedChange={(on) => toggle(iri, on)}>{text(e)}</Toggle>; })}
          </div>
          {shown.length > listed && <Button title="Lists more of them" size="sm" variant="ghost" className="self-start" onClick={() => setListed(listed + SOME)}>Show more of {fmtNum(shown.length)}</Button>}
        </Panel>
        <Panel title={<span className="flex items-center gap-2"><Lock className="size-4" />{plan.host ? 'Stays on this server' : 'Nothing is sent'}</span>}>
          <ul className="flex flex-col gap-3 text-sm">
            {beside.length > 0 && <li><b className="font-medium">{beside.join(', ')}</b><span className="text-muted-foreground"> from your tables. It is compared here, to tell apart things with the same name.</span></li>}
            {compared.length > 0 && <li><b className="font-medium">{compared.join(', ')}</b><span className="text-muted-foreground"> {compared.length === 1 ? 'is' : 'are'} compared here with what is said there.</span></li>}
            {plan.class && <li><span className="text-muted-foreground">Only things that are a </span><b className="font-medium">{plan.class[1]}</b><span className="text-muted-foreground"> there are matched, as you chose.</span></li>}
            <li className="text-muted-foreground">{by === 'identifier' && plan.names.length > 0 ? 'Their names, rows' : by === 'name' && plan.identifiers.length > 0 ? 'Their identifiers, rows' : 'Rows'}, table names and everything else.</li>
            {left.length > 0 && <li className="text-muted-foreground">Left out: {left.join(', ')}.</li>}
          </ul>
        </Panel>
      </div>
      {plan.host && <Panel title="Languages of the names" description="Names in these languages come back with each match. Remembered for the next time.">
        <Picker label="Languages" hideLabel placeholder="Add a language" value={languages} onValueChange={setLanguages} options={[...new Set([...LANGUAGES, ...plan.languages])].map((l) => ({ id: l, label: languageName(l), hint: l }))} />
      </Panel>}
      <Toolbar className="gap-4">
        <ActionButton size="lg" variant="default" icon={plan.host ? <Send /> : <SearchCheck />} disabled={!can(plan.host ? 'admin' : 'review') || (!picked.length && !plan.known.length) || (!!plan.host && !languages.length)} title={can(plan.host ? 'admin' : 'review') ? 'Starts looking. You choose what to take over afterwards.' : plan.host ? 'Sending something out needs the admin scope' : 'This needs the review scope'}
          action={() => post('/api/knowledge/links', { list: plan.list, provider: plan.provider, names: by === 'identifier' ? [] : picked.filter((iri) => !unnamed.has(iri)), identifiers: by !== 'name', numbers: by === 'name' ? [] : picked, languages })} onDone={onStarted}>{picked.length ? `${plan.host ? 'Send' : 'Compare'} ${count(picked.length, what, whats)}` : plan.known.length ? 'Get facts' : `${plan.host ? 'Send' : 'Compare'} ${whats}`}</ActionButton>
        <span className="text-muted-foreground">{plan.host ? <>To <span className="text-foreground">{plan.host}</span>, once.</> : 'On this server.'}{plan.host && plan.known.length > 0 && picked.length > 0 && ` ${count(plan.known.length, 'entry is', 'entries are')} linked already; only the public number is sent.`}</span>
      </Toolbar>
    </>
  );
}

/** Facts that are published already. Only the chosen ones are asked for, and nothing changes yet. */
function ReadAgain({ plan, known, entries, onStarted }: { plan: LinkPlan; known: KnownFact[]; entries: string[]; onStarted: () => void }) {
  const { can } = useSession();
  const old = known.filter((f) => f.old > 0);
  const [facts, setFacts] = useState(() => new Set((old.length ? old : known).map((f) => f.property)));
  const of = plan.known.filter(([iri]) => !entries.length || entries.includes(iri)), may = can(plan.host ? 'admin' : 'review');
  return (
    <Panel title="Facts you have from there" description={`${of.length === 1 ? `About ${of[0]![1]}.` : `About ${fmtNum(of.length)} linked entries.`} Choose what to read again. You see what is different before anything changes.`}
      actions={<ActionButton size="sm" variant={old.length ? 'default' : 'outline'} icon={<RotateCcw />} disabled={!may || !facts.size || !of.length} title={may ? 'Reads only these facts' : 'Sending something out needs the admin scope'} action={() => post('/api/knowledge/links', { list: plan.list, provider: plan.provider, facts: [...facts], entries })} onDone={onStarted}>Read {count(facts.size, 'fact')} again</ActionButton>}>
      <div className="grid gap-x-6 gap-y-3 sm:grid-cols-2 lg:grid-cols-3">{known.map((f) => (
        <CheckLabel title="Reads this one again" key={f.property} className="items-start" checked={facts.has(f.property)} onCheckedChange={(on) => setFacts((was) => { const next = new Set(was); if (on) next.add(f.property); else next.delete(f.property); return next; })}>
          <span className="flex min-w-0 flex-col"><span className="inline-block first-letter:uppercase">{f.label}</span><span className={f.old ? 'text-warning text-xs' : 'text-muted-foreground text-xs'}>{f.old ? `${fmtNum(f.old)} of ${fmtNum(f.entries)} may be outdated` : `${fmtNum(f.entries)} known`}{f.read && `, ${f.old ? 'oldest ' : ''}read ${fmtTime(f.read)}`}</span></span>
        </CheckLabel>
      ))}</div>
      {plan.host && <p className="text-muted-foreground flex items-center gap-1.5 text-xs"><Send className="size-3.5" />Only the public numbers of these entries are sent to {plan.host}. No names.</p>}
    </Panel>
  );
}

/** What is different there now, next to what is published. */
function Changes({ plan, found }: { plan: LinkPlan; found: Found }) {
  const { can } = useSession();
  const navigate = useNavigate();
  const [facts, setFacts] = useState(() => new Set(found.facts.filter((f) => f.filled > 0).map((f) => f.id)));
  const [limit, setLimit] = useState(100);
  const name = (id: string) => found.facts.find((f) => f.id === id)?.label ?? id;
  const rows = found.changes.filter((c) => facts.has(c.fact) || !c.after.length), changed = found.facts.filter((f) => facts.has(f.id)).reduce((n, f) => n + f.changed, 0);
  const accept = () => post<Proposal>(can('publish') ? '/api/knowledge/links/accept?publish=true' : '/api/knowledge/links/accept', { list: plan.list, links: found.matches.map((m) => ({ entry: m.entry, item: m.options[0]!.id })), facts: [...facts], names: false });
  return (
    <>
      <Panel title="Facts that were read again" description="Choose which ones to take over. The others stay as they are, with their old date.">
        <div className="grid gap-x-6 gap-y-3 sm:grid-cols-2 lg:grid-cols-3">{found.facts.map((f) => (
          <CheckLabel title={f.filled ? 'Takes over what is said there now' : 'Nothing is said there any more, so there is nothing to take over'} key={f.id} className="items-start" disabled={!f.filled} checked={facts.has(f.id)} onCheckedChange={(on) => setFacts((was) => { const next = new Set(was); if (on) next.add(f.id); else next.delete(f.id); return next; })}>
            <span className="flex min-w-0 flex-col"><span className="inline-block first-letter:uppercase">{f.label}</span><span className="text-muted-foreground text-xs">{[f.changed > 0 && `${fmtNum(f.changed)} different`, f.gone > 0 && `${fmtNum(f.gone)} no longer there`].filter(Boolean).join(', ') || 'Nothing is different'}</span></span>
          </CheckLabel>
        ))}</div>
        {found.notes.map((n) => <p key={n} className="text-muted-foreground text-xs">{n}.</p>)}
      </Panel>
      {rows.length > 0 && <Panel flush><Table>
        <TableHeader><TableRow><TableHead>Your entry</TableHead><TableHead>Fact</TableHead><TableHead>Published</TableHead><TableHead>There now</TableHead></TableRow></TableHeader>
        <TableBody>{rows.slice(0, limit).map((c) => <TableRow key={c.entry + c.fact}><TableCell className="font-medium">{c.label}</TableCell><TableCell className="first-letter:uppercase">{name(c.fact)}</TableCell><TableCell className="text-muted-foreground tabular-nums whitespace-normal">{c.before.map(fmtFact).join(', ') || '—'}</TableCell><TableCell className="tabular-nums whitespace-normal">{c.after.map(fmtFact).join(', ') || <span className="text-muted-foreground">Not said any more; yours stays</span>}</TableCell></TableRow>)}</TableBody>
      </Table></Panel>}
      {rows.length > limit && <Button title="Show more of them" variant="outline" className="self-center" onClick={() => setLimit(limit + 100)}>Show more</Button>}
      <div className="bg-card sticky bottom-4 z-10 flex flex-wrap items-center gap-3 rounded-2xl border p-3 pl-5 shadow-lg">
        <span className="flex-1 tabular-nums">{changed ? `${count(changed, 'value')} will change` : 'No value changes; the facts count as read today'}</span>
        <ActionButton title={can('publish') ? 'Publishes the chosen facts' : 'Sends the chosen facts to Review'} variant="default" icon={can('publish') ? <Check /> : <ArrowRight />} disabled={!facts.size} action={accept}
          success={(p) => (p.published_in ? `Published in revision ${p.published_in}` : 'Waiting in Review')} onDone={(p) => navigate(p.published_in ? { to: '/entities', search: { list: plan.list, state: 'linked' } } : { to: '/review', search: { id: p.id } })}>{can('publish') ? `Update ${count(facts.size, 'fact')}` : 'Send to Review'}</ActionButton>
      </div>
    </>
  );
}

function Running({ job }: { job: LinkJob }) {
  return (
    <Panel>
      <Working label={job.step} />
      <Progress aria-label={job.step} value={job.total ? (job.done / job.total) * 100 : 0} />
      <p className="text-muted-foreground">{job.total > 1 && `${fmtNum(job.done)} of ${fmtNum(job.total)}. `}You can leave this page; the search goes on.</p>
    </Panel>
  );
}

const SHOW = [['all', 'All'], ['choose', 'To choose'], ['sure', 'Matched'], ['none', 'Not found']] as const;

function Results({ plan, found }: { plan: LinkPlan; found: Found }) {
  const { can } = useSession();
  const navigate = useNavigate();
  const [picked, setPicked] = useState<Record<string, string>>(() => Object.fromEntries(found.matches.filter((m) => m.state === 'sure' || m.state === 'linked').map((m) => [m.entry, m.options[0]!.id])));
  const [facts, setFacts] = useState(() => new Set(found.facts.filter((f) => f.suggested).map((f) => f.id)));
  const [names, setNames] = useState(true);
  const [show, setShow] = useState<string>('all');
  const of = (state: string) => found.matches.filter((m) => (state === 'sure' ? m.state === 'sure' || m.state === 'linked' : m.state === state));
  const [term, setTerm] = useState('');
  const [limit, setLimit] = useState(100);
  const rows = (show === 'all' ? found.matches : of(show)).filter((m) => m.label.toLowerCase().includes(term.trim().toLowerCase()));
  const chosen = (m: LinkMatch) => m.options.find((o) => o.id === picked[m.entry]);
  const pick = (entry: string, id: string) => setPicked(({ [entry]: _, ...rest }) => (id ? { ...rest, [entry]: id } : rest));
  const links = Object.keys(picked).length;
  // Only things with this very name can be taken in one go.
  const open = found.matches.filter((m) => m.state === 'choose' && !picked[m.entry] && m.options[0]?.likely);
  const fresh = found.matches.filter((m) => m.state !== 'linked' && picked[m.entry]).length;
  // One entry with many names shows best what they are good for.
  const sample = useMemo(() => found.matches.map((m) => ({ m, names: [...new Set(Object.values(m.options[0]?.names ?? {}))].filter((n) => n.toLowerCase() !== m.label.toLowerCase()) })).sort((a, b) => b.names.length - a.names.length)[0], [found]);
  const example = (id: string) => { const o = found.matches.map((m) => m.options[0]).find((x) => x?.facts[id]); return o && `${o.label}: ${fmtFact(o.facts[id]![0])}`; };
  if (!found.kind && !found.matches.some((m) => m.options.length)) return <Notice title={`${plan.provider_title} does not know them`}>Nothing there has these names or identifiers. Things that belong only to your organisation, such as internal codes, are usually not known elsewhere.</Notice>;
  const accept = () => post<Proposal>(can('publish') ? '/api/knowledge/links/accept?publish=true' : '/api/knowledge/links/accept', { list: plan.list, links: Object.entries(picked).map(([entry, item]) => ({ entry, item })), facts: [...facts], names });
  return (
    <>
      <section className="flex flex-wrap items-baseline gap-x-8 gap-y-2" aria-label="Result">
        {found.kind && <p className="text-xl font-semibold tracking-tight">Recognised as {plan.provider === 'wikidata' ? <SmartLink href={`https://www.wikidata.org/wiki/${found.kind[0]}`}>{found.kind[1]}</SmartLink> : found.kind[1]}</p>}
        <p className="text-muted-foreground tabular-nums">{fmtNum(of('sure').length)} matched · {fmtNum(of('choose').length)} for you to choose · {fmtNum(of('none').length)} not found</p>
      </section>
      <div className="grid gap-5 lg:grid-cols-2">
        <Panel title="Facts to add" description="They can be used in SQL and SPARQL next to your own rows.">
          {found.facts.length ? <div className="grid gap-x-6 gap-y-3 sm:grid-cols-2">
            {found.facts.map((f) => <CheckLabel title="Takes this over for each entity that is linked" key={f.id} className="items-start" checked={facts.has(f.id)} onCheckedChange={(on) => setFacts((old) => { const next = new Set(old); if (on) next.add(f.id); else next.delete(f.id); return next; })}>
              <span className="flex min-w-0 flex-col"><span><span className="inline-block first-letter:uppercase">{f.label}</span> <span className="text-muted-foreground tabular-nums">{Math.round((f.filled / f.of) * 100)}%</span></span><span className="text-muted-foreground text-xs">{example(f.id)}</span></span>
            </CheckLabel>)}
          </div> : <p className="text-muted-foreground">Nothing that most of the entries have.</p>}
          {found.notes.map((n) => <p key={n} className="text-muted-foreground text-xs">{n}</p>)}
        </Panel>
        <Panel title="Names from there" description={`${inWords(plan.languages.map(languageName))}, as far as they are known.`}>
          <CheckLabel title="They are found by these names as well" className="items-start" checked={names} onCheckedChange={setNames}><span className="flex flex-col"><span>Add them as other names</span>{sample && sample.names.length > 0 && <span className="text-muted-foreground text-xs">A search or a column with {sample.names.slice(0, 3).map((n) => `“${n}”`).join(' or ')} then means “{sample.m.label}”.</span>}</span></CheckLabel>
        </Panel>
      </div>
      <Toolbar>
        <ToggleGroup type="single" variant="outline" size="sm" value={show} onValueChange={(v) => v && setShow(v)} aria-label="Show">
          {SHOW.map(([key, label]) => <ToggleGroupItem title={`${label}: show only these`} key={key} value={key}>{label} <span className="text-muted-foreground tabular-nums">{fmtNum(key === 'all' ? found.matches.length : of(key).length)}</span></ToggleGroupItem>)}
        </ToggleGroup>
        {open.length > 0 && <Button size="sm" variant="ghost" title="Takes the first suggestion where it is found first and your tables agree" onClick={() => setPicked({ ...picked, ...Object.fromEntries(open.map((m) => [m.entry, m.options[0]!.id])) })}>Take {fmtNum(open.length)} likely</Button>}
        <SearchInput label="Filter entries" value={term} onValueChange={setTerm} className="ml-auto" />
      </Toolbar>
      <Panel flush>
        <Table>
          <TableHeader><TableRow><TableHead className="w-10"><span className="sr-only">Link</span></TableHead><TableHead>Your entry</TableHead><TableHead>In {plan.provider_title}</TableHead><TableHead>Why</TableHead></TableRow></TableHeader>
          <TableBody>
            {rows.slice(0, limit).map((m) => {
              const item = chosen(m);
              return (
                <TableRow key={m.entry}>
                  <TableCell className="align-top">{m.options.length > 0 && <Checkbox title={m.state === 'linked' ? 'It is linked already' : !item && m.options.length > 1 ? 'Choose one of the matches first' : `Link ${m.label}, or leave it out`} aria-label={`Link ${m.label}`} checked={!!item} disabled={m.state === 'linked' || (!item && m.options.length > 1)} onCheckedChange={(on) => pick(m.entry, (on === true && m.options[0]?.id) || '')} />}</TableCell>
                  <TableCell className="align-top font-medium">{m.label}</TableCell>
                  <TableCell className="align-top whitespace-normal">
                    {m.state === 'none' ? <span className="text-muted-foreground">Not found</span> : m.options.length > 1 ? <Options match={m} value={item?.id ?? ''} onChange={(id) => pick(m.entry, id)} /> : <div className="flex flex-col"><ItemLink item={m.options[0]!} /><span className="text-muted-foreground text-xs">{m.options[0]?.description}</span></div>}
                  </TableCell>
                  <TableCell className="text-muted-foreground align-top text-xs whitespace-normal">
                    {m.state === 'linked' ? <Badge title="It is linked, so nothing is added" variant="secondary">Linked already</Badge> : <Why match={m} item={item ?? (m.options.length === 1 ? m.options[0] : undefined)} />}
                  </TableCell>
                </TableRow>
              );
            })}
            {!rows.length && <TableRow><TableCell colSpan={4} className="text-muted-foreground py-10 text-center">No entry here.</TableCell></TableRow>}
          </TableBody>
        </Table>
      </Panel>
      {rows.length > limit && <Button title="Show more of them" variant="outline" className="self-center" onClick={() => setLimit(limit + 100)}>Show more</Button>}
      <div className="bg-card sticky bottom-4 z-10 flex flex-wrap items-center gap-3 rounded-2xl border p-3 pl-5 shadow-lg">
        <span className="flex-1 tabular-nums">{fmtNum(links)} of {fmtNum(found.matches.length)} entries{facts.size > 0 && `, ${count(facts.size, 'fact')} each`}{names && ', other names'}</span>
        <ActionButton title={can('publish') ? 'Publishes the chosen links and facts' : 'Sends the chosen links and facts to Review'} variant="default" icon={can('publish') ? <Check /> : <ArrowRight />} disabled={!links || (!fresh && !facts.size && !names)} action={accept}
          success={(p) => (p.published_in ? `Published in revision ${p.published_in}` : 'Waiting in Review')} onDone={(p) => navigate(p.published_in ? { to: '/entities', search: { list: plan.list, state: 'linked' } } : { to: '/review', search: { id: p.id } })}>
          {can('publish') ? `Add ${fresh ? count(fresh, 'link') : 'facts'}` : 'Send to Review'}
        </ActionButton>
      </div>
    </>
  );
}

/** Everything an entry may mean, one click each; a second click takes the choice back. */
function Options({ match, value, onChange }: { match: LinkMatch; value: string; onChange: (id: string) => void }) {
  return (
    <ToggleGroup type="single" orientation="vertical" spacing={1} aria-label={`Meaning of ${match.label}`} value={value} onValueChange={onChange} className="w-full flex-col items-stretch">
      {match.options.map((o) => (
        <div key={o.id} className="flex items-center gap-2">
          <ToggleGroupItem title="Choose this one" value={o.id} variant="outline" className="data-[state=on]:border-primary data-[state=on]:bg-primary/8 h-auto min-w-0 flex-1 justify-start rounded-xl px-3 py-1.5 text-left whitespace-normal">
            <span className="min-w-0"><span className="font-medium">{o.label}</span> <span className="text-muted-foreground text-xs font-normal">{[o.description, ...Object.values(o.facts).slice(0, 2).map((f) => fmtFact(f[0]).replace('—', ''))].filter((x, i, all) => x && all.indexOf(x) === i && !(i && all[0]?.includes(x))).join(' · ')}</span></span>
          </ToggleGroupItem>
          <SmartLink href={o.iri} className="text-muted-foreground w-20 shrink-0 text-xs">{o.id}</SmartLink>
        </div>
      ))}
    </ToggleGroup>
  );
}

function ItemLink({ item }: { item: LinkOption }) {
  return <span><SmartLink href={item.iri}>{item.label}</SmartLink> <span className="text-muted-foreground text-xs">{item.id}</span></span>;
}

function Why({ match, item }: { match: LinkMatch; item?: LinkOption }) {
  if (!item) return match.state === 'choose' ? <span className="text-warning flex items-center gap-1.5"><HelpCircle className="size-3.5" />Several fit. Choose one, or leave it.</span> : null;
  return <ul className="flex flex-col gap-0.5">{item.why.map((w) => <li key={w}>{w}</li>)}</ul>;
}
