import type { Tone } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Spinner } from '@/components/ui/spinner';
import { fmtNum } from '@/lib/format';
import type { PageStatus, Rule, Severity, Source } from '@/lib/types';

const PAGE: Record<PageStatus, Tone> = { draft: 'warning', published: 'accent', certified: 'success', deprecated: 'destructive' };
export const PAGE_STATUSES = Object.keys(PAGE) as PageStatus[];
const ABOUT: Record<PageStatus, string> = { draft: 'Still being written. Do not rely on it yet.', published: 'In use, but nobody has certified it', certified: 'Checked by somebody. This is the meaning to use.', deprecated: 'No longer to be used' };
export const StatusTag = ({ status }: { status: PageStatus }) => <Badge title={ABOUT[status]} variant={PAGE[status] ?? 'secondary'} className="capitalize">{status}</Badge>;

const SEVERITY: Record<Severity, [Tone, string, string]> = { info: ['secondary', 'Info', 'A violation is only noted'], warn: ['warning', 'Warning', 'A violation shows a warning, but stops nothing'], block: ['destructive', 'Blocking', 'Nothing can be published while this rule is broken'] };
export const SeverityTag = ({ severity }: { severity: Severity }) => <Badge title={SEVERITY[severity][2]} variant={SEVERITY[severity][0]}>{SEVERITY[severity][1]}</Badge>;

export function RuleState({ rule: { select, status, severity } }: { rule: Rule }) {
  if (!select) return <Badge title="It has no query, so nothing can be checked" variant="secondary">In words only</Badge>;
  if (!status) return <Badge title="No check has run since it was published" variant="secondary">Not checked yet</Badge>;
  if (status.error) return <Badge variant="destructive" title={status.error}>Check failed</Badge>;
  if (!status.violations) return <Badge title="The last check found nothing that breaks this rule" variant="success">Passing</Badge>;
  return <Badge title="Rows that broke this rule in the last check" variant={severity === 'block' ? 'destructive' : 'warning'}>{fmtNum(status.violations)} {status.violations === 1 ? 'violation' : 'violations'}</Badge>;
}

/** A source that is paid by use is asked nothing more today. */
export const overLimit = (s: Source) => s.today?.limit != null && s.today.minutes >= s.today.limit;

/** Whether a source answers. While an attempt runs, it has not failed. */
export function SourceState({ source: s }: { source: Source }) {
  if (s.connected) return <Badge title="The last connection worked" variant="success">Connected</Badge>;
  if (s.connecting) return <Badge title="Trying to connect now" variant="info" role="status"><Spinner aria-hidden />Connecting…</Badge>;
  return <Badge title="The last connection failed. Open the source to see why." variant="destructive">Not connected</Badge>;
}
