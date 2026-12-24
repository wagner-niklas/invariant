// Creating things from anywhere: one menu, one side panel, and forms that know where they were
// opened. People stay on the page they were on.
import type { FileRouteTypes } from '@/routeTree.gen';
import { useRouterState, useNavigate } from '@tanstack/react-router';
import { BookOpen, BookUp, Database, FileSpreadsheet, FileText, FolderTree, ListChecks, Plus, Shapes, Sigma, Table2, type LucideIcon } from 'lucide-react';
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, type ComponentProps, type ComponentType, type ReactNode } from 'react';
import { useSession } from '@/app/session';
import { confirm } from '@/components/confirm';
import { SidePanel } from '@/components/form';
import { Button } from '@/components/ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';
import { FormFields, Loading } from '@/components/loading';
import type { Domain, Rule, Scope, View } from '@/lib/types';
import { Context, useCreate } from './context';

export { useCreate };

/** What the place a form is opened from already knows. */
export interface CreateContext {
  domain?: string; title?: string; definition?: string;
  /** A concept page: of a metric, or of a class. */ concept?: string;
  /** The table or view a metric or view reads. */ table?: string; measure?: string; /** A query to save as a view. */ sql?: string;
  /** Where a concept is held, its dictionary and the document it cites. */ held_in?: string[]; values?: string; source?: string;
  applies_to?: string; kind?: string; parent?: string;
  /** What is edited instead of created. */ rule?: Rule; view?: View; edit?: Domain;
}
export interface FormProps { context: CreateContext; onDone: () => void }

interface Kind { title: string; /** The panel's title, where "New …" does not fit. */ heading?: string; about: string; icon: LucideIcon; scope: Scope; keywords: string; form: ComponentType<FormProps> }
const form = (load: () => Promise<{ default: ComponentType<FormProps> }>) => lazy(load);
export const KINDS = {
  concept: { title: 'Concept', about: 'What a term means.', icon: BookOpen, scope: 'review', keywords: 'definition glossary term page', form: form(() => import('./concept-form')) },
  metric: { title: 'Metric', about: 'One calculation under a name, so everyone gets the same number.', icon: Sigma, scope: 'review', keywords: 'measure kpi calculation', form: form(() => import('./metric-form')) },
  rule: { title: 'Rule', about: 'What must be true, in words or with a check.', icon: ListChecks, scope: 'review', keywords: 'check shacl quality', form: form(() => import('./rule-form')) },
  view: { title: 'View', about: 'A saved query that can be used like a table.', icon: Table2, scope: 'review', keywords: 'sql query table', form: form(() => import('./view-form')) },
  document: { title: 'Document', about: 'Files that definitions and rules can cite.', icon: FileText, scope: 'review', keywords: 'upload file pdf markdown', form: form(() => import('./document-form')) },
  domain: { title: 'Domain', about: 'Groups what belongs together.', icon: FolderTree, scope: 'review', keywords: 'subdomain area', form: form(() => import('./domain-form')) },
  source: { title: 'Source', about: 'A system your data lives in. Invariant only reads from it.', icon: Database, scope: 'admin', keywords: 'connect database postgres mysql mariadb sql server mssql azure sqlite snowflake databricks lakehouse', form: form(() => import('./source')) },
  csv: { title: 'File as a table', heading: 'Upload files', about: 'Upload a CSV, Excel or Parquet file and use it like a table.', icon: FileSpreadsheet, scope: 'admin', keywords: 'upload import excel spreadsheet sheet tsv csv xlsx parquet table file', form: form(() => import('./csv-form')) },
  ontology: { title: 'Ontology', heading: 'Upload ontology', about: 'Classes, terms and lists that you have already, as RDF with OWL or SKOS.', icon: BookUp, scope: 'publish', keywords: 'import upload rdf turtle ttl owl skos vocabulary glossary taxonomy json-ld', form: form(() => import('./ontology-form')) },
  resource: { title: 'Class or property', about: 'A formal term for tools that read OWL.', icon: Shapes, scope: 'review', keywords: 'ontology owl entity', form: form(() => import('./resource-form')) },
} satisfies Record<string, Kind>;
export type CreateKind = keyof typeof KINDS;
const ALL = Object.keys(KINDS) as CreateKind[];

