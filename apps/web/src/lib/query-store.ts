// What the Query page holds while you look at another tab or page. The text you wrote also
// survives a reload; results stay in memory only.
import { create } from 'zustand';
import { createJSONStorage, persist } from 'zustand/middleware';
import type { Problem, QueryResult, SparqlResult } from '@/lib/types';

export type Language = 'sql' | 'sparql';
export interface QueryText { q: string; /** The parameters as JSON. */ p: string }
interface QueryRun { pending: boolean; result: QueryResult | SparqlResult | null; error: string; /** Where the error is, and corrections. */ problem?: Problem; /** What was run. */ about: { query: string; params: unknown } | null; /** Ends it, also at the sources. */ stop?: () => void }
interface State {
  texts: Partial<Record<Language, QueryText>>;
  runs: Partial<Record<Language, QueryRun>>;
  language: Language;
  /** Counts replaced texts, for fields that keep their own state. */
  loaded: number;
}
const EMPTY: State = { texts: {}, runs: {}, language: 'sql', loaded: 0 };
export const NOT_RUN: QueryRun = { pending: false, result: null, error: '', about: null };

export const useQueryStore = create<State>()(persist(() => EMPTY, { name: 'inv.query', storage: createJSONStorage(() => sessionStorage), partialize: ({ texts, language }) => ({ texts, language }) }));
const { setState: set, getState: read } = useQueryStore;

export const setText = (language: Language, text: QueryText) => set((s) => ({ texts: { ...s.texts, [language]: text } }));
const setRun = (language: Language, run: QueryRun | undefined) => set((s) => ({ runs: { ...s.runs, [language]: run } }));
export const setLanguage = (language: Language) => set({ language });

/** Puts another query into the editor; the last result was not about it. */
export function loadText(language: Language, text: QueryText) {
  setText(language, text);
  setRun(language, undefined);
  set((s) => ({ loaded: s.loaded + 1 }));
}

/** Marks a run as started. Its outcome counts only while no other run or sign-out replaced it. */
export function startRun(language: Language, about: QueryRun['about']) {
  // Another run takes the place of this one, which nobody waits for any more.
  read().runs[language]?.stop?.();
  const waiting = new AbortController();
  const run: QueryRun = { ...NOT_RUN, pending: true, about, stop: () => { waiting.abort(); finish({}); } };
  const finish = (outcome: Partial<QueryRun>) => { if (read().runs[language] === run) setRun(language, { ...run, pending: false, stop: undefined, ...outcome }); };
  setRun(language, run);
  return { finish, signal: waiting.signal };
}

/** Queries that ran, newest first. Kept in this browser until you sign out. */
export interface Recent extends QueryText { language: Language; at: number }
export const useRecent = create<{ all: Recent[] }>()(persist(() => ({ all: [] as Recent[] }), { name: 'inv.query.recent' }));
export const remember = (language: Language, text: QueryText) => useRecent.setState(({ all }) => ({ all: [{ ...text, language, at: Date.now() }, ...all.filter((r) => r.language !== language || r.q.trim() !== text.q.trim())].slice(0, 40) }));

/** Results belong to who is signed in; signing out on purpose also drops the text. */
export function forget({ texts = false } = {}) {
  set(texts ? { ...EMPTY, loaded: read().loaded + 1 } : { runs: {} });
  if (texts) useRecent.setState({ all: [] });
}
