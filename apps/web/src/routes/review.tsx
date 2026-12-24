import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { url } from '@/lib/api';
import { text } from '@/lib/search';
import Page from '@/pages/review';

export const Route = createFileRoute('/review')({
  validateSearch: v.object({ status: text, id: text, kind: text }),
  loaderDeps: ({ search }) => ({ id: search.id }),
  loader: ({ context, deps }) => (deps.id ? load(context.queryClient, url('/api/proposals', { id: deps.id })) : undefined),
  component: Page,
});
