import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { text } from '@/lib/search';
import Page from '@/pages/domains';

export const Route = createFileRoute('/domains')({
  validateSearch: v.object({ d: text }),
  loader: ({ context }) => load(context.queryClient, '/api/domains'),
  component: Page,
});
