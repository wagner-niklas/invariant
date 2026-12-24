// Model providers: which are set up, which one is the default, and a panel to set one up.
import { getRouteApi } from '@tanstack/react-router';
import { Asterisk, CircleDot, Laptop, MoreHorizontal, Plug, Plus, Route, Sparkles, Star, Unplug, type LucideIcon } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { useSession } from '@/app/session';
import { SubmitButton, useAction } from '@/components/action';
import { confirm } from '@/components/confirm';
import { CheckLabel, FormField, onSubmit, SidePanel } from '@/components/form';
import { EmptyState, Notice } from '@/components/page';
import { Picker } from '@/components/picker';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import { Command, CommandEmpty, CommandGroup, CommandInput, CommandItem, CommandList } from '@/components/ui/command';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from '@/components/ui/dropdown-menu';
import { Field, FieldDescription, FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemMedia, ItemTitle } from '@/components/ui/item';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { Spinner } from '@/components/ui/spinner';
import { Switch } from '@/components/ui/switch';
import { post, put } from '@/lib/api';
import { errorText } from '@/lib/format';
import type { ModelOption, Provider } from '@/lib/types';

// The server decides which providers there are; one without an icon here gets a general one.
const ICONS: Record<string, LucideIcon> = { anthropic: Asterisk, open_ai: CircleDot, open_router: Route, local: Laptop, open_ai_compatible: Plug };
const iconOf = (p: Provider) => ICONS[p.kind] ?? Sparkles;
const byTitle = (a: Provider, b: Provider) => a.title.localeCompare(b.title);
const isSetUp = (p: Provider) => !!p.model && !!p.endpoint && (p.key_set || !p.needs_key);
const tokens = (n: number) => (n >= 1e6 ? `${+(n / 1e6).toFixed(1)}M` : `${Math.round(n / 1000)}K`);

/** Sends all settings, because the server replaces them together. */
const save = (p: Provider, change: { enabled?: boolean; model?: string; endpoint?: string; api_key?: string }) =>
  put(`/api/llm/providers/${p.kind}`, { enabled: p.enabled, model: p.model, endpoint: p.custom_endpoint ? p.endpoint : null, ...change });
const makeDefault = (p: Provider) => post(`/api/llm/providers/${p.kind}/default`);

const route = getRouteApi('/models');

export function ProviderList({ providers }: { providers: Provider[] }) {
  const { provider } = route.useSearch(), navigate = route.useNavigate();
  const { can } = useSession();
  const open = can('admin') ? providers.find((p) => p.kind === provider) : undefined;
  const show = (kind: string | null) => void navigate({ search: { provider: kind ?? undefined }, replace: !kind });
  const mine = providers.filter(isSetUp).sort(byTitle);
  const add = can('admin') && <AddProvider providers={providers.filter((p) => !isSetUp(p)).sort(byTitle)} onPick={show} />;
  return (
    <section className="flex flex-col gap-3">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div><h2 className="font-semibold">Providers</h2><p className="text-muted-foreground">Set up one or several. The default is offered first wherever a model can help.</p></div>
        {mine.length > 0 && add}
      </div>
      {mine.length
        ? <Card className="p-2"><ItemGroup className="gap-1">{mine.map((p) => <ProviderRow key={p.kind} provider={p} onOpen={() => show(p.kind)} />)}</ItemGroup></Card>
        : <Card><EmptyState icon={Sparkles} title="No provider yet" action={add}>Models are optional. Add a provider with its API key, or a model server of your own.</EmptyState></Card>}
      {!can('admin') && <p className="text-muted-foreground text-xs">Changing providers needs the admin scope.</p>}
      <SidePanel open={!!open} onOpenChange={(on) => { if (!on) show(null); }} title={open?.title ?? ''} description={open?.about}>
        {open && <SetupForm key={open.kind} provider={open} first={!providers.some((p) => p.default)} onDone={() => show(null)} />}
      </SidePanel>
    </section>
  );
}

/** Searchable, so that it works for a handful of providers as well as for many. */
function AddProvider({ providers, onPick }: { providers: Provider[]; onPick: (kind: string) => void }) {
  const [open, setOpen] = useState(false);
  if (!providers.length) return null;
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild><Button title="Choose whose models may be used"><Plus />Add provider</Button></PopoverTrigger>
      <PopoverContent align="end" className="w-80 max-w-[calc(100vw-2rem)] p-0">
        <Command>
          <CommandInput placeholder="Search providers" />
          <CommandList>
            <CommandEmpty>No provider with this name.</CommandEmpty>
            <CommandGroup>
              {providers.map((p) => {
                const Icon = iconOf(p);
                return (
                  <CommandItem key={p.kind} value={p.title} keywords={[p.about]} onSelect={() => { setOpen(false); onPick(p.kind); }}>
                    <Icon /><span className="flex min-w-0 flex-col"><span>{p.title}</span><span className="text-muted-foreground text-xs">{p.about}</span></span>
                  </CommandItem>
                );
              })}
            </CommandGroup>
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}

