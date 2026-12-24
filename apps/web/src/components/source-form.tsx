// Connecting a source, or changing how it is connected.
import { useState } from 'react';
import { toast } from 'sonner';
import { SubmitButton, useAction } from '@/components/action';
import { CsvUpload } from '@/components/csv';
import { Choice, FormField, onSubmit } from '@/components/form';
import { Notice } from '@/components/page';
import { Button } from '@/components/ui/button';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible';
import { FieldDescription, FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { post, refresh } from '@/lib/api';
import { splitList } from '@/lib/format';
import { addressHint, addressProblem, certificateInfo } from '@/lib/source-address';
import { applies, missing, secretsFor, wayOf, type Way } from '@/lib/sign-in-ways';
import type { Source, SourceConfig } from '@/lib/types';

type Setting = [key: string, label: string, placeholder?: string, options?: { value: string; label: string }[]];
/** `more` are optional, and under the advanced settings. */
interface Kind { title: string; settings: Setting[]; more?: Setting[]; secrets: [key: string, label: string][]; /** Where only one of several ways to sign in is used. */ ways?: Way[]; note: string }
/** Kinds that cost money for as long as their warehouse works. */
export const PAID = ['databricks', 'snowflake'];
const TLS: Setting[] = [
  ['tls', 'Encryption', undefined, [
    { value: 'auto', label: 'Automatic: on, except on this machine' }, { value: 'verify', label: 'On, check the certificate' },
    { value: 'unverified', label: 'On, accept any certificate' }, { value: 'off', label: 'Off' },
  ]],
  ['tls_ca', 'CA certificate file on the server (if the certificate is private)', '/etc/ssl/database-ca.pem'],
];
const MOST: Setting = ['most_rows', 'Most rows one question may bring here (10,000,000 if empty, 0 for no limit)'];
const KEEP: Setting[] = [['cache_seconds', 'How long an answer may be used again, in seconds (30 if empty, 0 for never)'], MOST];
/** What a source that is paid by use may be asked. All of it is optional. */
const COSTS: Setting[] = [
  ['cache_seconds', 'How long an answer may be used again, in seconds (300 if empty, 0 for never)'],
  MOST,
  ['daily_minutes', 'Most query time per day, in minutes (no limit if empty)'],
  ['statement_minutes', 'Longest single query, in minutes (10 if empty, 0 for the limit of the source)'],
  ['search_minutes', 'Longest search for relationships, in minutes (no limit if empty)'],
];
export const KINDS: Record<string, Kind> = {
  postgres: {
    title: 'PostgreSQL',
    settings: [['url', 'Connection URL (no password)', 'postgres://reader@db.internal:5432/erp'], ['host', 'Host (instead of URL)'], ['port', 'Port', '5432'], ['database', 'Database'], ['user', 'User']],
    more: [['run_as', 'Whose rights questions have: "user" for the database role named like the address of whoever asks (the account above if empty)'], ...TLS, ...KEEP],
    secrets: [['password', 'Password']],
    note: 'Use a role that can only read. Invariant also runs every statement in a read-only transaction and generates SELECT only.',
  },
  mysql: {
    title: 'MySQL or MariaDB',
    settings: [
      ['host', 'Host', 'db.internal'], ['port', 'Port', '3306'], ['database', 'Database (empty for all)'], ['user', 'User'],
    ],
    more: [...TLS, ...KEEP],
    secrets: [['password', 'Password']],
    note: 'Use a user who can only read. Invariant also runs every statement in a read-only transaction and generates SELECT only.',
  },
  sqlserver: {
    title: 'SQL Server or Azure SQL',
    settings: [
      ['host', 'Host', 'db.internal'], ['port', 'Port', '1433'], ['database', 'Database', 'sales'], ['user', 'User'],
    ],
    more: [...TLS, ...KEEP],
    secrets: [['password', 'Password']],
    note: 'Use a user who can only read: SQL Server has no read-only transactions. Invariant generates SELECT only. Sign in is with a SQL Server user and password.',
  },
  sqlite: {
    title: 'SQLite',
    settings: [['path', 'Database file on the server', '/data/shop.db']],
    secrets: [],
    note: 'The file is opened read-only and never changed. Column types come from the values stored; a column that mixes types is read as text.',
  },
  snowflake: {
    title: 'Snowflake',
    settings: [
      ['account', 'Account', 'myorg-myaccount'], ['database', 'Database', 'ANALYTICS'], ['warehouse', 'Warehouse', 'COMPUTE_WH'], ['role', 'Role', 'READER'], ['user', 'User'],
      ['oauth_token_url', 'Token URL of the identity provider', 'https://login.example.com/oauth2/token'], ['oauth_scope', 'Scope (may stay empty)', 'session:role:READER'],
    ],
    more: COSTS,
    secrets: [['private_key', 'Private key (PEM)'], ['private_key_passphrase', 'Passphrase of the private key (only if it has one)'], ['token', 'Programmatic access token'], ['client_id', 'Client ID'], ['client_secret', 'Client secret']],
    ways: [
      { value: 'key', label: 'Key pair', about: 'The public key is stored with the Snowflake user. Good for lasting use.', settings: ['user'], secrets: ['private_key', 'private_key_passphrase'], optional: ['private_key_passphrase'] },
      { value: 'token', label: 'Programmatic access token', about: 'Made in Snowflake for one user, and expires. Quick to try out.', secrets: ['token'] },
      { value: 'oauth', label: 'OAuth (your identity provider)', about: 'An application signs in at your identity provider, not a person.', settings: ['oauth_token_url', 'oauth_scope'], secrets: ['client_id', 'client_secret'], optional: ['oauth_scope'] },
    ],
    note: 'Queries run on the warehouse and use its credits. Limits are under the advanced settings. Let the warehouse suspend itself after a minute. Grant the role USAGE and SELECT only. A name in lowercase needs double quotes.',
  },
  databricks: {
    title: 'Databricks',
    settings: [['host', 'Workspace URL', 'https://adb-1234567890.12.azuredatabricks.net'], ['warehouse_id', 'SQL warehouse ID'], ['catalogs', 'Catalogs (comma-separated, empty for all)']],
    more: COSTS,
    secrets: [['token', 'Personal access token'], ['client_id', 'Client ID'], ['client_secret', 'Client secret']],
    ways: [
      { value: 'token', label: 'Personal access token', about: 'Usually belongs to one person and has their rights. Quick to try out.', secrets: ['token'] },
      { value: 'oauth', label: 'OAuth (service principal)', about: 'Belongs to an application, not to a person. Better for lasting use.', secrets: ['client_id', 'client_secret'] },
    ],
    note: 'Discovery reads Unity Catalog; queries run on the SQL warehouse and cost money there. Limits are under the advanced settings. Let the warehouse stop itself after a few minutes. Grant the account USE and SELECT only.',
  },
  lakehouse: {
    title: 'Lakehouse files',
    settings: [['path', 'Folder on the server (Parquet, CSV, NDJSON)', '/data/lake'], ['catalog', 'Catalog name', 'lake']],
    secrets: [],
    note: 'Each subfolder is a schema and each file a table. An optional _meta.json gives comments and keys. Files are read, never written.',
  },
  csv: {
    title: 'Files (CSV, Excel, Parquet)',
    settings: [['keep_days', 'Delete earlier versions after this many days (kept if empty)'], ['keep_versions', 'Most versions of a table (no limit if empty)'], ['cache_seconds', 'How long an answer may be used again, in seconds (3600 if empty, 0 for never)']],
    secrets: [],
    note: 'Each file is a table, and each upload a version of it. Earlier versions that are too old are deleted for good. The one in use always stays.',
  },
  rdf_endpoint: {
    title: 'SPARQL endpoint',
    settings: [['endpoint', 'Endpoint URL', 'https://query.example.org/sparql'], ['class_limit', 'Classes to read, the largest first', '100']],
    secrets: [],
    note: 'Classes and properties are read with SELECT queries only.',
  },
};

const idFrom = (title: string) => title.toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^_+|_+$/g, '').replace(/^[^a-z]+/, '');

