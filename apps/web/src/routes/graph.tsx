import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { text } from '@/lib/search';
import Page from '@/pages/graph';

export const Route = createFileRoute('/graph')({
  validateSearch: v.object({ domain: text, focus: text, detail: text, layer: text, from: text, to: text, view: text, mode: text, open: text }),
  component: Page,
});
