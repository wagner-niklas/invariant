// A class, entity or property for tools that read OWL and SKOS.
import { useState } from 'react';
import { ChangeForm } from '@/components/change-form';
import type { FormProps } from '@/components/create/create';
import { DomainSelect } from '@/components/domain-select';
import { Choice, FormField } from '@/components/form';
import { Details } from '@/components/page';
import { Picker, type PickerOption } from '@/components/picker';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { useApis } from '@/lib/api';
import type { Concept, SemanticResource } from '@/lib/types';

const KINDS = [
  { value: 'class', label: 'Class: a kind of thing' }, { value: 'entity', label: 'Entity: one thing' },
  { value: 'object_property', label: 'Relation: links two things, such as ships to' }, { value: 'datatype_property', label: 'Attribute: a value, such as postal code' },
];
export const DATATYPES = ([['string', 'Text'], ['boolean', 'Boolean'], ['integer', 'Integer'], ['decimal', 'Decimal'], ['double', 'Double'], ['date', 'Date'], ['dateTime', 'Date and time'], ['anyURI', 'IRI or URI']] as const)
  .map(([name, label]) => ({ id: `http://www.w3.org/2001/XMLSchema#${name}`, label }));

export default function ResourceForm({ context, onDone }: FormProps) {
  const [{ resources }, { pages }] = useApis<[{ resources: SemanticResource[] }, { pages: Concept[] }]>('/api/semantic-resources', '/api/pages');
  const page = pages.find((p) => p.iri === context.concept);
  const [kind, setKind] = useState(KINDS.some((k) => k.value === context.kind) ? context.kind! : 'class');
  const [label, setLabel] = useState(page?.title ?? '');
  const [description, setDescription] = useState('');
  const [language, setLanguage] = useState('en');
  const [domain, setDomain] = useState(context.domain || page?.domain || 'shared');
  const [links, setLinks] = useState<Record<string, string[]>>({ concept: page ? [page.iri] : [] });
  const classes = resources.filter((r) => r.roles.includes('class')).map((r) => ({ id: r.iri, label: r.label, hint: r.iri }));
  const fields: [key: string, label: string, options: PickerOption[]][] = [];
  if (kind === 'class') fields.push(['parent', 'Is a kind of', classes]);
  if (kind === 'entity') fields.push(['class', 'Class', classes]);
  if (kind.endsWith('_property')) fields.push(['domain_class', 'From class', classes]);
  if (kind === 'object_property') fields.push(['range_class', 'To class', classes]);
  if (kind === 'datatype_property') fields.push(['datatype', 'Type of value', DATATYPES]);
  if (kind !== 'entity') fields.push(['concept', 'Concept page', pages.map((p) => ({ id: p.iri, label: p.title, hint: p.domain }))]);
  return (
    <ChangeForm path="/api/semantic-resources" onDone={onDone} body={() => ({ kind, label: label.trim(), description: description.trim(), language: language.trim() || 'en', domain, ...Object.fromEntries(fields.map(([key]) => [key, links[key]?.[0] ?? null])) })}>
      <FormField label="Type"><Choice title="What it is: a class or a kind of property" className="w-full" value={kind} onValueChange={setKind} options={KINDS} /></FormField>
      <FormField label="Name"><Input required autoFocus maxLength={300} value={label} onChange={(e) => setLabel(e.target.value)} /></FormField>
      <FormField label="Description"><Textarea rows={3} maxLength={4000} value={description} onChange={(e) => setDescription(e.target.value)} /></FormField>
      {fields.map(([key, title, options]) => <Picker key={key} single label={`${title} (optional)`} options={options} value={links[key] ?? []} onValueChange={(v) => setLinks({ ...links, [key]: v })} />)}
      <FormField label="Domain"><DomainSelect value={domain} onValueChange={setDomain} /></FormField>
      <Details label="More options"><FormField label="Language of the name"><Input maxLength={64} value={language} onChange={(e) => setLanguage(e.target.value)} /></FormField></Details>
    </ChangeForm>
  );
}
