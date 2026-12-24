// Domains and their subdomains, and what belongs to each: tables, concepts, rules,
// views, documents and classes. Something can be in several domains. Changes wait in
// Review.
import { getRouteApi, linkOptions, Link } from '@tanstack/react-router';
import { cn } from 'cn';
import { Download, FolderTree, ListChecks, Pencil, Plus, Trash2 } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useSession } from '@/app/session';
import { ActionButton, SubmitButton, useAction } from '@/components/action';
import { WAITS } from '@/components/change-form';
import { NewMenu, useCreate } from '@/components/create/create';
import { domainTree, type DomainsReply } from '@/components/domain-select';
import { CheckLabel, Choice, onSubmit, SidePanel } from '@/components/form';
import { FieldGroup, FieldSet } from '@/components/ui/field';
import { IriLink, LinkPanel } from '@/components/links';
import { useMore } from '@/components/more';
import { EmptyState, Panel, SearchInput } from '@/components/page';
import { PLACED, placedIn } from '@/components/places';
import { SectionPage } from '@/components/section-page';
import { Button } from '@/components/ui/button';
import { DataTable } from '@/components/data-table';
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from '@/components/ui/breadcrumb';
import { del, post, useApi } from '@/lib/api';
import { count, fmtNum } from '@/lib/format';
import { resourceLink } from '@/lib/iri';
import type { Domain, DomainMember, DomainTable } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const at = (slug: string) => linkOptions({ to: '/domains', search: { d: slug } });

const route = getRouteApi('/domains');

export default function Domains() {
  const { can } = useSession();
  const create = useCreate();
  const { domains, tables, waiting } = useApi<DomainsReply>('/api/domains');
  const open = route.useSearch().d;
  const [adding, setAdding] = useState(false);
  const tree = domainTree(domains);
  const shared = domains.find((d) => d.slug === 'shared');
  const d = domains.find((x) => x.slug === open) ?? tree[0] ?? shared;
  return (
    <SectionPage tab="/domains" description="Your own areas. A table or concept can be in several of them, but it is stored once, and one domain looks after it."
      actions={can('review') && <Button title="An area of your organisation that looks after definitions" onClick={() => create('domain')}><Plus />New domain</Button>}>
      {!d ? <Panel><EmptyState icon={FolderTree} title="No domains yet">{waiting.length ? <><Link className="link" to="/review">{waiting.map((x) => x.title).join(', ')}</Link> {waiting.length === 1 ? 'waits' : 'wait'} for review.</> : 'Create one to group your tables, concepts and rules.'}</EmptyState></Panel> : (
        <div className="grid items-start gap-6 md:grid-cols-[13rem_minmax(0,1fr)]">
          <nav aria-label="Domains" className="flex flex-col gap-0.5 md:sticky md:top-18">
            {[...tree, ...(shared ? [{ ...shared, depth: 0 }] : [])].map((x) => (
              <Button title={`Opens ${x.title}`} key={x.slug} asChild variant={x.slug === d.slug ? 'secondary' : 'ghost'} className={cn('min-w-0 justify-between', x.depth > 0 && 'ml-4')}>
                <Link {...at(x.slug)} aria-current={x.slug === d.slug ? 'page' : undefined}><span className="truncate">{x.title}</span><Tip text="Items"><span className="text-muted-foreground text-xs tabular-nums">{fmtNum(placedIn(x).length)}</span></Tip></Link>
              </Button>
            ))}
            {waiting.map((x) => <Button title="Waits in Review. Opens it there." key={x.slug} asChild variant="ghost" className="text-muted-foreground min-w-0 justify-between"><Link to="/review" search={{ id: x.proposal }}><span className="truncate">{x.title}</span><span className="text-xs">In review</span></Link></Button>)}
          </nav>
          <Detail key={d.slug} d={d} domains={domains} onAdd={() => setAdding(true)} />
        </div>
      )}
      {d && <SidePanel open={adding} onOpenChange={setAdding} title={`Items of ${d.title}`} description="Tick what belongs here. It also stays in the domains it is in now. A metric goes with its concept, and a value dictionary shows wherever a table uses it."><ItemPicker d={d} domains={domains} tables={tables} onDone={() => setAdding(false)} /></SidePanel>}
    </SectionPage>
  );
}

