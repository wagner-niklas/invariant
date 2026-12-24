// What can be queried, next to the editor: tables with their columns, views, metrics, and for
// SPARQL the classes and properties in use. A click writes the name into the query.
import { ChevronRight, Database, Play } from 'lucide-react';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import { useDeferredValue, useState, type ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { cn } from 'cn';
import { EmptyState, SearchInput } from '@/components/page';
import { Button } from '@/components/ui/button';
import { Skeleton } from '@/components/ui/skeleton';
import { query, url } from '@/lib/api';
import { fmtNum } from '@/lib/format';
import type { Language } from '@/lib/query-store';
import { ident } from '@/lib/relations';
import type { NamedColumn, NamedColumns, NamedTable } from '@/lib/types';
import { loadColumns, property, rowsOf, termName, thingsOf, useColumns, useVocabulary, valuesOf } from '@/lib/vocabulary';
import { Tip } from '@/components/ui/tip';

interface Props { language: Language; onInsert: (name: string, column?: boolean) => void; onShow: (query: string) => void }
const MOST = 80;

function Name({ children, detail, title, className, onClick }: { children: ReactNode; detail?: ReactNode; title: string; className?: string; onClick: () => void }) {
  return (
    <Tip text={title}><button type="button" onClick={onClick} className={cn('hover:bg-muted focus-visible:ring-ring/40 flex min-h-7 min-w-0 flex-1 items-center gap-2 rounded-md px-1.5 text-left outline-none focus-visible:ring-2', className)}>
      <span className="truncate font-mono text-xs">{children}</span>
      {detail && <span className="text-muted-foreground ml-auto shrink-0 text-xs">{detail}</span>}
    </button></Tip>
  );
}
const Show = ({ what, onClick }: { what: string; onClick: () => void }) => <Button type="button" size="icon-xs" variant="ghost" className="text-muted-foreground opacity-0 group-focus-within/row:opacity-100 group-hover/row:opacity-100 pointer-coarse:opacity-100" aria-label={what} title={what} onClick={onClick}><Play /></Button>;
const Row = ({ children }: { children: ReactNode }) => <li className="group/row flex min-w-0 items-center gap-0.5">{children}</li>;

/** With `open` the heading opens and closes its names. */
function Group({ title, total, open, onToggle, children }: { title: string; total: number; open?: boolean; onToggle?: () => void; children: ReactNode[] }) {
  if (!children.length) return null;
  const shown = open ?? true;
  return (
    <section aria-label={title}>
      <h3 className="text-muted-foreground bg-card in-data-[slot=sheet-content]:bg-popover sticky top-0 z-10 text-xs font-medium">
        {onToggle ? (
          <Tip text={shown ? `Hide what is in ${title}` : `Show what is in ${title}`}><button type="button" aria-expanded={shown} onClick={onToggle} className="hover:text-foreground focus-visible:ring-ring/40 flex min-h-7 w-full items-center gap-1 rounded-md px-1.5 text-left outline-none focus-visible:ring-2">
            <ChevronRight className={cn('size-3.5 shrink-0 transition-transform', shown && 'rotate-90')} /><span className="truncate">{title}</span><span className="ml-auto tabular-nums">{fmtNum(total)}</span>
          </button></Tip>
        ) : <span className="block px-1.5 py-1">{title}</span>}
      </h3>
      {shown && <ul>{children}</ul>}
      {shown && total > children.length && <p className="text-muted-foreground px-1.5 py-1 text-xs">{fmtNum(total - children.length)} more. Search to find them.</p>}
    </section>
  );
}

function Column({ table: t, column: c, language, onInsert }: { table: NamedTable; column: NamedColumn } & Omit<Props, 'onShow'>) {
  const name = language === 'sql' ? (c.measure ? `MEASURE(${ident(c.name)})` : ident(c.name)) : property(t, c);
  const meaning = language === 'sql' ? `${ident(c.name)}.label` : `${name}/skos:prefLabel`;
  return (
    <Row>
      <Name title={`Write ${name}${c.to ? `. Refers to ${c.to.join('.')}` : ''}`} detail={c.to ? `→ ${c.to[0].replaceAll('"', '')}` : c.type.toLowerCase()} onClick={() => onInsert(name, true)}>{c.name}</Name>
      {c.values && <Button type="button" size="xs" variant="ghost" className="text-muted-foreground font-mono" title={`Write ${meaning}: what a value means, in any spelling`} onClick={() => onInsert(meaning, true)}>label</Button>}
    </Row>
  );
}

function Table({ table: t, found, ...props }: { table: NamedTable; /** The columns that were searched for. The table is open to show them. */ found?: NamedColumn[] } & Props) {
  const [open, setOpen] = useState(false);
  const { language, onInsert, onShow } = props, name = language === 'sql' ? t.short : `${t.prefix}:`;
  const shown = open || !!found, all = useColumns(t, open && !found), columns = found ?? all;
  return (
    <li>
      <div className="group/row flex min-w-0 items-center gap-0.5">
        <Button title={shown ? 'Hide the columns' : 'Show the columns'} type="button" size="icon-xs" variant="ghost" aria-expanded={shown} aria-label={`Columns of ${t.name}`} onClick={() => setOpen(!shown)}><ChevronRight className={cn('transition-transform', shown && 'rotate-90')} /></Button>
        <Name title={`Write ${name}`} onClick={() => onInsert(name)}>{t.name}</Name>
        <Show what={`Show rows of ${t.name}`} onClick={() => void loadColumns(t).then((c) => c.columns, () => []).then((c) => onShow(rowsOf(language, t, c)))} />
      </div>
      {shown && <ul className="ml-3 border-l pl-1.5">{!columns && <li role="status" aria-label="Loading" className="p-1.5"><Skeleton className="h-4" /></li>}{columns?.slice(0, 200).map((c) => <Column key={c.name} table={t} column={c} {...props} />)}</ul>}
    </li>
  );
}

export function QueryData({ language, onInsert, onShow }: Props) {
  const v = useVocabulary();
  const [search, setSearch] = useState('');
  // What somebody opened or closed. Until then a long list shows its sources, not every table.
  const [toggled, setToggled] = useState<Record<string, boolean>>({});
  const term = useDeferredValue(search.trim().toLowerCase());
  const named = useQuery({ ...query<NamedColumns[]>(url('/api/query/columns', { q: term })), enabled: term.length > 1, placeholderData: keepPreviousData }).data;
  if (!v) return <div role="status" aria-label="Loading" className="flex flex-col gap-3">{[1, 2, 3, 4, 5, 6].map((i) => <Skeleton key={i} className="h-4" />)}</div>;
  const has = (text: string) => text.toLowerCase().includes(term);
  const props = { language, onInsert, onShow };
  // SPARQL has no groups to calculate a measure for.
  const byColumn = new Map(term.length > 1 ? named?.map((n) => [n.iri, n.columns.filter((c) => has(c.name))]) : []);
  const found = v.tables.filter((t) => language === 'sql' || !t.measured).flatMap((t) => {
    if (has(t.name) || has(t.place)) return [{ t }];
    const columns = byColumn.get(t.iri);
    return columns?.length ? [{ t, found: columns }] : [];
  });
  const places = Map.groupBy(found.slice(0, MOST), ({ t }) => (t.view ? 'Views' : t.place));
  const metrics = language === 'sql' ? v.metrics.filter((m) => has(m.name) || has(m.title)) : [];
  const terms = (all: typeof v.terms.classes, query: (term: string) => string) => {
    const list = language === 'sparql' ? all.filter((t) => has(t.term)) : [];
    return { total: list.length, children: list.slice(0, term ? MOST : 12).map((t) => <Row key={t.iri}><Name title={`Write ${t.term}`} detail={fmtNum(t.uses)} onClick={() => onInsert(t.term)}>{termName(t.term)}</Name><Show what={`Show what uses ${t.term}`} onClick={() => onShow(query(t.term))} /></Row>) };
  };
  const classes = terms(v.terms.classes, thingsOf), properties = terms(v.terms.properties, valuesOf);
  // A search shows what it found.
  const opened = (place: string) => !!term || (toggled[place] ?? (places.size === 1 || found.length <= 15));
  const nothing = !found.length && !metrics.length && !classes.total && !properties.total;
  return (
    <div className="flex min-h-0 flex-col gap-2">
      <SearchInput className="sm:w-full" label="Search tables and columns" value={search} onValueChange={setSearch} />
      <div className="-mx-1.5 flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto overscroll-contain">
        {[...places].map(([place, tables]) => <Group key={place} title={place} total={tables.length} open={opened(place)} onToggle={term ? undefined : () => setToggled((t) => ({ ...t, [place]: !opened(place) }))}>{tables.map(({ t, ...rest }) => <Table key={t.iri} table={t} {...rest} {...props} />)}</Group>)}
        {found.length > MOST && <p className="text-muted-foreground px-1.5 text-xs">{fmtNum(found.length - MOST)} more tables. Search to find them.</p>}
        {found.length <= MOST && byColumn.size >= MOST && <p className="text-muted-foreground px-1.5 text-xs">These are the first {MOST} tables with such a column. Write more of its name to find others.</p>}
        <Group title="Metrics" total={metrics.length}>{metrics.slice(0, MOST).map((m) => <Row key={m.name}><Name title={`Write METRIC(${m.name})`} onClick={() => onInsert(`METRIC(${m.name})`, true)}>{m.name}</Name><Show what={`Calculate ${m.title}`} onClick={() => onShow(m.query)} /></Row>)}</Group>
        <Group title="Classes" {...classes} />
        <Group title="Properties" {...properties} />
        {nothing && (term ? <p className="text-muted-foreground px-1.5">Nothing is called that.</p> : <EmptyState icon={Database} title="No tables yet" action={<Button title="Opens the sources" asChild size="sm" variant="outline"><Link to="/sources">Connect a source</Link></Button>} />)}
      </div>
    </div>
  );
}
