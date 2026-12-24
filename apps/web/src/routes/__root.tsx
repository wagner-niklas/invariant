import type { QueryClient } from '@tanstack/react-query';
import { createRootRouteWithContext } from '@tanstack/react-router';
import { Shell } from '@/app/shell';
import type { Scope } from '@/lib/types';

/** What every route is given. A loader reads only what this person may read. */
export interface RouterContext { queryClient: QueryClient; can: (scope: Scope) => boolean }

export const Route = createRootRouteWithContext<RouterContext>()({ component: Shell });
