// The number a metric gives right now, calculated on the source.
import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { Play } from 'lucide-react';
import { useSession } from '@/app/session';
import { CodeView } from '@/components/code';
import { IriLink } from '@/components/links';
import { QueryError } from '@/components/query-error';
import { Button } from '@/components/ui/button';
import { Skeleton } from '@/components/ui/skeleton';
import { post } from '@/lib/api';
import { fmtResult } from '@/lib/format';
import type { MetricInfo, MetricPreview } from '@/lib/types';

/** Adding up fractions in another order may change the last digits. */
const same = (a: number, b: number | null) => b !== null && Math.abs(a - b) <= 1e-9 * Math.max(Math.abs(a), Math.abs(b));

/** `compare` shows the published value next to the value of a proposed calculation. A source that
 *  is paid by use calculates only when somebody asks for it; `asked` says that they just did. */
export function MetricValue({ name, sql, unit, compare, asked }: { name: string; sql: string; unit?: string; compare?: boolean; asked?: boolean }) {
  const { can, status } = useSession();
  const [wanted, setWanted] = useState('');
  const paid = status.sources.filter((s) => s.today);
  // A view does not say what it reads.
  const costs = !asked && paid.some((s) => sql.includes(s.config.id) || /\bviews\b/i.test(sql));
  const now = `${status.revision} ${sql}`;
  const { data, error } = useQuery({
    queryKey: ['metric-value', status.revision, name, sql], enabled: can('query') && (!costs || wanted === now), retry: false, staleTime: 60_000,
    queryFn: () => post<MetricPreview>('/api/metrics/preview', { sql, name: compare ? name : null }),
  });
  if (!can('query')) return <p className="text-muted-foreground">Showing the result needs the query scope.</p>;
  if (error) return <QueryError title="This cannot be calculated" message={error.message} />;
  if (!data && costs && wanted !== now) return <Button title="Asks the source now. It is paid by use, so this waits for you." size="sm" variant="outline" className="self-start" onClick={() => setWanted(now)}><Play />Calculate</Button>;
  if (!data) return <Skeleton className="h-8 w-32" />;
  const unchanged = data.current !== null && same(data.current, data.value);
  // Two different numbers never look the same: more digits until they differ.
  const digits = data.current === null || unchanged || fmtResult(data.value) !== fmtResult(data.current) ? undefined
    : [5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15].find((d) => fmtResult(data.value, d) !== fmtResult(data.current, d));
  return (
    <div className="flex flex-wrap items-baseline gap-x-3">
      <span className="text-2xl font-semibold tracking-tight tabular-nums">{fmtResult(data.value, digits)}{unit && <span className="text-muted-foreground ml-1.5 text-sm font-normal tracking-normal">{unit}</span>}</span>
      {data.current !== null && <span className="text-muted-foreground tabular-nums">{unchanged ? 'same as published' : `published now: ${fmtResult(data.current, digits)}`}</span>}
    </div>
  );
}

export function MetricCard({ metric: m }: { metric: MetricInfo }) {
  return (
    <>
      {m.broken ? <QueryError title="This metric cannot be calculated" message={m.broken} /> : <MetricValue name={m.name} sql={m.sql} unit={m.unit} />}
      <CodeView title={`METRIC(${m.name})`} code={m.sql} language="sql" wrap />
      <p className="text-muted-foreground">Calculated from <IriLink iri={m.base.iri}>{m.base.label}</IriLink>, again for every group and filter.</p>
    </>
  );
}
