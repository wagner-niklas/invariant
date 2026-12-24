// How the tables of all sources belong together: which are connected, what was found, and what
// it means for the things in them.
import { Meanings } from '@/components/meanings';
import { FoundRelationships, RelationshipCount, RelationshipsInUse } from '@/components/relationships';
import { NoTables, SectionPage } from '@/components/section-page';
import { useApi } from '@/lib/api';
import type { Catalog } from '@/lib/types';

export default function RelationshipsPage() {
  const { sources, assets } = useApi<Catalog>('/api/data');
  const tables = assets.filter((a) => a.kind === 'table' && a.selected).length;
  return (
    <SectionPage tab="/relationships" description="Which column holds the keys of another table, also between systems. Queries use them to put tables together.">
      {tables ? <><RelationshipCount sources={sources} tables={tables} /><RelationshipsInUse /><FoundRelationships /><Meanings /></> : <NoTables>Connect a source and choose its tables. Then Invariant finds how they belong together.</NoTables>}
    </SectionPage>
  );
}
