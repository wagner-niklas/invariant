import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { text } from '@/lib/search';
import Page from '@/pages/metrics';

export const Route = createFileRoute('/metrics')({
  validateSearch: v.object({ term: text }),
  loader: ({ context }) => load(context.queryClient, '/api/metrics', '/api/results'),
  component: Page,
});
