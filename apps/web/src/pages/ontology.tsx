import { getRouteApi, Link } from '@tanstack/react-router';
import { BookUp, Plus } from 'lucide-react';
import { useSession } from '@/app/session';
import { OpenForm, useCreate } from '@/components/create/create';
import { DataTable } from '@/components/data-table';
import { SectionPage } from '@/components/section-page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { useApi } from '@/lib/api';
import { shortIri, resourceLink } from '@/lib/iri';
import type { SemanticResource } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const LABELS: Record<string, string> = {
  concept: 'Concept', class: 'Class', entity: 'Entity', object_property: 'Object property',
  datatype_property: 'Datatype property', annotation_property: 'Annotation property', property: 'Property',
};

const route = getRouteApi('/ontology');

export default function Ontology() {
  const search = route.useSearch();
  const { resources } = useApi<{ resources: SemanticResource[] }>('/api/semantic-resources');
    return <>{search.new !== undefined && <OpenForm kind="resource" to="/ontology" context={{ kind: search.new || undefined, concept: search.concept, domain: search.domain }} />}<List resources={resources} /></>;
}

function List({ resources }: { resources: SemanticResource[] }) {
  const { base, can } = useSession();
  const create = useCreate();
  return (
    <SectionPage tab="/ontology" description="The formal side of your vocabulary, for tools that read OWL and SKOS."
      actions={<div className="flex flex-wrap gap-2">
        {can('publish') && <Button title="Classes, terms and lists that you have already" variant="outline" onClick={() => create('ontology')}><BookUp />Upload ontology</Button>}
        {can('review') && <Button title="For what concepts and entities cannot say" onClick={() => create('resource')}><Plus />New class or property</Button>}
      </div>}>
      <DataTable rows={resources} rowId={(r) => r.iri} sort={{ id: 'label' }} pageSize={50} searchLabel="Filter resources" search={(r) => `${r.label} ${r.iri}`} empty="No resources found."
        filters={[{ id: 'type', label: 'Type', options: [{ value: '', label: 'All types' }, ...Object.entries(LABELS).filter(([role]) => role !== 'concept').map(([value, label]) => ({ value, label }))], match: (r, v) => r.roles.includes(v) }]}
        columns={[
          { id: 'label', title: 'Resource', value: (r) => r.label, cell: (r) => <><Link {...resourceLink(r.iri)} className="link">{r.label}</Link><Tip text={r.iri}><div className="text-muted-foreground text-xs wrap-anywhere">{shortIri(r.iri, base)}</div></Tip></> },
          { id: 'types', title: 'Types', value: (r) => r.roles.map((role) => LABELS[role] ?? role).join(', '), cell: (r) => <span className="flex flex-wrap gap-1">{r.roles.map((role) => <Badge title="What it is in the formal model" variant="secondary" key={role}>{LABELS[role] ?? role}</Badge>)}</span> },
        ]} />
    </SectionPage>
  );
}