function Detail({ d, domains, onAdd }: { d: Domain; domains: Domain[]; onAdd: () => void }) {
  const { can } = useSession();
  const create = useCreate();
  const parent = domains.find((x) => x.slug === d.parent);
  const children = domains.filter((c) => c.parent === d.slug);
  const fixed = d.slug === 'shared';
  const edit = !fixed && can('review');
  const nameOf = (slug?: string | null) => (slug ? domains.find((x) => x.slug === slug)?.title ?? slug : undefined);
  const from = (m: DomainMember) => m.home && `from ${nameOf(m.home)}`;
  return (
    <div className="flex min-w-0 flex-col gap-6">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="max-w-xl">
          {parent && <Breadcrumb className="mb-1"><BreadcrumbList><BreadcrumbItem><BreadcrumbLink asChild><Link {...at(parent.slug)}>{parent.title}</Link></BreadcrumbLink></BreadcrumbItem><BreadcrumbSeparator /><BreadcrumbItem><BreadcrumbPage>{d.title}</BreadcrumbPage></BreadcrumbItem></BreadcrumbList></Breadcrumb>}
          <h2 className="text-lg font-semibold tracking-tight">{d.title}</h2>
          <p className="text-muted-foreground">{fixed ? 'Everything without a domain of its own.' : d.description}</p>
        </div>
        <div className="flex flex-wrap gap-2">
          {!fixed && can('query') && <Button title="Take this domain with you as files" asChild size="sm" variant="outline"><Link to="/export" search={{ domain: d.slug }}><Download />Export</Link></Button>}
          {edit && <Button title="Choose what belongs to this domain" size="sm" variant="outline" onClick={onAdd}><ListChecks />Add or remove items</Button>}
          {edit && !d.parent && <Button title="A smaller area inside this one" size="sm" variant="outline" onClick={() => create('domain', { parent: d.slug })}><Plus />Add subdomain</Button>}
          {edit && <Button title="Change its name, description or place" size="sm" variant="outline" onClick={() => create('domain', { edit: d })}><Pencil />Edit</Button>}
          {edit && <ActionButton title="Only a domain that looks after nothing and has no subdomains can be deleted. Asks first." size="sm" icon={<Trash2 />} action={() => del(`/api/domains/${encodeURIComponent(d.slug)}`)} success={WAITS}
            ask={{ title: `Delete: ${d.title}?`, description: 'A domain that still looks after something or has subdomains cannot be deleted. What it only shares with other domains stays there.', confirmLabel: 'Send to review', destructive: true }}>Delete</ActionButton>}
          <NewMenu size="sm" label="New here" kinds={['concept', 'metric', 'rule', 'view', 'document']} context={{ domain: d.slug }} />
        </div>
      </div>
      <LinkPanel title="Subdomains" items={children.map((c) => ({ iri: c.slug, label: c.title, link: at(c.slug), note: count(placedIn(c).length, 'item') }))} />
      {!PLACED.some(({ kind }) => d[kind]?.length) && <Panel><EmptyState icon={FolderTree} title="Nothing here yet">{fixed ? 'Everything has a domain.' : 'Create something here, or add tables, concepts, rules, views and documents.'}</EmptyState></Panel>}
      {d.tables.length > 0 && <DataTable title="Tables" rows={d.tables} rowId={(t) => t.iri} sort={{ id: 'table' }} searchLabel="Find a table" search={(t) => `${t.label} ${t.note}`} columns={[
        { id: 'table', title: 'Table', value: (t) => t.label, cell: (t) => <IriLink iri={t.iri}>{t.label}</IriLink> },
        { id: 'source', title: 'Source', className: 'text-muted-foreground', value: (t) => t.note, cell: (t) => t.note },
        ...(d.tables.some((t) => t.home) ? [{ id: 'home', title: 'Looked after by', className: 'text-muted-foreground', value: (t: DomainMember) => nameOf(t.home) ?? d.title, cell: (t: DomainMember) => nameOf(t.home) ?? d.title }] : []),
      ]} />}
      <div className="grid items-start gap-6 lg:grid-cols-2 empty:hidden">
        <LinkPanel title="Concepts" items={d.pages.map((m) => ({ ...m, note: from(m) ?? m.note }))} />
        <LinkPanel title="Value dictionaries" items={d.sets.map((m) => ({ ...m, link: linkOptions({ to: '/entities', search: { set: m.iri } }), note: `${m.note} entries` }))} />
        <LinkPanel title="Metrics" items={d.metrics.map((m) => ({ ...m, link: linkOptions({ to: '/metrics' }) }))} />
        <LinkPanel title="Rules" items={d.rules.map((m) => ({ ...m, link: linkOptions({ to: '/rules' }), note: from(m) ?? m.note }))} />
        <LinkPanel title="Classes, entities and properties" items={(d.semantic_resources ?? []).map((m) => ({ iri: m.iri, label: m.label, link: resourceLink(m.iri), note: from(m) }))} />
        <LinkPanel title="Views" items={d.views.map((m) => ({ iri: m.iri, label: m.label, note: from(m) }))} />
        <LinkPanel title="Documents" items={d.documents.map((m) => ({ iri: m.iri, label: m.label, note: from(m) }))} />
      </div>
    </div>
  );
}

type Placed = ReturnType<typeof placedIn>[number];

function Some({ list, row }: { list: Placed[]; row: (x: Placed) => ReactNode }) {
  const { shown, more } = useMore(list, 50);
  return <>{shown.map(row)}{more}</>;
}

