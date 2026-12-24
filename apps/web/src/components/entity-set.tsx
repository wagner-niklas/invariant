// One list of entries, a dictionary for codes or a kind of entity, with their codes, names and
// links. Where an entry is used is looked up for one entry at a time.
import { BookOpen, Globe, Pencil, RotateCcw, TerminalSquare } from 'lucide-react';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { useDeferredValue, useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { useCreate } from '@/components/create/create';
import { EditPanel, ThingActions, useThing } from '@/components/edit-thing';
import { SubmitButton, useAction } from '@/components/action';
import { DataTable } from '@/components/data-table';
import { FormField, onSubmit, SidePanel } from '@/components/form';
import { FieldGroup } from '@/components/ui/field';
import { SmartLink } from '@/components/links';
import { Code } from '@/components/code';
import { Notice, Page, PageHeader, SearchInput } from '@/components/page';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Item, ItemContent, ItemGroup, ItemTitle } from '@/components/ui/item';
import { post, query, url, useApis } from '@/lib/api';
import { fmtFact, fmtNum, fmtTime } from '@/lib/format';
import { shortIri, resourceLink } from '@/lib/iri';
import type { EntitySet, EntityTypes, Fact, Links, Member } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

/** What a fact is sorted by: a number, a day, or its text. */
const sortable = (fact: Fact | undefined) => (!fact ? null : 'number' in fact ? fact.number : 'date' in fact ? fact.date : fmtFact(fact));

