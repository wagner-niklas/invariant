import { useQuery } from '@tanstack/react-query';
import { createContext, use, useEffect, useMemo, type ReactNode } from 'react';
import { query, refresh, subscribe, useApi } from '@/lib/api';
import type { Me, Scope, Status } from '@/lib/types';

interface Session { me: Me; status: Status; base: string; can: (scope: Scope) => boolean; signOut: () => void }
const Context = createContext<Session | null>(null);

/** Who is signed in, what they may do, and the state of the server, kept live. */
export function SessionProvider({ me, onSignOut, children }: { me: Me; onSignOut: () => void; children: ReactNode }) {
  const initial = useApi<Status>('/api/status');
  const status = useQuery(query<Status>('/api/status')).data ?? initial;
  useEffect(() => {
    let timer = 0;
    // One change often sends several events; the pause turns them into one refresh.
    const stop = subscribe(() => { clearTimeout(timer); timer = window.setTimeout(refresh, 250); });
    return () => { clearTimeout(timer); stop(); };
  }, []);
  const value = useMemo<Session>(() => ({
    me, status, base: status.base_iri, signOut: onSignOut,
    can: (scope) => me.scopes.includes('admin') || me.scopes.includes(scope),
  }), [me, status, onSignOut]);
  return <Context value={value}>{children}</Context>;
}

export function useSession() {
  const session = use(Context);
  if (!session) throw new Error('useSession needs a signed-in session');
  return session;
}
