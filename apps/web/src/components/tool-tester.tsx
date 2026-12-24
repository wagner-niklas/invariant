// Calls the tools of the MCP server from here, at the address and with the answers an assistant
// gets. The form of a tool comes from what the server says about it, so a new tool needs no change.
import { useMutation, useQuery } from '@tanstack/react-query';
import { ArrowRight, Play, RotateCcw } from 'lucide-react';
import { useRef, useState } from 'react';
import { SubmitButton } from '@/components/action';
import { CodeEditor } from '@/components/code-editor';
import { CodeView } from '@/components/code';
import { CheckLabel, Choice, FormField, onSubmit } from '@/components/form';
import { FormFields, Loading } from '@/components/loading';
import { Notice, Panel } from '@/components/page';
import { Picker } from '@/components/picker';
import { PAID } from '@/components/source-form';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { Textarea } from '@/components/ui/textarea';
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group';
import { Entity } from '@/components/way-picker';
import { post, query, url } from '@/lib/api';
import { errorText, fmtNum } from '@/lib/format';
import type { Asset, Catalog, EntityEntry, EntityList } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

interface Property { type?: string | string[]; description?: string; enum?: (string | null)[]; default?: unknown; minimum?: number; maximum?: number }
interface Tool { name: string; title?: string; description?: string; inputSchema: { properties?: Record<string, Property>; required?: string[] } }
/** What is written in the form, as text; only a checkbox is not. */
type Values = Record<string, string | boolean>;
interface Reply { content: { text?: string }[]; structuredContent?: unknown; isError?: boolean }
interface Next { tool: string; label: string; values: Values }

/** The most text that is shown. An export can have many megabytes. */
const SHOWN = 200_000;

const envelope = (method: string, params?: unknown) => ({ jsonrpc: '2.0', id: 1, method, params });
async function rpc<T>(method: string, params?: unknown): Promise<T> {
  const { result, error } = await post<{ result?: T; error?: { message: string } }>('/mcp', envelope(method, params));
  if (error) throw new Error(error.message);
  return result as T;
}

const typeOf = (p: Property) => (Array.isArray(p.type) ? p.type.find((t) => t !== 'null') : p.type) ?? 'string';
const words = (name: string) => (name === 'id' ? 'ID' : name.charAt(0).toUpperCase() + name.slice(1).replace(/_/g, ' '));
const lines = (text: string) => text.split('\n').map((x) => x.trim()).filter(Boolean);

/** The arguments of a call. What is empty is left out, so that the server uses its default. */
function argumentsOf(tool: Tool, values: Values) {
  const out: Record<string, unknown> = {};
  for (const [name, p] of Object.entries(tool.inputSchema.properties ?? {})) {
    const value = values[name];
    if (value === undefined || value === '' || value === false) continue;
    const type = typeOf(p);
    if (typeof value === 'boolean') out[name] = value;
    else if (type === 'integer' || type === 'number') out[name] = Number(value);
    else if (type === 'array') out[name] = lines(value);
    else if (type === 'object') {
      try { out[name] = JSON.parse(value); } catch { throw new Error(`${words(name)} is not valid JSON.`); }
    } else out[name] = value;
  }
  return out;
}

/** An entity and a table that are published here. */
interface About { entity?: { iri: string; name: string } | null; table?: Asset | null }

const quoted = (name: string) => `"${name.replace(/"/g, '""')}"`;
const firstRows = (table: string) => `SELECT *\nFROM ${table}\nLIMIT 10`;

/** What each tool can be asked about them. Without either, the forms start empty. */
function examplesOf({ entity, table }: About): Record<string, Values> {
  const at = table?.table_ref, iri = entity?.iri ?? table?.id ?? '', name = entity?.name ?? table?.name ?? '';
  return {
    search: { queries: name },
    describe: { id: iri },
    resolve: { value: entity?.name ?? '' },
    query: { language: 'sql', query: at ? firstRows([at.source, at.schema, at.table].filter((x) => x != null).map(quoted).join('.')) : 'SELECT 1 AS n' },
    export: { subjects: iri },
  };
}

