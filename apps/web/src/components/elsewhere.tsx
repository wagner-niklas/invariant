// What a type and its properties are called in other vocabularies. The graph suggests first, and
// nobody is asked for that; somebody else gets only the words that a person sees and sends.
import { useQuery } from '@tanstack/react-query';
import { Check, Search, Send, X } from 'lucide-react';
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { ActionButton, useAction } from '@/components/action';
import { useWaits } from '@/components/change-form';
import { Choice, FormField, SidePanel } from '@/components/form';
import { SmartLink } from '@/components/links';
import { Notice } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Spinner } from '@/components/ui/spinner';
import { post, query } from '@/lib/api';
import { fmtNum } from '@/lib/format';
import type { Alignment, EntityType, OutsideMeaning, OutsideRule, Proposal } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const pathOf = (slug: string) => `/api/entity-types/${encodeURIComponent(slug)}/meanings` as const;
export const useAlignment = (slug: string) => useQuery(query<Alignment>(pathOf(slug))).data;

const KINDS: Record<string, string> = { string: 'text', integer: 'whole number', decimal: 'number', double: 'number', boolean: 'yes or no', date: 'date', dateTime: 'date and time', anyURI: 'address', wktLiteral: 'place' };
const names = (all: { label: string }[]) => all.slice(0, 3).map((c) => c.label).join(', ') + (all.length > 3 ? ` and ${all.length - 3} more` : '');

/** One rule of another vocabulary in a few words. */
function said(r: OutsideRule): string {
  switch (r.rule) {
    case 'pattern': return `written like ${r.pattern}`;
    case 'once': return 'one value each';
    case 'unique': return 'no value twice';
    case 'between': return r.least != null && r.most != null ? `from ${fmtNum(r.least)} to ${fmtNum(r.most)}` : r.least != null ? `at least ${fmtNum(r.least)}` : `at most ${fmtNum(r.most!)}`;
    case 'one_of': return `one of ${r.values.slice(0, 4).join(', ')}${r.values.length > 4 ? ` and ${r.values.length - 4} more` : ''}`;
    case 'about': return `about ${names(r.classes)}`;
    case 'names': return `names ${names(r.classes)}`;
  }
}

