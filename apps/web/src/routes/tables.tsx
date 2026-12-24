import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { text } from '@/lib/search';
import Page from '@/pages/tables';

export const Route = createFileRoute('/tables')({
  validateSearch: v.object({ view: text, source: text, table: text, show: text, short: text, q: text }),
  loaderDeps: ({ search }) => ({ words: search.view === 'words' }),
  loader: ({ context, deps }) => load(context.queryClient, '/api/data', ...(deps.words ? (['/api/glossary'] as const) : [])),
  component: Page,
});
