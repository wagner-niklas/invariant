// What one column gives: an identifier, an entity, a dictionary or nothing. The same choice stands
// under Extraction and on the page of the table.
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { toast } from 'sonner';
import { useAction } from '@/components/action';
import { confirm } from '@/components/confirm';
import { Choice } from '@/components/form';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Spinner } from '@/components/ui/spinner';
import { post } from '@/lib/api';
import type { ColumnUse, Extract, ExtractAs } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const AS: Record<ExtractAs, string> = { identifier: 'Identifier', entity: 'Entity', dictionary: 'Dictionary', nothing: '—' };

/** The column as the panel with its values wants it. */
export const asUse = (e: Extract) => ({ iri: e.iri, table: e.table, table_iri: e.table_iri, column: e.column, data_type: e.data_type, set: e.of && [e.of.list, e.of.title] } as ColumnUse);

/** Changes what a column gives; `busy` is the one that is being changed. */
export function useExtract() {
  const [busy, setBusy] = useState('');
  const { run } = useAction();
  async function choose(e: Extract, as: ExtractAs) {
    if (e.paid && as !== 'nothing' && !await confirm({ title: `Read ${e.column}?`, description: `${e.source_title} runs a query for its distinct values on its own warehouse, which may cost money there.`, confirmLabel: 'Read it' })) return;
    if (as === 'nothing' && e.now !== 'nothing' && e.state !== 'waiting' && e.of && !await confirm({ title: `Stop extracting ${e.column}?`, description: `Once approved, what this column gives to ${e.of.title} is removed, and queries read its values as they are. You can switch it on again.`, confirmLabel: 'Send to review' })) return;
    setBusy(e.iri);
    await run(() => post<{ running?: boolean; applied?: boolean }>('/api/extraction', { columns: [e.iri], as, paid: e.paid }), { onDone: (r) => (r.running ? toast.info('Reading has started') : r.applied === false ? toast.info('Waiting in Review.') : toast.success('Taken back')) });
    setBusy('');
  }
  return { busy, choose };
}

export function ExtractChoice({ e, busy, disabled, onChoose, bare }: { e: Extract; busy: boolean; disabled: boolean; onChoose: (as: ExtractAs) => void; /** Without the name of the list. */ bare?: boolean }) {
  const suggested = e.state === 'suggested';
  const options = [...new Set<ExtractAs>([...e.options, e.now, 'nothing'])];
  const of = !bare && e.of && (e.now !== 'nothing' || suggested) && <span className={suggested ? 'text-muted-foreground' : undefined}>{e.of.new || suggested ? e.of.title : <Link className="link" to="/entities" search={{ list: e.of.list }}>{e.of.title}</Link>}</span>;
  return (
    <div className="flex flex-wrap items-center gap-2">
        {options.length > 1 && e.state !== 'waiting' ? <Choice title={`What the values of ${e.column} become when they are read`} size="sm" className="w-32" label={`Extract ${e.column} as`} disabled={disabled} value={e.now} onValueChange={(v) => onChoose(v as ExtractAs)} options={options.map((v) => ({ value: v, label: AS[v] }))} /> : <span className="text-muted-foreground w-32 pl-3">{e.now === 'nothing' ? '—' : AS[e.now]}</span>}
        {busy && <Spinner className="text-muted-foreground" />}
        {suggested && !busy && <Button size="xs" variant="secondary" disabled={disabled} title={`Extract it as ${AS[e.suggested]}${e.of ? ` of ${e.of.title}` : ''}`} onClick={() => onChoose(e.suggested)}>{AS[e.suggested]}?</Button>}
        {e.state === 'waiting' && <><Badge variant="warning" asChild><Tip text="Nothing changes before it is published. Opens Review."><Link to="/review">Waiting for review</Link></Tip></Badge><Button title="Withdraws the change that waits in Review" size="xs" variant="ghost" disabled={disabled} onClick={() => onChoose(e.now)}>Take back</Button></>}
        {of}
      </div>
  );
}
