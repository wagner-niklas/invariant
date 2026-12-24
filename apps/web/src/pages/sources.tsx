// Where the data comes from: connected sources and uploaded documents. A source opens to its
// tables and columns.
import { getRouteApi, Link } from '@tanstack/react-router';
import { Skeleton } from '@/components/ui/skeleton';
import { useQuery } from '@tanstack/react-query';
import { BookUp, Database, FileText, Plus, Upload } from 'lucide-react';
import { useSession } from '@/app/session';
import { AssetPanel } from '@/components/asset-panel';
import { useCreate } from '@/components/create/create';
import { DataTable } from '@/components/data-table';
import { EmptyState, Panel } from '@/components/page';
import { SectionPage } from '@/components/section-page';
import { KINDS } from '@/components/source-form';
import { SourceView } from '@/components/source-view';
import { overLimit, SourceState } from '@/components/tags';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Progress } from '@/components/ui/progress';
import { query, useApi } from '@/lib/api';
import { fmtNum, fmtTime } from '@/lib/format';
import type { Catalog, Ready } from '@/lib/types';


const route = getRouteApi('/sources');

export default function SourcesPage() {
  const id = route.useSearch().source;
  return id ? <SourceView key={id} id={id} /> : <SourceList />;
}

function SourceList() {
  const { can } = useSession();
  const create = useCreate();
  const { sources, assets } = useApi<Catalog>('/api/data');
  // How far each source is understood comes a moment later and holds nothing up.
  const { data: readiness, isPending } = useQuery(query<{ sources: Record<string, Ready> }>('/api/readiness'));
  const ready = readiness?.sources;
  const tablesOf = (id: string) => assets.filter((a) => a.kind === 'table' && a.source === id);
  const add = can('admin') && <div className="flex flex-wrap gap-2"><Button title="Stores CSV, Excel or Parquet files and uses them like tables" variant="outline" onClick={() => create('csv')}><Upload />Upload files</Button><Button title="Connect a database, a warehouse, files or an endpoint" onClick={() => create('source')}><Plus />Add source</Button></div>;
  return (
    <SectionPage tab="/sources" description="The systems your data lives in. Open one to choose its tables. Invariant connects read-only; rows and credentials stay where they are. Uploaded files are stored here, or in the object storage of this server."
        actions={sources.length > 0 && <div className="flex flex-wrap gap-2">{can('publish') && <Button title="Classes, terms and lists that explain these sources" variant="outline" onClick={() => create('ontology')}><BookUp />Upload ontology</Button>}{add}</div>}>
      {!sources.length ? <Panel><EmptyState icon={Database} title="No sources yet" action={add}>Connect PostgreSQL, MySQL, SQL Server, SQLite, Snowflake, Databricks, lakehouse files or a SPARQL endpoint, or upload a CSV, Excel or Parquet file to get started.</EmptyState></Panel> : (
        <DataTable rows={sources} rowId={(s) => s.config.id} sort={{ id: 'source' }} rowClassName={() => 'relative'} searchLabel="Find a source" search={(s) => `${s.config.title} ${s.config.id} ${KINDS[s.config.kind]?.title ?? s.config.kind}`}
          columns={[
            { id: 'source', title: 'Source', value: (s) => s.config.title || s.config.id, cell: (s) => <Link to="/sources" search={{ source: s.config.id }} className="inline-flex items-center gap-2 font-medium wrap-anywhere after:absolute after:inset-0"><Database className="text-muted-foreground size-4 shrink-0" />{s.config.title || s.config.id}</Link> },
            { id: 'type', title: 'Type', className: 'text-muted-foreground', value: (s) => KINDS[s.config.kind]?.title ?? s.config.kind, cell: (s) => KINDS[s.config.kind]?.title ?? s.config.kind },
            { id: 'status', title: 'Status', value: (s) => (s.connected ? 2 : s.connecting ? 1 : 0), cell: (s) => <div className="flex flex-wrap gap-1.5"><SourceState source={s} />{overLimit(s) && <Badge title="It is paid by use and is asked nothing more today" variant="warning">Daily limit reached</Badge>}{s.graph_error && <Badge title={s.graph_error} variant="destructive">Not in the graph</Badge>}</div> },
            { id: 'tables', title: 'Selected tables', className: 'tabular-nums', value: (s) => tablesOf(s.config.id).filter((a) => a.selected).length, cell: (s) => { const tables = tablesOf(s.config.id); return s.connected || tables.length ? `${fmtNum(tables.filter((a) => a.selected).length)} of ${fmtNum(tables.length)}` : '—'; } },
            { id: 'clear', title: 'Names understood', value: (s) => { const r = ready?.[s.config.id]; return r && r.clear / Math.max(1, r.tables + r.columns); }, cell: (s) => <Understood loading={isPending} id={s.config.id} ready={ready?.[s.config.id]} title={s.config.title || s.config.id} /> },
            { id: 'connected', title: 'Connected tables', className: 'tabular-nums', value: (s) => ready?.[s.config.id]?.connected, cell: (s) => { const r = ready?.[s.config.id]; return isPending ? <Skeleton className="h-4 w-16" /> : r?.tables ? `${fmtNum(r.connected)} of ${fmtNum(r.tables)}` : '—'; } },
            { id: 'when', title: 'Last connected', className: 'text-muted-foreground', value: (s) => s.discovered_at, cell: (s) => fmtTime(s.discovered_at) },
          ]} />
      )}
      {(sources.length > 0 || assets.length > 0) && (
        <AssetPanel title="Documents" empty="Upload guidelines or definitions, so that concepts and rules can cite them." icon={FileText} assets={assets.filter((a) => a.kind === 'document')}
          action={can('review') && <Button title="Guidelines or definitions that concepts can cite" size="sm" variant="outline" onClick={() => create('document')}><Upload />Upload</Button>} />
      )}
    </SectionPage>
  );
}

function Understood({ id, title, ready: r, loading }: { id: string; title: string; ready?: Ready; loading: boolean }) {
  const all = r ? r.tables + r.columns : 0;
  if (!r) return loading ? <Skeleton className="h-4 w-24" /> : '—';
  if (!all) return '—';
  return <Link to="/tables" search={{ source: id, show: r.clear < all ? (r.suggested ? 'suggested' : 'unclear') : undefined }} className="link relative z-10 flex items-center gap-2"><Progress className="w-14" value={(r.clear / all) * 100} aria-label={`${title}: names understood`} /><span className="text-xs tabular-nums">{fmtNum(r.clear)} of {fmtNum(all)}</span></Link>;
}
