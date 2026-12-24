import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { many, text } from '@/lib/search';
import Page from '@/pages/concepts';

export const Route = createFileRoute('/concepts')({
  validateSearch: v.object({ iri: text, edit: text, new: text, title: text, values: text, source: text, held_in: many }),
  loaderDeps: ({ search }) => ({ iri: search.iri, edit: search.edit !== undefined }),
  loader: ({ context: { queryClient, can }, deps: { iri, edit } }) => {
    if (!iri) return load(queryClient, '/api/pages');
    if (!edit) return load(queryClient, '/api/rules', '/api/data', '/api/sources');
    return can('review') ? load(queryClient, '/api/data', '/api/entity-sets', '/api/pages') : undefined;
  },
  component: Page,
});