/** The kinds this person may create. */
export function useKinds(only: readonly CreateKind[] = ALL) {
  const { can } = useSession();
  return only.filter((k) => can(KINDS[k].scope));
}

export function CreateProvider({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState<{ kind: CreateKind; context: CreateContext; id: number } | null>(null);
  const [visible, setVisible] = useState(false); // the form stays while the panel slides away
  const { pathname, search } = useRouterState({ select: (s) => s.location });
  const typed = useRef(false);
  // On the page of a domain, new things belong to that domain.
  const here = pathname === '/domains' ? (search as { d?: string }).d : undefined;
  const create = useCallback((kind: CreateKind, context: CreateContext = {}) => {
    typed.current = false;
    setOpen((now) => ({ kind, context: { domain: here, ...context }, id: (now?.id ?? 0) + 1 }));
    setVisible(true);
  }, [here]);
  const done = useCallback(() => setVisible(false), []);
  async function close() {
    if (!typed.current || await confirm({ title: 'Discard what you wrote?', description: 'It has not been saved.', confirmLabel: 'Discard', destructive: true })) done();
  }
  const kind: Kind | null = open && KINDS[open.kind];
  const editing = !!(open?.context.rule || open?.context.view || open?.context.edit);
  const noun = open?.context.parent && !editing ? 'subdomain' : kind?.title.toLowerCase();
  return (
    <Context value={create}>
      {children}
      <SidePanel open={visible} onOpenChange={(on) => { if (!on) void close(); }} title={kind?.heading ?? `${editing ? 'Edit' : 'New'} ${noun ?? ''}`} description={editing ? undefined : kind?.about} className="data-[side=right]:sm:max-w-2xl">
        {open && kind && <div key={open.id} onInput={() => { typed.current = true; }}><Suspense fallback={<Loading><FormFields fields={4} /></Loading>}><kind.form context={open.context} onDone={done} /></Suspense></div>}
      </SidePanel>
    </Context>
  );
}

/** A menu of things to create here. */
export function NewMenu({ kinds, context, label = 'New', compact, ...props }: { kinds?: readonly CreateKind[]; context?: CreateContext; label?: string; compact?: boolean } & ComponentProps<typeof Button>) {
  const create = useCreate();
  const allowed = useKinds(kinds);
  if (!allowed.length) return null;
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild><Button aria-label={label} title="Create something new here" {...props}><Plus />{compact ? <span className="hidden sm:inline">{label}</span> : label}</Button></DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-72 max-w-[calc(100vw-1rem)]">
        {allowed.map((k) => { const { icon: Icon, title, about } = KINDS[k]; return (
          <DropdownMenuItem key={k} onSelect={() => create(k, context)} className="items-start"><Icon className="mt-0.5" /><span className="grid"><span>{title}</span><span className="text-muted-foreground text-xs">{about}</span></span></DropdownMenuItem>
        ); })}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** Opens a form for an address such as `/metrics?term=…`, then leaves the plain address. */
export function OpenForm({ kind, context, to }: { kind: CreateKind; context: CreateContext; to: FileRouteTypes['to'] }) {
  const create = useCreate();
  const navigate = useNavigate();
  const allowed = useKinds([kind]).length > 0;
  const once = useRef(false);
  const start = useMemo(() => ({ kind, context, to }), []); // As the address was when the page opened.
  useEffect(() => {
    if (once.current) return;
    once.current = true;
    if (allowed) create(start.kind, start.context);
    void navigate({ to: start.to, replace: true });
  }, [allowed, create, navigate, start]);
  return null;
}