function Described({ m }: { m: OutsideMeaning }) {
  const kind = m.is === 'property' && (m.things ? 'a thing' : m.datatype && (KINDS[m.datatype.split(/[#/]/).pop()!] ?? m.datatype.split(/[#/]/).pop()));
  return (
    <div className="min-w-0 flex-1 text-xs">
      <p className="text-sm"><Tip text={m.iri}><SmartLink href={m.page} className="font-medium">{m.label}</SmartLink></Tip> <span className="text-muted-foreground text-xs">{m.id === m.label ? '' : `${m.id} `}on {m.vocabulary}</span></p>
      {m.description && <p className="text-muted-foreground wrap-anywhere">{m.description}</p>}
      {(kind || m.rules.length > 0) && <p className="text-muted-foreground wrap-anywhere">Its values there: {[kind, ...m.rules.map(said)].filter(Boolean).join(', ')}</p>}
      {m.because && <p className="text-muted-foreground">{m.because}</p>}
      {m.misfits.map((x) => <p key={x} className="text-warning">{x}</p>)}
    </div>
  );
}

/** Looks for a class or property in the graph or, once somebody sends the words, with others. */
export function OutsideSearch({ slug, is, property, words, ask, chosen, onChoose }: {
  slug: string; is: 'class' | 'property'; /** Its values are compared with what is found, here. */ property?: string; words: string; ask: Alignment['ask']; chosen?: string; onChoose: (m: OutsideMeaning) => void;
}) {
  const { can } = useSession();
  const { run, pending } = useAction();
  const [provider, setProvider] = useState('graph');
  const [text, setText] = useState(words);
  const [found, setFound] = useState<OutsideMeaning[] | null>(null);
  const [error, setError] = useState('');
  const to = ask.find((a) => a.provider === provider), may = can(to?.tells ? 'admin' : 'review');
  const search = () => { setError(''); void run(() => post<{ found: OutsideMeaning[] }>(pathOf(slug), { provider, is, words: text.trim(), property }), { onFail: setError, onDone: (r) => setFound(r.found) }); };
  const options = [{ value: 'graph', label: 'Vocabularies in your graph' }, ...ask.map((a) => ({ value: a.provider, label: a.title }))];
  return (
    <div className="bg-muted/50 flex flex-col gap-3 rounded-lg p-3">
      <div className="flex flex-wrap gap-2">
        <Choice size="sm" title="Whose vocabulary to look in" label="Where to look" value={provider} onValueChange={(v) => { setProvider(v); setFound(null); setError(''); }} options={options} />
        <Input className="h-7! min-w-40 flex-1" aria-label="Words to look for" maxLength={80} value={text} onChange={(e) => setText(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); if (text.trim() && may && !pending) search(); } }} />
        <Button type="button" size="sm" variant="outline" disabled={!text.trim() || !may || pending} title={!may ? 'Sending something out needs the admin scope' : to?.tells ? `Sends these words to ${to.host}, and nothing else` : 'Looks for these words'} onClick={search}>{pending ? <Spinner /> : to?.tells ? <Send /> : <Search />}{to?.tells ? 'Send words' : 'Look'}</Button>
      </div>
      <p className="text-muted-foreground text-xs">{!to ? 'Nothing leaves this server.' : to.tells ? <>Only these words are sent to <span className="text-foreground">{to.host}</span>. Your values are compared here.</> : `The whole vocabulary of ${to.title} is read, so it does not learn what you look for.`}</p>
      {error && <Notice tone="error" title="The search stopped">{error}</Notice>}
      {found && (found.length ? <ul className="flex flex-col gap-3">{found.map((m) => <li key={m.iri} className="flex items-start gap-3"><Described m={m} /><Button type="button" size="xs" variant={chosen === m.iri ? 'secondary' : 'outline'} title={is === 'class' ? 'This is what they are there' : 'This says the same there'} onClick={() => onChoose(m)}>{chosen === m.iri ? <><Check />Chosen</> : 'Choose'}</Button></li>)}</ul>
        : <p className="text-muted-foreground text-xs">Nothing there has a name like this. Try fewer or other words.</p>)}
    </div>
  );
}

/** A suggestion with its reason, to be used or refused. */
function Suggestion({ m, slug, of, choose }: { m: OutsideMeaning; slug: string; /** What it is suggested for. */ of: string; choose: () => Promise<Proposal> }) {
  const waits = useWaits();
  return (
    <li className="flex items-start gap-3"><Described m={m} />
      <span className="flex gap-1"><ActionButton size="xs" icon={<Check />} title="Says so in the graph. Goes to Review." aria-label={`Use ${m.label}`} action={choose} onDone={(r) => waits(r.id)}>Use it</ActionButton>
        <ActionButton size="xs" variant="ghost" icon={<X />} title="It is something else. It is not suggested again." aria-label={`${m.label} is something else`} action={() => post(`/api/entity-types/${encodeURIComponent(slug)}/properties/decline`, { property: of, column: m.iri })}>No</ActionButton></span></li>
  );
}

export function SameProperty({ slug, property, found }: { slug: string; property: string; found: OutsideMeaning[] }) {
  const [all, setAll] = useState(false);
  return (
    <div className="bg-muted/50 flex flex-col gap-2 rounded-lg px-3 py-2.5">
      <p className="text-xs font-medium">May be the same elsewhere</p>
      <ul className="flex flex-col gap-2">{found.slice(0, all ? undefined : 1).map((m) => <Suggestion key={m.iri} m={m} slug={slug} of={property} choose={() => post<Proposal>(`${pathOf(slug)}/choose`, { properties: { [property]: m.iri } })} />)}</ul>
      {!all && found.length > 1 && <Button title="Shows the other ones that may fit" size="xs" variant="ghost" className="text-muted-foreground self-start" onClick={() => setAll(true)}>{found.length - 1} more</Button>}
    </div>
  );
}

/** What the things of a type are in another vocabulary. */
export function SameKind({ type, a, may }: { type: EntityType; a: Alignment; may: boolean }) {
  const [open, setOpen] = useState(false);
  const waits = useWaits();
  const choose = (iri: string) => post<Proposal>(`${pathOf(type.slug)}/choose`, { class: iri });
  if (!a.class && !may) return null;
  return (
    <div className="flex flex-col gap-2.5 border-t px-4 py-3.5">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <p className="min-w-0 flex-1">{a.class ? <>Each one is a <Tip text={a.class.iri}><SmartLink href={a.page ?? a.class.iri} className="font-medium">{a.class.label}</SmartLink></Tip> <span className="text-muted-foreground">elsewhere, so others can understand and match them</span></> : <span className="text-muted-foreground">{a.classes.length ? 'These may have a class elsewhere:' : a.waiting ? 'What they are elsewhere:' : 'No class of another vocabulary is chosen for them.'}</span>}
          {a.waiting && <> <Badge variant="warning" asChild><Tip text="Opens it in Review"><Link to="/review" search={{ id: a.waiting }}>Waiting in Review</Link></Tip></Badge></>}</p>
        {may && <Button size="sm" variant="ghost" title="Look for a class, or paste its address" onClick={() => setOpen(true)}>{a.class ? 'Change' : 'Find a class'}</Button>}
      </div>
      {may && !a.waiting && a.classes.length > 0 && <ul className="flex flex-col gap-2">{a.classes.slice(0, 2).map((m) => <Suggestion key={m.iri} m={m} slug={type.slug} of={a.of} choose={() => choose(m.iri)} />)}</ul>}
      <SidePanel open={open} onOpenChange={setOpen} title="Same kind elsewhere" description={`What each ${a.one} is in another vocabulary, such as schema.org or your company's own.`}>
        {open && <ClassForm type={type} a={a} choose={choose} onDone={(p) => { waits(p.id); setOpen(false); }} />}
      </SidePanel>
    </div>
  );
}

function ClassForm({ type, a, choose, onDone }: { type: EntityType; a: Alignment; choose: (iri: string) => Promise<Proposal>; onDone: (p: Proposal) => void }) {
  const [iri, setIri] = useState(a.class?.iri ?? '');
  return (
    <FieldGroup>
      <OutsideSearch slug={type.slug} is="class" words={a.one} ask={a.ask} chosen={iri} onChoose={(m) => setIri(m.iri)} />
      <FormField label="Address of the class" hint="Or its number in Wikidata, such as Q515. Pasting it sends nothing."><Input value={iri} spellCheck={false} placeholder="https://…" onChange={(e) => setIri(e.target.value)} /></FormField>
      <div className="flex flex-wrap gap-2">
        <ActionButton variant="default" title="Sends it to Review" disabled={!iri.trim() || iri.trim() === a.class?.iri} action={() => choose(iri.trim())} onDone={onDone}>Send to review</ActionButton>
        {a.class && <ActionButton title="They have no class elsewhere any more, once somebody approved it" action={() => choose('')} onDone={onDone}>Take it away</ActionButton>}
      </div>
    </FieldGroup>
  );
}
