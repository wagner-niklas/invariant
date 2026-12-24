import { createFileRoute } from '@tanstack/react-router';
import Page from '@/pages/conformance';

export const Route = createFileRoute('/conformance')({
  component: Page,
});
