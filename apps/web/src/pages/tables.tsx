// Which tables and columns are used, what they are called and mean, and who may read them. Views
// are tables made here.
import { getRouteApi, Link } from '@tanstack/react-router';
import { ChevronDown, ListChecks, Plus, Table2 } from 'lucide-react';
import { Suspense } from 'react';
import { useSession } from '@/app/session';
import { Abbreviations } from '@/components/abbreviations';
import { AssetPanel } from '@/components/asset-panel';
import { useCreate } from '@/components/create/create';
import { Loading, TableRows } from '@/components/loading';
import { NamesGrid } from '@/components/names-grid';
import { NoTables, SectionPage } from '@/components/section-page';
import { Button } from '@/components/ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';
import { useApi } from '@/lib/api';
import { fmtNum } from '@/lib/format';
import type { Catalog } from '@/lib/types';

const route = getRouteApi('/tables');

export default function TablesPage() {
  const words = route.useSearch().view === 'words';
  const { can } = useSession();
  const create = useCreate();
  const { sources, assets } = useApi<Catalog>('/api/data');
  const tables = assets.filter((a) => a.kind === 'table');
  const chosen = (id: string) => { const of = tables.filter((t) => t.source === id); return `${fmtNum(of.filter((t) => t.selected).length)} of ${fmtNum(of.length)}`; };
  const one = sources.length === 1 && sources[0];
  return (
    <SectionPage wide tab="/tables" description="Choose what is used, and say what cryptic names mean and who may read a column. Your sources are never changed."
      actions={<>
        <Button title={words ? 'Back to the names of tables and columns' : 'What short forms in your column names mean'} asChild variant="outline"><Link to="/tables" search={{ view: words ? undefined : 'words' }}>{words ? 'All names' : 'Abbreviations'}</Link></Button>
        {one ? <Button title="Which tables of this source are used" asChild><Link to="/sources" search={{ source: one.config.id }}><ListChecks />Choose tables</Link></Button> : sources.length > 1 && (
          <DropdownMenu>
            <DropdownMenuTrigger asChild><Button title="Which tables are used, for each source"><ListChecks />Choose tables<ChevronDown /></Button></DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="max-h-96 w-auto min-w-64">
              {sources.map((s) => <DropdownMenuItem title={`Tables of ${s.config.title || s.config.id}`} key={s.config.id} asChild><Link to="/sources" search={{ source: s.config.id }}>{s.config.title || s.config.id}<span className="text-muted-foreground ml-auto pl-6 text-xs tabular-nums">{chosen(s.config.id)}</span></Link></DropdownMenuItem>)}
            </DropdownMenuContent>
          </DropdownMenu>
        )}
      </>}>
      <Suspense key={String(words)} fallback={<Loading><TableRows rows={8} /></Loading>}>
        {words ? <Abbreviations /> : tables.some((t) => t.selected) ? <NamesGrid /> : <NoTables>Connect a source and choose its tables. Then you can look at their columns here.</NoTables>}
      </Suspense>
      {!words && tables.length > 0 && <AssetPanel title="Views" empty="Save a query as a view to use it like a table, for example a join of two sources." icon={Table2} assets={assets.filter((a) => a.kind === 'view')}
        action={can('review') && <Button title="A query that can be used like a table" size="sm" variant="outline" onClick={() => create('view')}><Plus />New view</Button>} />}
    </SectionPage>
  );
}
