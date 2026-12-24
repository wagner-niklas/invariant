import { Download } from 'lucide-react';
import { SmartLink } from '@/components/links';
import { Code } from '@/components/code';
import { Notice, type Tone } from '@/components/page';
import { SectionPage } from '@/components/section-page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { DataTable } from '@/components/data-table';
import { useApi } from '@/lib/api';
import { count, download } from '@/lib/format';

type Support = 'supported' | 'partial' | 'not_supported';
const ABOUT: Record<Support, string> = { supported: 'Everything the standard asks for here is done', partial: 'Some of it is done. The note says what is missing.', not_supported: 'Not done. The note says why.' };
const STATUS: Record<Support, [Tone, string]> = { supported: ['success', 'Supported'], partial: ['warning', 'Partial'], not_supported: ['secondary', 'Not supported'] };
const ORDER: Support[] = ['supported', 'partial', 'not_supported'];
interface Item { title: string; status: Support; how: string; gaps: string[]; area?: string; url?: string; version?: string; tests?: string[] }
interface Report { revision: number; matrix: { specs: (Item & { area: string })[]; sources: Item[] }; shacl: { conforms: boolean; focus_nodes: number; violations: { focus: string; constraint: string; message: string }[]; rdf_turtle: string }; skos?: { condition: string; focus: string; message: string }[] }

export default function Conformance() {
  // Validating the whole graph is costly, so it runs when the page opens, not on every event.
  const { revision, matrix, shacl, skos = [] } = useApi<Report>('/api/conformance', { live: false });
  const groups = [...Map.groupBy(matrix.specs, (s) => s.area), ['Source adapters', matrix.sources] as const];
  return (
    <SectionPage tab="/conformance" description="Which standards Invariant supports, and whether the published revision follows them."
      actions={<Button title="Downloads the full report as a Turtle file" variant="outline" onClick={() => download(`shacl-r${revision}.ttl`, shacl.rdf_turtle, 'text/turtle')}><Download />SHACL report</Button>}>
      <div className="grid items-start gap-4 md:grid-cols-2">
        <Notice tone={shacl.conforms ? 'success' : 'error'} title={`SHACL on revision ${revision}`}>{shacl.conforms ? 'Conforms.' : `${count(shacl.violations.length, 'violation')} on ${count(shacl.focus_nodes, 'checked node')}.`}
          {!shacl.conforms && <ul className="mt-2 ml-4 list-disc">{shacl.violations.slice(0, 20).map((v, i) => <li key={i}>{v.focus} {v.constraint}: {v.message}</li>)}</ul>}</Notice>
        <Notice tone={skos.length ? 'error' : 'success'} title="SKOS integrity">{skos.length ? `${count(skos.length, 'conflict')}.` : 'No conflicts in the supported checks.'}
          {skos.length > 0 && <ul className="mt-2 ml-4 list-disc">{skos.slice(0, 20).map((v, i) => <li key={i}>{v.condition} · {v.focus} · {v.message}</li>)}</ul>}</Notice>
      </div>
      {groups.map(([area, items]) => (
        <DataTable key={area} title={area} rows={items as readonly Item[] as Item[]} rowId={(s) => s.title} pageSize={50} tableClassName="table-fixed min-w-2xl" columns={[
          { id: 'title', title: area === 'Source adapters' ? 'Source' : 'Specification', className: 'w-1/4', value: (s) => s.title, cell: (s) => <>{s.url ? <SmartLink href={s.url}>{s.title}</SmartLink> : <span className="font-medium">{s.title}</span>}{s.version && <div className="text-muted-foreground text-xs">{s.version}</div>}</> },
          { id: 'status', title: 'Status', className: 'w-36', value: (s) => ORDER.indexOf(s.status), cell: (s) => <Badge title={ABOUT[s.status]} variant={STATUS[s.status][0]}>{STATUS[s.status][1]}</Badge> },
          { id: 'how', title: 'How', cell: (s) => <>{s.how}{!!s.tests?.length && <div className="text-muted-foreground mt-1 text-xs">Tested by {s.tests.map((t, i) => <span key={t}>{i > 0 && ', '}<Code>{t}</Code></span>)}</div>}</> },
          { id: 'gaps', title: 'Gaps', className: 'w-1/4', cell: (s) => (s.gaps.length ? <ul className="ml-4 list-disc">{s.gaps.map((g) => <li key={g}>{g}</li>)}</ul> : '—') },
        ]} />
      ))}
    </SectionPage>
  );
}
