// What is known about the things of one type, and which columns say it. A column that seems to say
// a property too is suggested where the property stands; nothing is assigned without a person.
import { linkFor } from '@/lib/iri';
import { useQuery, keepPreviousData } from '@tanstack/react-query';
import { Check, Pencil, Plus, Search, Trash2, X } from 'lucide-react';
import { useDeferredValue, useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { ActionButton, SubmitButton, useAction } from '@/components/action';
import { useWaits } from '@/components/change-form';
import { confirm } from '@/components/confirm';
import { CheckLabel, Choice, FormField, SidePanel, onSubmit } from '@/components/form';
import { OutsideSearch, SameKind, SameProperty, useAlignment } from '@/components/elsewhere';
import { SmartLink } from '@/components/links';
import { EmptyState, Notice, Panel } from '@/components/page';
import { Picker, type PickerOption } from '@/components/picker';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Field, FieldDescription, FieldGroup, FieldLabel } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { post, url, useApi, query } from '@/lib/api';
import { onlyNamed } from '@/components/entity-types';
import { count, fmtNum } from '@/lib/format';
import type { EntityProperty, EntityType, EntityTypes, ExtractReply, Ignore, OutsideMeaning, PropertyFit, PropertyRole, Proposal, Way } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

export const ROLES: Record<PropertyRole, [label: string, about: string]> = {
  identifier: ['Identifier', 'The same value is the same thing, in every table.'],
  label: ['Name', 'What it is called.'],
  attribute: ['Attribute', 'Something known about it, such as a number or a date.'],
  relationship: ['Relationship', 'It names another thing.'],
};
const TYPES = [['string', 'Text'], ['integer', 'Whole number'], ['decimal', 'Decimal number'], ['boolean', 'Yes or no'], ['date', 'Date'], ['dateTime', 'Date and time'], ['anyURI', 'Address']] as const;
const last = (iri: string | null) => iri?.split(/[#/]/).pop() ?? '';
const typeName = (iri: string | null) => TYPES.find(([id]) => id === last(iri))?.[1] ?? last(iri);

/** What may not matter when two identifiers are compared. Nothing is ignored unless somebody says so. */
const IGNORE: [Ignore, string, string][] = [['leading_zeros', 'Leading zeros', '00123 is 123'], ['case', 'Upper and lower case', 'ab-1 is AB-1'], ['separators', 'Spaces, dots and dashes', 'P 10 is P-10']];

export const PAID = { title: 'Read a source that is paid by use?', description: 'One of these tables is in a source that runs queries on its own warehouse, which may cost money there.', confirmLabel: 'Read it' };

interface Reply { properties: EntityProperty[]; paid: boolean }

export function PropertiesPanel({ type }: { type: EntityType }) {
  const { can } = useSession();
  const path = `/api/entity-types/${encodeURIComponent(type.slug)}/properties` as const;
  const { properties, paid } = useApi<Reply>(path);
  const [editing, setEditing] = useState<EntityProperty | 'new' | null>(null);
  const may = can('review') && can('query');
  const waits = useWaits();
  const elsewhere = useAlignment(type.slug);
  // Suggested from the tables that list them, each with its reason.
  const suggested = properties.filter((p) => p.because), costs = paid || suggested.some((p) => p.columns.some((c) => c.paid));
  const confirmAll = async () => { let last: Proposal | null = null; for (const p of suggested) last = await post<Proposal>(path, { property: body(p, {}), paid: costs }); return last!; };
  return (
    <Panel flush title="Properties" description="What is known about each one, and the columns that say it."
      actions={may && <div className="flex flex-wrap gap-2">{suggested.length > 1 && <ActionButton title="Sends all suggested properties to Review" size="sm" variant="outline" icon={<Check />} action={confirmAll} ask={costs ? PAID : undefined} onDone={(r) => waits(r.id)}>Confirm {fmtNum(suggested.length)} suggested</ActionButton>}
        <Button title="Say yourself what is known about these things" size="sm" variant="outline" onClick={() => setEditing('new')}><Plus />Add property</Button></div>}>
      {!type.entries && properties.some((p) => p.standing !== 'found') && <Notice className="mx-4 mb-3 w-auto">The values follow once the entities themselves are live.</Notice>}
      {elsewhere && type.entries > 0 && <SameKind type={type} a={elsewhere} may={can('review')} />}
      {properties.length ? <ul className="divide-y border-t">{properties.map((p) => <Row key={p.iri} p={p} path={path} paid={paid} may={may} edit={() => setEditing(p)} slug={type.slug} elsewhere={elsewhere?.waiting ? [] : elsewhere?.properties[p.iri] ?? []} />)}</ul>
        : <EmptyState title="Nothing is known yet">{onlyNamed(type) ? 'Add a property, and choose the columns that say it.' : 'Choose a table that lists them, or add a property.'}</EmptyState>}
      <SidePanel open={!!editing} onOpenChange={() => setEditing(null)} title={editing === 'new' ? 'New property' : editing?.title ?? ''} description={`It says something about each ${elsewhere?.one ?? 'of them'}.`}>
        {editing && <PropertyForm key={editing === 'new' ? 'new' : editing.iri} type={type} path={path} paid={paid} p={editing === 'new' ? null : editing} onDone={() => setEditing(null)} />}
      </SidePanel>
    </Panel>
  );
}

/** The identifier that each column belongs to, where a table has several. */
const belongs = (columns: { column: string; ways?: Way[] }[]) => Object.fromEntries(columns.flatMap((c) => { const on = c.ways?.find((w) => w.on); return on ? [[c.column, on.column]] : []; }));
interface Change { columns?: string[]; ignore?: Ignore[]; preferred?: string | null; about?: Record<string, string> }
/** A property as it is sent, with something changed. */
const body = (p: EntityProperty, to: Change) => ({ iri: p.iri, title: p.title, description: p.description, role: p.role, datatype: p.datatype, to: p.to?.list ?? null, external: p.external?.iri ?? null, columns: p.columns.map((c) => c.column), ignore: p.ignore, preferred: p.preferred, ...to, about: { ...belongs(p.columns), ...to.about } });

function Row({ p, path, paid, may, edit, slug, elsewhere }: { p: EntityProperty; path: `/api/entity-types/${string}/properties`; paid: boolean; may: boolean; edit: () => void; slug: string; elsewhere: OutsideMeaning[] }) {
  const { base } = useSession();
  const waits = useWaits();
  const [all, setAll] = useState(false);
  const own = p.columns.map((c) => c.column), costs = paid || p.columns.some((c) => c.paid);
  // Whoever sends this was asked first where it costs money.
  const send = (to: Change, agreed: boolean) => post<Proposal>(path, { property: body(p, to), paid: agreed });
  // The likely ones first; the others only when somebody wants to look for more.
  const likely = p.fits.filter((f) => f.likely), shown = all ? p.fits : likely.slice(0, 4), free = likely.filter((f) => !f.paid && !f.zeros && (!f.ways?.length || f.ways.some((w) => w.on)));
  return (
    <li className="flex flex-col gap-2.5 px-4 py-3.5">
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <p className="flex flex-wrap items-center gap-x-2 gap-y-1"><span className="font-medium">{p.title}</span><Badge title={ROLES[p.role][1]} variant="secondary">{ROLES[p.role][0]}</Badge>
            {p.external && <Badge variant="outline" asChild><Tip text={p.external.iri}><SmartLink href={p.external.page}>{p.external.id} on {p.external.vocabulary}</SmartLink></Tip></Badge>}
            {p.standing === 'waiting' && <Badge variant="warning" asChild><Tip text="Opens it in Review"><Link to="/review" search={{ id: p.proposal ?? undefined }}>{p.leaves ? 'Removal waits in Review' : 'Waiting in Review'}</Link></Tip></Badge>}
            {p.standing === 'found' && <Badge variant="outline" title="The tables say so. Confirm it to publish it as a property.">Found, not confirmed</Badge>}</p>
          <p className="text-muted-foreground text-xs">{[p.description, p.because, p.role === 'attribute' && typeName(p.datatype), p.to && `Leads to ${p.to.title}`, p.ignore.length > 0 && `Compared without ${p.ignore.map((i) => IGNORE.find(([id]) => id === i)![1].toLowerCase()).join(' and ')}`, p.values > 0 && `${count(p.values, 'value')} published`].filter(Boolean).join(' · ')}</p>
        </div>
        {may && !p.leaves && <span className="-my-1 flex gap-1">
          {p.because && <ActionButton title="Rejects it. It is not suggested again." size="sm" variant="ghost" icon={<X />} aria-label={`${p.title} is no property`} action={() => Promise.all(p.columns.map((c) => post(`${path}/decline`, { property: p.iri, column: c.column })))}>No</ActionButton>}
          <Button title={p.standing === 'found' ? 'Look at it and confirm it' : 'Change its name, kind or columns'} size="sm" variant="ghost" onClick={edit}>{p.standing === 'found' ? <><Check />Confirm</> : <><Pencil />Edit</>}</Button></span>}
      </div>
      {p.columns.length ? <ul className="flex flex-wrap gap-1.5">{p.columns.map((c) => <li key={c.column}><Badge variant="secondary" className="font-normal" asChild><Tip text={`${c.source_title}${c.lists ? ', lists them' : ''}`}><Link {...linkFor(c.column, base)}><span className="font-mono">{c.name}</span><span className="text-muted-foreground">{[c.source_title, c.ways?.find((w) => w.on) && `for ${c.ways.find((w) => w.on)!.name}`].filter(Boolean).join(' · ')}</span></Link></Tip></Badge></li>)}</ul>
        : <p className="text-muted-foreground text-xs">No column says it yet.</p>}
      {may && p.standing === 'live' && elsewhere.length > 0 && <SameProperty slug={slug} property={p.iri} found={elsewhere} />}
      {p.compared && <Compared p={p} />}
      {p.differing > 0 && <Differing p={p} decide={may && !p.leaves && p.standing === 'live' ? (preferred) => send({ preferred }, costs) : undefined} ask={costs} />}
      {may && !p.leaves && shown.length > 0 && (
        <div className="bg-muted/50 flex flex-col gap-2 rounded-lg px-3 py-2.5">
          <div className="flex items-center justify-between gap-3"><p className="text-xs font-medium">{all ? 'Columns that could say it' : `${count(likely.length, 'more column')} ${likely.length === 1 ? 'seems' : 'seem'} to say it`}</p>
            {free.length > 1 && <ActionButton title="Adds all of these columns to the property" size="xs" icon={<Check />} action={() => send({ columns: [...own, ...free.map((f) => f.column)], about: belongs(free) }, costs)} ask={costs ? PAID : undefined} onDone={(r) => waits(r.id)}>Assign {fmtNum(free.length)}</ActionButton>}</div>
          <ul className="flex flex-col gap-2">{shown.map((f) => <Fit key={f.column} f={f} path={path} property={p.iri} ask={costs || f.paid} assign={(about) => send({ columns: [...own, f.column], about: about ? { [f.column]: about } : {}, ...(f.zeros ? { ignore: [...p.ignore, 'leading_zeros'] } : {}) }, costs || f.paid)} />)}</ul>
        </div>
      )}
      {may && !p.leaves && p.fits.length > shown.length && <Button title="Shows more columns that might say the same" size="xs" variant="ghost" className="text-muted-foreground self-start" onClick={() => setAll(true)}>{likely.length ? `Show all ${p.fits.length}` : `${count(p.fits.length, 'column')} could say it`}</Button>}
    </li>
  );
}

function Fit({ f, path, property, ask, assign }: { f: PropertyFit; path: `/api/entity-types/${string}/properties`; property: string; ask: boolean; assign: (about: string) => Promise<Proposal> }) {
  const { base } = useSession();
  const waits = useWaits();
  // Its table names several of these things; somebody has to say which one it is about.
  const [about, setAbout] = useState(f.ways?.find((w) => w.on)?.column ?? ''), several = !!f.ways?.length;
  return (
    <li className="flex flex-wrap items-center gap-x-3 gap-y-1">
      <div className="min-w-0 flex-1 basis-60"><Link className="link font-mono text-xs wrap-anywhere" {...linkFor(f.column, base)}>{f.name}</Link> <span className="text-muted-foreground text-xs">{f.source_title}</span><p className="text-muted-foreground text-xs">{f.because}{f.zeros && '. Assigning it means that leading zeros do not matter'}</p>
        {several && <Choice title="Which of the things in its table the column is about" size="sm" className="mt-1" label={`What ${f.name} belongs to`} placeholder="Belongs to" value={about} onValueChange={setAbout} options={f.ways!.map((w) => ({ value: w.column, label: `Belongs to ${w.name}` }))} />}</div>
      <span className="flex gap-1">
        <ActionButton size="xs" icon={<Check />} aria-label={`Assign ${f.name}`} disabled={several && !about} title={several && !about ? 'Choose what it belongs to first' : 'This column says it too. Goes to Review.'} action={() => assign(about)} ask={ask ? PAID : undefined} onDone={(r) => waits(r.id)}>Assign</ActionButton>
        <ActionButton title="This column does not say it. It is not suggested again." size="xs" variant="ghost" icon={<X />} aria-label={`${f.name} does not say it`} action={() => post(`${path}/decline`, { property, column: f.column })}>No</ActionButton>
      </span>
    </li>
  );
}

/** The own values next to those that were accepted from elsewhere. */
function Compared({ p }: { p: EntityProperty }) {
  const c = p.compared!, at = p.external?.vocabulary ?? 'there';
  const said = [c.same > 0 && `${fmtNum(c.same)} the same`, c.different > 0 && `${fmtNum(c.different)} different`, c.only_there > 0 && `${fmtNum(c.only_there)} only known there`].filter(Boolean).join(', ');
  return (
    <div className="text-xs"><p className={c.different ? 'text-warning' : 'text-muted-foreground'}>Compared with {at}: {said}</p>
      {c.examples.length > 0 && <ul className="text-muted-foreground">{c.examples.map(([name, ours, theirs]) => <li key={name}>{name}: {ours} here, {theirs} there</li>)}</ul>}</div>
  );
}

/** Sources that say something different. All of it is kept; a person says which column counts. */
function Differing({ p, decide, ask }: { p: EntityProperty; decide?: (column: string | null) => Promise<Proposal>; ask: boolean }) {
  const waits = useWaits();
  return (
    <div className="flex flex-col gap-2 text-xs">
      <p className={p.preferred ? 'text-muted-foreground' : 'text-warning'}>{count(p.differing, 'thing has', 'things have')} different values in different columns. {p.preferred ? `${p.columns.find((c) => c.column === p.preferred)?.name ?? 'One column'} counts; the others are kept with their source.` : 'None counts until you choose a column.'}</p>
      <ul className="text-muted-foreground flex flex-col gap-0.5">{p.differ.slice(0, 3).map((d) => <li key={d.iri}><span className="text-foreground">{d.name}</span>: {d.said.map((o) => `${o.value} in ${o.name} (${o.source_title})`).join(', ')}</li>)}</ul>
      {decide && <div className="flex flex-wrap gap-1.5">{p.columns.filter((c) => c.column !== p.preferred && p.differ.some((d) => d.said.some((o) => o.column === c.column))).map((c) => <ActionButton title={`Where the columns disagree, ${c.name} counts. The others are kept.`} key={c.column} size="xs" action={() => decide(c.column)} ask={ask ? PAID : undefined} onDone={(r) => waits(r.id)}>Use {c.name}</ActionButton>)}
        {p.preferred && <ActionButton title="No column counts more than the others" size="xs" variant="ghost" action={() => decide(null)} ask={ask ? PAID : undefined} onDone={(r) => waits(r.id)}>Leave it open</ActionButton>}</div>}
    </div>
  );
}

function PropertyForm({ type, path, p, paid, onDone }: { type: EntityType; path: `/api/entity-types/${string}/properties`; p: EntityProperty | null; paid: boolean; onDone: () => void }) {
  const waits = useWaits();
  const { types } = useApi<EntityTypes>('/api/entity-types');
  const { run, pending } = useAction();
  const [error, setError] = useState('');
  const elsewhere = useAlignment(type.slug);
  const [seeking, setSeeking] = useState(false);
  const [title, setTitle] = useState(p?.title ?? '');
  const [description, setDescription] = useState(p?.description ?? '');
  const [role, setRole] = useState<PropertyRole>(p?.role ?? 'attribute');
  const [datatype, setDatatype] = useState(p?.role === 'attribute' ? last(p.datatype) : '');
  const [to, setTo] = useState(p?.to?.list ?? '');
  const [external, setExternal] = useState(p?.external?.id.match(/^P\d+$/) ? p.external.id : p?.external?.iri ?? '');
  const [columns, setColumns] = useState(p?.columns.map((c) => c.column) ?? []);
  const [ignore, setIgnore] = useState<Ignore[]>(p?.ignore ?? []);
  const [preferred, setPreferred] = useState(p?.preferred ?? '');
  const [about, setAbout] = useState<Record<string, string>>(() => belongs(p?.columns ?? []));
  // A table can name several of these things; then a column belongs to one of them.
  const { data: reply } = useQuery({ queryKey: ['column ways', type.slug, columns], queryFn: () => post<{ ways: Record<string, Way[]> }>(`/api/entity-types/${encodeURIComponent(type.slug)}/ways`, { columns }), enabled: columns.length > 0 && role !== 'identifier', placeholderData: keepPreviousData });
  const ways = role === 'identifier' ? [] : columns.flatMap((c) => (reply?.ways[c] ? [{ column: c, ways: reply.ways[c], to: about[c] ?? reply.ways[c].find((w) => w.on)?.column ?? '' }] : []));
  const [text, setText] = useState('');
  const q = useDeferredValue(text.trim());
  const { data, isFetching } = useQuery({ ...query<ExtractReply>(url('/api/extraction', { q, limit: '50' })), placeholderData: keepPreviousData });
  // Whether a chosen column costs money is known once it was seen.
  const [costly, setCostly] = useState(() => new Set([...(p?.fits ?? []), ...(p?.columns ?? [])].filter((f) => f.paid).map((f) => f.column)));
  const [names, setNames] = useState<Map<string, PickerOption>>(() => new Map((p?.columns ?? []).map((c) => [c.column, { id: c.column, label: c.name, hint: c.source_title }])));
  const found: PickerOption[] = [...(p?.fits ?? []).map((f) => ({ id: f.column, label: f.name, hint: `${f.source_title}. ${f.because}` })), ...(data?.columns ?? []).map((c) => ({ id: c.iri, label: `${c.table.split('.').pop()}.${c.column}`, hint: [c.source_title, c.title].filter(Boolean).join(' · ') }))];
  const options = [...new Map([...found.map((o) => [o.id, o] as const), ...names]).values()];
  const choose = (next: string[]) => {
    setNames(new Map([...names, ...options.filter((o) => next.includes(o.id)).map((o) => [o.id, o] as const)]));
    setCostly(new Set([...costly, ...(data?.columns ?? []).filter((c) => c.paid && next.includes(c.iri)).map((c) => c.iri)]));
    setColumns(next);
  };
  const others = types.filter((t) => !t.off && t.slug !== type.slug).map((t) => ({ value: t.list, label: t.title }));
  const send = async () => {
    setError('');
    const asks = columns.length > 0 && (paid || columns.some((c) => costly.has(c)));
    if (asks && !await confirm(PAID)) return;
    await run(() => post<Proposal>(path, { property: { iri: p?.iri ?? null, title: title.trim(), description: description.trim(), role, datatype: role === 'attribute' ? datatype || null : null, to: role === 'relationship' ? to : null, external: external.trim() || null, columns, ignore: role === 'identifier' ? ignore : [], preferred: role === 'attribute' && columns.length > 1 && columns.includes(preferred) ? preferred : null, about: Object.fromEntries(ways.filter((w) => w.to).map((w) => [w.column, w.to])) }, paid: asks }), { onFail: setError, onDone: (r) => { waits(r.id); onDone(); } });
  };
  return (
    <form onSubmit={onSubmit(() => void send())}><FieldGroup>
      <FormField label="Name"><Input required maxLength={80} value={title} onChange={(e) => setTitle(e.target.value)} /></FormField>
      <FormField label="Description"><Textarea rows={2} maxLength={4000} value={description} onChange={(e) => setDescription(e.target.value)} /></FormField>
      <div className="grid gap-4 sm:grid-cols-2">
        <FormField label="Role" hint={ROLES[role][1]}><Choice title="Whether it identifies, describes or connects" value={role} onValueChange={(v) => setRole(v as PropertyRole)} options={(Object.keys(ROLES) as PropertyRole[]).map((r) => ({ value: r, label: ROLES[r][0], disabled: r === 'relationship' && !others.length && !to }))} /></FormField>
        {role === 'attribute' && <FormField label="Values are"><Choice title="What kind of value it is" value={datatype} onValueChange={setDatatype} options={[{ value: '', label: 'As in the first column' }, ...TYPES.map(([value, label]) => ({ value, label })), ...(datatype && !TYPES.some(([t]) => t === datatype) ? [{ value: datatype, label: datatype }] : [])]} /></FormField>}
        {role === 'relationship' && <FormField label="It names"><Choice title="The kind of things it leads to" value={to} onValueChange={setTo} placeholder="Choose the things" options={[...others, ...(to && !others.some((o) => o.value === to) ? [{ value: to, label: p?.to?.title ?? 'This list' }] : [])]} /></FormField>}
      </div>
      <Picker label="Columns" options={options} value={columns} onValueChange={choose} onSearch={setText} searching={isFetching} placeholder="Search a column" />
      {ways.map((w) => { const name = options.find((o) => o.id === w.column)?.label ?? w.column; return (
        <FormField key={w.column} label={`${name} belongs to`} hint="Its table names several of them. Choose the one it says something about."><Choice title="Which of the things in this table the column is about" value={w.to} onValueChange={(v) => setAbout({ ...about, [w.column]: v })} placeholder="Choose an identifier" options={w.ways.map((x) => ({ value: x.column, label: x.name }))} /></FormField>
      ); })}
      {role === 'attribute' && columns.length > 1 && <FormField label="If the columns disagree" hint="Every value is kept with its source. This says which one counts."><Choice title="Which column is right where they disagree" value={columns.includes(preferred) ? preferred : ''} onValueChange={setPreferred} options={[{ value: '', label: 'Leave it open' }, ...columns.map((c) => ({ value: c, label: `${options.find((o) => o.id === c)?.label ?? c} counts` }))]} /></FormField>}
      {role === 'identifier' && <Field><FieldLabel asChild><span>Does not matter when comparing</span></FieldLabel>
        <div className="flex flex-col gap-2">{IGNORE.map(([id, label, example]) => <CheckLabel title="Two values count as the same if only this is different" key={id} checked={ignore.includes(id)} onCheckedChange={(on) => setIgnore(on ? [...ignore, id] : ignore.filter((i) => i !== id))}><span>{label} <span className="text-muted-foreground">{example}</span></span></CheckLabel>)}</div>
        <FieldDescription>Otherwise values are the same only if they are written the same. Your values are never changed.</FieldDescription></Field>}
      <FormField label="Same property elsewhere" hint="Optional. The address of a property of another vocabulary, or its number in Wikidata. Pasting it sends nothing."><Input value={external} spellCheck={false} placeholder="https://…" onChange={(e) => setExternal(e.target.value)} /></FormField>
      {seeking && elsewhere ? <OutsideSearch slug={type.slug} is="property" property={p?.standing === 'live' ? p.iri : undefined} words={title} ask={elsewhere.ask} chosen={external} onChoose={(m) => setExternal(m.iri)} /> : <Button type="button" size="sm" variant="outline" className="self-start" title="Look for it in other vocabularies" disabled={!elsewhere} onClick={() => setSeeking(true)}><Search />Look for it</Button>}
      {error && <Notice tone="error" title="Not saved">{error}</Notice>}
      <div className="flex flex-wrap items-center gap-2">
        <SubmitButton title="Sends the property to Review" pending={pending} disabled={!title.trim() || (role === 'relationship' && !to) || ways.some((w) => !w.to)}>Send to review</SubmitButton>
        {p && p.standing !== 'found' && <ActionButton title="The property goes away. The columns stay as they are." icon={<Trash2 />} action={() => post<{ id: string | null }>(`${path}/remove`, { property: p.iri })} onDone={(r) => { if (r.id) waits(r.id); onDone(); }}
          ask={{ title: `Remove ${p.title}?`, description: 'Its columns and values are no longer part of the graph once somebody approved it. Your tables stay as they are.', confirmLabel: 'Remove', destructive: true }}>Remove</ActionButton>}
      </div>
      {pending && <p role="status" className="text-muted-foreground text-xs">Reading the columns</p>}
    </FieldGroup></form>
  );
}
