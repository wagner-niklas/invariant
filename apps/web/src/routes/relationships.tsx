import { createFileRoute } from '@tanstack/react-router';
import { load } from '@/lib/load';
import Page from '@/pages/relationships';

export const Route = createFileRoute('/relationships')({
  loader: ({ context }) => load(context.queryClient, '/api/data'),
  component: Page,
});
