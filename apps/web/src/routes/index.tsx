import { createFileRoute } from '@tanstack/react-router';
import { load } from '@/lib/load';
import Page from '@/pages/overview';

export const Route = createFileRoute('/')({
  loader: ({ context }) => load(context.queryClient, '/api/layers', '/api/activity'),
  component: Page,
});
