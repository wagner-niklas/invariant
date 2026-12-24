import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { load } from '@/lib/load';
import { text } from '@/lib/search';
import Page from '@/pages/ontology';

export const Route = createFileRoute('/ontology')({
  validateSearch: v.object({ new: text, concept: text, domain: text }),
  loader: ({ context }) => load(context.queryClient, '/api/semantic-resources'),
  component: Page,
});
