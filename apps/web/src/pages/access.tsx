import { ArrowUpRight, Download, KeyRound, UserPlus } from 'lucide-react';
import { useQuery } from '@tanstack/react-query';
import { useState } from 'react';
import { useSession } from '@/app/session';
import { ActionButton, SubmitButton, useAction } from '@/components/action';
import { CheckLabel, Choice, FormField, onSubmit, SidePanel } from '@/components/form';
import { FieldGroup, FieldLegend, FieldSet } from '@/components/ui/field';
import { Code, CodeView, CopyLine } from '@/components/code';
import { Details, Notice, Panel } from '@/components/page';
import { Owners } from '@/components/owners';
import { SectionPage } from '@/components/section-page';
import { ToolTester } from '@/components/tool-tester';
import { Badge } from '@/components/ui/badge';
import { Loading, PanelLines } from '@/components/loading';
import { Button } from '@/components/ui/button';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible';
import { Input } from '@/components/ui/input';
import { DataTable } from '@/components/data-table';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { ApiError, del, post, put, query, request, useApi } from '@/lib/api';
import { download, fmtDate, fmtTime } from '@/lib/format';
import type { Scope } from '@/lib/types';

const SCOPES: [Scope, string][] = [['read', 'Look up and describe'], ['query', 'SQL, SPARQL and export'], ['review', 'Decide proposals'], ['publish', 'Publish, roll back and import'], ['admin', 'Everything, including sources, keys and tokens']];
const EXPIRY = [{ value: '30', label: '30 days' }, { value: '90', label: '90 days' }, { value: '365', label: '1 year' }, { value: '', label: 'No expiry' }];
interface Token { id: string; name: string; prefix: string; kind: string; scopes: Scope[]; created_at: string; created_by: string; expires_at: string | null; last_used_at: string | null; revoked_at: string | null; origin: string; active: boolean }

export default function Access() {
  const { can } = useSession();
  return (
    <SectionPage tab="/access" description="Who may use Invariant: assistants, other programs and people.">
      <Plugins />
      <Connect />
      <Tools />
      <ToolTester />
      <Password />
      {can('admin') && <><People /><Owners /><Tokens /><SignIns /></>}
    </SectionPage>
  );
}

const providers = {
  chatgpt: { name: 'ChatGPT', url: 'https://chatgpt.com/plugins', destination: 'Plugins', host: 'chatgpt.com' },
  claude: { name: 'Claude', url: 'https://claude.ai/customize', destination: 'Customize → Plugins', host: 'claude.ai' },
} as const;
type Provider = keyof typeof providers;
interface PluginsInfo {
  chatgpt: string | null;
  claude: string | null;
  valid_origin: boolean;
  cloud_candidate: boolean;
}

function Plugins() {
  const { status, can } = useSession();
  const { data: info, error } = useQuery({ ...query<PluginsInfo>('/api/plugins'), retry: false });
  if (error) return <Notice title="Plugin setup is unavailable">{error instanceof ApiError && error.status === 404
    ? 'Restart the Invariant server with the updated version to enable ChatGPT and Claude plugins.'
    : error.message}</Notice>;
  if (!info) return <Loading><PanelLines /></Loading>;
  return (
    <Panel title="Connect an assistant">
      {!info.cloud_candidate && <p className="text-muted-foreground">
        Plugins use <Code>{status.public_url}</Code>. Cloud access requires a public HTTPS address.
        {can('admin') && <> Set <Code>INVARIANT_PUBLIC_URL</Code> and restart before sharing.</>}
      </p>}
      <div className="divide-y">
        <ProviderSetup provider="chatgpt" info={info} />
        <ProviderSetup provider="claude" info={info} />
      </div>
      {can('admin') && <Details label="Team links">
        <p className="mb-3 text-muted-foreground">Paste a shared plugin link to let your team connect directly.</p>
        <div className="grid gap-4 md:grid-cols-2">
          {(['chatgpt', 'claude'] as const).map((provider) => (
            <TeamLink key={provider + info[provider]} provider={provider} info={info} />
          ))}
        </div>
      </Details>}
    </Panel>
  );
}

