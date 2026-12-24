// What can be told about the address of a source before anything is asked. The server has the last word.

const isLocal = (host: string) => /^(localhost|127(\.\d+){3}|\[?::1\]?)$/i.test(host);

function parsed(text: string): URL | null {
  try { return new URL(text); } catch { return null; }
}

export const HTTPS = 'The address must start with https://, except on the same machine.';

/** What is wrong with the address of a service; empty if nothing is. */
export function httpsProblem(text: string): string {
  const value = text.trim();
  if (!value) return '';
  const url = parsed(value);
  if (url?.protocol === 'https:' || (url?.protocol === 'http:' && isLocal(url.hostname))) return '';
  return HTTPS;
}

/** What is wrong with the host of a database; empty if nothing is. */
export function hostProblem(text: string): string {
  const value = text.trim();
  if (value.includes('/')) return 'Enter only the name or IP address, without a protocol or path.';
  if (/^[^:]+:\d+$/.test(value)) return 'Enter the port in its own field.';
  return '';
}

const SERVICES = ['databricks.host', 'snowflake.oauth_token_url'];
const DATABASES = ['postgres.host', 'mysql.host', 'sqlserver.host'];

export function addressProblem(kind: string, key: string, value: string): string {
  const field = `${kind}.${key}`;
  return SERVICES.includes(field) ? httpsProblem(value) : DATABASES.includes(field) ? hostProblem(value) : '';
}

/** What to know about a field before anything is entered. */
export const addressHint = (kind: string, key: string) => (SERVICES.includes(`${kind}.${key}`) ? HTTPS : undefined);

/** What happens with a database elsewhere while the encryption is left to Invariant; empty where nothing is to say. */
export function certificateInfo(kind: string, settings: Record<string, string>): string {
  if (!DATABASES.includes(`${kind}.host`)) return '';
  if ((settings.tls || 'auto') !== 'auto' || settings.tls_ca?.trim()) return '';
  const url = kind === 'postgres' ? parsed(settings.url?.trim() ?? '') : null;
  if (url?.searchParams.has('sslmode')) return '';
  const host = settings.host?.trim() || url?.hostname || '';
  if (!host || isLocal(host)) return '';
  // PostgreSQL in another container: encrypted only if it offers that.
  if (kind === 'postgres' && !/[.:]/.test(host)) return '';
  return 'The connection will be encrypted and the certificate of the database checked. If it has a private certificate or none, on your own network too, enter its CA file or change Encryption under the advanced settings.';
}
