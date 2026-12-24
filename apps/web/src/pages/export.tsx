import { getRouteApi } from '@tanstack/react-router';
import { useQuery } from '@tanstack/react-query';
import { Archive, Download, FileText, Upload } from 'lucide-react';
import { useState } from 'react';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { domainTree, type DomainsReply } from '@/components/domain-select';
import { CheckLabel, Choice, FormField } from '@/components/form';
import { useCreate } from '@/components/create/create';
import { CodeView } from '@/components/code';
import { Notice, Panel } from '@/components/page';
import { SectionPage } from '@/components/section-page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Loading, PanelLines } from '@/components/loading';
import { DataTable } from '@/components/data-table';
import { Textarea } from '@/components/ui/textarea';
import { Item, ItemActions, ItemContent, ItemDescription, ItemMedia, ItemTitle } from '@/components/ui/item';
import { post, request as send, useApis } from '@/lib/api';
import { base64Bytes, count, download, fmtNum } from '@/lib/format';
import { shortIri } from '@/lib/iri';
import type { Layer, Revision } from '@/lib/types';

const FORMATS: [value: string, label: string, hint: string][] = [
  ['json_ld', 'JSON-LD 1.1', 'One document with @graph per named graph.'],
  ['trig', 'TriG', 'The whole dataset, named graphs preserved.'],
  ['n_quads', 'N-Quads', 'The whole dataset, one quad per line.'],
  ['turtle_per_graph', 'Turtle per graph', 'A zip with one .ttl file per named graph.'],
  ['yaml_ld', 'YAML-LD (editing)', 'JSON-LD as YAML, for people to edit and re-import.'],
  ['ossie', 'Apache Ossie YAML', 'Semantic model for analytics tools. Not RDF: losses are reported.'],
  ['r2rml', 'R2RML and RML mappings', 'How your tables become RDF, one Turtle file per source, for any R2RML processor.'],
  ['okf', 'OKF 0.3 Markdown', 'A folder of linked files, each with who wrote and who approved it. Not RDF: losses are reported.'],
];

interface Plan { revision: number; quad_count: number; excluded_domains: string[]; dangling: string[]; parts: { graph: string; layer: string | null; domain: string | null; role: string; quads: number; total_in_graph: number }[] }
interface Exported {
  validation: { ok: boolean; format_checks: string[]; errors: string[]; shacl: { violations: { focus: string; constraint: string; message: string }[] } | null };
  losses: { what: string; count: number; detail: string }[]; files: { name: string; size: number; media_type: string; base64: string; preview: string | null }[];
}

const route = getRouteApi('/export');