function PluginDownload({ provider, info, onDownload }: { provider: Provider; info: PluginsInfo; onDownload?: () => void }) {
  const label = info.cloud_candidate ? 'Download ZIP' : 'Download local ZIP';
  return (
    <ActionButton title="Downloads the plugin as a ZIP file" icon={<Download />} disabled={!info.valid_origin} aria-label={`${label} for ${providers[provider].name}`}
      action={async () => (await request(`/api/plugins/${provider}`)).blob()}
      onDone={(blob) => { download(`invariant-${provider}.zip`, blob, 'application/zip'); onDownload?.(); }}>
      {label}
    </ActionButton>
  );
}

function ProviderSetup({ provider, info }: { provider: Provider; info: PluginsInfo }) {
  const { name, url, destination } = providers[provider];
  const link = info[provider];
  const [downloaded, setDownloaded] = useState(false);
  return (
    <section aria-label={name} className="flex flex-wrap items-center justify-between gap-2 py-3 first:pt-0 last:pb-0">
      <div>
        <h3 className="font-medium">{name}</h3>
        {!link && downloaded && <p role="status" className="text-muted-foreground">Upload the ZIP under {destination} and approve access.</p>}
      </div>
      {link ? (
        <Button title={`Opens ${name} in a new tab to connect it`} asChild><a href={link} target="_blank" rel="noopener noreferrer">Connect with {name}<ArrowUpRight /></a></Button>
      ) : (
        <div className="flex flex-wrap gap-2">
          <PluginDownload provider={provider} info={info} onDownload={() => setDownloaded(true)} />
          <Button title={`Opens ${name} in a new tab`} className="sm:min-w-36" variant={downloaded ? 'default' : 'outline'} asChild>
            <a href={url} target="_blank" rel="noopener noreferrer">Open {name}<ArrowUpRight /></a>
          </Button>
        </div>
      )}
    </section>
  );
}

function TeamLink({ provider, info }: { provider: Provider; info: PluginsInfo }) {
  const { name, host } = providers[provider];
  const link = info[provider];
  const path = `/api/plugins/${provider}` as const;
  const [value, setValue] = useState(link ?? '');
  const { run, pending } = useAction();
  const save = () => run(() => put(path, { url: value.trim() }), { success: value.trim() ? 'Team link saved' : 'Team link removed' });
  return (
    <form className="flex w-full flex-col gap-2" onSubmit={onSubmit(save)}>
      <FormField label={`${name} plugin link`} hint={link ? 'Clear the field and save to remove this shortcut.' : undefined}>
        <Input type="url" required={!link} placeholder={`https://${host}/…`} value={value} onChange={(e) => setValue(e.target.value)} />
      </FormField>
      <div className="flex flex-wrap gap-2">
        <SubmitButton title="The link that everybody here connects with" pending={pending} disabled={value.trim() === (link ?? '')}>{value.trim() || !link ? 'Save link' : 'Remove link'}</SubmitButton>
        {link && <PluginDownload provider={provider} info={info} />}
      </div>
    </form>
  );
}

function Connect() {
  const { status, can } = useSession();
  const endpoint = `${status.public_url}/mcp`;
  const config = JSON.stringify({ mcpServers: { invariant: { type: 'http', url: endpoint, headers: { Authorization: 'Bearer <token>' } } } }, null, 2);
  return (
    <Panel title="Other MCP clients">
      <Tabs defaultValue="oauth">
        <TabsList><TabsTrigger title="You sign in here and allow the connection" value="oauth">OAuth</TabsTrigger><TabsTrigger title="A command for Claude Code" value="claude">Claude Code</TabsTrigger><TabsTrigger title="For programs that cannot sign in" value="token">Token</TabsTrigger></TabsList>
        <TabsContent value="oauth" className="pt-2"><CopyLine label="MCP address" text={endpoint} /></TabsContent>
        <TabsContent value="claude" className="pt-2"><CodeView wrap language="bash" title="Terminal" code={`claude mcp add --transport http invariant ${endpoint}`} /></TabsContent>
        <TabsContent value="token" className="flex flex-col gap-2 pt-2">
          <CodeView language="json" title="mcp.json" code={config} />
          <p className="text-muted-foreground">{can('admin') ? 'Use a token' : 'Ask an administrator for a token'} with read and query scopes.</p>
        </TabsContent>
      </Tabs>
    </Panel>
  );
}