/** What is in a domain, ticked in a list of everything: by kind, and tables by source and schema. */
function ItemPicker({ d, domains, tables, onDone }: { d: Domain; domains: Domain[]; tables: DomainTable[]; onDone: () => void }) {
  const here = new Set(placedIn(d).map((x) => x.iri));
  const [chosen, setChosen] = useState(here);
  const [move, setMove] = useState(false);
  const [filter, setFilter] = useState({ term: '', kind: '', where: '' });
  const { run, pending } = useAction();
  // Everything once, at its home.
  const all = domains.flatMap(placedIn).filter((x) => !x.home);
  const shown = all.filter((x) => (!filter.kind || x.kind === filter.kind) && (!filter.where || here.has(x.iri) === (filter.where === 'here')) && x.label.toLowerCase().includes(filter.term.trim().toLowerCase()));
  const added = [...chosen].filter((x) => !here.has(x)), left = [...here].filter((x) => !chosen.has(x));
  const elsewhere = all.some((x) => x.domain.slug !== 'shared' && x.domain.slug !== d.slug && added.includes(x.iri));
  const schemas = new Map(tables.map((t) => [t.iri, t.schema]));
  const metrics = new Set(domains.flatMap((x) => x.metrics.map((m) => m.iri)));
  const tick = (list: Placed[], on: boolean) => { const next = new Set(chosen); for (const x of list) if (on) next.add(x.iri); else next.delete(x.iri); setChosen(next); };
  const group = (list: Placed[], label: string, className?: string) => {
    const n = list.filter((x) => chosen.has(x.iri)).length;
    return <CheckLabel title="Select or clear all of these" className={className} checked={n === 0 ? false : n === list.length ? true : 'indeterminate'} onCheckedChange={(on) => tick(list, on)} labelClassName="font-medium">{label}</CheckLabel>;
  };
  const rows = (list: Placed[], className: string) => <Some key={list[0]?.iri} list={list} row={(x) => (
    <CheckLabel title={`Whether it belongs to ${d.title}`} key={x.iri} className={className} checked={chosen.has(x.iri)} onCheckedChange={(on) => tick([x], on)} labelClassName="min-w-0 flex-wrap gap-y-0">
      <span className="wrap-anywhere">{x.kind === 'tables' ? x.label.split('.').pop() : x.label}</span>
      <span className="text-muted-foreground">{[x.kind === 'pages' && metrics.has(x.iri) && 'with its metric', x.domain.slug !== d.slug && x.domain.slug !== 'shared' && `from ${x.domain.title}`].filter(Boolean).join(', ')}</span>
    </CheckLabel>
  )} />;
  return (
    <form onSubmit={onSubmit(() => run(() => post(`/api/domains/${encodeURIComponent(d.slug)}/items`, { items: added, add: !move, leave: left }), { success: WAITS, onDone }))}><FieldGroup>
      <div className="flex flex-wrap gap-2">
        <SearchInput label="Filter by name" value={filter.term} onValueChange={(term) => setFilter({ ...filter, term })} className="sm:w-auto sm:flex-1" />
        <Choice title="Only things of this type" label="Type" value={filter.kind} onValueChange={(kind) => setFilter({ ...filter, kind })} options={[{ value: '', label: 'All types' }, ...PLACED.map((k) => ({ value: k.kind, label: k.title }))]} />
        <Choice title="Only what is here already, or elsewhere" label="Where" value={filter.where} onValueChange={(where) => setFilter({ ...filter, where })} options={[{ value: '', label: 'Everything' }, { value: 'here', label: 'Already here' }, { value: 'not', label: 'Not here' }]} />
      </div>
      {!shown.length && <p className="text-muted-foreground">{all.length ? 'Nothing matches.' : 'There are no tables, concepts, rules, views or documents yet.'}</p>}
      {PLACED.map((k) => {
        const mine = shown.filter((x) => x.kind === k.kind);
        return mine.length > 0 && (
          <FieldSet key={k.kind}><FieldGroup data-slot="checkbox-group">
            {group(mine, k.title)}
            {k.kind !== 'tables' ? rows(mine, 'ml-6') : [...Map.groupBy(mine, (t) => t.note)].map(([source, list]) => {
              const bySchema = [...Map.groupBy(list, (t) => schemas.get(t.iri) ?? '')];
              return (
                <div key={source} className="ml-6 flex flex-col gap-2.5">
                  {group(list, source)}
                  {bySchema.map(([schema, some]) => bySchema.length > 1
                    ? <div key={schema} className="ml-6 flex flex-col gap-2.5">{group(some, schema)}{rows(some, 'ml-6')}</div>
                    : rows(some, 'ml-6'))}
                </div>
              );
            })}
          </FieldGroup></FieldSet>
        );
      })}
      <div className="bg-popover sticky -bottom-6 -mx-6 -mb-6 flex flex-col gap-3 border-t px-6 py-4">
        {elsewhere && <CheckLabel title="Otherwise it stays with its domain and is only shown here too" checked={move} onCheckedChange={(on) => setMove(on === true)}>{d.title} looks after what I add from now on</CheckLabel>}
        <SubmitButton title="Sends this selection to Review" pending={pending} disabled={!added.length && !left.length} className="self-start">{added.length || left.length ? `Send to review: ${[added.length && `add ${fmtNum(added.length)}`, left.length && `take out ${fmtNum(left.length)}`].filter(Boolean).join(', ')}` : 'Send to review'}</SubmitButton>
      </div>
    </FieldGroup></form>
  );
}
