import { createFileRoute } from '@tanstack/react-router';
import { load } from '@/lib/load';
import Page from '@/pages/revisions';

export const Route = createFileRoute('/revisions')({
  loader: ({ context }) => load(context.queryClient, '/api/revisions'),
  component: Page,
});
