// The kinds of things, whether each is live, and the way to what is known about it. A kind that was
// not found by itself is made from the columns that identify its things.
import { ChevronRight, Plus } from 'lucide-react';
import { useDeferredValue, useState } from 'react';
import { keepPreviousData, useQueries, useQuery } from '@tanstack/react-query';
import { Link, useNavigate } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { SubmitButton, useAction } from '@/components/action';
import { FormField, onSubmit, SidePanel } from '@/components/form';
import { Notice, SearchInput } from '@/components/page';
import { Picker, type PickerOption } from '@/components/picker';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { post, query, url, useApi } from '@/lib/api';
import { count, fmtNum } from '@/lib/format';
import type { EntityType, EntityTypes, Extract, ExtractReply } from '@/lib/types';

const SHOWN = 12;

/** No table lists its things: columns name them, or did when they were published. */
export const onlyNamed = (t: EntityType) => !!t.named_by?.length || (!t.tables.length && !t.chosen);

/** Where the things of a type come from. */
const cameFrom = (t: EntityType) => {
  const on = t.tables.filter((x) => x.on);
  return onlyNamed(t) ? count(t.named_by?.length ?? 0, 'column') : on.some((x) => x.roles.identifies) ? count(on.length, 'column') : count(on.length, 'table');
};

/** Of a long vocabulary only the entries in the data count as entities. */
const entriesOf = (entries: number, live = 0) => (live < entries ? `${count(live, 'entity', 'entities')} of ${count(entries, 'entry', 'entries')}` : count(live, 'entity', 'entities'));

export function TypeList({ className }: { className?: string }) {
  const { can } = useSession();
  const { types, fits, counts } = useApi<EntityTypes>('/api/entity-types');
  const [text, setText] = useState('');
  const [adding, setAdding] = useState(false);
  const [all, setAll] = useState(false);
  const found = types.filter((t) => (!t.off || !!text.trim()) && t.title.toLowerCase().includes(text.trim().toLowerCase()));
  return (
    <div className={className}>
      {types.length > SHOWN && <SearchInput label="Find a type" value={text} onValueChange={setText} className="mb-3" />}
      <ul className="divide-y rounded-xl border">
        {found.slice(0, all ? undefined : SHOWN).map((t) => (
          <li key={t.slug}><Link to="/entities" search={{ type: t.slug }} className="hover:bg-muted/50 flex items-center gap-3 px-4 py-3">
            <span className="min-w-0 flex-1"><span className="block font-medium wrap-anywhere">{t.title}</span><span className="text-muted-foreground block text-xs">{[t.off ? 'Left out' : t.entries ? entriesOf(t.entries, counts[t.list]) : 'Not live yet', cameFrom(t)].join(' · ')}</span></span>
            {!!fits[t.slug] && <Badge variant="info">{count(fits[t.slug]!, 'column')} to assign</Badge>}
            <ChevronRight className="text-muted-foreground size-4 shrink-0" /></Link></li>
        ))}
        {!found.length && <li className="text-muted-foreground px-4 py-3">{text ? 'No type is called that.' : 'No kind of thing was found yet.'}</li>}
      </ul>
      <div className="mt-3 flex gap-2">
        {can('review') && <Button title="Say yourself which columns name a kind of thing" size="sm" variant="outline" onClick={() => setAdding(true)}><Plus />New type</Button>}
        {!all && found.length > SHOWN && <Button title="Show all kinds" size="sm" variant="ghost" onClick={() => setAll(true)}>All {fmtNum(found.length)}</Button>}
      </div>
      <SidePanel open={adding} onOpenChange={setAdding} title="New type" description="A kind of thing, and the columns that identify each one.">
        <NewType />
      </SidePanel>
    </div>
  );
}

const option = (c: Extract): PickerOption => ({ id: c.iri, label: `${c.table.split('.').pop()}.${c.column}`, hint: [c.source_title, c.title].filter(Boolean).join(' · ') });

/** The columns that are found for a text, as options. What was chosen stays known. */
export function useColumns() {
  const [text, setText] = useState('');
  const { data, isFetching } = useQuery({ ...query<ExtractReply>(url('/api/extraction', { q: useDeferredValue(text.trim()), limit: '50' })), placeholderData: keepPreviousData });
  const [seen, setSeen] = useState<Map<string, PickerOption>>(new Map());
  const found = (data?.columns ?? []).map(option);
  const options = [...new Map([...found.map((o) => [o.id, o] as const), ...seen]).values()];
  return { options, keep: (ids: string[]) => setSeen(new Map([...seen, ...options.filter((o) => ids.includes(o.id)).map((o) => [o.id, o] as const)])), onSearch: setText, searching: isFetching };
}

function NewType() {
  const navigate = useNavigate();
  const { run, pending } = useAction();
  const [title, setTitle] = useState('');
  const [columns, setColumns] = useState<string[]>([]);
  const [label, setLabel] = useState<string[]>([]);
  const [error, setError] = useState('');
  const ids = useColumns();
  // A name stands next to the identifier, in the same table.
  const tableOf = (iri: string) => iri.slice(0, iri.lastIndexOf('/'));
  const tables = useQueries({ queries: [...new Set(columns.map(tableOf))].map((table) => query<ExtractReply>(url('/api/extraction', { table }))) });
  const beside = { loading: tables.some((r) => r.isPending), columns: tables.flatMap((r) => r.data?.columns ?? []).filter((c) => !columns.includes(c.iri)).map(option) };
  const save = () => { setError(''); void run(() => post<{ slug: string; reading: boolean }>('/api/entity-types', { title: title.trim(), columns, label: label[0] ?? null }), { onFail: setError, onDone: ({ slug }) => navigate({ to: '/entities', search: { type: slug } }) }); };
  return (
    <form onSubmit={onSubmit(save)}><FieldGroup>
      <FormField label="Name"><Input required maxLength={80} value={title} onChange={(e) => setTitle(e.target.value)} /></FormField>
      <Picker label="Identifier columns" options={ids.options} value={columns} onSearch={ids.onSearch} searching={ids.searching} placeholder="Search a column"
        onValueChange={(v) => { ids.keep(v); setColumns(v); setLabel(label.filter((l) => v.some((c) => tableOf(c) === tableOf(l)))); }} />
      <Picker single label="Label column (optional)" options={beside.columns} searching={beside.loading} value={label} placeholder={columns.length ? 'Select column' : 'Choose the identifier first'} onValueChange={setLabel} />
      <p className="text-muted-foreground text-sm">Each different value becomes one entity. What is found waits in Review.</p>
      {error && <Notice tone="error" title="Not created">{error}</Notice>}
      <SubmitButton title="Reads the chosen columns. What is found waits in Review." pending={pending} className="self-start" disabled={!title.trim() || !columns.length}>Create</SubmitButton>
    </FieldGroup></form>
  );
}