function ProviderRow({ provider: p, onOpen }: { provider: Provider; onOpen: () => void }) {
  const { can } = useSession();
  const { run, pending } = useAction();
  const Icon = iconOf(p);
  async function disconnect() {
    if (!await confirm({ title: `Disconnect ${p.title}?`, description: p.key_set ? 'The stored API key is deleted from this server. To use the provider again you need the key.' : 'The provider is turned off and its address and model are forgotten.', confirmLabel: 'Disconnect', destructive: true })) return;
    await run(() => save(p, { enabled: false, model: '', api_key: '', ...(p.custom_endpoint ? { endpoint: '' } : {}) }), { success: `${p.title} disconnected` });
  }
  return (
    <Item role="listitem" size="sm" className="gap-x-3">
      <ItemMedia variant="icon"><Icon /></ItemMedia>
      <ItemContent className="min-w-0">
        <ItemTitle className="line-clamp-none flex flex-wrap">{p.title}{p.default && <Badge title="Used wherever no other is chosen">Default</Badge>}{!p.enabled && <Badge title="It is set up, but not used" variant="secondary">Off</Badge>}</ItemTitle>
        <ItemDescription className="wrap-anywhere">{p.model}{p.custom_endpoint && <span className="block text-xs">{p.endpoint}</span>}</ItemDescription>
      </ItemContent>
      {can('admin') && <ItemActions>
        <Button title={`Change the key, the address or the model of ${p.title}`} size="sm" variant="outline" onClick={onOpen}>Change<span className="sr-only"> {p.title}</span></Button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild><Button title={`More for ${p.title}`} size="icon-sm" variant="ghost" disabled={pending} aria-label={`More for ${p.title}`}><MoreHorizontal /></Button></DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-auto">
              <DropdownMenuItem title={p.default ? 'It is the default already' : p.ready ? 'Used wherever no other is chosen' : 'Set it up first'} disabled={!p.ready || p.default} onSelect={() => void run(() => makeDefault(p), { success: `${p.title} is now the default` })}><Star />Make default</DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem title="Asks first, then forgets its key, address and model" variant="destructive" onSelect={() => void disconnect()}><Unplug />Disconnect</DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
          <Switch title={p.enabled ? 'It may be used. Switch off to stop that.' : 'It is not used. Switch on to allow it.'} checked={p.enabled} disabled={pending} aria-label={`Use ${p.title}`} onCheckedChange={(enabled) => void run(() => save(p, { enabled }), { success: `${p.title} turned ${enabled ? 'on' : 'off'}` })} />
      </ItemActions>}
    </Item>
  );
}