export default function Export() {
  const { base } = useSession();
  const asked = route.useSearch().domain;
  const [revs, { layers }, { domains }] = useApis<[{ head: number; revisions: Revision[] }, { layers: Layer[] }, DomainsReply]>('/api/revisions', '/api/layers', '/api/domains');
  const [scope, setScope] = useState(asked && domains.some((d) => d.slug === asked) ? `domain:${asked}` : 'all');
  const [chosen, setChosen] = useState<number | null>(null); // Null follows the live revision.
  const [format, setFormat] = useState('json_ld');
  const [dependencies, setDependencies] = useState(true);
  const [graphs, setGraphs] = useState<string[]>([]);
  const [subjects, setSubjects] = useState('');
  const revision = chosen ?? revs.head;
  const request = {
    revision, include_dependencies: dependencies, format,
    ...(scope.startsWith('domain:') ? { domain: scope.slice(7) } : {}), ...(scope === 'graphs' ? { graphs } : {}),
    ...(scope === 'subjects' ? { subjects: subjects.split('\n').map((x) => x.trim()).filter(Boolean) } : {}),
  };
  const key = JSON.stringify(request);
  const plan = useQuery({ queryKey: ['export-plan', key], queryFn: () => post<Plan>('/api/export/plan', request), meta: { live: false }, placeholderData: (previous) => previous });
  const [result, setResult] = useState<{ key: string; value: Exported } | null>(null);
  return (
    <SectionPage tab="/export" description="Take any revision, domain or part of the graph with you. Every export is read back and checked before you download it.">
      <Panel>
        <div className="grid gap-5 md:grid-cols-3">
          <FormField label="What"><Choice title="How much is exported" className="w-full" value={scope} onValueChange={setScope} options={[{ value: 'all', label: 'Everything you may read' }, ...domainTree(domains).map((d) => ({ value: `domain:${d.slug}`, label: `Domain: ${d.label}` })), { value: 'graphs', label: 'Selected named graphs' }, { value: 'subjects', label: 'Around certain IRIs' }]} /></FormField>
          <FormField label="Revision"><Choice title="Which published state is exported" className="w-full" value={String(revision)} onValueChange={(v) => setChosen(Number(v))} options={revs.revisions.map((r) => ({ value: String(r.number), label: `r${r.number}${r.number === revs.head ? ' (live)' : ''} · ${r.message.slice(0, 50)}` }))} /></FormField>
          <FormField label="Format" hint={FORMATS.find((f) => f[0] === format)?.[2]}><Choice title="Which kind of file you get" className="w-full" value={format} onValueChange={setFormat} options={FORMATS.map(([value, label]) => ({ value, label }))} /></FormField>
        </div>
        {scope === 'graphs' && <div className="grid max-h-72 gap-2.5 overflow-y-auto sm:grid-cols-2">{layers.flatMap((l) => l.graphs).map((g) => <CheckLabel title={`Whether ${shortIri(g.iri, base)} is part of the export`} key={g.iri} checked={graphs.includes(g.iri)} onCheckedChange={(on) => setGraphs(on ? [...graphs, g.iri] : graphs.filter((x) => x !== g.iri))}><span className="wrap-anywhere">{shortIri(g.iri, base)}</span><span className="text-muted-foreground tabular-nums">{fmtNum(g.quads)}</span></CheckLabel>)}</div>}
        {scope === 'subjects' && <FormField label="IRIs, one per line"><Textarea rows={3} placeholder={`${base}…`} value={subjects} onChange={(e) => setSubjects(e.target.value)} /></FormField>}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <CheckLabel title="So that the export can be used on its own" checked={dependencies} onCheckedChange={setDependencies}>Include what it depends on (whole value dictionaries, ontology terms, shapes, link targets)</CheckLabel>
          <ActionButton title="Makes the files and reads them back to check them" variant="default" icon={<Download />} action={() => post<Exported>('/api/export', request)} onDone={(value) => setResult({ key, value })}>Export and check</ActionButton>
        </div>
      </Panel>
      {result?.key === key && <ResultPanel result={result.value} />}
      {plan.error ? <Notice tone="error">{plan.error.message}</Notice> : plan.data ? <PlanPanel plan={plan.data} /> : <Loading label="Preparing the export"><PanelLines lines={4} /></Loading>}
      <Import />
      <Everything head={revs.head} />
    </SectionPage>
  );
}

function PlanPanel({ plan: p }: { plan: Plan }) {
  const { base } = useSession();
  return (
    <Panel flush title="What will be in it" description={`${count(p.quad_count, 'statement')} from r${p.revision}`}>
      {(p.excluded_domains.length > 0 || p.dangling.length > 0) && <div className="flex flex-col gap-2 px-4 pb-2">
        {p.excluded_domains.length > 0 && <p>Left out: {p.excluded_domains.join(', ')}</p>}
        {p.dangling.length > 0 && <p className="text-warning wrap-anywhere">{count(p.dangling.length, 'referenced IRI')} not described in the export: {p.dangling.slice(0, 5).map((x) => shortIri(x, base)).join(', ')}{p.dangling.length > 5 && '…'}</p>}
      </div>}
      <DataTable bare rows={p.parts} rowId={(x) => x.graph} searchLabel="Find a graph" search={(x) => `${x.graph} ${x.domain ?? ''}`} columns={[
        { id: 'graph', title: 'Named graph', className: 'wrap-anywhere', value: (x) => x.graph, cell: (x) => shortIri(x.graph, base) },
        { id: 'domain', title: 'Domain', className: 'text-muted-foreground', value: (x) => x.domain, cell: (x) => x.domain ?? '—' },
        { id: 'why', title: 'Why', value: (x) => x.role, cell: (x) => <Badge title={x.role === 'dependency' ? 'Another part of the export refers to it' : 'You chose it'} variant={x.role === 'dependency' ? 'info' : 'accent'} className="capitalize">{x.role}</Badge> },
        { id: 'quads', title: 'Statements', align: 'right', value: (x) => x.quads, cell: (x) => <>{fmtNum(x.quads)}{x.quads !== x.total_in_graph && ` of ${fmtNum(x.total_in_graph)}`}</> },
      ]} />
    </Panel>
  );
}