/** Power BI and others read tables, views and types as from a PostgreSQL database. */
function Tools() {
  const { status, can } = useSession();
  const pg = status.postgres;
  const host = pg?.here_only ? 'localhost' : new URL(status.public_url).hostname;
  if (!pg) return can('admin') ? (
    <Panel title="Power BI and other database tools" description="They can read your tables and views as from a PostgreSQL database. This is off.">
      <p className="text-muted-foreground">Set <Code>INVARIANT_PG_ADDR</Code>, for example to <Code>127.0.0.1:5433</Code>, and restart. Other computers also need a certificate; <Code>invariant --help</Code> lists the settings.</p>
    </Panel>
  ) : null;
  return (
    <Panel title="Power BI and other database tools" description="Choose PostgreSQL as the kind of database. It is read-only, and shows what the token may see.">
      <CopyLine label="Server" text={`${host}:${pg.port}`} />
      <p className="text-muted-foreground">The database is <Code>invariant</Code> for all sources, or the short name of one, such as {status.sources.slice(0, 3).map((s, i) => <span key={s.config.id}>{i > 0 && ', '}<Code>{s.config.id}</Code></span>)}. Any user name works. The password is a token with the query scope{!can('admin') && ', which an administrator issues'}.</p>
      {!pg.encrypted && <p className="text-muted-foreground">{pg.here_only ? 'Only programs on this machine can connect. ' : ''}Switch off “encrypted connection” in the tool.</p>}
    </Panel>
  );
}

function Rights({ value, onChange }: { value: Scope[]; onChange: (scopes: Scope[]) => void }) {
  return (
    <FieldSet><FieldLegend variant="label">It may</FieldLegend><FieldGroup data-slot="checkbox-group">
      {SCOPES.map(([scope, text]) => <CheckLabel title={text} key={scope} checked={value.includes(scope)} onCheckedChange={(on) => onChange(on ? [...value, scope] : value.filter((s) => s !== scope))}><span className="w-14 font-medium">{scope}</span><span className="text-muted-foreground">{text}</span></CheckLabel>)}
    </FieldGroup></FieldSet>
  );
}

const Scopes = ({ scopes, active }: { scopes: Scope[]; active: boolean }) => <span className="flex flex-wrap gap-1">{scopes.map((s) => <Badge title={SCOPES.find(([scope]) => scope === s)?.[1]} key={s} variant={s === 'admin' && active ? 'warning' : 'secondary'}>{s}</Badge>)}</span>;

interface Account { id: string; email: string; name: string; scopes: Scope[]; created_at: string; created_by: string; signed_in_at: string | null; waiting: boolean; asks: boolean; you: boolean }
interface Accounts { accounts: Account[]; storage: { encrypted: boolean; shared: boolean; locked: string[] } }

