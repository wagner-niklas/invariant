// What a column says about the things of its table. These are the
// relationships between entities, in the graph and on their pages.
import { ArrowRight, Pencil } from 'lucide-react';
import { useQuery } from '@tanstack/react-query';
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { SubmitButton, useAction } from '@/components/action';
import { WAITS } from '@/components/change-form';
import { DataTable } from '@/components/data-table';
import { FormField, onSubmit, SidePanel } from '@/components/form';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { put, query } from '@/lib/api';
import { count, fmtNum } from '@/lib/format';
import type { Meaning } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

export function Meanings() {
  const { can } = useSession();
  const { data } = useQuery(query<{ relationships: Meaning[] }>('/api/relationships/meaning'));
  const [editing, setEditing] = useState<Meaning | null>(null);
  const { run, pending } = useAction();
  const may = can('review');
  const save = (m: Meaning, to: { title?: string; on: boolean }, done?: () => void) => run(() => put('/api/relationships/wording', { columns: m.columns.map((c) => c.column), ...to }), { success: WAITS, onDone: done });
  if (!data?.relationships.length) return null;
  const published = data.relationships.reduce((n, m) => n + m.published, 0);
  const thing = (title: string, list: string | null) => (list ? <Link className="link" to="/entities" search={{ list }}>{title}</Link> : title);
  return (
    <>
      <DataTable title="Between entities" description={`${count(published, 'relationship')} published. They come from what columns say about the things in a table. Rename one, or switch off what says nothing.`} rows={data.relationships} rowId={(m) => m.from + m.iri + m.to} pageSize={10} sort={{ id: 'count', desc: true }} searchLabel="Find a relationship" search={(m) => `${m.title} ${m.from_title} ${m.to_title} ${m.columns.map((c) => c.name).join(' ')}`}
        columns={[
          { id: 'on', title: '', className: 'w-12', cell: (m) => <Switch title={m.on ? 'Part of the graph. Switch off if it says nothing.' : 'Left out of the graph. Switch on to use it.'} checked={m.on} disabled={!may || pending} aria-label={`Use ${m.from_title}, ${m.title}`} onCheckedChange={(on) => void save(m, { title: m.title, on })} /> },
          { id: 'title', title: 'Relationship', value: (m) => `${m.from_title} ${m.title}`, cell: (m) => <span className="flex flex-wrap items-center gap-x-1.5">{thing(m.from_title, m.from_list)}<span className="text-muted-foreground flex items-center gap-1">{m.title}<ArrowRight className="size-3.5" aria-label="to" /></span>{thing(m.to_title, m.to)}</span> },
          { id: 'columns', title: 'From', className: 'max-md:hidden whitespace-normal', cell: (m) => <Tip text={m.columns.map((c) => `${c.name}: ${c.because}`).join('\n')}><span className="text-muted-foreground font-mono text-xs wrap-anywhere">{m.columns.slice(0, 2).map((c) => c.name).join(', ')}{m.columns.length > 2 && ` +${m.columns.length - 2}`}</span></Tip> },
          { id: 'count', title: 'Published', align: 'right', value: (m) => m.published, cell: (m) => (m.published ? fmtNum(m.published) : '—') },
          { id: 'edit', title: '', className: 'w-10', cell: (m) => may && <Button size="icon-sm" variant="ghost" className="-my-1.5" aria-label={`Rename ${m.title}`} title="Rename" onClick={() => setEditing(m)}><Pencil /></Button> },
        ]} />
      <SidePanel open={!!editing} onOpenChange={() => setEditing(null)} title={editing ? `${editing.from_title} and ${editing.to_title}` : ''}>
        {editing && <Rename key={editing.iri} m={editing} pending={pending} onSave={(title) => void save(editing, { title, on: editing.on }, () => setEditing(null))} />}
      </SidePanel>
    </>
  );
}

function Rename({ m, pending, onSave }: { m: Meaning; pending: boolean; onSave: (title: string) => void }) {
  const [title, setTitle] = useState(m.title);
  return (
    <form onSubmit={onSubmit(() => onSave(title.trim()))}><FieldGroup>
      <FormField label="What it is called" hint={`Read from ${m.columns.map((c) => c.name).join(', ')}.`}><Input required maxLength={100} value={title} onChange={(e) => setTitle(e.target.value)} /></FormField>
      <SubmitButton title="Saves the new name" pending={pending} disabled={!title.trim() || title.trim() === m.title} className="self-start">Publish</SubmitButton>
    </FieldGroup></form>
  );
}
