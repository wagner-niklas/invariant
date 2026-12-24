// A metric: a name, what it means, and a calculation that is chosen or written as SQL.
import { useQuery } from '@tanstack/react-query';
import { Play } from 'lucide-react';
import { useId, useState } from 'react';
import { useSession } from '@/app/session';
import { ChangeForm } from '@/components/change-form';
import { CodeView } from '@/components/code';
import { CodeEditor } from '@/components/code-editor';
import type { FormProps } from '@/components/create/create';
import { DomainSelect } from '@/components/domain-select';
import { Choice, FormField } from '@/components/form';
import { MetricValue } from '@/components/metric-value';
import { Details } from '@/components/page';
import { Picker } from '@/components/picker';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { Textarea } from '@/components/ui/textarea';
import { useApi } from '@/lib/api';
import { splitList } from '@/lib/format';
import { ident, isNumeric, relationColumns, useRelations, type Relation } from '@/lib/relations';
import type { Concept } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const CALCULATIONS = [
  { value: 'sum', label: 'Sum of', sql: 'SUM', numeric: true }, { value: 'avg', label: 'Average of', sql: 'AVG', numeric: true },
  { value: 'rows', label: 'Number of rows', sql: '', numeric: false }, { value: 'distinct', label: 'Number of different', sql: '', numeric: false },
  { value: 'min', label: 'Smallest', sql: 'MIN', numeric: true }, { value: 'max', label: 'Largest', sql: 'MAX', numeric: true },
];

/** The SQL for what was chosen, or nothing while something is missing. */
function built(r: Relation | undefined, calculation: string, column: string) {
  if (!r) return '';
  if (r.metricView) return column ? `SELECT MEASURE(${ident(column)})\nFROM ${r.sql}` : '';
  if (calculation === 'rows') return `SELECT COUNT(*)\nFROM ${r.sql}`;
  if (!column) return '';
  return `SELECT ${calculation === 'distinct' ? `COUNT(DISTINCT ${ident(column)})` : `${CALCULATIONS.find((c) => c.value === calculation)!.sql}(${ident(column)})`}\nFROM ${r.sql}`;
}

