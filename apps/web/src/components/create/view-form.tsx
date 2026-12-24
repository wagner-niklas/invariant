// A view: choose a table to start from, change its SQL, look at the result.
import { useSuspenseQuery } from '@tanstack/react-query';
import { Play } from 'lucide-react';
import { useState } from 'react';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { ChangeForm } from '@/components/change-form';
import { CodeEditor } from '@/components/code-editor';
import type { FormProps } from '@/components/create/create';
import { DomainSelect } from '@/components/domain-select';
import { FormField } from '@/components/form';
import { Details, Notice } from '@/components/page';
import { Picker } from '@/components/picker';
import { PreviewTable } from '@/components/result-table';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { post, queryClient, useApi } from '@/lib/api';
import { count, errorText } from '@/lib/format';
import { nameFrom, readSql, relationColumns, useRelations } from '@/lib/relations';
import type { Catalog, QueryResult } from '@/lib/types';

interface Preview { result: QueryResult; based_on: string[]; uses_views: string[] }

export default function ViewForm({ context, onDone }: FormProps) {
  const { view } = context;
  const { can } = useSession();
  const relations = useRelations();
  const { views } = useApi<Catalog>('/api/data');
  const from = relations.find((r) => r.iri === context.table);
  const { data: columns } = useSuspenseQuery(relationColumns(from?.iri));
  const [start, setStart] = useState(from ? [from.iri] : []);
  const [form, setForm] = useState({ title: view?.title ?? '', description: view?.description ?? '', domain: view?.domain ?? context.domain ?? from?.domain ?? 'shared', sql: view?.sql ?? context.sql ?? (from ? readSql(from, columns) : '') });
  const [ownName, setOwnName] = useState(view?.name ?? '');
  const [ready, setReady] = useState(form.sql); // the SQL as it was filled in, to never replace someone's own
  const set = (patch: Partial<typeof form>) => setForm((f) => ({ ...f, ...patch }));
  const [preview, setPreview] = useState<Preview | null>(null);
  const [failed, setFailed] = useState('');
  const name = ownName || nameFrom(form.title);
  const taken = !view && views.some((v) => v.name === name);
  async function choose(value: string[]) {
    const r = relations.find((x) => x.iri === value[0]);
    setStart(value);
    if (!r) return;
    try {
      const sql = readSql(r, await queryClient.fetchQuery(relationColumns(r.iri)));
      setReady(sql);
      // What was typed while the columns were loading stays.
      setForm((f) => (f.sql === form.sql ? { ...f, sql, ...(f.domain === 'shared' ? { domain: r.domain } : {}) } : f));
    } catch (error) {
      setFailed(errorText(error));
    }
  }
  return (
    <ChangeForm path="/api/views" onDone={onDone} body={() => ({ ...form, name, title: form.title.trim(), description: form.description.trim(), concept: view?.concept ?? null })}
      check={() => (!/^[a-z][a-z0-9_]*$/.test(name) ? 'Give the view a name for SQL under More options: lowercase letters, numbers and underscores, starting with a letter.' : taken ? `There is already a view called views.${name}. Choose another name, or edit that view on its page.` : undefined)}>
      <FormField label="Name" hint={name ? <>Queried as <span className="font-mono text-xs">views.{name}</span></> : undefined}><Input required autoFocus={!view} maxLength={200} placeholder="Open orders" value={form.title} onChange={(e) => set({ title: e.target.value })} /></FormField>
      {!view && !context.sql && (!form.sql.trim() || form.sql === ready) && <Picker single label="Start from" options={relations.map((r) => ({ id: r.iri, label: r.label, hint: r.hint }))} value={start} onValueChange={choose} placeholder="Search tables and views, or write the SQL yourself" />}
      <FormField label="SQL"><CodeEditor required language="sql" rows={8} error={failed} placeholder="SELECT ... FROM source.schema.table" value={form.sql} onValueChange={(sql) => { set({ sql }); setFailed(''); }} /></FormField>
      {can('query') && <ActionButton title="Runs the query and shows the first 20 rows. Nothing is saved." className="self-start" icon={<Play />} disabled={!form.sql.trim()} action={() => post<Preview>('/api/views/preview', { sql: form.sql })} onDone={(p) => { setPreview(p); setFailed(''); }} onFail={(m) => { setPreview(null); setFailed(m); }}>Show 20 rows</ActionButton>}
      {preview && <div className="flex min-w-0 flex-col gap-2"><PreviewTable result={preview.result} /><p className="text-muted-foreground text-xs">Reads {count(preview.based_on.length + preview.uses_views.length, 'table or view', 'tables or views')}.</p></div>}
      <FormField label="Domain"><DomainSelect value={form.domain} onValueChange={(domain) => set({ domain })} /></FormField>
      <Details label="More options" defaultOpen={!!view?.description}><FieldGroup>
        <FormField label="Description"><Textarea rows={2} value={form.description} onChange={(e) => set({ description: e.target.value })} /></FormField>
        {!view && <FormField label="Name in SQL" hint="Left empty, it is made from the name."><Input maxLength={63} placeholder={nameFrom(form.title)} className="font-mono" value={ownName} onChange={(e) => setOwnName(e.target.value)} /></FormField>}
      </FieldGroup></Details>
      {view && <Notice>Queries that use this view get the new result as soon as the change is published.</Notice>}
    </ChangeForm>
  );
}
