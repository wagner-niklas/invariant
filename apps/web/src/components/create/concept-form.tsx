// A new concept needs a name and a meaning; everything else can wait.
import { useState } from 'react';
import { ChangeForm } from '@/components/change-form';
import type { FormProps } from '@/components/create/create';
import { DomainSelect } from '@/components/domain-select';
import { FormField } from '@/components/form';
import { Details } from '@/components/page';
import { Picker } from '@/components/picker';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { useApis } from '@/lib/api';
import { fmtNum, splitList } from '@/lib/format';
import { useColumnOptions } from '@/lib/columns';
import { domainOf, useRelations } from '@/lib/relations';
import type { Domain, DomainTable, EntitySet } from '@/lib/types';

export default function ConceptForm({ context, onDone }: FormProps) {
  const [domains, { sets }] = useApis<[{ domains: Domain[]; tables: DomainTable[] }, { sets: EntitySet[] }]>('/api/domains', '/api/entity-sets');
  const relations = useRelations();
  const about = context.held_in?.[0] ?? context.source;
  const [form, setForm] = useState({
    title: context.title ?? '', definition: '', domain: context.domain ?? (about && domainOf(about, domains)) ?? 'shared', synonyms: '', owner: '', markdown: '',
    held_in: context.held_in ?? [], values: context.values ? [context.values] : [],
  });
  const set = (patch: Partial<typeof form>) => setForm((f) => ({ ...f, ...patch }));
  const { columns, onSearch, searching } = useColumnOptions(form.held_in);
  const held = [...relations.map((r) => ({ id: r.iri, label: r.label, hint: r.hint })), ...columns];
  return (
    <ChangeForm path="/api/pages" onDone={onDone} body={() => ({
      ...form, title: form.title.trim(), definition: form.definition.trim(), synonyms: splitList(form.synonyms), owner: form.owner.trim(), values: form.values[0] ?? null, status: 'published', sources: context.source ? [context.source] : [],
    })}>
      <FormField label="Name"><Input required autoFocus maxLength={200} value={form.title} onChange={(e) => set({ title: e.target.value })} /></FormField>
      <FormField label="Meaning" hint="One or two sentences a new colleague would understand."><Textarea required rows={3} value={form.definition} onChange={(e) => set({ definition: e.target.value })} /></FormField>
      <Picker label="Where it is in the data (optional)" options={held} value={form.held_in} onValueChange={(held_in) => set({ held_in })} onSearch={onSearch} searching={searching} placeholder="Search columns, tables and views" />
      <FormField label="Domain"><DomainSelect value={form.domain} onValueChange={(domain) => set({ domain })} /></FormField>
      <Details label="More options" defaultOpen={!!context.values}><FieldGroup>
        <FormField label="Other names"><Input placeholder="Separated by commas" value={form.synonyms} onChange={(e) => set({ synonyms: e.target.value })} /></FormField>
        <Picker label="Value dictionary" single options={sets.map((s) => ({ id: s.iri, label: s.title, hint: `${fmtNum(s.values)} entries` }))} value={form.values} onValueChange={(values) => set({ values })} placeholder="Search value dictionaries" />
        <FormField label="Owner"><Input value={form.owner} onChange={(e) => set({ owner: e.target.value })} /></FormField>
        <FormField label="Notes" hint="Markdown"><Textarea rows={6} value={form.markdown} onChange={(e) => set({ markdown: e.target.value })} /></FormField>
      </FieldGroup></Details>
    </ChangeForm>
  );
}
