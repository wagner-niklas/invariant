// Asks for two things, to show how they are connected.
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { useDeferredValue, useState } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { onSubmit, SidePanel } from '@/components/form';
import { Picker } from '@/components/picker';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { url, query } from '@/lib/api';
import type { EntityList } from '@/lib/types';

export function WayPicker({ open, onOpenChange, from = '' }: { open: boolean; onOpenChange: (open: boolean) => void; from?: string }) {
  return <SidePanel open={open} onOpenChange={onOpenChange} title="How are two things connected?" description="Finds the shortest way between them in what is published.">{open && <Ask from={from} onDone={() => onOpenChange(false)} />}</SidePanel>;
}

function Ask({ from, onDone }: { from: string; onDone: () => void }) {
  const navigate = useNavigate();
  const [a, setA] = useState(from ? [from] : []);
  const [b, setB] = useState<string[]>([]);
  return (
    <form onSubmit={onSubmit(() => { onDone(); void navigate({ to: '/graph', search: { from: a[0], to: b[0] } }); })}><FieldGroup>
      <Entity value={a} onValueChange={setA} label="From" />
      <Entity value={b} onValueChange={setB} label="To" />
      <Button title="Shows how the two are connected" type="submit" className="self-start" disabled={!a[0] || !b[0] || a[0] === b[0]}>Show the way</Button>
    </FieldGroup></form>
  );
}

/** One entity, searched by name on the server. */
export function Entity({ value, onValueChange, label, list }: { value: string[]; onValueChange: (value: string[], name: string) => void; label: string; /** Only of this kind. */ list?: string }) {
  const [text, setText] = useState('');
  const { data, isFetching } = useQuery({ ...query<EntityList>(url('/api/entities', { q: useDeferredValue(text.trim()), list, limit: '30' })), placeholderData: keepPreviousData });
  const [known, setKnown] = useState<Map<string, string>>(new Map());
  const options = (data?.entries ?? []).map((e) => ({ id: e.iri, label: e.name, hint: e.kind.title }));
  const chosen = value.filter((v) => !options.some((o) => o.id === v)).map((v) => ({ id: v, label: known.get(v) ?? v.split('/').pop() ?? v, hint: '' }));
  return <Picker single label={label} placeholder="Search by name" onSearch={setText} searching={isFetching} options={[...options, ...chosen]} value={value} onValueChange={(v) => { setKnown(new Map([...known, ...options.map((o) => [o.id, o.label] as const)])); onValueChange(v, options.find((o) => o.id === v[0])?.label ?? ''); }} />;
}