export function SourceForm({ source, onDone }: { source: Source | null; onDone: (id: string) => void }) {
  const c = source?.config;
  const [kind, setKind] = useState(c?.kind ?? 'postgres');
  const [title, setTitle] = useState(c?.title ?? '');
  const [ownId, setOwnId] = useState<string | null>(c?.id ?? null);
  const [settings, setSettings] = useState<Record<string, string>>(c?.settings ?? {});
  const [secrets, setSecrets] = useState<Record<string, string>>({});
  const [stored, setStored] = useState(source?.secrets_set ?? []);
  const [chosenWay, setChosenWay] = useState<string | null>(null);
  const [domain, setDomain] = useState(c?.domain ?? '');
  const [schemaDomains, setSchemaDomains] = useState(Object.entries(c?.schema_domains ?? {}).map(([a, b]) => `${a}=${b}`).join(', '));
  const [schemas, setSchemas] = useState((c?.schemas ?? []).join(', '));
  const [advanced, setAdvanced] = useState(() => (KINDS[c?.kind ?? '']?.more ?? []).some(([key]) => c?.settings?.[key]));
  const [error, setError] = useState('');
  /** Fields that were left once: nobody is corrected while typing. */
  const [left, setLeft] = useState<string[]>([]);
  const { run, pending } = useAction();
  const k: Kind = KINDS[kind] ?? { title: kind, settings: [], secrets: [], note: '' };
  const id = ownId ?? idFrom(title);
  const way = k.ways?.find((w) => w.value === (chosenWay ?? wayOf(k.ways!, stored)));

  const inUse = k.settings.filter(([key]) => applies(key, way, k.ways));
  const own = ([key]: Setting) => !!way?.settings?.includes(key);
  const wrong = inUse.map(([key]) => key).filter((key) => addressProblem(kind, key, settings[key] ?? ''));
  const certificate = certificateInfo(kind, settings);

  function save() {
    setError('');
    if (wrong.length) { setLeft([...left, ...wrong]); setError('Correct the marked address first.'); return; }
    if (!/^[a-z][a-z0-9_]*$/.test(id)) { setAdvanced(true); setError('Enter a source ID under Advanced settings. It starts with a letter and uses only lowercase letters, numbers and underscores.'); return; }
    const lacking = way ? [...inUse, ...k.secrets].filter(([key]) => missing(way, settings, secrets, stored).includes(key)).map(([, label]) => label) : [];
    if (lacking.length) { setError(`To sign in, enter: ${lacking.join(', ')}.`); return; }
    const pick = (keys: [key: string, ...rest: unknown[]][], from: Record<string, string>, trim: boolean) => Object.fromEntries(keys.map(([key]) => [key, trim ? (from[key] ?? '').trim() : from[key]]).filter(([, v]) => v));
    const config: SourceConfig = {
      id, kind, title: title.trim() || id, selected_tables: c ? c.selected_tables : [], excluded_columns: c?.excluded_columns ?? [], domain: domain.trim() || 'default', schemas: splitList(schemas),
      schema_domains: Object.fromEntries(splitList(schemaDomains).map((part) => part.split('=').map((x) => x.trim())).filter(([a, b]) => a && b)),
      settings: pick([...inUse, ...(k.more ?? [])], settings, true),
    };
    void run(() => post<Source>('/api/sources', { config, secrets: way ? secretsFor(way, k.ways!, secrets, stored) : pick(k.secrets, secrets, false) }), {
      onFail: setError,
      onDone: (state) => {
        if (!state.connected) { setError(`Saved, but the connection failed: ${state.error}`); setOwnId(id); setStored(state.secrets_set); void refresh(); return; }
        toast.success(c ? `Connected to ${config.title}` : `Connected to ${config.title}. Choose the tables you want to use.`);
        // The page of a new source opens next and has to find it in the list.
        void refresh().then(() => onDone(id));
      },
    });
  }

  const type = <FormField label="Type"><Choice title="What kind of system it is" value={kind} onValueChange={(v) => { setKind(v); setChosenWay(null); setLeft([]); setError(''); }} disabled={!!c} className="w-full" options={Object.entries(KINDS).map(([value, v]) => ({ value, label: v.title }))} /></FormField>;
  const field = ([key, label, placeholder, options]: Setting) => (
    <FormField key={key} label={label} hint={addressHint(kind, key)} problem={left.includes(key) ? addressProblem(kind, key, settings[key] ?? '') : ''}>
      {options ? <Choice title="Choose one" value={settings[key] ?? options[0]!.value} onValueChange={(v) => setSettings({ ...settings, [key]: v })} className="w-full" options={options} />
        : <Input value={settings[key] ?? ''} placeholder={placeholder} onBlur={() => setLeft([...left, key])} onChange={(e) => setSettings({ ...settings, [key]: e.target.value })} />}
    </FormField>
  );
  // Files are chosen first; the source around them comes by itself.
  if (!c && kind === 'csv') return <div className="grid gap-7">{type}<CsvUpload onDone={onDone} /></div>;
  return (
    <form onSubmit={onSubmit(save)}><FieldGroup>
      <FormField label="Name"><Input required autoFocus={!c} value={title} onChange={(e) => setTitle(e.target.value)} /></FormField>
      {type}
      {inUse.filter((s) => !own(s)).map(field)}
      {way && <FormField label="Sign in with" hint={way.about}><Choice title="One of these is needed, not all" value={way.value} onValueChange={(v) => { setChosenWay(v); setError(''); }} className="w-full" options={k.ways!} /></FormField>}
      {inUse.filter(own).map(field)}
      {k.secrets.filter(([key]) => !way || way.secrets.includes(key)).map(([key, label]) => (
        <FormField key={key} label={label}><Input type="password" autoComplete="new-password" placeholder={stored.includes(key) ? 'Stored. Leave empty to keep it.' : 'Can be replaced later, never read back'} value={secrets[key] ?? ''} onChange={(e) => setSecrets({ ...secrets, [key]: e.target.value })} /></FormField>
      ))}
      {certificate && <Notice>{certificate}</Notice>}
      {k.note && <FieldDescription>{k.note}</FieldDescription>}
      <Collapsible open={advanced} onOpenChange={setAdvanced}>
        <CollapsibleTrigger asChild><Button title="Limits and other things that are rarely needed" type="button" variant="ghost" size="sm" className="-ml-3">{advanced ? 'Hide' : 'Show'} advanced settings</Button></CollapsibleTrigger>
        <CollapsibleContent className="pt-3"><FieldGroup>
          {k.more?.map(field)}
          <FormField label="Source ID" hint="The first part of every table name in SQL."><Input className="font-mono" value={id} disabled={!!c} onChange={(e) => setOwnId(e.target.value)} /></FormField>
          <FormField label="Default domain"><Input value={domain} onChange={(e) => setDomain(e.target.value)} /></FormField>
          {kind !== 'csv' && <><FormField label="Domains per schema"><Input placeholder="schema=domain, schema=domain" value={schemaDomains} onChange={(e) => setSchemaDomains(e.target.value)} /></FormField>
          <FormField label="Schemas to read"><Input placeholder="Empty for all" value={schemas} onChange={(e) => setSchemas(e.target.value)} /></FormField></>}
        </FieldGroup></CollapsibleContent>
      </Collapsible>
      {error && <Notice tone="error">{error}</Notice>}
      <SubmitButton title={c ? 'Saves the changes and connects again' : 'Saves it and connects. Only reads, never writes.'} pending={pending} className="self-start">{c ? 'Save and reconnect' : 'Add and connect'}</SubmitButton>
    </FieldGroup></form>
  );
}
