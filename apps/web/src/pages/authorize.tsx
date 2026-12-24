// OAuth consent: an MCP client asked for access; the signed-in person decides what it gets.
import { stringifySearch } from '@/lib/search';
import { getRouteApi } from '@tanstack/react-router';
import { Check } from 'lucide-react';
import { useQuery } from '@tanstack/react-query';
import { useState } from 'react';
import { ActionButton } from '@/components/action';
import { CheckLabel } from '@/components/form';
import { Code } from '@/components/code';
import { Notice, Page, PageHeader, Panel } from '@/components/page';
import { Loading, PanelLines } from '@/components/loading';
import { FieldGroup, FieldLegend, FieldSet } from '@/components/ui/field';
import { post, query } from '@/lib/api';
import type { Scope } from '@/lib/types';

interface Request { client: { name: string; redirect_uri: string }; you: string; requested: Scope[]; grantable: Scope[] }
const hostOf = (uri: string) => { try { return new URL(uri).host || uri; } catch { return uri; } };

const route = getRouteApi('/authorize');

export default function Authorize() {
  const asked = route.useSearch() as Record<string, string | undefined>;
  const params = new URLSearchParams(stringifySearch(asked));
  const { data: info, error } = useQuery(query<Request>(`/api/oauth/request?${params}`, { live: false }));
  const [refused, setRefused] = useState<Scope[]>([]);
  if (error) return <Page className="max-w-xl"><Notice tone="error">This authorization request is not valid: {error.message}</Notice></Page>;
  if (!info) return <Page className="max-w-xl"><Loading><PanelLines lines={5} /></Loading></Page>;
  const scopes = info.requested.filter((s) => info.grantable.includes(s) && !refused.includes(s));
  const decide = (approve: boolean) => () => post<{ redirect: string }>('/api/oauth/consent', {
    approve, scopes, client_id: params.get('client_id'), redirect_uri: params.get('redirect_uri'), state: params.get('state'), code_challenge: params.get('code_challenge'), resource: params.get('resource'),
  });
  const leave = (r: { redirect: string }) => { location.href = r.redirect; };
  return (
    <Page className="max-w-xl">
      <PageHeader title={`Allow ${info.client.name || 'this client'} to use Invariant?`} description={<>It will act as <b className="text-foreground font-medium">{info.you}</b>, with no more than what you tick. You can revoke it under Settings, Access at any time.</>} />
      <Panel>
        <p>Returns to <Code>{hostOf(info.client.redirect_uri)}</Code></p>
        <FieldSet><FieldLegend variant="label">It may</FieldLegend><FieldGroup data-slot="checkbox-group">
          {info.requested.map((s) => { const held = info.grantable.includes(s); return <CheckLabel title={held ? `Whether it may ${s}` : 'You do not have this scope yourself'} key={s} disabled={!held} checked={scopes.includes(s)} onCheckedChange={(on) => setRefused(on ? refused.filter((x) => x !== s) : [...refused, s])}>{s}{!held && <span className="text-muted-foreground">(you do not hold this scope)</span>}</CheckLabel>; })}
        </FieldGroup></FieldSet>
        <p className="text-muted-foreground">Source credentials are never shared. Every tool is read-only; publishing still needs a person.</p>
        <div className="flex gap-2"><ActionButton title={scopes.length ? 'Lets it in with the chosen scopes' : 'Choose a scope first'} variant="default" icon={<Check />} disabled={!scopes.length} action={decide(true)} onDone={leave}>Allow</ActionButton><ActionButton title="It gets no access" action={decide(false)} onDone={leave}>Deny</ActionButton></div>
      </Panel>
    </Page>
  );
}