function AccountForm({ account, onLink, onDone }: { account: Account | null; onLink: (email: string, link: string) => void; onDone: () => void }) {
  const [email, setEmail] = useState('');
  const [scopes, setScopes] = useState<Scope[]>(account?.scopes.length ? account.scopes : ['read', 'query']);
  const { run, pending } = useAction();
  const save = () => account
    ? run(() => put(`/api/accounts/${account.id}`, { scopes }), { success: account.asks ? `${account.name} can sign in now` : 'Rights changed', onDone })
    : run(() => post<{ link: string; account: Account }>('/api/accounts', { email, scopes }), { onDone: (r) => { onLink(r.account.email, r.link); onDone(); } });
  return (
    <form onSubmit={onSubmit(save)}><FieldGroup>
      {!account && <FormField label="Email"><Input type="email" required autoFocus value={email} onChange={(e) => setEmail(e.target.value)} /></FormField>}
      <Rights value={scopes} onChange={setScopes} />
      <SubmitButton title={account ? 'Counts at once, also for the assistants they approved' : 'Creates the account and a link to choose a password'} pending={pending} disabled={!scopes.length} className="self-start">{account?.asks ? 'Let in' : account ? 'Save' : 'Create invitation'}</SubmitButton>
    </FieldGroup></form>
  );
}

function People() {
  const { accounts, storage } = useApi<Accounts>('/api/accounts');
  // null: a new person. undefined: closed.
  const [editing, setEditing] = useState<Account | null | undefined>();
  const [link, setLink] = useState<{ email: string; link: string; days: number } | null>(null);
  return (
    <>
      {storage.locked.length > 0 && <Notice tone="error" title={`The ${storage.locked.join(' and the ')} cannot be read`}>They were encrypted with another key. Restart with the right <Code>INVARIANT_SECRET_KEY</Code>, or enter them again.</Notice>}
      {storage.shared && !storage.encrypted && <Notice tone="warning">Passwords of sources and API keys are stored unencrypted. Set <Code>INVARIANT_SECRET_KEY</Code> and restart.</Notice>}
      <Panel flush title="People" actions={<Button title="Creates an account and a link to choose a password" size="sm" onClick={() => setEditing(null)}><UserPlus />Invite</Button>}>
        {accounts.some((a) => a.asks) && <div className="border-b p-4"><Notice tone="warning" title="Waiting to be let in">
          <p>Anyone can ask with any email address. Let in only people you know asked.</p>
          {accounts.filter((a) => a.asks).map((a) => <div key={a.id} className="mt-2 flex flex-wrap items-center justify-between gap-2">
            <span><span className="font-medium">{a.name}</span> <span className="text-muted-foreground">{a.email}, asked {fmtTime(a.created_at)}</span></span>
            <span className="flex gap-1">
              <Button title="Choose what they may do" size="sm" onClick={() => setEditing(a)}>Let in</Button>
              <ActionButton title="The request is deleted" size="sm" variant="ghost" action={() => del(`/api/accounts/${a.id}`)} success="Refused">Refuse</ActionButton>
            </span>
          </div>)}
        </Notice></div>}
        {link && <div className="border-b p-4"><Notice tone="success" title={`Send this link to ${link.email}`}><p>It works once, for {link.days === 1 ? 'a day' : `${link.days} days`}, and is not shown again.</p><CopyLine label="Link" text={link.link} /></Notice></div>}
        {accounts.length ? <DataTable bare rows={accounts.filter((a) => !a.asks)} rowId={(a) => a.id} searchLabel="Find a person" search={(a) => `${a.name} ${a.email} ${a.scopes.join(' ')}`} columns={[
          { id: 'name', title: 'Name', value: (a) => a.name || a.email, cell: (a) => <><div className="font-medium">{a.name || a.email}</div>{a.name && <div className="text-muted-foreground text-xs">{a.email}</div>}</> },
          { id: 'scopes', title: 'Scopes', cell: (a) => <Scopes scopes={a.scopes} active /> },
          { id: 'signed_in', title: 'Last sign-in', value: (a) => a.signed_in_at, cell: (a) => (a.waiting ? 'Invited' : a.signed_in_at ? fmtTime(a.signed_in_at) : 'Never') },
          { id: 'actions', title: '', className: 'text-right', cell: (a) => (a.you ? <span className="text-muted-foreground text-xs">You</span> : <span className="-my-1.5 flex justify-end">
            <Button title="What this person may do" size="sm" variant="ghost" onClick={() => setEditing(a)}>Rights</Button>
            <ActionButton title="A link to choose a new password. The old password works until then." size="sm" variant="ghost" action={() => post<{ link: string; days: number }>(`/api/accounts/${a.id}/link`)} onDone={(r) => setLink({ email: a.email, ...r })}>New link</ActionButton>
            <ActionButton title="Asks first. The account is deleted." size="sm" variant="ghost" action={() => del(`/api/accounts/${a.id}`)} success="Removed" ask={{ title: `Remove ${a.name || a.email}?`, description: 'They are signed out, and the assistants they approved are disconnected. Tokens they issued for programs keep working until you revoke them.', confirmLabel: 'Remove', destructive: true }}>Remove</ActionButton>
          </span>) },
        ]} /> : <p className="text-muted-foreground p-4">Nobody has an account yet.</p>}
      </Panel>
      <SidePanel open={editing !== undefined} onOpenChange={(open) => { if (!open) setEditing(undefined); }} title={editing ? `${editing.asks ? 'Let in' : 'Rights of'} ${editing.name || editing.email}` : 'Invite a person'}>
        {editing !== undefined && <AccountForm key={editing?.id ?? 'new'} account={editing} onLink={(email, to) => setLink({ email, link: to, days: 7 })} onDone={() => setEditing(undefined)} />}
      </SidePanel>
    </>
  );
}

