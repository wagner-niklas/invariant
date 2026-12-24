// What a value means in one column. The column's dictionary decides; an exception recorded
// here counts in this column only.
import { resourceLink } from '@/lib/iri';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { Suspense, useDeferredValue, useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { useWaits } from '@/components/change-form';
import { SidePanel } from '@/components/form';
import { Code } from '@/components/code';
import type { Tone } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Picker } from '@/components/picker';
import { Button } from '@/components/ui/button';
import { FormFields, Loading, TableRows } from '@/components/loading';
import { DataTable } from '@/components/data-table';
import { post, url, useApi, query } from '@/lib/api';
import { fmtNum } from '@/lib/format';
import type { ColumnUse, ColumnValue, Member, ValueSource } from '@/lib/types';

const HOW: Record<ValueSource, [rank: number, tone: Tone, label: string]> = {
  open: [0, 'warning', 'Not explained'], exception: [1, 'accent', 'Only in this column'], no_meaning: [2, 'secondary', 'Has no meaning'], dictionary: [3, 'secondary', ''],
};
type Dictionary = [iri: string, title: string];

/** A form to say what `values` mean in `column`, all of them the same. */
export function MeaningForm({ column, values, dictionary, how, likely = [], onDone }: { column: string; values: string[]; dictionary: Dictionary; how: ValueSource; /** Entries it may mean. */ likely?: Dictionary[]; onDone: () => void }) {
  const first = useApi<{ members: Member[]; total: number }>(url('/api/entity-sets/members', { iri: dictionary[0] }));
  // A long list is searched on the server.
  const [text, setText] = useState('');
  const long = first.total > first.members.length;
  const found = useQuery({ ...query<{ members: Member[] }>(url('/api/entity-sets/members', { iri: dictionary[0], q: useDeferredValue(text.trim()), limit: '50' })), enabled: long && !!text.trim(), placeholderData: keepPreviousData });
  const members = long ? [...new Map([...first.members, ...(found.data?.members ?? [])].map((m) => [m.iri, m])).values()] : first.members;
  const [entry, setEntry] = useState<string[]>([]);
  const send = (meaning: unknown) => () => post<{ proposal: string }>('/api/columns/values', { column, values, meaning });
  const waits = useWaits();
  const done = (r: { proposal: string }) => { waits(r.proposal); onDone(); };
  return (
    <div className="flex flex-col gap-3">
      {likely.length > 0 && <div className="flex flex-wrap gap-2" role="group" aria-label="Likely entries">
        {likely.map(([iri, label]) => <ActionButton key={iri} title={`Means ${label} in this column. Waits in Review. ${iri}`} size="sm" variant="outline" action={send({ entry: iri })} onDone={done}>{label}</ActionButton>)}
      </div>}
      <Picker single label="Entry" onSearch={long ? setText : undefined} searching={found.isFetching} value={entry} onValueChange={setEntry} placeholder={`Choose from ${dictionary[1]}`}
        options={members.map((m) => ({ id: m.iri, label: m.label, hint: m.codes.join(', ') || m.iri.split('/').pop() }))} />
      <div className="flex flex-wrap gap-2">
        <ActionButton title={`${values.length > 1 ? 'The values mean' : 'The value means'} the chosen entry. Waits in Review.`} size="sm" variant="default" disabled={!entry.length} action={send({ entry: entry[0] })} onDone={done}>Save</ActionButton>
        {how !== 'no_meaning' && <ActionButton title="Stands for nothing, for example a placeholder" size="sm" action={send('nothing')} onDone={done}>{values.length > 1 ? 'Have no meaning' : 'Has no meaning'}</ActionButton>}
        {(how === 'exception' || how === 'no_meaning') && <ActionButton title="Forgets this exception. The dictionary decides again." size="sm" action={send('dictionary')} onDone={done}>Follow the dictionary</ActionButton>}
      </div>
    </div>
  );
}

/** The values found in one column, those that need attention first. */
export function ValuesPanel({ column, onClose }: { column: ColumnUse | null; onClose: () => void }) {
  return (
    <SidePanel open={!!column} onOpenChange={onClose} title={`Values of ${column?.column ?? ''}`} className="data-[side=right]:sm:max-w-xl"
      description={column?.set && <>Read with <Link className="link" to="/entities" search={{ set: column.set[0] }}>{column.set[1]}</Link>. A change here counts in this column only. If a name is right everywhere, add it to the dictionary instead.</>}>
      {column?.set && <Suspense fallback={<Loading><TableRows columns={3} /></Loading>}><Values column={column.iri} dictionary={column.set} /></Suspense>}
    </SidePanel>
  );
}

function Values({ column, dictionary }: { column: string; dictionary: Dictionary }) {
  const { can } = useSession();
  const { values } = useApi<{ values: ColumnValue[] }>(url('/api/columns/values', { iri: column }));
  const [editing, setEditing] = useState<string | null>(null);
  const sorted = [...values].sort((a, b) => HOW[a.how][0] - HOW[b.how][0]);
  return (
    <DataTable rows={sorted} rowId={(v) => v.value} pageSize={50} searchLabel="Filter values" search={(v) => `${v.value} ${v.entry?.[1] ?? ''}`} empty={values.length ? 'No value matches.' : 'No values collected yet.'}
      detail={(v) => editing === v.value && <Suspense fallback={<Loading><FormFields fields={1} /></Loading>}><MeaningForm column={column} values={[v.value]} dictionary={dictionary} how={v.how} onDone={() => setEditing(null)} /></Suspense>}
      columns={[
        { id: 'value', title: 'Value', value: (v) => v.value, cell: (v) => <Code>{v.value}</Code> },
        { id: 'means', title: 'Means', value: (v) => v.entry?.[1], cell: (v) => { const [, tone, label] = HOW[v.how]; return <span className="flex flex-wrap items-center gap-2">{v.entry && <Link className="link" {...resourceLink(v.entry[0])}>{v.entry[1]}</Link>}{label && <Badge variant={tone}>{label}</Badge>}</span>; } },
        { id: 'rows', title: 'Rows', align: 'right', value: (v) => v.rows, cell: (v) => (v.rows ? fmtNum(v.rows) : '—') },
        { id: 'actions', title: '', className: 'text-right', cell: (v) => can('review') && <Button title="Say what this value means" size="sm" variant="ghost" className="-my-1.5" aria-label={`Change ${v.value}`} aria-expanded={editing === v.value} onClick={() => setEditing(editing === v.value ? null : v.value)}>{v.how === 'open' ? 'Explain' : 'Change'}</Button> },
      ]} />
  );
}
