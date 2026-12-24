import { expect, test } from 'bun:test';
import { parseSearch, patch, stringifySearch } from './search';

test('reads and writes addresses as plain text', () => {
  const search = '?id=5&held_in=a&held_in=b&new=';
  expect(parseSearch(search)).toEqual({ id: '5', held_in: ['a', 'b'], new: '' });
  expect(stringifySearch(parseSearch(search))).toBe(search);
});

test('leaves out what is set to nothing', () => {
  expect(stringifySearch(patch({ q: 'a', source: 'erp' } as { q?: string; source?: string }, { q: '' }))).toBe('?source=erp');
});