/** What an assistant would do next with an answer: look something up, or run a query it was given. */
function nextSteps(answer: unknown, tools: Tool[], asked: unknown): Next[] {
  const found = new Map<string, Next>(), has = (name: string) => tools.some((t) => t.name === name);
  const add = (next: Next) => { const key = JSON.stringify(next.values); if (has(next.tool) && !found.has(key)) found.set(key, next); };
  const walk = (x: unknown, depth: number) => {
    if (!x || typeof x !== 'object' || depth > 4 || found.size >= 5) return;
    if (Array.isArray(x)) { x.slice(0, 20).forEach((y) => walk(y, depth + 1)); return; }
    const o = x as Record<string, unknown>, label = o.title ?? o.label ?? o.name, id = o.id ?? o.iri;
    if (typeof o.query === 'string' && typeof o.language === 'string') add({ tool: 'query', label: typeof label === 'string' ? label : 'Run the query', values: { language: o.language, query: o.query } });
    else if (typeof id === 'string' && typeof label === 'string' && id !== asked && o.type !== 'layer') add({ tool: 'describe', label, values: { id } });
    if (depth === 0 && typeof o.sql_name === 'string') add({ tool: 'query', label: 'First rows', values: { language: 'sql', query: firstRows(o.sql_name) } });
    Object.values(o).forEach((y) => walk(y, depth + 1));
  };
  walk(answer, 0);
  return [...found.values()].slice(0, 5);
}

export function ToolTester() {
  const { data, error } = useQuery({ queryKey: ['mcp', 'tools'], queryFn: () => rpc<{ tools: Tool[] }>('tools/list'), meta: { live: false } });
  // No source is asked for this.
  const entities = useQuery(query<EntityList>(url('/api/entities', { limit: '1' }), { live: false }));
  const catalog = useQuery(query<Catalog>('/api/data'));
  return (
    <Panel title="Try the tools" description="Calls the MCP server as an assistant would, with what you are allowed to see.">
      {error ? <Notice tone="error">{errorText(error)}</Notice> : !data || entities.isPending || catalog.isPending ? <Loading><FormFields fields={3} /></Loading>
        : data.tools.length ? <Tester tools={data.tools} first={entities.data?.entries[0]} tables={tablesOf(catalog.data)} /> : <p className="text-muted-foreground">You have no access to any tool.</p>}
    </Panel>
  );
}

/** Tables that can be read now, those that cost nothing first. */
function tablesOf(catalog?: Catalog) {
  const rank = new Map(catalog?.sources.filter((s) => s.connected).map((s) => [s.config.id, PAID.includes(s.config.kind) ? 1 : 0]));
  const of = (a: Asset) => rank.get(a.table_ref?.source ?? '');
  return (catalog?.assets ?? []).filter((a) => a.kind === 'table' && a.selected && of(a) !== undefined).sort((a, b) => of(a)! - of(b)!);
}

