// The values bound to a query: one row for each `$name` written in it, kept as the JSON object
// the server takes.
import { useState } from 'react';
import { Choice } from '@/components/form';
import { FieldDescription, FieldLegend, FieldSet } from '@/components/ui/field';
import { InputGroup, InputGroupInput } from '@/components/ui/input-group';
import { Tip } from '@/components/ui/tip';

type Kind = 'text' | 'iri' | 'number';
const KINDS = [{ value: 'text', label: 'Text' }, { value: 'number', label: 'Number' }, { value: 'iri', label: 'IRI' }];
const PLACEHOLDER: Record<Kind, string> = { text: 'Value', iri: 'https://…', number: '42, or true' };
// What JSON writes as a number, or a truth value.
const NUMBER = '-?(0|[1-9][0-9]*)([.][0-9]+)?([eE][+\\-]?[0-9]+)?|true|false';
const isNumber = (text: string) => new RegExp(`^(${NUMBER})$`).test(text);

function read(value: unknown): { kind: Kind; text: string } {
  if (value === undefined || typeof value === 'string') return { kind: 'text', text: (value as string) ?? '' };
  const iri = value && typeof value === 'object' && 'iri' in value ? value.iri : undefined;
  return typeof iri === 'string' ? { kind: 'iri', text: iri } : { kind: 'number', text: JSON.stringify(value) };
}
const write = (kind: Kind, text: string) => (kind === 'iri' ? { iri: text.trim() } : kind === 'number' && isNumber(text) ? JSON.parse(text) : text);

/** `names` are written in the query. Give the component a new key to load other parameters. */
export function ParamFields({ names, json, optional, onJson }: { names: string[]; json: string; /** Without a value, any value counts. */ optional: boolean; onJson: (json: string) => void }) {
  const [kinds, setKinds] = useState<Record<string, Kind>>({});
  let values: Record<string, unknown> = {};
  try { values = JSON.parse(json || '{}') ?? {}; } catch { /* starts empty */ }
  if (!names.length) return null;
  const save = (name: string, value: unknown) => { const next = { ...values, [name]: value }; if (value === undefined || value === '') delete next[name]; onJson(JSON.stringify(next, null, 2)); };
  return (
    <FieldSet className="gap-2">
      <FieldLegend className="sr-only">Parameters</FieldLegend>
      <div className="grid gap-x-6 gap-y-2 xl:grid-cols-2">{names.map((name) => {
        const { kind: is, text } = read(values[name]), kind = kinds[name] ?? is;
        const wrong = kind === 'number' && !!text && !isNumber(text);
        return (
          <div key={name} role="group" aria-label={`Parameter ${name}`} className="flex min-w-0 items-center gap-2">
            <Tip text={name}><span className="max-w-40 truncate font-mono text-xs font-medium">${name}</span></Tip>
            <Choice title={`What kind of value ${name} is`} label="Type" className="shrink-0" value={kind} onValueChange={(next) => { setKinds({ ...kinds, [name]: next as Kind }); if (text) save(name, write(next as Kind, text)); }} options={KINDS} />
            <InputGroup className="flex-1">
              <Tip text={kind === 'number' ? 'A number, true or false' : text}><InputGroupInput aria-label={`Value of ${name}`} required={!optional} pattern={kind === 'number' ? NUMBER : undefined} placeholder={optional ? 'Any value' : PLACEHOLDER[kind]} aria-invalid={wrong || undefined} className="font-mono text-base md:text-[0.75rem]" value={text} onChange={(e) => save(name, e.target.value ? write(kind, e.target.value) : undefined)} /></Tip>
            </InputGroup>
          </div>
        );
      })}</div>
      <FieldDescription className="text-xs">Values are bound, never pasted into the query.</FieldDescription>
    </FieldSet>
  );
}
