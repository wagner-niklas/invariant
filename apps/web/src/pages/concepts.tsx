// Concept pages: one page per term, with typed links to what holds and governs it.
import { linkFor, resourceLink } from '@/lib/iri';
import { getRouteApi, linkOptions, Link, useNavigate } from '@tanstack/react-router';
import { GraphStar, BookOpen, Code2, FileQuestion, MoreHorizontal, Pencil, Plus } from 'lucide-react';
import { useState } from 'react';
import { domainNames, Places, usePlaces } from '@/components/places';
import { SectionPage } from '@/components/section-page';
import { useSession } from '@/app/session';
import { ChangeForm, DeleteButton, useChange } from '@/components/change-form';
import { OpenForm, useCreate, type CreateKind } from '@/components/create/create';
import { DomainSelect } from '@/components/domain-select';
import { Choice, FormField } from '@/components/form';
import { IriLink, LinkPanel } from '@/components/links';
import { MetricCard } from '@/components/metric-value';
import { Markdown } from '@/components/markdown';
import { DataTable } from '@/components/data-table';
import { EmptyState, Notice, Page, PageHeader, Panel } from '@/components/page';
import { Picker } from '@/components/picker';
import { PAGE_STATUSES, RuleState, StatusTag } from '@/components/tags';
import { Button } from '@/components/ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';
import { Input } from '@/components/ui/input';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { Textarea } from '@/components/ui/textarea';
import { FieldGroup } from '@/components/ui/field';
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemTitle } from '@/components/ui/item';
import { Separator } from '@/components/ui/separator';
import { ApiError, get, queryClient, url, useApi, useApis } from '@/lib/api';
import { PageSkeleton } from '@/components/loading';
import { useColumnOptions } from '@/lib/columns';
import { fmtNum, splitList } from '@/lib/format';
import { ident, useRelations, type Relation } from '@/lib/relations';
import type { Catalog, Concept, EntitySet, PageStatus, Rule } from '@/lib/types';
import { useQuery } from '@tanstack/react-query';

const one = (iri: string) => url('/api/pages/get', { iri });
const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

const route = getRouteApi('/concepts');

export default function ConceptsRoute() {
  const search = route.useSearch();
  const { can } = useSession();
  const iri = search.iri;
  if (iri && search.edit !== undefined) return can('review') ? <Editor key={iri} iri={iri} /> : <Page><Notice tone="error">Editing needs the review scope.</Notice></Page>;
  if (iri) return <Detail key={iri} iri={iri} />;
    return <>{search.new !== undefined && <OpenForm kind="concept" to="/concepts" context={{ title: search.title, held_in: search.held_in ?? [], values: search.values, source: search.source }} />}<List /></>;
}

function List() {
  const { base, can } = useSession();
  const create = useCreate();
  const { pages } = useApi<{ pages: Concept[] }>('/api/pages');
  const { places } = usePlaces();
  const domainsOf = (p: Concept) => (places.has(p.iri) ? domainNames(places.get(p.iri)) : [p.domain]);
  const domains = [...new Set(pages.flatMap(domainsOf))].sort();
  const add = can('review') && <Button title="Write down what a word means" onClick={() => create('concept')}><Plus />New concept</Button>;
  return (
    <SectionPage tab="/concepts" description="One page per term: what it means, which columns hold it, which values it takes and which rules apply."
      actions={pages.length > 0 && add}>
      {!pages.length ? <Panel><EmptyState icon={BookOpen} title="No concept pages yet" action={add}>A name and one sentence are enough to start. You can also open a source and press Process selected to get proposals.</EmptyState></Panel> : (
        <DataTable rows={pages} rowId={(p) => p.iri} sort={{ id: 'title' }} searchLabel="Filter concepts" search={(p) => [p.title, p.definition, ...p.synonyms].join(' ')} empty="No concept matches."
          filters={[{ id: 'status', label: 'Status', options: [{ value: '', label: 'Any status' }, ...PAGE_STATUSES.map((s) => ({ value: s, label: capital(s) }))], match: (p, v) => p.status === v },
            ...(domains.length > 1 ? [{ id: 'domains', label: 'Domain', options: [{ value: '', label: 'All domains' }, ...domains.map((d) => ({ value: d, label: d }))], match: (p: Concept, v: string) => domainsOf(p).includes(v) }] : [])]}
          columns={[
            { id: 'title', title: 'Concept', className: 'min-w-64', value: (p) => p.title, cell: (p) => <><Link {...linkFor(p.iri, base)} className="link">{p.title}</Link><p className="text-muted-foreground line-clamp-2 max-w-prose">{p.definition}</p></> },
            { id: 'status', title: 'Status', value: (p) => p.status, cell: (p) => <StatusTag status={p.status} /> },
            { id: 'domain', title: 'Domains', value: (p) => domainsOf(p).join(', '), cell: (p) => domainsOf(p).join(', ') },
            { id: 'held', title: 'Held in', className: 'wrap-anywhere', value: (p) => p.held_in.length, cell: (p) => <>{p.held_in.slice(0, 3).map((x) => x.label).join(', ') || '—'}{p.held_in.length > 3 && ` +${p.held_in.length - 3}`}</> },
            { id: 'values', title: 'Values', value: (p) => (p.values ? p.value_count : null), cell: (p) => (p.values ? <>{p.values.label} <span className="text-muted-foreground tabular-nums">({fmtNum(p.value_count)})</span></> : '—') },
          ]} />
      )}
    </SectionPage>
  );
}

