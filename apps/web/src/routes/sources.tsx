import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { url } from '@/lib/api';
import { text } from '@/lib/search';
import Page from '@/pages/sources';

export const Route = createFileRoute('/sources')({
  validateSearch: v.object({ source: text }),
  loaderDeps: ({ search }) => ({ source: search.source }),
  loader: ({ context, deps }) => (deps.source ? load(context.queryClient, '/api/data', url('/api/sources', { source: deps.source })) : load(context.queryClient, '/api/data')),
  component: Page,
});
