// What a page keeps in its address. It stays plain text (?id=5&held_in=a&held_in=b), so
// bookmarks and links from elsewhere read as they are written.
import * as v from 'valibot';

export function parseSearch(search: string): Record<string, string | string[]> {
  const found: Record<string, string | string[]> = {};
  for (const [key, value] of new URLSearchParams(search)) {
    const before = found[key];
    found[key] = before === undefined ? value : [...(Array.isArray(before) ? before : [before]), value];
  }
  return found;
}

export function stringifySearch(search: Record<string, unknown>): string {
  const query = new URLSearchParams();
  for (const [key, value] of Object.entries(search))
    for (const one of Array.isArray(value) ? value : [value]) if (one !== undefined && one !== null) query.append(key, String(one));
  const text = query.toString();
  return text ? `?${text}` : '';
}

/** A part of the address that may be missing. What cannot be read counts as missing. */
export const text = v.fallback(v.optional(v.string()), undefined);
export const oneOf = <const T extends readonly string[]>(values: T) => v.fallback(v.optional(v.picklist(values)), undefined);
export const many = v.fallback(v.optional(v.union([v.array(v.string()), v.pipe(v.string(), v.transform((one) => [one]))])), undefined);

/** The address with some parts set anew. An empty one leaves it. */
export type Patch<S> = Partial<Record<keyof S, string | null | undefined>>;
export function patch<S extends object>(search: S, more: Patch<S>): S {
  return { ...search, ...Object.fromEntries(Object.entries(more).map(([key, value]) => [key, value || undefined])) };
}
