// Writes a query from choices: whose rows, only which things, what else is known about them, and
// what to count or add up. The server writes the SQL, with the joins that are known.
import { Skeleton } from '@/components/ui/skeleton';
import { useQuery } from '@tanstack/react-query';
import { Plus, X } from 'lucide-react';
import { useState } from 'react';
import { useAction, SubmitButton } from '@/components/action';
import { Choice, FormField, onSubmit, SidePanel } from '@/components/form';
import { ListRows, Loading } from '@/components/loading';
import { Notice } from '@/components/page';
import { Picker } from '@/components/picker';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { Entity } from '@/components/way-picker';
import { post, query, url } from '@/lib/api';
import type { Catalog, Member, QuestionParts } from '@/lib/types';

export function QueryBuilder({ open, onOpenChange, onWritten }: { open: boolean; onOpenChange: (open: boolean) => void; onWritten: (sql: string) => void }) {
  return <SidePanel open={open} onOpenChange={onOpenChange} title="Put a query together" description="Choose what you want to know. You get the SQL to run or change.">{open && <Tables onWritten={onWritten} />}</SidePanel>;
}

function Tables({ onWritten }: { onWritten: (sql: string) => void }) {
  const { data } = useQuery(query<Catalog>('/api/data'));
  const [table, setTable] = useState<string[]>([]);
  const { data: parts, error } = useQuery({ ...query<QuestionParts>(url('/api/questions/parts', { table: table[0] })), enabled: !!table[0], retry: false });
  const tables = (data?.assets ?? []).filter((a) => a.kind === 'table' && a.selected);
  return (
    <FieldGroup>
      <Picker single label="Rows of" searching={!data} placeholder="Search a table" value={table} onValueChange={setTable} options={tables.map((t) => ({ id: t.id, label: t.name.split('.').pop() ?? t.name, hint: t.name }))} />
      {error && <Notice tone="error">{error.message}</Notice>}
      {table[0] && !parts && !error && <Loading><ListRows rows={4} /></Loading>}
      {parts && parts.table === table[0] && <Parts key={parts.table} parts={parts} onWritten={onWritten} />}
    </FieldGroup>
  );
}

interface Filter { column: string; entities: string[] }

function Parts({ parts, onWritten }: { parts: QuestionParts; onWritten: (sql: string) => void }) {
  const { run, pending } = useAction();
  const [only, setOnly] = useState<Filter[]>([]);
  const [add, setAdd] = useState<string[]>([]);
  const [by, setBy] = useState<string[]>([]);
  const [measure, setMeasure] = useState('');
  const named = parts.columns.filter((c) => c.list), numbers = parts.columns.filter((c) => c.number);
  const title = (c: QuestionParts['columns'][number]) => c.title || c.name;
  const knows = parts.columns.flatMap((c) => c.knows.map(([property, name, from]) => ({ id: JSON.stringify([c.iri, property]), label: `${name} of ${title(c)}`, hint: from })));
  const measures = [{ value: '', label: 'Nothing, list the rows' }, { value: 'count', label: 'Number of rows' }, ...parts.metrics.map((m) => ({ value: `metric:${m}`, label: m })), ...numbers.flatMap((c) => [{ value: `sum:${c.iri}`, label: `Sum of ${title(c)}` }, { value: `average:${c.iri}`, label: `Average of ${title(c)}` }])];
  const write = () => run(() => post<{ sql: string }>('/api/questions/write', {
    table: parts.table, only: only.filter((f) => f.column && f.entities.length), add: add.map((a) => { const [column, property] = JSON.parse(a) as [string, string]; return { column, property }; }), by: measure ? by : [], measure: measure || null,
  }), { onDone: (r) => onWritten(r.sql) });
  return (
    <form onSubmit={onSubmit(() => void write())}><FieldGroup>
      <FormField label="Count or add up"><Choice title="What is counted or added up" label="Count or add up" value={measure} onValueChange={setMeasure} options={measures} /></FormField>
      {measure && <Picker label="For each" placeholder="All together" value={by} onValueChange={setBy} options={parts.columns.map((c) => ({ id: c.iri, label: title(c), hint: c.name }))} />}
      {named.length > 0 && <div className="flex flex-col gap-3">
        <p className="text-sm font-medium">Only</p>
        {only.map((f, i) => {
          const column = parts.columns.find((c) => c.iri === f.column), change = (next: Partial<Filter>) => setOnly(only.map((x, k) => (k === i ? { ...x, ...next } : x)));
          return (
            <div key={i} className="flex flex-wrap items-end gap-2">
              <Choice title="The column this filter looks at" label="Column" className="w-44" placeholder="Column" value={f.column} onValueChange={(v) => change({ column: v, entities: [] })} options={named.map((c) => ({ value: c.iri, label: title(c) }))} />
              <div className="min-w-44 flex-1">{column?.list && <Value key={column.iri} list={column.list} value={f.entities} onValueChange={(entities) => change({ entities })} />}</div>
              <Button title="Removes this filter" type="button" size="icon-sm" variant="ghost" aria-label="Remove" onClick={() => setOnly(only.filter((_, k) => k !== i))}><X /></Button>
            </div>
          );
        })}
        <Button title="Only rows where a column has certain values" type="button" size="sm" variant="outline" className="self-start" onClick={() => setOnly([...only, { column: named.length === 1 ? named[0]!.iri : '', entities: [] }])}><Plus />Add a filter</Button>
      </div>}
      {knows.length > 0 && !measure && <Picker label="Also show what is known" placeholder="Nothing more" value={add} onValueChange={setAdd} options={knows} />}
      <SubmitButton title="Puts the SQL into the editor. Nothing runs yet." pending={pending} className="self-start">Write the query</SubmitButton>
    </FieldGroup></form>
  );
}

/** An entry of a list: codes are few and offered at once, entities are searched. */
function Value({ list, value, onValueChange }: { list: string; value: string[]; onValueChange: (value: string[]) => void }) {
  const { data } = useQuery(query<{ members: Member[]; total: number }>(url('/api/entity-sets/members', { iri: list })));
  if (!data) return <Skeleton className="h-14" />;
  if (data.total > data.members.length) return <Entity label="Entry" list={list} value={value} onValueChange={onValueChange} />;
  return <Picker label="Entries" placeholder="Choose" value={value} onValueChange={onValueChange} options={data.members.map((m) => ({ id: m.iri, label: m.label, hint: m.codes.join(', ') }))} />;
}
