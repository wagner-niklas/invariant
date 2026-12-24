// One kind of entity: which tables list such things, and which column says what about them.
import { linkFor } from '@/lib/iri';
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { useAction } from '@/components/action';
import { CheckLabel, Choice, FormField } from '@/components/form';
import { useColumns } from '@/components/entity-types';
import { Notice } from '@/components/page';
import { Picker } from '@/components/picker';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Spinner } from '@/components/ui/spinner';
import { Switch } from '@/components/ui/switch';
import { put, url, useApi, useApis } from '@/lib/api';
import { splitList } from '@/lib/format';
import type { Catalog, ColumnUse, EntityRoles, ListedTable, OneType } from '@/lib/types';

export function TypeSetup({ slug, onDone }: { slug: string; onDone: () => void }) {
  const { base } = useSession();
  const path = `/api/entity-types/${encodeURIComponent(slug)}` as const;
  const [{ type }, catalog] = useApis<[OneType, Catalog]>(path, '/api/data');
  const [title, setTitle] = useState(type.title);
  const [tables, setTables] = useState(type.tables);
  const [open, setOpen] = useState(-1);
  const [strategy, setStrategy] = useState(type.strategy);
  const [without, setWithout] = useState((type.strategy.without ?? []).join(', '));
  const more = useColumns();
  const { run, pending } = useAction();
  const asset = (iri: string) => catalog.assets.find((a) => a.id === iri);
  const source = (iri: string) => { const id = asset(iri)?.source; return catalog.sources.find((s) => s.config.id === id)?.config.title || id; };
  // A table can name several of them, each in a column of its own.
  const change = (at: number, next: Partial<ListedTable>) => setTables(tables.map((x, i) => (i === at ? { ...x, ...next } : x)));
  const column = (t: ListedTable) => `${t.table}/${encodeURIComponent(t.roles.key)}`;
  const add = (iris: string[]) => { const iri = iris[0]; if (iri && !tables.some((t) => column(t) === iri)) { const cut = iri.lastIndexOf('/'); setTables([...tables, { table: iri.slice(0, cut), on: true, roles: { key: decodeURIComponent(iri.slice(cut + 1)), name: '', identifies: true, traits: {} }, because: '' }]); } };
  const told = { ...strategy, without: splitList(without) };
  const save = (off = type.off) => run(async () => {
    await put(path, { title: title.trim(), tables: JSON.stringify(tables) === JSON.stringify(type.tables) && !type.chosen ? null : tables, strategy: JSON.stringify(told) === JSON.stringify({ ...type.strategy, without: type.strategy.without ?? [] }) ? null : told, off });
  }, { success: off && !type.off ? `${type.title} are left out` : 'Saved. Compare again to see what it changes.', onDone });
  return (
    <FieldGroup>
      {type.refused && <Notice tone="warning">{type.refused}</Notice>}
      <FormField label="Name"><Input maxLength={100} value={title} onChange={(e) => setTitle(e.target.value)} /></FormField>
      <ul className="divide-y rounded-xl border">
        {tables.map((t, i) => (
          <li key={column(t)} className="flex flex-col gap-3 px-4 py-3">
            <div className="flex items-start gap-3">
              <Switch title={t.on ? 'This table is compared. Switch off to leave it out.' : 'This table is left out. Switch on to compare it.'} checked={t.on} aria-label={`Use ${asset(t.table)?.name}`} onCheckedChange={(on) => change(i, { on })} />
              <div className="min-w-0 flex-1"><Link className="link font-mono text-xs wrap-anywhere" {...linkFor(t.table, base)}>{asset(t.table)?.name ?? t.table}{t.roles.identifies && `.${t.roles.key}`}</Link><p className="text-muted-foreground text-xs">{source(t.table)}{t.because && ` · ${t.because}`}</p></div>
              <Button title="Choose which columns hold the identifier and the name" type="button" size="sm" variant="ghost" className="-my-1" aria-expanded={open === i} onClick={() => setOpen(open === i ? -1 : i)}>Columns</Button>
            </div>
            {open === i && <Roles listed={t} traits={type.strategy.traits} onChange={(roles) => change(i, { roles })} />}
          </li>
        ))}
      </ul>
      <Picker single label="Add an identifier column" options={more.options} value={[]} onSearch={more.onSearch} searching={more.searching} onValueChange={add} placeholder="Search a column" />
      <CheckLabel title="Keeps namesakes apart" className="items-start" checked={strategy.people} onCheckedChange={(people) => setStrategy({ ...strategy, people })}><span className="flex flex-col"><span>They are people</span><span className="text-muted-foreground text-xs">The same name alone never means the same person.</span></span></CheckLabel>
      <CheckLabel title="Rows of one table are compared with each other too" className="items-start" checked={strategy.repeats} onCheckedChange={(repeats) => setStrategy({ ...strategy, repeats })}><span className="flex flex-col"><span>One table can list the same one twice</span><span className="text-muted-foreground text-xs">Otherwise two rows of a table are always two things.</span></span></CheckLabel>
      <FormField label="Words that do not matter in their names (optional)" hint="Separated by commas. Two names that only differ in these words count as the same."><Input value={without} onChange={(e) => setWithout(e.target.value)} /></FormField>
      <div className="flex flex-wrap items-center gap-2">
        <Button title="Saves the name and the choices above" disabled={pending || !title.trim()} onClick={() => void save()}>{pending && <Spinner />}Save</Button>
        <Button title={type.off ? 'Its records are read and compared again' : 'Its records are no longer read or compared. Nothing is deleted.'} variant="ghost" disabled={pending} onClick={() => void save(!type.off)}>{type.off ? 'Use this kind' : 'Leave this kind out'}</Button>
      </div>
    </FieldGroup>
  );
}

function Roles({ listed, traits, onChange }: { listed: ListedTable; traits: Record<string, { name: string }>; onChange: (roles: EntityRoles) => void }) {
  const { columns } = useApi<{ columns: ColumnUse[] }>(url('/api/columns', { table: listed.table }));
  const { roles } = listed, options = columns.map((c) => ({ value: c.column, label: c.column }));
  const trait = (id: string, column: string) => { const { [id]: _, ...rest } = roles.traits; onChange({ ...roles, traits: column ? { ...rest, [id]: column } : rest }); };
  return (
    <div className="grid gap-4 sm:grid-cols-2">
      <FormField label="Identifier"><Choice title="The column that tells the records apart" value={roles.key} options={options} onValueChange={(key) => onChange({ ...roles, key })} /></FormField>
      {roles.names_in ? <FormField label="Name" hint={`From ${decodeURIComponent(roles.names_in.table.split('/').pop() ?? '')}`}><Input readOnly value={roles.name} /></FormField> : <FormField label="Name"><Choice title="The column with the name" value={roles.name} options={roles.identifies ? [{ value: '', label: 'No name' }, ...options] : options} onValueChange={(name) => onChange({ ...roles, name })} /></FormField>}
      {/* A property that several tables have is compared by itself. */}
      {Object.entries(traits).filter(([id]) => !id.startsWith('property:')).map(([id, t]) => <FormField key={id} label={t.name}><Choice title="The column of this table that says it" value={roles.traits[id] ?? ''} options={[{ value: '', label: 'Not in this table' }, ...options]} onValueChange={(v) => trait(id, v)} /></FormField>)}
    </div>
  );
}
