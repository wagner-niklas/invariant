// The pages are the files in src/routes. The server answers their paths with the app
// (is_ui_route in crates/api/src/web.rs), and a test there fails for a page it does not know.
import { createRouter, Navigate, RouterProvider, useRouterState } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { RouteError } from '@/app/shell';
import { PageSkeleton } from '@/components/loading';
import { queryClient } from '@/lib/api';
import { parseSearch, stringifySearch } from '@/lib/search';
import { routeTree } from '@/routeTree.gen';

/** The page someone is going to, in the shape of what comes. */
function Pending() {
  const { pathname, searchStr } = useRouterState({ select: (s) => s.location });
  return <PageSkeleton path={pathname} search={searchStr} />;
}

const router = createRouter({
  routeTree,
  context: { queryClient, can: () => false },
  parseSearch,
  stringifySearch,
  // Reading starts when the pointer rests on a link; TanStack Query decides what is still fresh.
  defaultPreload: 'intent',
  defaultPreloadStaleTime: 0,
  // The page before stays until the next one is read; only a slow one shows its outline.
  defaultPendingMs: 200,
  defaultPendingMinMs: 300,
  defaultPendingComponent: Pending,
  defaultErrorComponent: RouteError,
  defaultNotFoundComponent: () => <Navigate to="/" replace />,
  scrollRestoration: true,
});

declare module '@tanstack/react-router' {
  interface Register { router: typeof router }
  /** What one page hands to the next without putting it in the address. */
  interface HistoryState { sql?: string; sparql?: string; only?: string[]; refresh?: string[] }
}

export function Router() {
  const { can } = useSession();
  return <RouterProvider router={router} context={{ can }} />;
}