function Password() {
  const { me } = useSession();
  const [current, setCurrent] = useState('');
  const [password, setPassword] = useState('');
  const { run, pending } = useAction();
  if (me.origin !== 'session') return null;
  const change = () => run(() => post('/api/auth/change-password', { current, password }), { success: 'Password changed. Other browsers are signed out.', onDone: () => { setCurrent(''); setPassword(''); } });
  return (
    <Panel title="Your password" description={me.email ?? undefined}>
      <Details label="Change it">
        <form className="max-w-sm" onSubmit={onSubmit(change)}><FieldGroup>
          <FormField label="Current password"><Input type="password" autoComplete="current-password" required value={current} onChange={(e) => setCurrent(e.target.value)} /></FormField>
          <FormField label="New password" hint="At least 8 characters."><Input type="password" autoComplete="new-password" required minLength={8} value={password} onChange={(e) => setPassword(e.target.value)} /></FormField>
          <SubmitButton title="Also signs out your other browsers and assistants" pending={pending} className="self-start">Change password</SubmitButton>
        </FieldGroup></form>
      </Details>
    </Panel>
  );
}

/** Who signed in, who failed to, and who changed what somebody may do. */
function SignIns() {
  const { events } = useApi<{ events: { at: string; kind: string; message: string }[] }>('/api/auth/events');
  return (
    <Panel flush title="Sign-in records">
      {events.length ? <DataTable bare rows={events.map((e, i) => ({ ...e, id: events.length - i }))} rowId={(e) => String(e.id)} searchLabel="Find a record" search={(e) => e.message} columns={[
        { id: 'at', title: 'When', value: (e) => e.at, cell: (e) => fmtTime(e.at) },
        { id: 'message', title: 'What happened', cell: (e) => e.message },
      ]} /> : <p className="text-muted-foreground p-4">Nothing yet.</p>}
    </Panel>
  );
}

