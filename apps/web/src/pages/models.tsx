import { Eye } from 'lucide-react';
import { Suspense, useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { SubmitButton, useAction } from '@/components/action';
import { DisclosureCard } from '@/components/disclosure';
import { CheckLabel, Choice, FormField, onSubmit } from '@/components/form';
import { FormFields, Loading } from '@/components/loading';
import { FieldGroup, FieldLegend, FieldSet } from '@/components/ui/field';
import { Panel, type Tone } from '@/components/page';
import { SectionPage } from '@/components/section-page';
import { ProviderList } from '@/components/provider-setup';
import { Badge } from '@/components/ui/badge';
import { Input } from '@/components/ui/input';
import { DataTable } from '@/components/data-table';
import { post, useApi, useApis } from '@/lib/api';
import { count, fmtNum, fmtTime } from '@/lib/format';
import type { Disclosure, Provider, Source, Sources } from '@/lib/types';

const OUTCOME: Record<string, Tone> = { sent: 'success', failed: 'destructive' };

export default function Models() {
  const { can } = useSession();
  const [{ providers }, { sources }] = useApis<[{ providers: Provider[] }, Sources]>('/api/llm/providers', '/api/sources');
  return (
    <SectionPage tab="/models" description="Optional language models propose concepts and relationships for review. Nothing is sent until a person has read exactly what would leave the server. Lookups never call a model.">
      <ProviderList providers={providers} />
      {can('review') && <Suspense fallback={<Loading><Panel><FormFields fields={2} /></Panel></Loading>}><Disclosures ready={providers.filter((p) => p.ready)} sources={sources.filter((s) => s.connected)} /></Suspense>}
    </SectionPage>
  );
}

function Disclosures({ ready, sources }: { ready: Provider[]; sources: Source[] }) {
  const { disclosures } = useApi<{ disclosures: Disclosure[] }>('/api/llm/disclosures');
  const done = disclosures.filter((d) => d.status !== 'pending');
  return (
    <>
      <Prepare ready={ready} sources={sources} />
      {disclosures.filter((d) => d.status === 'pending').map((d) => <DisclosureCard key={d.id} disclosure={d} />)}
      {done.length > 0 && (
        <DataTable title="What was sent" rows={done} rowId={(d) => d.id} sort={{ id: 'when', desc: true }} searchLabel="Search" search={(d) => `${d.provider} ${d.model} ${d.purpose} ${d.decided_by ?? ''} ${d.error ?? ''}`}
          filters={[{ id: 'status', label: 'Status', options: [{ value: '', label: 'Any status' }, { value: 'sent', label: 'Sent' }, { value: 'denied', label: 'Denied' }, { value: 'failed', label: 'Failed' }], match: (d, v) => d.status === v }]}
          columns={[
            { id: 'when', title: 'When', className: 'whitespace-nowrap', value: (d) => d.created_at, cell: (d) => fmtTime(d.created_at) },
            { id: 'model', title: 'Model', value: (d) => `${d.provider} ${d.model}`, cell: (d) => `${d.provider} · ${d.model}` },
            { id: 'status', title: 'Status', value: (d) => d.status, cell: (d) => <Badge title={{ sent: 'It was sent and the model answered', failed: d.error ?? 'Nothing came back', denied: 'Somebody said no. Nothing was sent.', pending: 'Waits for permission. Nothing was sent yet.' }[d.status]} variant={OUTCOME[d.status]} className="capitalize">{d.status}</Badge> },
            { id: 'bytes', title: 'Bytes', align: 'right', value: (d) => d.bytes, cell: (d) => fmtNum(d.bytes) },
            { id: 'by', title: 'Decided by', value: (d) => d.decided_by, cell: (d) => d.decided_by },
            { id: 'outcome', title: 'Outcome', cell: (d) => (d.result ? <>{['ask', 'explain', 'fix'].includes(d.task) ? d.purpose : `${count(d.result.proposals.length, 'proposal')}, ${d.result.ignored.length} ignored`}, {(d.result.millis / 1000).toFixed(1)} s{d.result.served_by && ` · answered by ${d.result.served_by}`}{d.result.proposals.length > 0 && <> · <Link className="link" to="/review">Review</Link></>}</> : d.error) },
          ]} />
      )}
    </>
  );
}

function Prepare({ ready, sources }: { ready: Provider[]; sources: Source[] }) {
  const [picked, setPicked] = useState('');
  const [without, setWithout] = useState<string[]>([]);
  const [values, setValues] = useState(false);
  const [limit, setLimit] = useState('20');
  const { run, pending } = useAction();
  const provider = ready.find((p) => p.kind === picked)?.kind ?? ready[0]?.kind;
  const ids = sources.map((s) => s.config.id).filter((id) => !without.includes(id));
  return (
    <Panel title="Ask a model for proposals" description="Only metadata is described: names, types, comments and keys. Secret and high-cardinality columns are always withheld, and rows are never read.">
      {!ready.length ? <p>Set up a provider above first.</p> : (
        <form onSubmit={onSubmit(() => run(() => post('/api/llm/disclosures', { provider, sources: ids, include_values: values, max_values_per_field: Number(limit) }), { success: 'Preview ready. Nothing has been sent.' }))}><FieldGroup>
          <FormField label="Provider"><Choice title="The model that is asked" className="w-fit" value={provider ?? ''} onValueChange={setPicked} options={ready.map((p) => ({ value: p.kind, label: `${p.title} · ${p.model}` }))} /></FormField>
          <FieldSet><FieldLegend variant="label">Describe these sources</FieldLegend><FieldGroup data-slot="checkbox-group">{sources.map(({ config: { id, title } }) => <CheckLabel title={`Whether ${title || id} is part of what is sent`} key={id} checked={!without.includes(id)} onCheckedChange={(on) => setWithout(on ? without.filter((x) => x !== id) : [...without, id])}>{title || id}</CheckLabel>)}</FieldGroup></FieldSet>
          <div className="flex flex-wrap items-center gap-2"><CheckLabel title="Helps the model, but sends values from your data" checked={values} onCheckedChange={setValues}>Also include published codes from approved, non-sensitive columns, at most</CheckLabel><Input type="number" min={1} max={200} required aria-label="Codes per column" className="w-20" value={limit} onChange={(e) => setLimit(e.target.value)} />per column</div>
          <SubmitButton title="Shows exactly what would be sent. Nothing is sent yet." pending={pending} disabled={!ids.length} icon={<Eye />} className="self-start">Preview what would be sent</SubmitButton>
        </FieldGroup></form>
      )}
    </Panel>
  );
}
