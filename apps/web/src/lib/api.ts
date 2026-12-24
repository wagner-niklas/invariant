// API client. Signing in starts a session in a cookie that scripts cannot read; the browser
// sends it along to this origin by itself.
import { QueryClient, useSuspenseQueries, useSuspenseQuery } from '@tanstack/react-query';
import type { Paths } from '@/lib/openapi';
import type { Problem } from '@/lib/types';

export type { Paths, Schemas } from '@/lib/openapi';

type Method = 'get' | 'post' | 'put' | 'delete';
/** Served, but described by standards of their own rather than by openapi.json. */
type Standard<M extends Method> = M extends 'post' ? '/mcp' | '/api/oauth/consent' : M extends 'get' ? `/api/oauth/request?${string}` : never;
type With<M extends Method> = { [P in keyof Paths]: M extends keyof Paths[P] ? P : never }[keyof Paths];
type Filled<P extends string> = P extends `${infer Before}{${string}}${infer After}` ? `${Before}${string}${Filled<After>}` : P;
/** A path that the server serves with this method, with its parts filled in and any query. */
export type Route<M extends Method = 'get'> = { [P in With<M>]: Filled<P> | `${Filled<P>}?${string}` }[With<M>] | Standard<M>;

export class ApiError extends Error {
  constructor(readonly status: number, message: string, /** What is wrong with a query, and where. */ readonly problem?: Problem) { super(message); }
}

interface Options { method?: string; body?: unknown; headers?: Record<string, string>; signal?: AbortSignal }

/** A request as whoever is signed in. Throws ApiError with the server's message when it fails. */
export async function request(path: string, { method, body, headers = {}, signal }: Options = {}): Promise<Response> {
  const raw = body instanceof Blob || body instanceof ArrayBuffer || typeof body === 'string';
  const res = await fetch(path, {
    method: method ?? (body === undefined ? 'GET' : 'POST'),
    headers: {
      ...(body !== undefined && !raw ? { 'Content-Type': 'application/json' } : {}),
      ...headers,
    },
    body: body === undefined ? undefined : raw ? (body as BodyInit) : JSON.stringify(body),
    signal,
  });
  if (res.ok) return res;
  if (res.status === 401) window.dispatchEvent(new CustomEvent('inv:unauthorized'));
  const text = await res.text();
  let message = text || res.statusText, problem: Problem | undefined;
  try { ({ error: message = message, problem } = JSON.parse(text)); } catch { /* plain text */ }
  throw new ApiError(res.status, message, problem);
}

export async function api<T = unknown>(path: Route<Method>, options?: Options): Promise<T> {
  const res = await request(path, options);
  return (res.headers.get('content-type') ?? '').includes('json') ? res.json() : (res.text() as Promise<T>);
}
export const get = <T>(path: Route, signal?: AbortSignal) => api<T>(path, { signal });
export const post = <T = unknown>(path: Route<'post'>, body: unknown = {}, signal?: AbortSignal) => api<T>(path, { method: 'POST', body, signal });
export const put = <T = unknown>(path: Route<'put'>, body: unknown = {}) => api<T>(path, { method: 'PUT', body });
export const del = <T = unknown>(path: Route<'delete'>) => api<T>(path, { method: 'DELETE' });

/** A path with its query string; empty values are left out. */
export function url<P extends string>(path: P, params: Record<string, string | null | undefined>): P | `${P}?${string}` {
  const query = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) if (value) query.set(key, value);
  const text = query.toString();
  return text ? `${path}?${text}` : path;
}

// Cached reads. The key is the path; live events refetch whatever is on screen.

export const queryClient = new QueryClient({
  defaultOptions: { queries: { staleTime: 5_000, retry: (count, error) => !(error instanceof ApiError) && count < 2, refetchOnWindowFocus: false } },
});

/** `live: false` keeps costly or stable reads out of the live refresh. */
export const query = <T>(path: Route, { live = true } = {}) => ({
  queryKey: [path] as const,
  queryFn: ({ signal }: { signal: AbortSignal }) => get<T>(path, signal),
  meta: { live },
});

/** Reads a path and suspends until it is there; errors go to the page's error screen. */
export function useApi<T>(path: Route, options?: { live?: boolean }): T {
  return useSuspenseQuery(query<T>(path, options)).data;
}

/** Several reads at once, without one waiting for another. */
export function useApis<T extends unknown[]>(...paths: { [K in keyof T]: Route }): T {
  return useSuspenseQueries({ queries: (paths as string[]).map((path) => query<unknown>(path as Route)) }).map((r) => r.data) as T;
}

export const refresh = () => queryClient.invalidateQueries({ predicate: (q) => q.meta?.live !== false });

interface LiveEvent { type: string }

/** Server-sent events over fetch, which tries again when the server was away. */
export function subscribe(onEvent: (event: LiveEvent) => void) {
  const controller = new AbortController();
  (async () => {
    while (!controller.signal.aborted) {
      try {
        const res = await fetch('/api/events', { signal: controller.signal });
        if (!res.ok || !res.body) throw new Error(String(res.status));
        const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
        let buffer = '';
        for (;;) {
          const { value, done } = await reader.read();
          if (done) break;
          buffer += value;
          let end;
          while ((end = buffer.indexOf('\n\n')) >= 0) {
            const data = buffer.slice(0, end).split('\n').filter((l) => l.startsWith('data:')).map((l) => l.slice(5).trim()).join('\n');
            buffer = buffer.slice(end + 2);
            if (data) { try { onEvent(JSON.parse(data)); } catch { /* keep-alive */ } }
          }
        }
      } catch { if (controller.signal.aborted) return; }
      await new Promise((resolve) => setTimeout(resolve, 3000));
    }
  })();
  return () => controller.abort();
}
