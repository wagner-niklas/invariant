// Edits what has no page of its own: the glossary, value dictionaries, their entries, classes,
// relations, attributes and entities. The same form corrects a change that still waits.
import { useQuery } from '@tanstack/react-query';
import { Pencil, Trash2 } from 'lucide-react';
import { useState, type FormEvent, type ReactNode } from 'react';
import { toast } from 'sonner';
import { useSession } from '@/app/session';
import { SubmitButton, useAction } from '@/components/action';
import { ChangeForm, DeleteButton } from '@/components/change-form';
import { DATATYPES } from '@/components/create/resource-form';
import { CheckLabel, FormField, SidePanel } from '@/components/form';
import { Notice } from '@/components/page';
import { Picker } from '@/components/picker';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { FormFields, Loading } from '@/components/loading';
import { Textarea } from '@/components/ui/textarea';
import { post, query, url, useApi } from '@/lib/api';
import type { SemanticResource, Thing } from '@/lib/types';

export const THINGS: Record<Thing['kind'], string> = {
  glossary: 'Glossary', dictionary: 'Value dictionary', entry: 'Dictionary entry', class: 'Class', object_property: 'Relation', datatype_property: 'Attribute', entity: 'Entity', concept: 'Concept', rule: 'Rule', view: 'View',
};
const LINKS: Record<string, string> = { parent: 'Is a kind of', class: 'Class', domain_class: 'From class', range_class: 'To class', datatype: 'Type of value' };

/** What can be edited about an IRI; nothing for things that have their own form. */
export function useThing(iri: string | null) {
  return useQuery({ ...query<{ details: Thing | null }>(url('/api/edit', { iri })), enabled: !!iri }).data?.details ?? undefined;
}

const lines = (text: string) => [...new Set(text.split('\n').map((x) => x.trim()).filter(Boolean))];

function useThingForm(t: Thing) {
  const [form, setForm] = useState({ name: t.name, description: t.description, synonyms: t.synonyms.join('\n'), codes: t.codes.join('\n'), keep: t.kind === 'entry' });
  const [links, setLinks] = useState(() => Object.fromEntries(Object.entries(t.links).map(([key, list]) => [key, list.map((l) => l.iri)])));
  const set = (patch: Partial<typeof form>) => setForm((f) => ({ ...f, ...patch }));
  const renamed = form.name.trim() !== t.name;
  const body = () => ({
    iri: t.iri, expected: t.version, name: form.name.trim(), description: form.description.trim(), codes: lines(form.codes), links,
    synonyms: [...lines(form.synonyms), ...(form.keep && renamed ? [t.name] : [])],
  });
  const defined = t.kind === 'concept' || t.kind === 'rule';
  const fields = <>
    <FormField label="Name"><Input required autoFocus maxLength={300} value={form.name} onChange={(e) => set({ name: e.target.value })} /></FormField>
    {t.kind === 'entry' && renamed && <CheckLabel title="The name until now still finds it" checked={form.keep} onCheckedChange={(keep) => set({ keep })}>Keep “{t.name}” as another name, so values written that way still match</CheckLabel>}
    <FormField label={defined ? 'Definition' : 'Description'}><Textarea rows={3} maxLength={4000} required={defined} value={form.description} onChange={(e) => set({ description: e.target.value })} /></FormField>
    {!['glossary', 'dictionary', 'rule', 'view'].includes(t.kind) && <FormField label="Other names" hint="One per line."><Textarea rows={3} value={form.synonyms} onChange={(e) => set({ synonyms: e.target.value })} /></FormField>}
    {t.kind === 'entry' && <FormField label="Codes" hint="How the data writes it, one per line."><Textarea rows={2} className="font-mono text-xs" value={form.codes} onChange={(e) => set({ codes: e.target.value })} /></FormField>}
    {Object.keys(t.links).length > 0 && <Links t={t} value={links} onChange={setLinks} />}
  </>;
  return { fields, body };
}

