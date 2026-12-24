import { expect, test } from 'bun:test';
import { certificateInfo, hostProblem, HTTPS, httpsProblem } from './source-address';

test('a service needs https, except on the same machine', () => {
  for (const ok of ['', 'https://adb-1.2.azuredatabricks.net', ' https://x.example/ ', 'http://localhost:8080', 'http://127.0.0.1:9']) expect(httpsProblem(ok)).toBe('');
  for (const bad of ['adb-1.2.azuredatabricks.net', 'http://adb-1.2.azuredatabricks.net', 'http://localhost.example.com', 'http://192.168.1.20', 'localhost:8080']) expect(httpsProblem(bad)).toBe(HTTPS);
});

test('a host is only a name or an IP address', () => {
  for (const ok of ['', 'localhost', 'db.internal', '192.168.1.20', '::1', 'fe80::1']) expect(hostProblem(ok)).toBe('');
  expect(hostProblem('https://db.internal')).toContain('without a protocol');
  expect(hostProblem('db.internal:5432')).toContain('port');
});

test('the check of the certificate is announced where it will happen', () => {
  for (const kind of ['postgres', 'mysql', 'sqlserver']) {
    expect(certificateInfo(kind, { host: '192.168.1.20' })).toContain('certificate');
    expect(certificateInfo(kind, { host: 'localhost' })).toBe('');
    expect(certificateInfo(kind, { host: 'db.internal', tls: 'off' })).toBe('');
    expect(certificateInfo(kind, { host: 'db.internal', tls_ca: '/etc/ca.pem' })).toBe('');
  }
  expect(certificateInfo('mysql', { host: 'db' })).toContain('certificate');
  expect(certificateInfo('postgres', { host: 'db' })).toBe('');
  expect(certificateInfo('postgres', { url: 'postgres://a@db.internal:5432/erp' })).toContain('certificate');
  expect(certificateInfo('postgres', { url: 'postgres://a@db.internal/erp?sslmode=disable' })).toBe('');
  expect(certificateInfo('postgres', {})).toBe('');
  expect(certificateInfo('databricks', { host: 'https://adb-1.2.azuredatabricks.net' })).toBe('');
});
