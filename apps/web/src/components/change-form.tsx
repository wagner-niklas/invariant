// A form for one change to the knowledge. Every change waits in Review; it is live once somebody
// approved and published it.
import { Trash2 } from 'lucide-react';
import { useState, type FormEvent, type ReactNode } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { toast } from 'sonner';
import { useSession } from '@/app/session';
import { ActionButton, SubmitButton, useAction } from '@/components/action';
import { Notice } from '@/components/page';
import { FieldGroup } from '@/components/ui/field';
import { post, type Route } from '@/lib/api';
import type { Proposal } from '@/lib/types';

/** Whoever may both approve and publish can accept a suggestion in one step. */
export const usePublisher = () => { const { can } = useSession(); return can('review') && can('publish'); };
export const WAITS = 'Waiting in Review';

/** Says that a change waits, with the way to it. */
export function useWaits() {
  const navigate = useNavigate();
  return (id?: string | null) => toast.success(WAITS, { action: { label: 'Open', onClick: () => navigate({ to: '/review', search: { id: id ?? undefined } }) } });
}

export function ChangeForm({ path, body, check, onDone, disabled, extra, children }: {
  path: Route<'post'>; body: () => unknown; /** Says what is still missing. */ check?: () => string | undefined;
  onDone: () => void; disabled?: boolean; extra?: ReactNode; children: ReactNode;
}) {
  const waits = useWaits();
  const { run, pending } = useAction();
  const [error, setError] = useState('');
  function send(event: FormEvent) {
    event.preventDefault();
    event.stopPropagation();
    const missing = check?.() ?? '';
    setError(missing);
    if (missing) return;
    void run(() => post<Proposal>(path, body()), { onFail: setError, onDone: (p) => { waits(p.id); onDone(); } });
  }
  return (
    <form onSubmit={send}><FieldGroup>
      {children}
      {error && <Notice tone="error" title="Not saved">{error}</Notice>}
      <div className="flex flex-wrap items-center gap-2">
        <SubmitButton title="Sends this change to Review. It is live once it is published." pending={pending} disabled={disabled}>Send to review</SubmitButton>
        {extra}
      </div>
    </FieldGroup></form>
  );
}

/** Asks for something people made to be deleted. */
export function DeleteButton({ path, body, name, effect, size }: { path: Route<'post'>; body: unknown; /** What it is called, for the question. */ name: string; effect: string; size?: 'sm' }) {
  const waits = useWaits();
  return (
    <ActionButton title="Asks first, then sends the deletion to Review" size={size} icon={<Trash2 />} action={() => post<Proposal>(path, body)} onDone={(p) => waits(p.id)}
      ask={{ title: `Delete: ${name}?`, description: `Once somebody approved it: ${effect} An earlier revision can bring it back.`, confirmLabel: 'Send to review', destructive: true }}>Delete</ActionButton>
  );
}

/** Runs a change without a form, such as certifying a page. */
export function useChange() {
  const waits = useWaits();
  const { run } = useAction();
  return (path: Route<'post'>, body: unknown) => run(() => post<Proposal>(path, body), { onDone: (p) => waits(p.id) });
}
