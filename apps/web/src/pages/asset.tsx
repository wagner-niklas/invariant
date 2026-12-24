// The page of one table, view or document: what it is, what it means, and what it holds.
import { getRouteApi, Link, useNavigate } from '@tanstack/react-router';
import { useQuery } from '@tanstack/react-query';
import { GraphStar, Code2, Download, Eye, FileQuestion, Pencil, Play, Sigma, Trash2 } from 'lucide-react';
import { Suspense, useState } from 'react';
import { useSession } from '@/app/session';
import { ActionButton, useAction } from '@/components/action';
import { ChangeForm, DeleteButton } from '@/components/change-form';
import { ColumnMatching } from '@/components/column-matching';
import { NewMenu, useCreate } from '@/components/create/create';
import { DisclosureCard } from '@/components/disclosure';
import { Choice, FormField, SidePanel } from '@/components/form';
import { LinkPanel } from '@/components/links';
import { Markdown } from '@/components/markdown';
import { Code, CodeView } from '@/components/code';
import { EmptyState, Facts, Notice, Page, PageHeader, Panel } from '@/components/page';
import { Places } from '@/components/places';
import { Badge } from '@/components/ui/badge';
import { Relationships } from '@/components/relationships';
import { PreviewTable } from '@/components/result-table';
import { Button } from '@/components/ui/button';
import { Spinner } from '@/components/ui/spinner';
import { Loading, PanelLines, TableRows } from '@/components/loading';
import { DataTable } from '@/components/data-table';
import { Textarea } from '@/components/ui/textarea';
import { del, post, query, request, url, useApi, useApis } from '@/lib/api';
import { count, download, fmtNum } from '@/lib/format';
import { shortIri, resourceLink } from '@/lib/iri';
import { ident, isMetricView, kindLabel, tableSql, titleFrom } from '@/lib/relations';
import type { Asset, AssetPage, Catalog, Disclosure, Doc, Provider, QueryResult, Sources, TableMeta, View } from '@/lib/types';


const route = getRouteApi('/asset');

export default function AssetRoute() {
  const iri = route.useSearch().iri ?? '';
  return <AssetView key={iri} iri={iri} />;
}

function AssetView({ iri }: { iri: string }) {
  const { can } = useSession();
  const create = useCreate();
  const [catalog, own, { metadata }] = useApis<[Catalog, AssetPage, Sources]>('/api/data', url('/api/asset-page', { iri }), url('/api/sources', { table: iri }));
  const [editing, setEditing] = useState(false);
  const asset = catalog.assets.find((a) => a.id === iri);
  if (!asset) return <Page><EmptyState icon={FileQuestion} title="This is not a table, view or document" action={<Button title="Everything that is stored about it" asChild variant="outline"><Link {...resourceLink(iri)}>View its statements</Link></Button>} /></Page>;
  const source = catalog.sources.find((s) => s.config.id === asset.source);
  const usable = asset.kind !== 'table' || asset.selected;
  const meta = Object.values(metadata).flatMap((m) => m.tables)[0];
  const view = catalog.views.find((v) => v.iri === iri);
  const doc = catalog.documents.find((d) => d.iri === iri);
  // A metric view has no rows to list; its measures are asked for below.
  const sql = view ? `views.${ident(view.name)}` : meta && !isMetricView(meta.kind) && asset.status === 'available' ? tableSql(meta.table_ref) : null;
  const concepts = (
    <LinkPanel title="Concepts" empty="No concept page refers to this yet." items={own.concepts.map(([ref, how]) => ({ ...ref, note: how }))}
      footer={<Button title="Everything that is stored about it" asChild size="sm" variant="outline" className="self-start"><Link {...resourceLink(iri)}>All statements and IRI</Link></Button>} />
  );
  return (
    <Page>
      <PageHeader back={source ? { link: { to: '/sources', search: { source: source.config.id } }, label: source.config.title || source.config.id } : { link: { to: '/sources' }, label: 'Sources' }} title={view?.title ?? asset.name}
        description={meta?.comment || own.description || view?.description || (usable ? 'No description yet.' : 'This table is not selected. Select it on the page of its source to use it.')}
        meta={<><Badge title="What kind of data this is" variant="secondary">{(meta && kindLabel(meta.kind)) ?? titleFrom(asset.kind)}</Badge>{usable && <Places iri={iri} name={view?.title ?? asset.name} />}</>}
        actions={usable && <>
          <Button title="Shows what surrounds it in the graph" asChild variant="outline"><Link to="/graph" search={{ focus: iri }}><GraphStar />Explore graph</Link></Button>
          {sql && can('query') && <Button title="Opens a query over its rows" asChild variant="outline"><Link to="/query" search={{ lang: 'sql' }} state={{ sql: `SELECT *\nFROM ${sql}\nLIMIT 100` }}><Code2 />Query data</Link></Button>}
          {can('review') && <>
          <Button title="Write down what one should know about it" variant="outline" onClick={() => setEditing(true)}><Pencil />{view ? 'Edit notes' : 'Edit page'}</Button>
          {view && <Button title="Change its query, name or description" variant="outline" onClick={() => create('view', { view })}><Pencil />Edit view</Button>}
          {/* A document is cited by a page; only tables and views hold the data a concept describes. */}
          {asset.kind === 'document' ? <NewMenu label="New from this" kinds={['concept', 'rule']} context={{ source: iri, applies_to: iri }} /> : <NewMenu label="New from this" kinds={['concept', 'metric', 'view', 'rule']} context={{ held_in: [iri], table: iri, applies_to: iri }} />}
          {view && <DeleteButton path="/api/views/retire" body={{ name: view.name }} name={view.title} effect={`views.${view.name} can no longer be queried. Its notes and the links to it are deleted too. The source tables stay.`} />}</>}
        </>} />
      {own.markdown && <Panel><Markdown>{own.markdown}</Markdown></Panel>}
      {asset.kind === 'table' && <><TableBodyView asset={asset} meta={meta} />{concepts}</>}
      {view && <Split side={<>{concepts}<ViewSide view={view} catalog={catalog} /></>}><ViewMain view={view} /></Split>}
      {doc && <Split side={<>{concepts}<DocumentSide doc={doc} /></>}><Suspense fallback={<Loading><PanelLines lines={8} /></Loading>}>{can('query') ? <DocumentText doc={doc} /> : <Notice>Reading the contents needs the query scope.</Notice>}</Suspense></Split>}
      <SidePanel open={editing} onOpenChange={setEditing} title={`${view ? 'Notes on' : 'Page of'} ${asset.name}`} className="data-[side=right]:sm:max-w-2xl"><EditForm asset={asset} own={own} onDone={() => setEditing(false)} /></SidePanel>
    </Page>
  );
}

