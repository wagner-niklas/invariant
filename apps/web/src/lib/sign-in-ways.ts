/** One of several ways to sign in to a source, with the secrets and settings that belong to it alone. */
export interface Way { value: string; label: string; about: string; secrets: string[]; settings?: string[]; /** Those of them that may stay empty. */ optional?: string[] }
type Values = Record<string, string>;

const needed = (way: Way, keys: string[] = []) => keys.filter((k) => !way.optional?.includes(k));

/** The way whose secrets are stored; the first one otherwise. */
export const wayOf = (ways: Way[], stored: string[]): string => (ways.find((w) => needed(w, w.secrets).every((s) => stored.includes(s))) ?? ways[0])?.value ?? '';

/** The settings and secrets a way still needs. */
export const missing = (way: Way, settings: Values, entered: Values, stored: string[]): string[] => [
  ...needed(way, way.settings).filter((k) => !settings[k]?.trim()),
  ...needed(way, way.secrets).filter((k) => !entered[k]?.trim() && !stored.includes(k)),
];

/** Whether a setting is of use: it belongs to this way, or to none. */
export const applies = (key: string, way: Way | undefined, ways: Way[] = []): boolean => !!way?.settings?.includes(key) || !ways.some((w) => w.settings?.includes(key));

/** What to send: what was entered for this way, and an empty text for each stored secret of the others, which deletes it. */
export function secretsFor(way: Way, ways: Way[], entered: Values, stored: string[]): Values {
  const others = ways.flatMap((w) => w.secrets).filter((s) => !way.secrets.includes(s) && stored.includes(s));
  // Spaces around a token come from copying it; in a passphrase, which is optional, they may be meant.
  const text = (key: string) => (way.optional?.includes(key) ? entered[key]! : entered[key]!.trim());
  return Object.fromEntries([...way.secrets.filter((s) => entered[s]?.trim()).map((s) => [s, text(s)]), ...others.map((s) => [s, ''])]);
}
