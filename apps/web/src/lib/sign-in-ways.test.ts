import { expect, test } from 'bun:test';
import { applies, missing, secretsFor, wayOf, type Way } from './sign-in-ways';

const token: Way = { value: 'token', label: 'Token', about: '', secrets: ['token'] };
const oauth: Way = { value: 'oauth', label: 'OAuth', about: '', secrets: ['client_id', 'client_secret'] };
const ways = [token, oauth];

test('the way in use is the one whose secrets are stored', () => {
  expect(wayOf(ways, [])).toBe('token');
  expect(wayOf(ways, ['client_id', 'client_secret'])).toBe('oauth');
  expect(wayOf(ways, ['client_id'])).toBe('token');
});

test('a way needs all of its secrets, entered now or before', () => {
  expect(missing(oauth, {}, { client_id: 'a', client_secret: ' ' }, [])).toEqual(['client_secret']);
  expect(missing(oauth, {}, { client_id: 'a' }, ['client_secret'])).toEqual([]);
});

test('changing the way deletes what the other one stored', () => {
  expect(secretsFor(oauth, ways, { token: 'old', client_id: 'a', client_secret: 'b' }, ['token'])).toEqual({ client_id: 'a', client_secret: 'b', token: '' });
  expect(secretsFor(token, ways, {}, ['token'])).toEqual({});
});

test('a way can have settings of its own, and parts that may stay empty', () => {
  const key: Way = { value: 'key', label: 'Key', about: '', secrets: ['private_key', 'passphrase'], settings: ['user'], optional: ['passphrase'] };
  const url: Way = { ...oauth, settings: ['url', 'scope'], optional: ['scope'] };
  const all = [key, token, url];
  expect(wayOf(all, ['private_key'])).toBe('key');
  expect(missing(key, {}, { private_key: 'k' }, [])).toEqual(['user']);
  expect(missing(url, {}, {}, [])).toEqual(['url', 'client_id', 'client_secret']);
  expect(['database', 'user', 'url'].filter((k) => applies(k, key, all))).toEqual(['database', 'user']);
  expect(applies('host', undefined)).toBe(true);
  expect(secretsFor(key, all, { private_key: ' k ', passphrase: ' p ' }, ['token'])).toEqual({ private_key: 'k', passphrase: ' p ', token: '' });
});
