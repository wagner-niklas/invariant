// Theme preference: 'system' (default), 'light' or 'dark'. data-theme always holds the resolved
// value. Imported first by main.tsx so it applies before the app renders.
import { create } from 'zustand';
import { persist } from 'zustand/middleware';

export type ThemePreference = 'system' | 'light' | 'dark';
interface State { preference: ThemePreference; osDark: boolean }
const KEY = 'inv.theme';
const os = matchMedia('(prefers-color-scheme: dark)');

const useStore = create<State>()(persist((): State => ({ preference: 'system', osDark: os.matches }), { name: KEY, partialize: ({ preference }) => ({ preference }) }));
const resolve = ({ preference, osDark }: State) => (preference === 'system' ? (osDark ? 'dark' : 'light') : preference);
const setTheme = (preference: ThemePreference) => useStore.setState({ preference });

export function useTheme() {
  return { preference: useStore((s) => s.preference), resolved: useStore(resolve), setTheme };
}

const apply = (state: State) => document.documentElement.setAttribute('data-theme', resolve(state));
apply(useStore.getState());
useStore.subscribe(apply);
os.addEventListener('change', () => useStore.setState({ osDark: os.matches }));
// Another browser tab changed it.
window.addEventListener('storage', (e) => { if (e.key === KEY) void useStore.persist.rehydrate(); });