function IssueToken() {
  const [name, setName] = useState('');
  const [scopes, setScopes] = useState<Scope[]>(['read', 'query']);
  const [days, setDays] = useState('90');
  const [issued, setIssued] = useState<{ name: string; token: string } | null>(null);
  const { run, pending } = useAction();
  const issue = () => run(() => post<{ token: string }>('/api/tokens', { name: name.trim(), scopes, ttl_days: days ? Number(days) : null }), { onDone: ({ token }) => { setIssued({ name: name.trim(), token }); setName(''); } });
  return (
    <CollapsibleContent className="flex flex-col gap-4 border-b px-4 py-4">
      <form onSubmit={onSubmit(issue)}><FieldGroup>
        <div className="grid gap-5 sm:grid-cols-[1fr_10rem]">
          <FormField label="Who or what will use it"><Input required value={name} onChange={(e) => setName(e.target.value)} /></FormField>
          <FormField label="Expires after"><Choice title="When the token stops working by itself" className="w-full" value={days} onValueChange={setDays} options={EXPIRY} /></FormField>
        </div>
        <Rights value={scopes} onChange={setScopes} />
        <SubmitButton title="Creates the token. It is shown once." pending={pending} disabled={!scopes.length} icon={<KeyRound />} className="self-start">Issue token</SubmitButton>
      </FieldGroup></form>
      {issued && <Notice tone="success" title={`Copy the token for ${issued.name} now`}><p>Only a hash is stored, so it cannot be shown again.</p><CopyLine label="Token" text={issued.token} /></Notice>}
    </CollapsibleContent>
  );
}

function Tokens() {
  const { me } = useSession();
  const [open, setOpen] = useState(false);
  const { tokens } = useApi<{ tokens: Token[] }>('/api/tokens');
  return (
    <Collapsible open={open} onOpenChange={setOpen}>
      <Panel flush title="Tokens" actions={
        <CollapsibleTrigger asChild>
          <Button title={open ? 'Close the form' : 'A token for a program or an assistant'} size="sm" variant={open ? 'outline' : 'default'}>{open ? 'Close form' : <><KeyRound />New token</>}</Button>
        </CollapsibleTrigger>
      }>
        <IssueToken />
        <DataTable bare rows={tokens.filter((t) => t.kind !== 'refresh')} rowId={(t) => String(t.id)} rowClassName={(t) => (t.active ? undefined : 'text-muted-foreground')} searchLabel="Find a token" search={(t) => `${t.name} ${t.prefix} ${t.scopes.join(' ')} ${t.created_by}`}
          filters={[{ id: 'state', label: 'State', options: [{ value: '', label: 'All tokens' }, { value: 'active', label: 'Active' }, { value: 'ended', label: 'Revoked or expired' }], match: (t, v) => t.active === (v === 'active') }]}
          columns={[
            { id: 'name', title: 'Name', value: (t) => t.name, cell: (t) => <><div className="font-medium">{t.name}</div><div className="text-muted-foreground text-xs"><span className="font-mono">{t.prefix}…</span>{t.origin.startsWith('oauth') && ' · Assistant'}</div></> },
            { id: 'scopes', title: 'Scopes', cell: (t) => <Scopes scopes={t.scopes} active={t.active} /> },
            { id: 'created', title: 'Created', value: (t) => t.created_at, cell: (t) => <>{fmtTime(t.created_at)}<div className="text-muted-foreground text-xs">by {t.created_by}</div></> },
            { id: 'used', title: 'Last used', value: (t) => t.last_used_at, cell: (t) => (t.last_used_at ? fmtTime(t.last_used_at) : 'Never') },
            { id: 'expires', title: 'Expires', value: (t) => t.revoked_at ?? t.expires_at, cell: (t) => (t.revoked_at ? `Revoked ${fmtTime(t.revoked_at)}` : t.expires_at ? fmtDate(t.expires_at) : 'Never') },
            { id: 'actions', title: '', className: 'text-right', cell: (t) => (me.name === t.name && t.active && t.origin === me.origin ? <span className="text-muted-foreground text-xs">This browser</span> : t.active && <ActionButton title="Asks first. The token stops working at once." size="sm" variant="ghost" className="-my-1.5" action={() => del(`/api/tokens/${t.id}`)} success="Revoked" ask={{ title: 'Revoke access?', description: `Anything using "${t.name}" stops working at once, and so do assistants that were approved with it.`, confirmLabel: 'Revoke', destructive: true }}>Revoke</ActionButton>) },
          ]} />
      </Panel>
    </Collapsible>
  );
}
