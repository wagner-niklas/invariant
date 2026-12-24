// A rule: what must be true in words, and how it is checked if it can be.
import { useState } from 'react';
import { ChangeForm } from '@/components/change-form';
import { CodeEditor } from '@/components/code-editor';
import type { FormProps } from '@/components/create/create';
import { DomainSelect } from '@/components/domain-select';
import { Choice, FormField } from '@/components/form';
import { Details } from '@/components/page';
import { Picker } from '@/components/picker';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { useApis } from '@/lib/api';
import { useColumnOptions } from '@/lib/columns';
import { domainOf, useRelations } from '@/lib/relations';
import type { Concept, Domain, DomainTable, EntitySet, Severity } from '@/lib/types';

const absent = (pattern: string) => `SELECT $this WHERE {\n  FILTER NOT EXISTS { GRAPH ?g { ${pattern} } }\n}`;
const CHECKS = [
  { value: 'none', label: 'Not checked, only written down', select: '' },
  { value: 'owner', label: 'It has an owner', select: absent('$this inv:owner ?owner') },
  { value: 'text', label: 'It has a definition or description', select: absent('$this skos:definition|dct:description|rdfs:comment ?text') },
  { value: 'page', label: 'A concept page explains it', select: absent('$this dct:subject ?page') },
];
const SEVERITIES = [{ value: 'info', label: 'Only record it' }, { value: 'warn', label: 'Show a warning' }, { value: 'block', label: 'Stop publishing' }];

export default function RuleForm({ context, onDone }: FormProps) {
  const { rule } = context;
  const [{ pages }, { sets }, domains] = useApis<[{ pages: Concept[] }, { sets: EntitySet[] }, { domains: Domain[]; tables: DomainTable[] }]>('/api/pages', '/api/entity-sets', '/api/domains');
  const relations = useRelations();
  const [form, setForm] = useState({
    title: rule?.title ?? '', definition: rule?.definition ?? '', owner: rule?.owner ?? '', severity: (rule?.severity ?? 'warn') as Severity, select: rule?.select ?? '',
    domain: rule?.domain || context.domain || (context.applies_to && domainOf(context.applies_to, domains)) || 'shared', applies_to: rule ? rule.applies_to.map((t) => t.iri) : context.applies_to ? [context.applies_to] : [],
  });
  const [check, setCheck] = useState(() => CHECKS.find((c) => c.select === (rule?.select ?? '').trim())?.value ?? 'own');
  const set = (patch: Partial<typeof form>) => setForm((f) => ({ ...f, ...patch }));
  const { columns, onSearch, searching } = useColumnOptions(form.applies_to);
  const options = [
    ...pages.map((p) => ({ id: p.iri, label: p.title, hint: 'Concept' })), ...relations.map((r) => ({ id: r.iri, label: r.label, hint: r.hint })),
    ...domains.domains.flatMap((d) => d.documents).map((d) => ({ id: d.iri, label: d.label, hint: 'Document' })),
    ...sets.map((s) => ({ id: s.iri, label: s.title, hint: 'Value dictionary' })), ...columns,
  ];
  // What a rule applied to before stays named, also when it is no longer offered.
  for (const t of rule?.applies_to ?? []) if (!options.some((o) => o.id === t.iri)) options.push({ id: t.iri, label: t.label, hint: '' });
  const select = (check === 'own' ? form.select : CHECKS.find((c) => c.value === check)!.select).trim();
  return (
    <ChangeForm path="/api/rules" onDone={onDone} check={() => (form.applies_to.length ? undefined : 'Choose what the rule applies to.')}
      body={() => ({ ...form, slug: rule?.slug ?? '', title: form.title.trim(), definition: form.definition.trim(), owner: form.owner.trim(), severity: !select && form.severity === 'block' ? 'warn' : form.severity, select: select || null })}>
      <FormField label="Name"><Input required autoFocus={!rule} maxLength={200} value={form.title} onChange={(e) => set({ title: e.target.value })} /></FormField>
      <FormField label="What must be true"><Textarea required rows={3} value={form.definition} onChange={(e) => set({ definition: e.target.value })} /></FormField>
      <Picker label="Applies to" options={options} value={form.applies_to} onValueChange={(applies_to) => set({ applies_to })} onSearch={onSearch} searching={searching} placeholder="Search concepts, tables and columns" />
      <FormField label="Check" hint={check === 'none' ? 'People and agents read it; nothing is tested.' : undefined}>
        <Choice title="What is checked in the data" className="w-full" value={check} onValueChange={(v) => { if (v === 'own' && !form.select) set({ select: select || CHECKS[1]!.select }); setCheck(v); }} options={[...CHECKS, { value: 'own', label: 'My own check (SPARQL)' }]} />
      </FormField>
      {check === 'own' && <FormField label="SPARQL" hint="Each returned row breaks the rule. $this stands for each thing the rule applies to."><CodeEditor required language="sparql" rows={7} value={form.select} onValueChange={(select) => set({ select })} /></FormField>}
      {check !== 'none' && <FormField label="If it is not true"><Choice title="What happens when the data breaks the rule" className="w-full" value={form.severity} onValueChange={(v) => set({ severity: v as Severity })} options={SEVERITIES} /></FormField>}
      <FormField label="Domain"><DomainSelect value={form.domain} onValueChange={(domain) => set({ domain })} /></FormField>
      <Details label="More options" defaultOpen={!!form.owner}><FieldGroup><FormField label="Owner of this rule"><Input value={form.owner} onChange={(e) => set({ owner: e.target.value })} /></FormField></FieldGroup></Details>
    </ChangeForm>
  );
}
