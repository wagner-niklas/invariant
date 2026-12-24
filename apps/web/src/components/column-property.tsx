// The property that a column says about a thing, such as the population of a municipality. The same
// assignment stands on the page of the entity type.
import { useQuery } from '@tanstack/react-query';
import { Check, Plus, X } from 'lucide-react';
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { ActionButton } from '@/components/action';
import { useWaits } from '@/components/change-form';
import { Choice, FormField, SidePanel } from '@/components/form';
import { PAID, ROLES } from '@/components/properties';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { post } from '@/lib/api';
import type { ColumnSays, PropertyChoice, Proposal, Way } from '@/lib/types';

export function ColumnProperty({ column, name, paid, says, may }: { column: string; name: string; paid: boolean; says: ColumnSays; may: boolean }) {
  const waits = useWaits();
  const [open, setOpen] = useState(false);
  const [chosen, setChosen] = useState('');
  const [about, setAbout] = useState('');
  const here = says.columns[column] ?? [], on = here.filter((c) => c.assigned), fit = on.length ? undefined : here.find((c) => c.likely) ?? here[0];
  const assign = (c: PropertyChoice, to: boolean, about?: string) => post<Proposal>('/api/columns/property', { slug: c.slug, property: c.iri, column, on: to, about: about || null, paid: paid || c.paid });
  const key = (c: PropertyChoice) => `${c.slug} ${c.iri}`;
  const ask = (c?: PropertyChoice) => (paid || c?.paid ? PAID : undefined);
  // One column says one thing about a type.
  const free = says.properties.filter((p) => !on.some((o) => o.slug === p.slug) && !says.closed[column]?.includes(p.slug));
  const picked = free.find((p) => key(p) === chosen);
  // Its table can name several things of the type; then it says something about one of them.
  const { data } = useQuery({ queryKey: ['column ways', picked?.slug, [column]], queryFn: () => post<{ ways: Record<string, Way[]> }>(`/api/entity-types/${encodeURIComponent(picked!.slug)}/ways`, { columns: [column] }), enabled: open && !!picked && picked.role !== 'identifier' });
  const ways = picked && picked.role !== 'identifier' ? data?.ways[column] ?? [] : [], to = ways.some((w) => w.column === about) ? about : ways.find((w) => w.on)?.column ?? '';
  const unclear = !!fit?.ways?.length && !fit.ways.some((w) => w.on);
  return (
    <div className="flex flex-wrap items-center gap-1.5">
      {on.map((c) => (
        <span key={key(c)} className="flex items-center gap-0.5"><Link className="link" to="/entities" search={{ type: c.slug }}>{c.type_title}: {c.title}</Link>
          {c.waiting ? <Badge title="It waits in Review" variant="warning">Waiting</Badge> : may && <ActionButton title={`Removes this: ${name} does not say ${c.title}`} size="xs" variant="ghost" icon={<X />} aria-label={`${name} does not say ${c.title}`} action={() => assign(c, false)} onDone={(p) => waits(p.id)}
            ask={{ title: `Take ${name} away from ${c.title}?`, description: `Once approved, it says nothing about ${c.type_title} any more.${paid || c.paid ? ' The other columns are read again, which may cost money in their source.' : ''}`, confirmLabel: 'Send to review' }} />}</span>
      ))}
      {fit && may && unclear && <Button size="xs" variant="secondary" title={fit.because ?? 'Look at it and confirm it. Waits in Review.'} onClick={() => { setChosen(key(fit)); setOpen(true); }}><Check />{fit.type_title}: {fit.title}?</Button>}
      {fit && may && !unclear && <ActionButton size="xs" variant="secondary" icon={<Check />} title={fit.because ?? 'Look at it and confirm it. Waits in Review.'} action={() => assign(fit, true)} ask={ask(fit)} onDone={(p) => waits(p.id)}>{fit.type_title}: {fit.title}?</ActionButton>}
      {may && !on.length && free.length > 0 && <Button title={`Choose which property ${name} says something about`} size={fit ? 'icon-xs' : 'xs'} variant="ghost" aria-label={`Choose what ${name} says`} onClick={() => setOpen(true)}><Plus />{!fit && 'Assign'}</Button>}
      <SidePanel open={open} onOpenChange={setOpen} title={`What ${name} says`} description="Choose the property it holds the values of. The change waits in Review.">
        <FieldGroup>
          <FormField label="Property" hint={picked && ROLES[picked.role][1]}><Choice title="What the values of this column are" value={chosen} onValueChange={setChosen} placeholder="Choose a property" options={free.map((p) => ({ value: key(p), label: `${p.type_title}: ${p.title}` }))} /></FormField>
          {ways.length > 0 && <FormField label="Belongs to" hint={`Several columns of this table name a ${picked!.type_title}. Choose the one that ${name} says something about.`}><Choice title="Which of the things in this table the column is about" value={to} onValueChange={setAbout} placeholder="Choose an identifier" options={ways.map((w) => ({ value: w.column, label: w.name }))} /></FormField>}
          <ActionButton title="Sends this to Review. It is live once it is published." className="self-start" variant="default" disabled={!picked || (picked.role !== 'identifier' && !data) || (ways.length > 0 && !to)} action={() => assign(picked!, true, to)} ask={ask(picked)} onDone={(p) => { waits(p.id); setOpen(false); }}>Send to review</ActionButton>
          <p className="text-muted-foreground text-xs">Is it missing? Add it on the page of its <Link className="link" to="/entities">entity type</Link>.</p>
        </FieldGroup>
      </SidePanel>
    </div>
  );
}
