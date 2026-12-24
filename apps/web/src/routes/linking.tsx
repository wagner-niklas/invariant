import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { url } from '@/lib/api';
import { text } from '@/lib/search';
import Page from '@/pages/linking';

export const Route = createFileRoute('/linking')({
  validateSearch: v.object({ list: text, provider: text }),
  loaderDeps: ({ search }) => ({ list: search.list, provider: search.provider }),
  loader: ({ context: { queryClient }, deps: { list, provider } }) =>
    list && provider ? load(queryClient, url('/api/knowledge/links', { list, provider })) : load(queryClient, '/api/entity-types', '/api/knowledge/providers'),
  component: Page,
});