function Split({ children, side }: { children: React.ReactNode; side: React.ReactNode }) {
  return <div className="grid items-start gap-6 lg:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]"><div className="flex min-w-0 flex-col gap-6">{children}</div><aside className="flex min-w-0 flex-col gap-6">{side}</aside></div>;
}

function RowsPreview({ sql }: { sql: string }) {
  const [result, setResult] = useState<QueryResult | null>(null);
  const { run, pending } = useAction();
  return (
    <Panel title="Rows" description="Read live from the source. Nothing is stored." actions={<Button title="Reads the first 20 rows live from the source" size="sm" variant="outline" disabled={pending} aria-busy={pending} onClick={() => run(() => post<QueryResult>('/api/sql', { sql, max_rows: 20, fresh: true }), { onDone: setResult })}>{pending ? <Spinner /> : <Play />}Preview 20 rows</Button>}>
      {pending ? <Loading label="Reading rows"><TableRows /></Loading> : result && <PreviewTable result={result} />}
    </Panel>
  );
}

function TableBodyView({ asset, meta }: { asset: Asset; meta: TableMeta | null | undefined }) {
  const { can } = useSession();
  if (!meta) return <Notice>The source has not described this table yet. Reconnect it to read its columns.</Notice>;
  return (
    <>
      <Panel><Facts items={([['Rows', fmtNum(meta.rows)], ['Primary key', meta.primary_key?.join(', ') || '—'],
          ['Native name', meta.native_id || meta.name]] as [string, string][])} className="lg:grid-cols-4" /></Panel>
      {isMetricView(meta.kind) && <Measures asset={asset} meta={meta} />}
      <Suspense fallback={<Loading><TableRows rows={6} /></Loading>}><ColumnMatching asset={asset} meta={meta} /></Suspense>
      {asset.selected && can('review') && <Button title="Opens the names and descriptions of its columns" asChild variant="outline" size="sm" className="self-start"><Link to="/tables" search={{ table: asset.id }}><Pencil />Edit names, descriptions and protection</Link></Button>}
      {!isMetricView(meta.kind) && asset.selected && <Relationships table={asset.id} />}
      {!isMetricView(meta.kind) && asset.selected && asset.status === 'available' && can('query') && <RowsPreview sql={`SELECT * FROM ${tableSql(meta.table_ref)} LIMIT 20`} />}
    </>
  );
}