function Tester({ tools, first, tables }: { tools: Tool[]; first?: EntityEntry; tables: Asset[] }) {
  const [chosen, setChosen] = useState<About>({});
  const about: About = { entity: chosen.entity === undefined ? first : chosen.entity, table: chosen.table === undefined ? tables[0] : chosen.table }, examples = examplesOf(about);
  const [name, setName] = useState(tools[0]!.name);
  const [written, setWritten] = useState<Record<string, Values>>({});
  const result = useRef<HTMLDivElement>(null);
  const call = useMutation({
    mutationFn: async ({ tool, values }: { tool: Tool; values: Values }) => {
      const params = { name: tool.name, arguments: argumentsOf(tool, values) }, from = performance.now();
      return { params, reply: await rpc<Reply>('tools/call', params), millis: performance.now() - from };
    },
    onSettled: () => requestAnimationFrame(() => result.current?.scrollIntoView({ block: 'nearest' })),
  });
  const tool = tools.find((t) => t.name === name) ?? tools[0]!;
  const values = written[tool.name] ?? examples[tool.name] ?? {};
  const required = tool.inputSchema.required ?? [];
  const set = (key: string, value: string | boolean) => setWritten({ ...written, [tool.name]: { ...values, [key]: value } });
  function go({ tool: to, values }: Next) {
    setName(to); setWritten({ ...written, [to]: values });
    // A query may read a source that is paid by use, so it waits for a click.
    if (to !== 'query') call.mutate({ tool: tools.find((t) => t.name === to)!, values });
  }
  /** Every tool is about the new choice now. */
  function choose(next: About) { setChosen({ ...chosen, ...next }); setWritten({}); call.reset(); }
  const mine = call.variables?.tool.name === tool.name;
  return (
    <>
      {first || tables.length ? (
        <div className="grid gap-4 sm:grid-cols-2">
          {first && <Entity label="Entity from your data" value={about.entity ? [about.entity.iri] : []} onValueChange={([iri], name) => choose({ entity: iri ? { iri, name } : null })} />}
          {tables.length > 0 && <Picker single label="Table from your data" placeholder="Choose a table" value={about.table ? [about.table.id] : []} onValueChange={([id]) => choose({ table: tables.find((t) => t.id === id) ?? null })} options={tables.map((t) => ({ id: t.id, label: t.name, hint: t.source ?? undefined }))} />}
        </div>
      ) : <p className="text-muted-foreground">Nothing of yours is published yet, so the forms start empty.</p>}
      <ToggleGroup type="single" variant="outline" value={tool.name} aria-label="Tool" className="flex-wrap" onValueChange={(v) => { if (v) setName(v); }}>
        {tools.map((t) => <ToggleGroupItem key={t.name} value={t.name} className="px-3 font-mono" title={t.title ?? t.name}>{t.name}</ToggleGroupItem>)}
      </ToggleGroup>
      {tool.description && <p className="text-muted-foreground max-w-prose text-sm">{tool.description}</p>}
      <form key={tool.name} className="flex flex-col gap-4" onSubmit={onSubmit(() => call.mutate({ tool, values }))}>
        <div className="grid items-start gap-4 sm:grid-cols-2">
          {Object.entries(tool.inputSchema.properties ?? {}).map(([key, p]) => <Argument key={key} name={key} property={p} required={required.includes(key)} value={values[key]} language={values.language === 'sparql' ? 'sparql' : 'language' in values ? 'sql' : undefined} onChange={(v) => set(key, v)} />)}
        </div>
        <div className="flex flex-wrap gap-2">
          <SubmitButton title={`Calls ${tool.name} with these values`} pending={call.isPending} icon={<Play />}>Run</SubmitButton>
          {written[tool.name] && <Button title="Puts the first values back" type="button" variant="ghost" onClick={() => { const { [tool.name]: _, ...rest } = written; setWritten(rest); }}><RotateCcw />Start over</Button>}
        </div>
      </form>
      <div ref={result} className="flex flex-col gap-3 empty:hidden">
        {mine && call.isPending && <Loading><FormFields fields={1} /></Loading>}
        {mine && call.error && <Notice tone="error">{errorText(call.error)}</Notice>}
        {mine && call.data && <Answer {...call.data} tools={tools} onNext={go} />}
      </div>
    </>
  );
}

