import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import { oneOf } from '@/lib/search';
import Page from '@/pages/query';

export const Route = createFileRoute('/query')({
  validateSearch: v.object({ lang: oneOf(['sql', 'sparql']) }),
  component: Page,
});