function ViewMain({ view }: { view: View }) {
  const { can } = useSession();
  return (
    <>
      <Panel title="SQL" description={<>Query it as <Code>views.{view.name}</Code></>}><CodeView lineNumbers language="sql" code={view.sql} /></Panel>
      <DataTable title="Columns" rows={view.columns} rowId={(c) => c.name} searchLabel="Filter columns" search={(c) => c.name} columns={[
        { id: 'name', title: 'Column', className: 'font-mono text-xs', value: (c) => c.name, cell: (c) => c.name },
        { id: 'type', title: 'Type', className: 'text-muted-foreground', value: (c) => c.data_type, cell: (c) => c.data_type },
      ]} />
      {can('query') && <RowsPreview sql={`SELECT * FROM views.${ident(view.name)} LIMIT 20`} />}
    </>
  );
}

function ViewSide({ view, catalog }: { view: View; catalog: Catalog }) {
  const { base } = useSession();
  return (
    <LinkPanel title="Built from" items={view.based_on.map((iri) => ({ iri, label: catalog.assets.find((a) => a.id === iri)?.name ?? shortIri(iri, base) }))} />
  );
}

/** The calculations of a metric view. They have no value for a single row, so instead of rows
 * there is a result to look at: one measure, for each value of one column. */
function Measures({ asset, meta }: { asset: Asset; meta: TableMeta }) {
  const { can } = useSession();
  const create = useCreate();
  const usable = meta.columns.filter((c) => c.selected || !asset.selected);
  const measures = usable.filter((c) => c.measure), groups = usable.filter((c) => !c.measure);
  const [measure, setMeasure] = useState(measures[0]?.name ?? '');
  const [group, setGroup] = useState(groups[0]?.name ?? '');
  const [result, setResult] = useState<QueryResult | null>(null);
  if (!measures.length) return meta.columns.some((c) => c.measure) ? null : (
    <Notice tone="warning" title="The measures of this metric view are not known">Databricks says which columns are measures when its SQL warehouse is running. Make sure this table is selected and the warehouse can start, then reconnect the source.</Notice>
  );
  const m = ident(measure), g = ident(group);
  const sql = `SELECT ${group ? `${g}, ` : ''}MEASURE(${m}) AS ${m} FROM ${tableSql(meta.table_ref)}${group ? ` GROUP BY ${g} ORDER BY 2 DESC NULLS LAST LIMIT 20` : ''}`;
  return (
    <>
      <DataTable title="Measures" description="Calculations that Databricks makes for the groups you ask for. A single row has no value." rows={measures} rowId={(c) => c.name} searchLabel="Filter measures" search={(c) => `${c.name} ${c.comment ?? ''}`} columns={[
        { id: 'name', title: 'Measure', value: (c) => c.name, cell: (c) => <><span className="font-mono text-xs">{c.name}</span>{c.comment && <div className="text-muted-foreground max-w-prose text-xs">{c.comment}</div>}</> },
        { id: 'type', title: 'Type', className: 'text-muted-foreground', value: (c) => c.type, cell: (c) => c.type.replace(/ measure$/, '') },
        { id: 'actions', title: '', className: 'text-right', cell: (c) => asset.selected && can('review') && <Button title="Makes this measure a metric with a name and a definition" size="sm" variant="ghost" className="-my-1.5" onClick={() => create('metric', { table: asset.id, measure: c.name, title: titleFrom(c.name), definition: c.comment ?? undefined })}><Sigma />Use as metric</Button> },
      ]} />
      {asset.selected && asset.status === 'available' && can('query') && (
        <Panel title="Look at a measure" description="Calculated live by Databricks. Nothing is stored.">
          <div className="flex flex-wrap items-center gap-2">
            <Choice title="What is calculated" label="Measure" value={measure} onValueChange={(v) => { setMeasure(v); setResult(null); }} options={measures.map((c) => ({ value: c.name, label: c.name }))} />
            <Choice title="One figure for each of these" label="For each" value={group} onValueChange={(v) => { setGroup(v); setResult(null); }} options={[{ value: '', label: 'in total' }, ...groups.map((c) => ({ value: c.name, label: `for each ${c.name}` }))]} />
            <ActionButton title="Asks the source now" icon={<Play />} action={() => post<QueryResult>('/api/sql', { sql, max_rows: 20, fresh: true })} onDone={setResult}>Calculate</ActionButton>
          </div>
          {result && <PreviewTable result={result} />}
        </Panel>
      )}
    </>
  );
}

