import { createFileRoute } from '@tanstack/react-router';
import Page from '@/pages/access';

export const Route = createFileRoute('/access')({
  component: Page,
});