/** A query that reads what a concept is about: its calculation, or the column or table that holds it. */
function sqlFor(p: Concept, relations: Relation[]): string | null {
  const at = (iri: string) => relations.find((r) => iri === r.iri || iri.startsWith(`${r.iri}/`));
  const base = p.metric && at(p.metric.base.iri);
  if (p.metric && base) return `SELECT METRIC(${p.metric.name})\nFROM ${base.sql}`;
  for (const { iri } of p.held_in) {
    const r = at(iri);
    if (!r || r.metricView) continue;
    const column = iri === r.iri ? null : ident(decodeURIComponent(iri.slice(r.iri.length + 1)));
    return column ? `SELECT ${column}, COUNT(*) AS rows\nFROM ${r.sql}\nGROUP BY ${column}\nORDER BY rows DESC\nLIMIT 100` : `SELECT *\nFROM ${r.sql}\nLIMIT 100`;
  }
  return null;
}

function Detail({ iri }: { iri: string }) {
  const { can } = useSession();
  const { rules } = useApi<{ rules: Rule[] }>('/api/rules');
  const relations = useRelations();
  // A page that is not published yet is a normal answer here, not a broken screen.
  const { data: p, error } = useQuery({ queryKey: [one(iri)], queryFn: () => get<Concept>(one(iri)), meta: { live: true } });
  const change = useChange();
  const create = useCreate();
  if (error && !(error instanceof ApiError && error.status === 404)) return <Page><Notice tone="error">{error.message}</Notice></Page>;
  if (error) return <Page><EmptyState icon={FileQuestion} title="This page is not published" action={<div className="flex gap-2"><Button title="Opens what waits for a decision" asChild variant="outline"><Link to="/review">Go to review</Link></Button><Button title="Everything that is stored about it" asChild variant="ghost"><Link {...resourceLink(iri)}>View statements</Link></Button></div>}>It may be waiting for review.</EmptyState></Page>;
  if (!p) return <PageSkeleton path="/concepts" search={`?iri=${iri}`} />;
  const mark = (status: PageStatus) => change('/api/pages/status', { iri, status, expected: p.version });
  const add = (kind: CreateKind, context: Parameters<typeof create>[1], label: React.ReactNode) => <Button title={`${label} for this concept`} size="sm" variant="outline" className="self-start" onClick={() => create(kind, context)}>{label}</Button>;
  const held = new Set([p.iri, ...p.held_in.map((x) => x.iri), ...(p.values ? [p.values.iri] : [])]);
  const applying = rules.filter((r) => r.applies_to.some((t) => held.has(t.iri)));
  const review = can('review'), sql = can('query') ? sqlFor(p, relations) : null;
  return (
    <Page>
      <PageHeader back={{ link: { to: '/concepts' }, label: 'Concepts' }} title={p.title}
        meta={<><StatusTag status={p.status} /><Places iri={p.iri} name={p.title} />{p.owner && <span>Owned by {p.owner}</span>}{p.synonyms.length > 0 && <span>Also called {p.synonyms.join(', ')}</span>}</>}
        actions={<>
          <Button title="Shows what surrounds it in the graph" asChild variant="outline"><Link to="/graph" search={{ focus: iri }}><GraphStar />Explore graph</Link></Button>
          {sql && <Button title="Opens a query about it" asChild><Link to="/query" search={{ lang: 'sql' }} state={{ sql }}><Code2 />Query data</Link></Button>}
          {review && <><Button title="Change the text, the links or the status" asChild variant="outline"><Link to="/concepts" search={{ edit: '1', iri }}><Pencil />Edit</Link></Button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild><Button title="More actions" variant="outline" size="icon" aria-label="More actions"><MoreHorizontal /></Button></DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              {p.status !== 'certified' && <DropdownMenuItem title="Says that it was checked and is the meaning to use" onSelect={() => mark('certified')}>Certify</DropdownMenuItem>}
              {p.status !== 'deprecated' && <DropdownMenuItem title="Says that it is no longer to be used" onSelect={() => mark('deprecated')}>Deprecate</DropdownMenuItem>}
              <DropdownMenuItem title="Everything that is stored about it" asChild><Link {...resourceLink(iri)}>All statements and IRI</Link></DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
          <DeleteButton path="/api/edit/delete" body={{ iri, expected: p.version }} name={p.title}
            effect={`The page and all links to it are deleted.${p.metric ? ` Its calculation goes too, so queries that use METRIC(${p.metric.name}) stop working.` : ''} Columns and values stay.`} /></>}
        </>} />
      <div className="grid items-start gap-6 lg:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
        <div className="flex min-w-0 flex-col gap-6">
          <Panel title="Definition"><p className="max-w-prose text-base leading-relaxed">{p.definition}</p>{p.markdown && <><Separator /><Markdown>{p.markdown}</Markdown></>}</Panel>
          {(p.metric || review) && <Panel title="Calculation" actions={review && add('metric', { concept: p.iri }, p.metric ? <><Pencil />Edit</> : <><Plus />Add calculation</>)}>
            {p.metric ? <MetricCard metric={p.metric} /> : <p className="text-muted-foreground">No calculation. Add one if this term is a measure.</p>}
          </Panel>}
          <Panel title="Rules" actions={review && add('rule', { applies_to: p.iri }, <><Plus />Add rule</>)}>
            {applying.length ? <ItemGroup>{applying.map((r) => <Item key={r.iri} role="listitem" size="xs" className="p-0"><ItemContent><ItemTitle className="line-clamp-none"><Link to="/rules" className="link">{r.title}</Link></ItemTitle><ItemDescription className="line-clamp-none max-w-prose">{r.definition}</ItemDescription></ItemContent><ItemActions><RuleState rule={r} /></ItemActions></Item>)}</ItemGroup> : <p className="text-muted-foreground">No rule applies to this concept.</p>}
          </Panel>
          {p.evidence.length > 0 && <Panel title="Quoted evidence">{p.evidence.map((e, i) => (
            <figure key={i} className="flex flex-col gap-1"><blockquote className="border-l-2 pl-6 leading-relaxed italic">{e.quote}</blockquote><figcaption className="text-muted-foreground text-xs"><IriLink iri={e.source} /> · {e.freshness === 'changed' ? 'source changed since' : e.freshness === 'current' ? 'source unchanged' : 'freshness unknown'}</figcaption></figure>
          ))}</Panel>}
        </div>
        <aside className="flex min-w-0 flex-col gap-6">
          <LinkPanel title="Held in" items={p.held_in} empty="No column or table yet." />
          <LinkPanel title="Value dictionary" items={p.values ? [{ ...p.values, note: `${fmtNum(p.value_count)} entries` }] : []} empty="No value dictionary." />
          <LinkPanel title="Broader" items={p.broader} />
          <LinkPanel title="Narrower" items={p.narrower} />
          <LinkPanel title="Related concepts" items={p.related} />
          <LinkPanel title="Formal definitions" items={p.formalized_by ?? []} footer={review && add('resource', { concept: p.iri }, <><Plus />Add formal definition</>)} />
          <LinkPanel title="Sources" items={p.sources} />
          <LinkPanel title="Related assets" items={p.assets} />
        </aside>
      </div>
    </Page>
  );
}