export function EntitySetView({ iri }: { iri: string }) {
  const { base, can } = useSession();
  const create = useCreate();
  const thing = useThing(iri);
  const [editing, setEditing] = useState<string | null>(null);
  const [{ sets }, first, { known }, { types }] = useApis<[{ sets: EntitySet[] }, { members: Member[]; total: number }, Links, EntityTypes]>('/api/entity-sets', url('/api/entity-sets/members', { iri }), url('/api/knowledge/links', { list: iri }), '/api/entity-types');
  const type = types.find((t) => t.list === iri);
  // Of a long list only the first entries are here; the rest is found on the server.
  const [text, setText] = useState('');
  const long = first.total > first.members.length, q = useDeferredValue(text.trim());
  const { data: found = first } = useQuery({ ...query<{ members: Member[]; total: number }>(url('/api/entity-sets/members', { iri, q })), enabled: long && !!q, placeholderData: keepPreviousData });
  const { members, total } = long && q ? found : first;
  const facts = known.facts.slice(0, 4), aged = Map.groupBy(known.facts.filter((f) => f.old > 0), (f) => f.provider);
  // In a list made from names, the code is only the name again.
  const codesOf = (m: Member) => m.codes.filter((c) => c !== m.label);
  const hasCodes = members.some((m) => codesOf(m).length);
  const set = sets.find((s) => s.iri === iri);
  const [using, setUsing] = useState<Member | null>(null);
  const [naming, setNaming] = useState<Member | null>(null);
  const columns = set?.columns.map((c) => c[1]) ?? [];
  const namesOf = (m: Member) => [...new Set(m.labels.map((l) => l[0]).filter((l) => l !== m.label))];
  return (
    <Page>
      <PageHeader back={{ link: { to: '/extraction' }, label: 'Extraction' }} title={set?.title ?? shortIri(iri, base)}
        meta={thing?.description && <span className="max-w-prose">{thing.description}</span>}
        description={type ? <>Entities found in your tables, each with all its records. <Link className="link" to="/entities" search={{ type: type.slug }}>Compare and correct them</Link></> : <Tip text={columns.join('\n')}><span>{columns.length ? `${columns.length} ${columns.length === 1 ? 'column is' : 'columns are'} read with it.` : 'No column is read with it yet.'}</span></Tip>}
        actions={<ThingActions thing={thing}>{known.query && can('query') && <Button title="Opens a query over these entries" asChild variant="outline"><Link to="/query" search={{ lang: 'sql' }} state={{ sql: known.query }}><TerminalSquare />Use facts in SQL</Link></Button>}{can('review') && <Button title="Looks for the same things elsewhere, for example in Wikidata" asChild variant="outline"><Link to="/linking" search={{ list: iri }}><Globe />Find more about them</Link></Button>}{can('review') && <Button title="Writes a concept about these values" variant="outline" onClick={() => create('concept', { values: iri, title: set?.title })}><BookOpen />New concept with these values</Button>}</ThingActions>} />
      {aged.size > 0 && can('review') && [...aged].map(([provider, all]) => <Notice key={provider} tone="warning" title="Some facts may be outdated" action={<Button title="Shows what is different there now, before anything changes" asChild size="sm" variant="outline"><Link to="/linking" search={{ list: iri, provider }} state={{ refresh: [] }}><RotateCcw />Read again</Link></Button>}>{all.map((f) => f.label).slice(0, 4).join(', ')}{all.length > 4 && ` and ${all.length - 4} more`} were read long ago.</Notice>)}
      <DataTable rows={members} rowId={(m) => m.iri} pageSize={50} sort={{ id: 'entry' }} searchLabel="Filter entries" search={long ? undefined : (m) => [m.label, ...m.codes, ...m.labels.map((l) => l[0])].join(' ')}
        toolbar={long && <><SearchInput label="Find an entry" value={text} onValueChange={setText} />{total > members.length && <span className="text-muted-foreground text-xs">The first {fmtNum(members.length)} of {fmtNum(total)}</span>}</>} empty={members.length ? 'No entry matches.' : 'No entries yet.'}
        filters={long ? [] : [{ id: 'used', label: 'Show', options: [{ value: '', label: 'All entries' }, { value: 'used', label: 'Found in the data' }, { value: 'unused', label: 'Not in the data' }], match: (m, v) => (m.mapped.length > 0) === (v === 'used') }]}
        columns={[
          { id: 'entry', title: 'Entry', value: (m) => m.label, cell: (m) => <Link className="link" {...resourceLink(m.iri)}>{m.label}</Link> },
          ...(hasCodes ? [{ id: 'codes', title: 'Codes', value: (m: Member) => codesOf(m)[0], cell: (m: Member) => <span className="flex flex-wrap gap-1">{codesOf(m).length ? codesOf(m).map((c) => <Code key={c}>{c}</Code>) : '—'}</span> }] : []),
          { id: 'names', title: 'Other names', cell: (m) => { const names = namesOf(m); return <Tip text={names.join('\n')}><span>{names.slice(0, 3).join(', ') || '—'}{names.length > 3 && <span className="text-muted-foreground"> +{names.length - 3}</span>}</span></Tip>; } },
          { id: 'links', title: 'Same thing elsewhere', cell: (m) => <span className="flex flex-wrap gap-x-3">{m.links.length ? m.links.map(([target]) => <SmartLink key={target} href={target}>{shortIri(target, base)}</SmartLink>) : '—'}</span> },
          ...facts.map(({ property: p, label, read }) => ({ id: p, title: label, header: <Tip text={`From linked knowledge: ${label}${read ? `, read ${fmtTime(read)}` : ''}`}><span className="max-w-44 truncate first-letter:uppercase">{label}</span></Tip>, className: 'tabular-nums', value: (m: Member) => sortable(known.values[m.iri]?.[p]), cell: (m: Member) => fmtFact(known.values[m.iri]?.[p]) })),
          { id: 'actions', title: '', className: 'text-right whitespace-nowrap', cell: (m) => <><Button title="Shows the columns and values that mean this entry" size="sm" variant="ghost" className="-my-1.5" aria-label={`Where is ${m.label} used`} onClick={() => setUsing(m)}>Where used</Button>{can('review') && <Button title="Adds another way this is written" size="sm" variant="ghost" className="-my-1.5" aria-label={`Add a name for ${m.label}`} onClick={() => setNaming(m)}>Add name</Button>}{can('review') && <Button size="icon-sm" variant="ghost" className="-my-1.5" aria-label={`Edit ${m.label}`} title="Edit" onClick={() => setEditing(m.iri)}><Pencil /></Button>}</> },
        ]} />
      <EditPanel iri={editing} onClose={() => setEditing(null)} />
      <SidePanel open={!!using} onOpenChange={() => setUsing(null)} title={`Where ${using?.label ?? ''} is used`}>
        {using?.mapped.length ? <ItemGroup>{[...Map.groupBy(using.mapped, ([column]) => column)].map(([column, found]) => <Item key={column} role="listitem" variant="outline" size="sm"><ItemContent className="min-w-0"><ItemTitle className="line-clamp-none wrap-anywhere">{column}</ItemTitle><span className="flex flex-wrap gap-1">{found.map(([, value]) => <Code key={value}>{value}</Code>)}</span></ItemContent></Item>)}</ItemGroup> : <p className="text-muted-foreground">No column has a value that means this.</p>}
      </SidePanel>
      <SidePanel open={!!naming} onOpenChange={() => setNaming(null)} title={`Another name for ${naming?.label ?? ''}`}>{naming && <NameForm member={naming} onDone={() => setNaming(null)} />}</SidePanel>
    </Page>
  );
}

export function NameForm({ member, onDone }: { member: { iri: string }; onDone: () => void }) {
  const [alias, setAlias] = useState('');
  const [lang, setLang] = useState('');
  const { run, pending } = useAction();
  return (
    <form onSubmit={onSubmit(() => run(() => post('/api/aliases', { entity: member.iri, alias: alias.trim(), lang: lang.trim() || 'und' }), { success: 'Name proposed. Review shows which columns it changes; answers change only after approval and publish.', onDone }))}><FieldGroup>
      <FormField label="Name as it appears"><Input required maxLength={200} value={alias} onChange={(e) => setAlias(e.target.value)} /></FormField>
      <FormField label="Language" hint="A language tag such as fr. Leave it empty if the name belongs to no language."><Input maxLength={12} className="w-28" value={lang} onChange={(e) => setLang(e.target.value)} /></FormField>
      <SubmitButton title="Sends the name to Review" pending={pending} className="self-start">Propose name</SubmitButton>
    </FieldGroup></form>
  );
}
