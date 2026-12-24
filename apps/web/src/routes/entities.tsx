import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { url } from '@/lib/api';
import { text } from '@/lib/search';
import Page from '@/pages/entities';

export const Route = createFileRoute('/entities')({
  validateSearch: v.object({ set: text, type: text, state: text, list: text, source: text, q: text, read: text }),
  loaderDeps: ({ search }) => ({ set: search.set, type: search.type }),
  loader: ({ context: { queryClient }, deps: { set, type } }) =>
    set
      ? load(queryClient, '/api/entity-sets', url('/api/entity-sets/members', { iri: set }), url('/api/knowledge/links', { list: set }), '/api/entity-types')
      : load(queryClient, type ? `/api/entity-types/${encodeURIComponent(type)}` : '/api/entity-types'),
  component: Page,
});
