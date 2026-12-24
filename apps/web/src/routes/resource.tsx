import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { url } from '@/lib/api';
import { text } from '@/lib/search';
import Page from '@/pages/resource';

export const Route = createFileRoute('/resource')({
  validateSearch: v.object({ iri: text, tab: text }),
  loaderDeps: ({ search }) => ({ iri: search.iri ?? '' }),
  loader: ({ context, deps }) => load(context.queryClient, url('/api/entity', { iri: deps.iri })),
  component: Page,
});
