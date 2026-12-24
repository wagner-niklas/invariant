import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { url } from '@/lib/api';
import { text } from '@/lib/search';
import Page from '@/pages/asset';

export const Route = createFileRoute('/asset')({
  validateSearch: v.object({ iri: text }),
  loaderDeps: ({ search }) => ({ iri: search.iri ?? '' }),
  loader: ({ context, deps }) => load(context.queryClient, '/api/data', url('/api/asset-page', { iri: deps.iri }), url('/api/sources', { table: deps.iri })),
  component: Page,
});
