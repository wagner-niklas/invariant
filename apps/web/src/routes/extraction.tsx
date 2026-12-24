import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { text } from '@/lib/search';
import Page from '@/pages/extraction';

export const Route = createFileRoute('/extraction')({
  validateSearch: v.object({ show: text, source: text, table: text }),
  loader: ({ context }) => load(context.queryClient, '/api/data'),
  component: Page,
});
