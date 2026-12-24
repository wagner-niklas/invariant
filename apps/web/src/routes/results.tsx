import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { text } from '@/lib/search';
import Page from '@/pages/results';

export const Route = createFileRoute('/results')({
  validateSearch: v.object({ id: text }),
  loaderDeps: ({ search }) => ({ id: search.id }),
  loader: ({ context, deps }) => load(context.queryClient, deps.id ? `/api/results/${encodeURIComponent(deps.id)}` : '/api/results'),
  component: Page,
});