export default function MetricForm({ context, onDone }: FormProps) {
  const { can } = useSession();
  const list = useId();
  const { pages } = useApi<{ pages: Concept[] }>('/api/pages', { live: false });
  const relations = useRelations();
  const fixed = pages.find((p) => p.iri === context.concept);
  const [form, setForm] = useState({ title: context.title ?? '', definition: context.definition ?? '', synonyms: '', name: '', sql: fixed?.metric?.sql ?? '', unit: fixed?.metric?.unit ?? '' });
  const [domain, setDomain] = useState(context.domain ?? '');
  const [mode, setMode] = useState<'choose' | 'sql'>(fixed?.metric ? 'sql' : 'choose');
  const [table, setTable] = useState(context.table ? [context.table] : []);
  const [calculation, setCalculation] = useState('sum');
  const [column, setColumn] = useState(context.measure ?? '');
  const [tried, setTried] = useState('');
  const set = (patch: Partial<typeof form>) => setForm((f) => ({ ...f, ...patch }));

  // A name that already has a page gets its calculation there.
  const page = fixed ?? pages.find((p) => p.title.toLowerCase() === form.title.trim().toLowerCase());
  const relation = relations.find((r) => r.iri === table[0]);
  const numeric = CALCULATIONS.find((c) => c.value === calculation)!.numeric;
  const { data: all, isPending } = useQuery(relationColumns(relation?.iri));
  const columns = (all ?? []).filter((c) => (relation?.metricView ? c.measure : !numeric || isNumeric(c.type)));
  const sql = (mode === 'sql' ? form.sql : built(relation, calculation, columns.some((c) => c.name === column) ? column : '')).trim();
  return (
    <ChangeForm path="/api/metrics" onDone={onDone}
      check={() => (!sql ? 'Choose what to calculate, or write the SQL yourself.' : !fixed && page?.metric ? `"${page.title}" already has a calculation. Edit it on the Metrics page.` : undefined)}
      body={() => ({ concept: page?.iri ?? '', name: form.name.trim(), sql, unit: form.unit.trim(), ...(page ? {} : { title: form.title.trim(), synonyms: splitList(form.synonyms), definition: form.definition.trim(), domain: domain || relation?.domain || 'shared' }) })}>
      {!fixed && <FormField label="Name"><Input required autoFocus list={list} maxLength={200} value={form.title} onChange={(e) => set({ title: e.target.value })} /></FormField>}
      <datalist id={list}>{pages.filter((p) => !p.metric).map((p) => <option key={p.iri} value={p.title} />)}</datalist>
      {page ? <div><p className="font-semibold">{page.title}</p><p className="text-muted-foreground leading-relaxed">{page.definition}</p>{!fixed && <p className="text-muted-foreground mt-1 text-xs">{page.metric ? 'This metric already exists. Choose another name, or edit it on the Metrics page.' : 'This concept already exists. The calculation is added to its page.'}</p>}</div>
        : <FormField label="Meaning"><Textarea required rows={2} placeholder="What it counts, and what it leaves out." value={form.definition} onChange={(e) => set({ definition: e.target.value })} /></FormField>}
      <Tabs value={mode} onValueChange={(v) => { if (v === 'sql' && !form.sql.trim()) set({ sql }); setMode(v as typeof mode); }} className="gap-6"><TabsList><TabsTrigger title="Choose the table and the calculation from lists" value="choose">Choose</TabsTrigger><TabsTrigger title="Write the calculation yourself" value="sql">Write SQL</TabsTrigger></TabsList>
      <TabsContent value="choose" className="flex flex-col gap-6">
        <Picker single label="Calculated from" options={relations.map((r) => ({ id: r.iri, label: r.label, hint: r.hint }))} value={table} onValueChange={(v) => { setTable(v); setColumn(''); }} placeholder="Search tables and views" />
        {relation && <div className="grid gap-5 sm:grid-cols-2">
          {!relation.metricView && <FormField label="Calculation"><Choice title="How the figure is calculated from the rows" className="w-full" value={calculation} onValueChange={setCalculation} options={CALCULATIONS} /></FormField>}
          {(relation.metricView || calculation !== 'rows') && <FormField label={relation.metricView ? 'Measure' : 'Column'} hint={!columns.length && !isPending ? (relation.metricView ? 'No measure is known for this view.' : 'No column of this table fits.') : undefined}>
            <Choice title="What the calculation runs over" className="w-full" value={columns.some((c) => c.name === column) ? column : ''} disabled={!columns.length} placeholder={isPending && relation ? 'Loading the columns…' : 'Choose'} onValueChange={setColumn} options={columns.map((c) => ({ value: c.name, label: c.name }))} /></FormField>}
        </div>}
        {sql && <CodeView code={sql} language="sql" wrap />}
      </TabsContent>
      <TabsContent value="sql"><FormField label="SQL" hint="One calculation from one table or view, with an optional WHERE. For a join, create a view first.">
        <CodeEditor required language="sql" rows={5} placeholder={'SELECT SUM(a_column)\nFROM source.schema.table\nWHERE another_column = \'value\''} value={form.sql} onValueChange={(sql) => set({ sql })} />
      </FormField></TabsContent></Tabs>
      {can('query') && <div className="flex flex-col items-start gap-3">
        <Button title="Runs the calculation once and shows its value. Nothing is saved." type="button" variant="outline" disabled={!sql} onClick={() => setTried(sql)}><Play />Try it</Button>
        {tried && tried === sql && <MetricValue asked compare name={fixed?.metric?.name ?? ''} sql={tried} unit={form.unit.trim()} />}
      </div>}
      <div className="grid gap-5 sm:grid-cols-2">
        <FormField label="Unit (optional)"><Input maxLength={40} value={form.unit} onChange={(e) => set({ unit: e.target.value })} /></FormField>
        {!page && <FormField label="Domain"><DomainSelect value={domain || relation?.domain || 'shared'} onValueChange={setDomain} /></FormField>}
      </div>
      {!page?.metric && <Details label="More options"><FieldGroup>
        {!page && <FormField label="Other names"><Input placeholder="Separated by commas" value={form.synonyms} onChange={(e) => set({ synonyms: e.target.value })} /></FormField>}
        <FormField label="Name in SQL" hint="Used as METRIC(name). Left empty, it is made from the name."><Tip text="Lowercase letters, numbers and underscores, starting with a letter"><Input pattern="[a-z][a-z0-9_]*" maxLength={63} className="font-mono" value={form.name} onChange={(e) => set({ name: e.target.value })} /></Tip></FormField>
      </FieldGroup></Details>}
    </ChangeForm>
  );
}
