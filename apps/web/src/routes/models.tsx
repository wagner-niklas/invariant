import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { text } from '@/lib/search';
import Page from '@/pages/models';

export const Route = createFileRoute('/models')({
  validateSearch: v.object({ provider: text }),
  loader: ({ context }) => load(context.queryClient, '/api/llm/providers', '/api/sources'),
  component: Page,
});
