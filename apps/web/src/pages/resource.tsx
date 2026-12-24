import { getRouteApi, useRouterState, Link } from '@tanstack/react-router';
import { GraphStar, BookOpen } from 'lucide-react';
import { useEffect } from 'react';
import { useSession } from '@/app/session';
import { CopyLine } from '@/components/code';
import { THINGS, ThingActions, useThing } from '@/components/edit-thing';
import { Downloads, EntityView } from '@/components/entity-view';
import { Page, PageHeader } from '@/components/page';
import { Places } from '@/components/places';
import { Statements } from '@/components/statements';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { url, useApi } from '@/lib/api';
import { shortIri } from '@/lib/iri';
import type { EntityPage, Resource } from '@/lib/types';

function labelOf(r: Resource) {
  for (const list of Object.values(r.graphs ?? {})) for (const s of list) {
    if ((!s.s || s.s === r.iri) && /#label$|#prefLabel$|\/title$/.test(s.p) && s.o.type === 'literal') return s.o.value;
  }
  return null;
}

const route = getRouteApi('/resource');

export default function ResourceRoute() {
  const iri = route.useSearch().iri ?? '';
  return iri ? <Thing key={iri} iri={iri} /> : <Page><PageHeader title="Resource" description="No IRI given." /></Page>;
}

/** An entity has a page of its own; everything else shows its statements. */
function Thing({ iri }: { iri: string }) {
  const { entity } = useApi<{ entity: EntityPage | null }>(url('/api/entity', { iri }));
  return entity ? <EntityView e={entity} /> : <ResourceView iri={iri} />;
}

function ResourceView({ iri }: { iri: string }) {
  const { base } = useSession();
  const hash = useRouterState({ select: (s) => s.location.hash });
  const thing = useThing(iri);
  const r = useApi<Resource>(url('/api/resource', { iri }));
  useEffect(() => {
    if (!hash) return;
    try { document.getElementById(decodeURIComponent(hash))?.scrollIntoView(); } catch { /* The fragment may contain a literal percent sign. */ }
  }, [hash]);
  return (
    <Page>
      <PageHeader title={thing?.name || r.entity?.label || labelOf(r) || shortIri(iri, base)} description={thing?.description} meta={<>{thing && <Badge variant="secondary">{THINGS[thing.kind]}</Badge>}<Places iri={iri} name={thing?.name || shortIri(iri, base)} /></>} actions={<>
        <ThingActions thing={thing} />
        {thing?.kind === 'glossary' && <Button title="Opens all concepts" asChild variant="outline"><Link to="/concepts"><BookOpen />Concepts</Link></Button>}
        {thing?.kind === 'dictionary' && <Button title="Opens the entries of this list" asChild variant="outline"><Link to="/entities" search={{ set: iri }}><BookOpen />Entries</Link></Button>}
        {thing?.kind !== 'glossary' && <Button title="Shows what surrounds it in the graph" asChild variant="outline"><Link to="/graph" search={{ focus: iri }}><GraphStar />Neighbourhood</Link></Button>}
        <Downloads iri={iri} />
      </>} />
      <CopyLine label="IRI" text={iri} />
      <Statements resource={{ ...r, iri }} />
    </Page>
  );
}