function DocumentText({ doc }: { doc: Doc }) {
  const { text } = useApi<{ text: string }>(`/api/documents/${doc.id}/text`, { live: false });
  return (
    <Panel title="Extracted text">
      {text.trim() ? <CodeView wrap code={text.slice(0, 20000)} contentClassName="max-h-[70vh] font-sans text-sm" /> : <p className="text-muted-foreground">No text could be read from this file.</p>}
      {text.length > 20000 && <p className="text-muted-foreground text-xs">Showing the first 20,000 characters.</p>}
    </Panel>
  );
}

function DocumentSide({ doc }: { doc: Doc }) {
  const { can } = useSession();
  const create = useCreate();
  const navigate = useNavigate();
  const providers = useQuery({ ...query<{ providers: Provider[] }>('/api/llm/providers'), enabled: can('review') }).data?.providers.filter((p) => p.ready);
  return (
    <>
      <Panel title="File">
        <p className="text-muted-foreground">{doc.media_type}, {count(doc.bytes, 'byte')}, uploaded by {doc.owner}</p>
        <div className="flex flex-wrap gap-2">
          {can('query') && <ActionButton title="Downloads the file as it was uploaded" size="sm" icon={<Download />} action={async () => download(doc.title, await (await request(`/api/documents/${doc.id}/file`)).arrayBuffer())}>Download</ActionButton>}
          {can('admin') && <ActionButton title="Asks first. The file and its text are deleted for good." size="sm" icon={<Trash2 />} success="Document deleted" action={() => del(`/api/documents/${doc.id}`)} onDone={() => navigate({ to: '/sources' })}
            ask={{ title: 'Delete this document?', description: `${doc.title} and its extracted text are deleted from this server. This cannot be undone.`, confirmLabel: 'Delete', destructive: true }}>Delete</ActionButton>}
        </div>
      </Panel>
      {can('review') && !providers && <Loading><PanelLines /></Loading>}
      {can('review') && providers && (providers.length ? <DraftPages doc={doc} providers={providers} /> : (
        <Panel title="Draft concept pages"><p className="text-muted-foreground">Enable a model under <Link className="link" to="/models">Models</Link> to draft pages from this document, or write one yourself.</p>
          <Button title="Writes a concept with this document as its source" size="sm" variant="outline" className="self-start" onClick={() => create('concept', { source: doc.iri })}>New concept citing it</Button></Panel>
      ))}
    </>
  );
}

function DraftPages({ doc, providers }: { doc: Doc; providers: Provider[] }) {
  const [provider, setProvider] = useState(providers[0]?.kind ?? '');
  const [disclosure, setDisclosure] = useState<Disclosure | null>(null);
  return (
    <Panel title="Draft concept pages" description="Sends this document’s text to the model, only after you have read what would leave. Drafts are proposals.">
      <div className="flex flex-wrap gap-2">
        <Choice title="The model that would draft the pages" label="Model" value={provider} onValueChange={setProvider} options={providers.map((p) => ({ value: p.kind, label: `${p.title} · ${p.model}` }))} />
        <ActionButton title="Shows exactly what would be sent. Nothing is sent yet." icon={<Eye />} success="Preview ready. Nothing has been sent." action={() => post<Disclosure>('/api/llm/draft', { provider, document: doc.id })} onDone={setDisclosure}>Preview</ActionButton>
      </div>
      {disclosure?.status === 'pending' && <DisclosureCard disclosure={disclosure} onDecided={setDisclosure} />}
      {disclosure?.status === 'sent' && <Notice tone="success">{count(disclosure.result?.proposals.length ?? 0, 'page')} drafted. <Link className="link" to="/concepts">Look at them</Link></Notice>}
      {disclosure?.status === 'failed' && <Notice tone="error">Failed: {disclosure.error}</Notice>}
      {disclosure?.status === 'denied' && <Notice>Denied. Nothing was sent.</Notice>}
    </Panel>
  );
}

function EditForm({ asset, own, onDone }: { asset: Asset; own: AssetPage; onDone: () => void }) {
  const [expected] = useState(own.version);
  const [description, setDescription] = useState(own.description ?? '');
  const [markdown, setMarkdown] = useState(own.markdown ?? '');
  const view = asset.kind === 'view'; // its description is part of the view itself
  return (
    <ChangeForm path="/api/asset-page" onDone={onDone} body={() => ({ asset: asset.id, expected, description, markdown })}>
      {!view && <FormField label="Description"><Textarea rows={3} maxLength={4000} value={description} onChange={(e) => setDescription(e.target.value)} /></FormField>}
      <FormField label="Notes" hint="Markdown"><Textarea rows={16} value={markdown} onChange={(e) => setMarkdown(e.target.value)} /></FormField>
    </ChangeForm>
  );
}