function Editor({ iri }: { iri: string }) {
  const current = useApi<Concept>(one(iri), { live: false });
  const navigate = useNavigate();
  const back = linkOptions({ to: '/concepts', search: { iri } });
  const [data, sets, pages] = useApis<[Catalog, { sets: EntitySet[] }, { pages: Concept[] }]>('/api/data', '/api/entity-sets', '/api/pages');
  const iris = (list: { iri: string }[]) => list.map((x) => x.iri);
  const [form, setForm] = useState({
    title: current.title, synonyms: current.synonyms.join(', '), definition: current.definition, domain: current.domain || 'shared', owner: current.owner, status: current.status, markdown: current.markdown,
    held_in: iris(current.held_in), values: current.values ? [current.values.iri] : [], broader: iris(current.broader), related: iris(current.related), sources: iris(current.sources), assets: iris(current.assets),
  });
  type Form = typeof form;
  const set = <K extends keyof Form>(key: K) => (value: Form[K]) => setForm((f) => ({ ...f, [key]: value }));

  const assets = data.assets.filter((a) => a.kind !== 'table' || a.selected).map((a) => ({ id: a.id, label: a.name, hint: a.kind as string }));
  const documents = assets.filter((a) => a.hint === 'document');
  const { columns, onSearch, searching } = useColumnOptions(form.held_in);
  const held = [...columns, ...assets.filter((a) => a.hint !== 'document')];
  const others = pages.pages.filter((p) => p.iri !== iri).map((p) => ({ id: p.iri, label: p.title, hint: p.domain }));

  return (
    <Page>
      <PageHeader back={{ link: back, label: current.title }} title={`Edit ${current.title}`} />
      <ChangeForm path="/api/pages" onDone={() => { void queryClient.invalidateQueries({ queryKey: [one(iri)] }); void navigate(back); }} extra={<Button title="Leaves without saving" asChild variant="ghost"><Link {...back}>Cancel</Link></Button>}
        body={() => ({ ...form, id: iri, expected: current.version, title: form.title.trim(), synonyms: splitList(form.synonyms), definition: form.definition.trim(), owner: form.owner.trim(), values: form.values[0] ?? null })}>
        <div className="grid items-start gap-6 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
        <div className="flex min-w-0 flex-col gap-6">
          <Panel><FieldGroup>
            <FormField label="Title"><Input required maxLength={200} value={form.title} onChange={(e) => set('title')(e.target.value)} /></FormField>
            <FormField label="Definition" hint="One or two sentences a new colleague would understand."><Textarea required rows={3} value={form.definition} onChange={(e) => set('definition')(e.target.value)} /></FormField>
            <FormField label="Synonyms"><Input placeholder="Separated by commas" value={form.synonyms} onChange={(e) => set('synonyms')(e.target.value)} /></FormField>
            <div className="grid gap-5 sm:grid-cols-3">
              <FormField label="Domain"><DomainSelect value={form.domain} onValueChange={set('domain')} /></FormField>
              <FormField label="Owner"><Input value={form.owner} onChange={(e) => set('owner')(e.target.value)} /></FormField>
              <FormField label="Status"><Choice title="How far it can be relied on" className="w-full" value={form.status} onValueChange={(v) => set('status')(v as PageStatus)} options={PAGE_STATUSES.map((s) => ({ value: s, label: capital(s) }))} /></FormField>
            </div>
          </FieldGroup></Panel>
          <Panel>
            <Tabs defaultValue="write">
              <div className="flex items-center justify-between"><h2 className="font-semibold">Notes</h2><TabsList><TabsTrigger title="Write the text in Markdown" value="write">Write</TabsTrigger><TabsTrigger title="See the text as it will look" value="preview">Preview</TabsTrigger></TabsList></div>
              <TabsContent value="write"><Textarea aria-label="Notes in Markdown" rows={14} placeholder="Write in Markdown" value={form.markdown} onChange={(e) => set('markdown')(e.target.value)} /></TabsContent>
              <TabsContent value="preview" className="min-h-72">{form.markdown.trim() ? <Markdown>{form.markdown}</Markdown> : <p className="text-muted-foreground">Nothing to preview.</p>}</TabsContent>
            </Tabs>
          </Panel>
        </div>
        <div className="flex min-w-0 flex-col gap-6">
          <Panel title="Links"><FieldGroup>
            <Picker label="Held in" options={held} value={form.held_in} onValueChange={set('held_in')} onSearch={onSearch} searching={searching} placeholder="Search columns, tables and views" />
            <Picker label="Value dictionary" single options={sets.sets.map((s) => ({ id: s.iri, label: s.title, hint: `${fmtNum(s.values)} entries` }))} value={form.values} onValueChange={set('values')} placeholder="Search value dictionaries" />
            <Picker label="Broader concepts" options={others} value={form.broader} onValueChange={set('broader')} />
            <Picker label="Related concepts" options={others} value={form.related} onValueChange={set('related')} />
            <Picker label="Sources" allowUrl options={documents} value={form.sources} onValueChange={set('sources')} placeholder="Search documents or paste a link" />
            <Picker label="Related assets" options={assets} value={form.assets} onValueChange={set('assets')} />
          </FieldGroup></Panel>
        </div>
        </div>
      </ChangeForm>
    </Page>
  );
}

