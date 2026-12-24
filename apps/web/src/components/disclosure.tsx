// Exactly what would leave the server for a model, waiting for a person's permission.
import { Send } from 'lucide-react';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { Code, CodeView } from '@/components/code';
import { Details, Panel } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { post } from '@/lib/api';
import { count, fmtTime } from '@/lib/format';
import type { Disclosure } from '@/lib/types';

const outcome = (d: Disclosure) => (d.status !== 'sent' ? `Failed: ${d.error}` : ['ask', 'explain', 'fix'].includes(d.task) ? 'The model answered.' : `Sent. ${count(d.result?.proposals.length ?? 0, 'proposal')} waiting for review.`);

export function DisclosureCard({ disclosure: d, onDecided, onFailed }: { disclosure: Disclosure; onDecided?: (disclosure: Disclosure) => void; /** Sending failed, which also closes this request. */ onFailed?: (message: string) => void }) {
  const { can } = useSession();
  return (
    <Panel className="ring-warning/50 dark:ring-warning/50" title={<span className="flex flex-wrap items-center gap-2">Waiting for your permission<Badge variant="warning">{count(d.bytes, 'byte')} to {d.provider}</Badge></span>}
      description={<>{d.purpose}. Prepared by {d.created_by} {fmtTime(d.created_at)}. It goes to <Code>{d.endpoint}</Code> as model <Code>{d.model}</Code>.</>}>
      <div className="flex flex-wrap gap-1.5">{d.items.map((i) => <Badge variant="secondary" key={i.label}>{i.count} {i.label}</Badge>)}</div>
      {d.withheld.length > 0 && (
        <Details label={`${count(d.withheld.length, 'field')} withheld`}><ul className="text-muted-foreground ml-6 list-disc">{d.withheld.map((w) => <li key={w}>{w}</li>)}</ul></Details>
      )}
      <CodeView wrap title="System prompt" code={d.system} contentClassName="max-h-56" />
      <CodeView wrap title="Message, exactly as sent" code={d.user} />
      <p className="text-muted-foreground text-xs">SHA-256 <Code>{d.sha256}</Code>. The server checks this hash and the provider settings again before sending.</p>
      <div className="flex flex-wrap gap-2">
        <ActionButton variant="default" icon={<Send />} disabled={!can('admin')} title={can('admin') ? 'Sends exactly what is shown above to the model' : 'Needs the admin scope'} action={() => post<Disclosure>(`/api/llm/disclosures/${d.id}/approve`)} success={outcome} onDone={onDecided} onFail={onFailed}>Approve and send</ActionButton>
        <ActionButton title="Nothing is sent, and this request is closed" action={() => post<Disclosure>(`/api/llm/disclosures/${d.id}/deny`)} success="Denied. Nothing was sent." onDone={onDecided}>Deny</ActionButton>
      </div>
    </Panel>
  );
}