const PREVIEW: Record<string, string> = { jsonld: 'json', json: 'json', trig: 'turtle', ttl: 'turtle', nq: 'turtle', yaml: 'yaml', yml: 'yaml', md: 'markdown' };

function ResultPanel({ result: { validation: v, losses, files } }: { result: Exported }) {
  const first = v.shacl?.violations[0];
  return (
    <Panel title={<span className="flex items-center gap-2">Export<Badge variant={v.ok ? 'success' : 'destructive'}>{v.ok ? 'Checked' : 'Check failed'}</Badge></span>}>
      {files.map((f) => (
        <div key={f.name} className="flex flex-col gap-2">
          <Item variant="outline" size="sm">
            <ItemMedia variant="icon"><FileText /></ItemMedia>
            <ItemContent className="min-w-0"><ItemTitle className="line-clamp-none wrap-anywhere">{f.name}</ItemTitle><ItemDescription>{count(f.size, 'byte')}</ItemDescription></ItemContent>
            <ItemActions><Button title={`Saves ${f.name}`} size="sm" onClick={() => download(f.name, base64Bytes(f.base64), f.media_type)}><Download />Download</Button></ItemActions>
          </Item>
          {f.preview && <CodeView title="Preview" language={PREVIEW[f.name.split('.').pop() ?? '']} code={f.preview.slice(0, 6000) + (f.preview.length > 6000 ? '\n…' : '')} contentClassName="max-h-64" />}
        </div>
      ))}
      <ul className="text-muted-foreground ml-4 list-disc">{v.format_checks.map((c) => <li key={c}>{c}</li>)}{v.errors.map((e) => <li key={e} className="text-destructive">{e}</li>)}</ul>
      {first && <Notice tone="error">{count(v.shacl!.violations.length, 'SHACL violation')}. First: {first.focus} {first.constraint} {first.message}</Notice>}
      {losses.length ? <Notice tone="warning" title="The file is not complete on its own">{losses.map((l) => <p key={l.what}>{l.what} ({fmtNum(l.count)}): {l.detail}</p>)}</Notice> : <p className="text-muted-foreground">Nothing was lost: the file holds every planned statement.</p>}
    </Panel>
  );
}

/** To leave, or to go on with another server. */
function Everything({ head }: { head: number }) {
  const { can } = useSession();
  return (
    <Panel title="Move everything" description="One file with all knowledge and its history, reviews, sources and uploaded files. Passwords, accounts and AI keys are not in it. The file has the contents of your uploads, also personal data.">
      <ActionButton className="self-start" variant="outline" icon={<Archive />} disabled={!can('admin')} title={can('admin') ? 'Makes the archive and checks that its history gives what is published' : 'Needs the admin scope'}
        action={async () => (await send('/api/archive')).blob()} onDone={(all) => download(`invariant-everything-r${head}.zip`, all, all.type)}>Download archive</ActionButton>
      <p className="text-muted-foreground">On the new server, before its first start and with an empty data folder:</p>
      <CodeView title="Restore" code={`invariant restore invariant-everything-r${head}.zip --data data`} />
    </Panel>
  );
}

function Import() {
  const { can } = useSession();
  const create = useCreate();
  return (
    <Panel title="Import" description="RDF as Turtle, RDF/XML, JSON-LD, YAML-LD, TriG, N-Quads or N-Triples. Imported statements are attributed to you and can be rolled back.">
      <Button className="self-start" variant="outline" disabled={!can('publish')} title={can('publish') ? 'An ontology, or an export of another server' : 'Needs the publish scope'} onClick={() => create('ontology')}><Upload />Choose a file</Button>
    </Panel>
  );
}