/** Key or address first, then a model from the list the provider returns for it. */
function SetupForm({ provider: p, first, onDone }: { provider: Provider; first: boolean; onDone: () => void }) {
  const local = p.kind === 'local', custom = p.custom_endpoint;
  const [key, setKey] = useState('');
  const [endpoint, setEndpoint] = useState(p.endpoint);
  const [model, setModel] = useState(isSetUp(p) ? p.model : '');
  const [asDefault, setAsDefault] = useState(p.default || first);
  const [models, setModels] = useState<ModelOption[] | null>(null);
  const [typed, setTyped] = useState(false);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState('');
  const [error, setError] = useState('');
  const { run, pending } = useAction();
  const latest = useRef(0); // Only the answer to the last request counts.
  const asked = useRef('');
  const moved = custom && endpoint.trim().replace(/\/+$/, '') !== p.endpoint;
  const keyKept = p.key_set && !moved; // A stored key is only ever sent to the address it was stored for.
  const canLoad = custom ? !!endpoint.trim() : !!key.trim() || p.key_set;
  const settings = `${key.trim()}\n${endpoint.trim()}`;

  async function load() {
    const turn = ++latest.current;
    asked.current = settings;
    setLoading(true);
    setLoadError('');
    try {
      const { models: found } = await post<{ models: ModelOption[] }>(`/api/llm/providers/${p.kind}/models`, { api_key: key.trim() || null, endpoint: custom ? endpoint.trim() : null });
      if (turn !== latest.current) return;
      setModels(found);
      setModel((now) => now || (found.some((m) => m.id === p.model) ? p.model : (found.length === 1 && found[0]?.id) || ''));
    } catch (e) {
      if (turn === latest.current) { setModels(null); setLoadError(errorText(e)); }
    } finally {
      if (turn === latest.current) setLoading(false);
    }
  }
  // With a stored key, or a provider that is running already, the list can load right away.
  useEffect(() => { if (custom ? isSetUp(p) : p.key_set) void load(); }, []); // Once, when it opens.
  const loadIfChanged = () => { if (settings !== asked.current && (custom ? endpoint.trim() : key.trim())) void load(); };

  const options = (models ?? []).map((m) => ({ id: m.id, label: m.name, hint: [m.name !== m.id && m.id, m.context && `reads ${tokens(m.context)} tokens`].filter(Boolean).join(' · ') || undefined }));
  const showModel = typed || !!models || !!model;
  return (
    <form onSubmit={onSubmit(() => run(async () => {
      await save(p, { enabled: true, model: model.trim(), ...(custom ? { endpoint: endpoint.trim() } : {}), ...(key.trim() ? { api_key: key.trim() } : {}) });
      if (asDefault && !p.default) await makeDefault(p);
    }, { success: `${p.title} is ready`, onDone, onFail: setError }))}><FieldGroup>
      {custom && <FormField label="URL" hint={local ? 'An OpenAI-compatible server. The usual one for Ollama is filled in.' : 'The base address of the API. It usually ends in /v1.'}><Input required type="url" autoFocus={!p.endpoint} placeholder={local ? 'http://localhost:11434/v1' : 'https://llm.example.com/v1'} value={endpoint} onChange={(e) => setEndpoint(e.target.value)} onBlur={() => { if (asked.current) loadIfChanged(); }} /></FormField>}
      {!local && <FormField label={p.needs_key ? 'API key' : 'API key (optional)'} hint={keyKept ? 'A key is stored. Leave this empty to keep it.' : p.key_set ? 'The stored key belongs to the previous URL. Enter the key for this one.' : 'Stored on this server and never shown again.'}><Input type="password" required={p.needs_key && !p.key_set} autoFocus={!custom && !p.key_set} autoComplete="new-password" placeholder={keyKept ? '••••••••••••' : 'Paste your key'} value={key} onChange={(e) => setKey(e.target.value)} onBlur={loadIfChanged} /></FormField>}

      <div className="flex flex-col items-start gap-2">
        <Button title={canLoad ? 'Asks the provider which models there are' : 'Fill in the fields above first'} type="button" variant="outline" disabled={loading || !canLoad} onClick={() => void load()}>{loading && <Spinner />}{loading ? 'Loading models' : models ? 'Load models again' : 'Load models'}</Button>
        <FieldDescription>{local ? 'Asks this address which models it has.' : custom ? 'Sends only the key, if there is one, to this URL to ask which models it has.' : `Sends only the key to ${p.title}, to ask which models it can use.`}</FieldDescription>
      </div>
      {loadError && <Notice tone="error" title="The models could not be loaded">{loadError}</Notice>}
      {models && !models.length && <Notice>This provider lists no models yet.{local && ' Download one there first, then load the list again.'}</Notice>}

      {showModel && <Field>
        {typed || !models
          ? <FormField label="Model"><Input required placeholder="Exact model name" value={model} onChange={(e) => setModel(e.target.value)} /></FormField>
          : <Picker single label="Model" placeholder={`Search ${models.length} models`} options={options} value={model ? [model] : []} onValueChange={([id = '']) => setModel(id)} />}
        {models && <Button title="Choose a model, or type its name" type="button" variant="link" size="sm" className="h-auto w-fit! self-start p-0" onClick={() => setTyped(!typed)}>{typed ? 'Choose from the list' : 'Not in the list? Type its name'}</Button>}
      </Field>}
      {!showModel && loadError && <Button title="For a model that is not listed" type="button" variant="link" size="sm" className="h-auto self-start p-0" onClick={() => setTyped(true)}>Type a model name instead</Button>}

      <CheckLabel title="Used wherever no other is chosen" checked={asDefault} disabled={p.default} onCheckedChange={setAsDefault}>{p.default ? 'This is the default provider' : 'Use as the default provider'}</CheckLabel>
      {error && <Notice tone="error" title="Not saved">{error}</Notice>}
      <SubmitButton title="Saves it on this server" pending={pending} disabled={!model.trim()} className="self-start">{isSetUp(p) ? 'Save' : 'Save and turn on'}</SubmitButton>
    </FieldGroup></form>
  );
}
