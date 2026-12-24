import type { QueryClient } from '@tanstack/react-query';
import { query, type Route } from '@/lib/api';

/** Reads what a page shows before it is opened, also when the pointer only rests on its link. */
export const load = (client: QueryClient, ...paths: Route[]) => Promise.all(paths.map((path) => client.ensureQueryData(query<unknown>(path))));
