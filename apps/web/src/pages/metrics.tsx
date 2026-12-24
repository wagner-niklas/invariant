// Metrics: one reviewed SQL calculation under a term, so every answer computes a measure the same way.
import { getRouteApi } from '@tanstack/react-router';
import { Pencil, Plus, Sigma } from 'lucide-react';
import { useSession } from '@/app/session';
import { DeleteButton } from '@/components/change-form';
import { OpenForm, useCreate } from '@/components/create/create';
import { SectionPage } from '@/components/section-page';
import { IriLink } from '@/components/links';
import { MetricCard } from '@/components/metric-value';
import { useMore } from '@/components/more';
import { EmptyState, Panel } from '@/components/page';
import { Button } from '@/components/ui/button';
import { useApi } from '@/lib/api';
import type { Metric, SavedResult } from '@/lib/types';
import { All } from '@/pages/results';

const route = getRouteApi('/metrics');

export default function Metrics() {
  const { can } = useSession();
  const create = useCreate();
  const term = route.useSearch().term ?? null;
  const { metrics } = useApi<{ metrics: Metric[] }>('/api/metrics');
  const { shown, more } = useMore(metrics, 30);
  const add = can('review') && <Button title="A figure with one agreed calculation" onClick={() => create('metric')}><Plus />New metric</Button>;
  return (
    <SectionPage tab="/metrics" description="One calculation per term. Queries and agents all use it, so a measure is always computed the same way."
      actions={metrics.length > 0 && add}>
      {!metrics.length ? <Panel><EmptyState icon={Sigma} title="No metrics yet" action={add}>Name a measure, say what it means and choose how it is calculated, once for everyone.</EmptyState></Panel> : (
        shown.map((m) => (
          <Panel key={m.metric.iri} title={<IriLink iri={m.iri}>{m.title}</IriLink>} description={<>{m.domain}{m.synonyms.length > 0 && <> · also called {m.synonyms.join(', ')}</>}</>}
            actions={can('review') && <>
              <Button title="Change its name, definition or calculation" size="sm" variant="outline" onClick={() => create('metric', { concept: m.iri })}><Pencil />Edit</Button>
              <DeleteButton size="sm" path="/api/metrics/retire" body={{ name: m.metric.name }} name={`calculation of ${m.title}`} effect={`Queries that use METRIC(${m.metric.name}) stop working. The concept page stays.`} />
            </>}>
            <p className="max-w-prose leading-relaxed">{m.definition}</p>
            <MetricCard metric={m.metric} />
          </Panel>
        ))
      )}
      {more}
      {can('query') && <Saved />}
      {term !== null && <OpenForm kind="metric" to="/metrics" context={{ concept: term || undefined }} />}
    </SectionPage>
  );
}

/** Answers somebody kept. Nothing is shown before there is one. */
function Saved() {
  const { results } = useApi<{ results: SavedResult[] }>('/api/results');
  return results.length > 0 && <section className="flex flex-col gap-3"><h2 className="text-base font-medium">Saved results</h2><All /></section>;
}
