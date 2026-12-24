// Who decides: a domain has an owner, and an owner has people who approve in their name.
import { UserRoundCheck } from 'lucide-react';
import { useState } from 'react';
import { SubmitButton, useAction } from '@/components/action';
import type { DomainsReply } from '@/components/domain-select';
import { FormField, onSubmit, SidePanel } from '@/components/form';
import { Panel } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { put, useApis } from '@/lib/api';
import type { Concept } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

interface Who { people: Record<string, string[]>; domains: Record<string, string> }
const emails = (text: string) => [...new Set(text.split(/[\s,;]+/).map((e) => e.trim().toLowerCase()).filter(Boolean))];
const clean = <T extends string | string[]>(all: Record<string, T>) => Object.fromEntries(Object.entries(all).filter(([, v]) => v.length));

export function Owners() {
  const [saved, { domains }, { pages: concepts }] = useApis<[Who, DomainsReply, { pages: Concept[] }]>('/api/owners', '/api/domains', '/api/pages');
  const [editing, setEditing] = useState(false);
  const named = [...new Set([...Object.values(saved.domains), ...Object.keys(saved.people), ...concepts.map((c) => c.owner)])].filter(Boolean).sort((a, b) => a.localeCompare(b));
  const what = (owner: string) => [...domains.filter((d) => saved.domains[d.slug] === owner).map((d) => d.title), ...concepts.filter((c) => c.owner === owner).map((c) => c.title)];
  return (
    <Panel title="Owners" description="What has an owner is only approved by that owner, a delegate or an administrator. Everybody with the right to review can still propose and reject."
      actions={<Button title="Who owns a domain, and who decides for an owner" size="sm" variant="outline" onClick={() => setEditing(true)}><UserRoundCheck />Change</Button>}>
      {named.length ? <ul className="divide-y">{named.map((o) => (
        <li key={o} className="flex flex-wrap items-baseline justify-between gap-2 py-2 first:pt-0 last:pb-0">
          <div className="min-w-0"><span className="font-medium">{o}</span><Tip text={what(o).join(', ')}><p className="text-muted-foreground truncate text-xs">{what(o).slice(0, 4).join(', ')}{what(o).length > 4 && ` and ${what(o).length - 4} more`}</p></Tip></div>
          <span className="flex flex-wrap gap-1">{saved.people[o]?.length ? saved.people[o].map((e) => <Badge key={e} variant="secondary">{e}</Badge>) : <span className="text-muted-foreground text-xs">{o.includes('@') ? 'Decides themselves' : 'Only administrators decide'}</span>}</span>
        </li>
      ))}</ul> : <p className="text-muted-foreground">Nothing has an owner yet, so everybody with the right to review can approve.</p>}
      <SidePanel open={editing} onOpenChange={setEditing} title="Owners" description="An owner is a person or a team. A concept can name its own owner on its page; otherwise the owner of its domain counts.">
        {editing && <Form saved={saved} domains={domains} named={named} onDone={() => setEditing(false)} />}
      </SidePanel>
    </Panel>
  );
}

function Form({ saved, domains, named, onDone }: { saved: Who; domains: DomainsReply['domains']; named: string[]; onDone: () => void }) {
  const [owned, setOwned] = useState(saved.domains);
  const [people, setPeople] = useState<Record<string, string>>(Object.fromEntries(named.map((o) => [o, (saved.people[o] ?? []).join(', ')])));
  const { run, pending } = useAction();
  const owners = [...new Set([...named, ...Object.values(owned).map((o) => o.trim())])].filter(Boolean);
  const save = () => run(() => put('/api/owners', {
    domains: clean(Object.fromEntries(Object.entries(owned).map(([d, o]) => [d, o.trim()]))),
    people: clean(Object.fromEntries(owners.map((o) => [o, emails(people[o] ?? '')]))),
  }), { success: 'Owners saved', onDone });
  return (
    <form onSubmit={onSubmit(save)}><FieldGroup>
      {domains.map((d) => <FormField key={d.slug} label={`Owner of ${d.title}`}><Input placeholder="A team or an email address" value={owned[d.slug] ?? ''} onChange={(e) => setOwned({ ...owned, [d.slug]: e.target.value })} /></FormField>)}
      {owners.map((o) => <FormField key={o} label={`Who decides for ${o}`} hint="Email addresses of accounts, with commas between them."><Input value={people[o] ?? ''} onChange={(e) => setPeople({ ...people, [o]: e.target.value })} /></FormField>)}
      <SubmitButton title="Counts at once" pending={pending} className="self-start">Save</SubmitButton>
    </FieldGroup></form>
  );
}
