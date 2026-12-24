import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { text } from '@/lib/search';
import Page from '@/pages/rules';

export const Route = createFileRoute('/rules')({
  validateSearch: v.object({ target: text }),
  loader: ({ context }) => load(context.queryClient, '/api/rules'),
  component: Page,
});