function Argument({ name, property: p, required, value, language, onChange }: { name: string; property: Property; required: boolean; value: string | boolean | undefined; language?: 'sql' | 'sparql'; onChange: (value: string | boolean) => void }) {
  const type = typeOf(p), text = typeof value === 'string' ? value : '', label = words(name), blank = required ? undefined : 'Optional';
  if (type === 'boolean') return <CheckLabel title={p.description ?? words(name)} checked={value === true} onCheckedChange={onChange} className="self-center">{words(name)}</CheckLabel>;
  if (p.enum) {
    const options = p.enum.filter((x) => x !== null).map((x) => ({ value: x, label: x }));
    return <FormField label={label} hint={p.description}><Choice title={p.description ?? words(name)} className="w-full" value={text} onValueChange={onChange} options={required ? options : [{ value: '', label: 'Any' }, ...options]} /></FormField>;
  }
  if (name === 'query' && language) return <FormField label={label} hint={p.description} className="sm:col-span-2"><CodeEditor value={text} onValueChange={onChange} language={language} required={required} rows={4} /></FormField>;
  if (type === 'array' || type === 'object') return <FormField label={label} hint={[p.description, type === 'array' ? 'One in each line.' : 'As JSON.'].filter(Boolean).join(' ')}><Textarea rows={2} required={required} className="font-mono text-xs md:text-xs" placeholder={blank} value={text} onChange={(e) => onChange(e.target.value)} /></FormField>;
  const number = type === 'integer' || type === 'number';
  return <FormField label={label} hint={p.description}><Input type={number ? 'number' : 'text'} step={type === 'integer' ? 1 : undefined} min={p.minimum} max={p.maximum} required={required} placeholder={p.default === undefined || p.default === '' ? blank : String(p.default)} value={text} onChange={(e) => onChange(e.target.value)} /></FormField>;
}

function Answer({ params, reply, millis, tools, onNext }: { params: { name: string; arguments: Record<string, unknown> }; reply: Reply; millis: number; tools: Tool[]; onNext: (next: Next) => void }) {
  const text = reply.content.map((c) => c.text ?? '').join('\n');
  const shown = reply.structuredContent === undefined ? text : JSON.stringify(reply.structuredContent, null, 2);
  const next = reply.isError ? [] : nextSteps(reply.structuredContent, tools, params.arguments.id);
  return (
    <Tabs defaultValue="answer">
      <div className="flex flex-wrap items-center gap-3">
        <TabsList><TabsTrigger title="What the assistant gets" value="answer">Answer</TabsTrigger><TabsTrigger title="What was sent to the server, to copy" value="request">Request</TabsTrigger></TabsList>
        <Badge variant={reply.isError ? 'destructive' : 'success'} title={reply.isError ? 'The tool answered with an error, which the assistant reads too' : 'The tool answered'}>{reply.isError ? 'Error' : 'Worked'}</Badge>
        <Tip text="How long it took, and how much text the assistant has to read"><span className="text-muted-foreground text-xs tabular-nums">{fmtNum(Math.round(millis))} ms · {fmtNum(text.length)} characters</span></Tip>
      </div>
      <TabsContent value="answer" className="flex flex-col gap-3 pt-2">
        {reply.isError ? <Notice tone="error">{text}</Notice> : <CodeView wrap language="json" aria-label="Answer" code={shown.slice(0, SHOWN)} />}
        {!reply.isError && shown.length > SHOWN && <p className="text-muted-foreground text-xs">Only the beginning is shown.</p>}
        {next.length > 0 && <div className="flex flex-wrap items-center gap-2"><span className="text-muted-foreground text-sm">Go on with</span>{next.map((n) => <Button key={JSON.stringify(n.values)} type="button" size="sm" variant="outline" className="max-w-full" title={n.tool === 'query' ? 'Puts this query into the form. It runs when you click Run.' : `Calls ${n.tool} for this`} onClick={() => onNext(n)}><span className="truncate">{n.label}</span><ArrowRight /></Button>)}</div>}
      </TabsContent>
      <TabsContent value="request" className="pt-2"><CodeView wrap language="json" title="POST /mcp" code={JSON.stringify(envelope('tools/call', params), null, 2)} /></TabsContent>
    </Tabs>
  );
}