function Links({ t, value, onChange }: { t: Thing; value: Record<string, string[]>; onChange: (value: Record<string, string[]>) => void }) {
  const { resources } = useApi<{ resources: SemanticResource[] }>('/api/semantic-resources');
  const classes = resources.filter((r) => r.roles.includes('class') && r.iri !== t.iri).map((r) => ({ id: r.iri, label: r.label, hint: r.iri }));
  return Object.entries(t.links).map(([key, now]) => {
    const options = key === 'datatype' ? DATATYPES : classes;
    const known = new Set(options.map((o) => o.id));
    return <Picker key={key} single={now.length < 2} label={`${LINKS[key] ?? key} (optional)`} value={value[key] ?? []} onValueChange={(v) => onChange({ ...value, [key]: v })}
      options={[...options, ...now.filter((l) => !known.has(l.iri)).map((l) => ({ id: l.iri, label: l.label, hint: l.iri }))]} />;
  });
}

function EditForm({ thing, onDone }: { thing: Thing; onDone: () => void }) {
  const { fields, body } = useThingForm(thing);
  return <ChangeForm path="/api/edit" body={body} onDone={onDone}>{fields}</ChangeForm>;
}

/** Edits one thing in a side panel that is open while `iri` is set. */
export function EditPanel({ iri, onClose }: { iri: string | null; onClose: () => void }) {
  const { data, error } = useQuery({ ...query<{ details: Thing | null }>(url('/api/edit', { iri })), enabled: !!iri });
  const thing = data?.details;
  return (
    <SidePanel open={!!iri} onOpenChange={(on) => { if (!on) onClose(); }} title={thing ? `Edit ${thing.name}` : 'Edit'}>
      {error ? <Notice tone="error">{error.message}</Notice> : !data ? <Loading><FormFields /></Loading> : thing ? <EditForm key={thing.iri} thing={thing} onDone={onClose} /> : <Notice tone="info">This is not edited here.</Notice>}
    </SidePanel>
  );
}

/** “Edit” and “Delete” for a thing, for whoever may change it. */
export function ThingActions({ thing, children }: { thing?: Thing; children?: ReactNode }) {
  const { can } = useSession();
  const [open, setOpen] = useState(false);
  if (!thing || !can('review')) return children;
  const effect = thing.kind === 'dictionary' ? 'Its entries are deleted too.' : thing.kind === 'entry' ? 'Values in the data that mean it lose their meaning.' : 'Links to it are removed too.';
  return <>
    <Button title="Change the name, the description and more" variant="outline" onClick={() => setOpen(true)}><Pencil />Edit</Button>
    {children}
    {thing.in_use && thing.kind !== 'glossary' && <Button title={`Cannot be deleted now. ${thing.in_use}`} variant="outline" onClick={() => toast.error(`“${thing.name}” cannot be deleted now. ${thing.in_use}`)}><Trash2 />Delete</Button>}
    {!thing.in_use && <DeleteButton path="/api/edit/delete" body={{ iri: thing.iri, expected: thing.version }} name={thing.name} effect={effect} />}
    <EditPanel iri={open ? thing.iri : null} onClose={() => setOpen(false)} />
  </>;
}

/** Corrects the name and description in a change that still waits for approval. */
export function CorrectButton({ id }: { id: string }) {
  const [open, setOpen] = useState(false);
  const thing = useQuery(query<{ details: Thing | null }>(`/api/proposals/${id}/edit`)).data?.details;
  if (!thing) return null;
  return <>
    <Button title="Change the name, the description and more" variant="outline" onClick={() => setOpen(true)}><Pencil />Edit</Button>
    <SidePanel open={open} onOpenChange={setOpen} title={`Edit ${thing.name}`} description="Changes the proposal. It still waits for approval."><CorrectForm key={thing.version} id={id} thing={thing} onDone={() => setOpen(false)} /></SidePanel>
  </>;
}

function CorrectForm({ id, thing, onDone }: { id: string; thing: Thing; onDone: () => void }) {
  const { fields, body } = useThingForm(thing);
  const { run, pending } = useAction();
  const [error, setError] = useState('');
  function send(event: FormEvent) {
    event.preventDefault();
    void run(() => post(`/api/proposals/${id}/edit`, body()), { success: 'Proposal changed', onDone, onFail: setError });
  }
  return <form onSubmit={send}><FieldGroup>{fields}{error && <Notice tone="error" title="Not saved">{error}</Notice>}<SubmitButton title="Changes the proposal. It still waits for approval." pending={pending} className="self-start">Save</SubmitButton></FieldGroup></form>;
}
