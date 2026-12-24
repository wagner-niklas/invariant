import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { text } from '@/lib/search';
import Page from '@/pages/search';

export const Route = createFileRoute('/search')({
  validateSearch: v.object({ q: text }),
  component: Page,
});
