import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { text } from '@/lib/search';
import Page from '@/pages/export';

export const Route = createFileRoute('/export')({
  validateSearch: v.object({ domain: text }),
  loader: ({ context }) => load(context.queryClient, '/api/revisions', '/api/layers', '/api/domains'),
  component: Page,
});
