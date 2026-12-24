// A model's help with a query in the editor: what it does, or how to fix its error. Every
// request is shown first and sent only after a person approves it.
import { Check, RotateCcw, X } from 'lucide-react';
import { lazy, Suspense, useEffect, useRef, useState } from 'react';
import { ActionButton } from '@/components/action';
import { DisclosureCard } from '@/components/disclosure';
import { Choice } from '@/components/form';
import { Markdown } from '@/components/markdown';
import { Notice, Panel } from '@/components/page';
import { Working } from '@/components/working';
import { Button } from '@/components/ui/button';
import { Skeleton } from '@/components/ui/skeleton';
import { post } from '@/lib/api';
import { errorText } from '@/lib/format';
import type { Language } from '@/lib/query-store';
import type { Disclosure, Provider } from '@/lib/types';

const Changes = lazy(() => import('@/components/code-mirror').then((m) => ({ default: m.Changes })));

export interface HelpRequest { task: 'explain' | 'fix'; query: string; params: unknown; error: string }

interface Props { request: HelpRequest; language: Language; providers: Provider[]; current: string; onUse: (query: string, run: boolean) => void; onClose: () => void }

/** Mount with a new key for every request. */
export function QueryHelp({ request, language, providers, current, onUse, onClose }: Props) {
  const [provider, setProvider] = useState(providers[0]?.kind ?? '');
  const [d, setD] = useState<Disclosure | null>(null);
  const [error, setError] = useState('');
  const [attempt, setAttempt] = useState(0);
  const top = useRef<HTMLElement>(null);
  useEffect(() => { top.current?.scrollIntoView({ block: 'start', behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' }); }, []);
  const open = useRef(''); // The preview still waiting for a decision.
  useEffect(() => {
    let stale = false;
    setD(null);
    setError('');
    const deny = (id: string) => void post(`/api/llm/disclosures/${id}/deny`).catch(() => {});
    post<Disclosure>('/api/llm/query', { provider, language, ...request }).then((r) => {
      // A preview nobody waits for any more must not stay open for approval.
      if (stale) { deny(r.id); return; }
      open.current = r.id;
      setD(r);
    }, (e) => { if (!stale) setError(errorText(e)); });
    return () => { stale = true; if (open.current) deny(open.current); open.current = ''; };
  }, [provider, language, request, attempt]);
  const help = d?.result?.help;
  const changed = current.trim() !== request.query.trim();
  const choose = providers.length > 1 && (!d || d.status === 'pending');
  return (
    <section ref={top} aria-label={request.task === 'fix' ? 'Suggested fix' : 'Explanation'} className="flex min-h-96 scroll-mt-16 flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <h2 className="font-semibold">{request.task === 'fix' ? 'Suggested fix' : 'What this query does'}</h2>
        <div className="ml-auto flex items-center gap-2">
          {choose && <Choice title="The model that is asked" label="Model" value={provider} onValueChange={setProvider} options={providers.map((p) => ({ value: p.kind, label: `${p.title} · ${p.model}` }))} />}
          <Button size="icon-sm" variant="ghost" aria-label="Close" title="Close" onClick={onClose}><X /></Button>
        </div>
      </div>
      {!d && !error && <Working label="Preparing the preview" />}
      {error && <Notice tone="error" title="No answer" action={<Button title="Prepares the request again" size="sm" variant="outline" onClick={() => setAttempt(attempt + 1)}><RotateCcw />Try again</Button>}>{error}</Notice>}
      {d?.status === 'pending' && <DisclosureCard disclosure={d} onDecided={(next) => { open.current = ''; setD(next); }} onFailed={(message) => { open.current = ''; setD(null); setError(message); }} />}
      {d?.status === 'denied' && <Notice>Denied. Nothing was sent.</Notice>}
      {d?.status === 'sent' && !help && <Notice tone="error">The reply could not be used: {d.result?.ignored.join('; ')}</Notice>}
      {d && help && (
        <Panel>
          {changed && <Notice>The query was edited after this was written.</Notice>}
          {help.explanation && <Markdown>{help.explanation}</Markdown>}
          {request.task === 'fix' && (help.query ? <>
            <Suspense fallback={<Skeleton className="h-32" />}><Changes before={request.query.trim()} after={help.query} language={language} /></Suspense>
            <div className="flex flex-wrap gap-2">
              <ActionButton title="Replaces your query and runs it" variant="default" icon={<Check />} action={async () => onUse(help.query!, true)}>Use and run</ActionButton>
              <Button title="Replaces your query, but does not run it" variant="outline" size="sm" onClick={() => onUse(help.query!, false)}>Only put it in the editor</Button>
            </div>
          </> : <Notice>The model proposed no other query.</Notice>)}
          <p className="text-muted-foreground text-xs">Written by {d.result?.served_by ?? d.model}. Check it before you rely on it.</p>
        </Panel>
      )}
    </section>
  );
}
