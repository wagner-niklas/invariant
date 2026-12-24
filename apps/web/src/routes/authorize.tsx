import { createFileRoute } from '@tanstack/react-router';
import * as v from 'valibot';
import Page from '@/pages/authorize';

export const Route = createFileRoute('/authorize')({
  // Everything that the other program asks for goes back to the server as it came.
  validateSearch: v.looseObject({}),
  component: Page,
});
