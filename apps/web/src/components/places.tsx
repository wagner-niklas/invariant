// The domains of one thing: the one that looks after it, and the others that include it.
import { useQuery } from '@tanstack/react-query';
import { FolderTree, Pencil } from 'lucide-react';
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { SubmitButton, useAction } from '@/components/action';
import { WAITS } from '@/components/change-form';
import { DomainSelect, domainTree, type DomainsReply } from '@/components/domain-select';
import { FormField, onSubmit, SidePanel } from '@/components/form';
import { Picker } from '@/components/picker';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { put, query } from '@/lib/api';
import type { Domain } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

/** What can be put into a domain by itself. Metrics go with their concept, value dictionaries
 * with the tables that use them. */
export const PLACED = [
  { kind: 'tables', title: 'Tables' }, { kind: 'pages', title: 'Concepts' }, { kind: 'rules', title: 'Rules' }, { kind: 'views', title: 'Views' },
  { kind: 'documents', title: 'Documents' }, { kind: 'semantic_resources', title: 'Classes, entities and properties' },
] as const;

/** Everything placed in one domain. A concept that is also a class counts once. */
export const placedIn = (d: Domain) => PLACED.flatMap(({ kind }) => (d[kind] ?? [])
  .filter((m) => !m.fixed && !(kind === 'semantic_resources' && d.pages.some((p) => p.iri === m.iri))).map((m) => ({ ...m, kind, domain: d })));

export interface Place { home: Domain; also: Domain[] }

/** The domains of everything that has one, by IRI; empty until they are known. */
export function usePlaces() {
  const domains = useQuery(query<DomainsReply>('/api/domains')).data?.domains;
  const places = new Map<string, Place>();
  for (const d of domains ?? []) for (const m of placedIn(d)) if (!m.home) places.set(m.iri, { home: d, also: [] });
  for (const d of domains ?? []) for (const m of placedIn(d)) if (m.home) places.get(m.iri)?.also.push(d);
  return { places, domains: domains ?? [] };
}

export const domainNames = (p?: Place) => (p ? [p.home, ...p.also].map((d) => d.title) : []);

/** The domains as links, with a button to change them. */
export function Places({ iri, name }: { iri: string; name: string }) {
  const { can } = useSession();
  const [editing, setEditing] = useState(false);
  const { places, domains } = usePlaces();
  const place = places.get(iri);
  if (!place) return null;
  const known = [place.home, ...place.also].filter((d) => d.slug !== 'shared');
  const link = (d: Domain, title?: string) => <Tip key={d.slug} text={title}><Link className="link" to="/domains" search={{ d: d.slug }}>{d.title}</Link></Tip>;
  return (
    <span className="inline-flex flex-wrap items-center gap-x-1.5">
      <FolderTree aria-label="Domains" className="size-3.5 shrink-0" />
      {known.length ? known.map((d, i) => <span key={d.slug}>{link(d, d === place.home && known.length > 1 ? 'Looks after it' : undefined)}{i < known.length - 1 && ','}</span>) : 'No domain'}
      {can('review') && domains.length > 1 && <Button size="icon-sm" variant="ghost" className="-my-1.5" aria-label="Change domains" title="Change domains" onClick={() => setEditing(true)}><Pencil /></Button>}
      <SidePanel open={editing} onOpenChange={setEditing} title={`Domains of ${name}`} description="It is stored once. Other domains show it too, in their lists, filters, graph and exports."><PlaceForm iri={iri} place={place} domains={domains} onDone={() => setEditing(false)} /></SidePanel>
    </span>
  );
}

function PlaceForm({ iri, place, domains, onDone }: { iri: string; place: Place; domains: Domain[]; onDone: () => void }) {
  const [home, setHome] = useState(place.home.slug);
  const [also, setAlso] = useState(place.also.map((d) => d.slug));
  const { run, pending } = useAction();
  const others = home === 'shared' ? [] : also.filter((d) => d !== home);
  const same = home === place.home.slug && others.length === place.also.length && place.also.every((d) => others.includes(d.slug));
  return (
    <form onSubmit={onSubmit(() => run(() => put('/api/places', { iri, home, also: others }), { success: WAITS, onDone }))}><FieldGroup>
      <FormField label="Looked after by" hint="The team that keeps it correct."><DomainSelect value={home} onValueChange={setHome} /></FormField>
      {home !== 'shared' && <Picker label="Also in" placeholder="Add a domain" value={others} onValueChange={setAlso} options={domainTree(domains).filter((d) => d.slug !== home).map((d) => ({ id: d.slug, label: d.label }))} />}
      <SubmitButton title="Sends the change of domain to Review" pending={pending} disabled={same} className="self-start">Send to review</SubmitButton>
    </FieldGroup></form>
  );
}
