import { useState } from 'react';
import { SubmitButton, useAction } from '@/components/action';
import { useWaits } from '@/components/change-form';
import type { FormProps } from '@/components/create/create';
import { domainTree, type DomainsReply } from '@/components/domain-select';
import { Choice, FormField, onSubmit } from '@/components/form';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { post, put, useApi } from '@/lib/api';

export default function DomainForm({ context: { edit: d, parent: initial }, onDone }: FormProps) {
  const { domains } = useApi<DomainsReply>('/api/domains');
  const waits = useWaits();
  const [title, setTitle] = useState(d?.title ?? '');
  const [description, setDescription] = useState(d?.description ?? '');
  const [parent, setParent] = useState(d?.parent ?? initial ?? '');
  const { run, pending } = useAction();
  const path = d && (`/api/domains/${encodeURIComponent(d.slug)}` as const);
  const body = { title: title.trim(), description: description.trim(), parent: parent || null };
  return (
    <form onSubmit={onSubmit(() => run(() => (path ? put(path, body) : post('/api/domains', body)) as Promise<{ proposal: string }>, { onDone: (r) => { waits(r.proposal); onDone(); } }))}><FieldGroup>
      <FormField label="Name"><Input required autoFocus={!d} maxLength={80} value={title} onChange={(e) => setTitle(e.target.value)} /></FormField>
      <FormField label="Description"><Textarea rows={3} maxLength={1000} value={description} onChange={(e) => setDescription(e.target.value)} /></FormField>
      <FormField label="Part of"><Choice title="The domain this one belongs to" className="w-full" value={parent} onValueChange={setParent} options={[{ value: '', label: 'Nothing (top level)' }, ...domainTree(domains).filter((x) => !x.depth && x.slug !== d?.slug).map((x) => ({ value: x.slug, label: x.title }))]} /></FormField>
      <SubmitButton title="Sends the domain to Review" pending={pending} className="self-start">Send to review</SubmitButton>
    </FieldGroup></form>
  );
}
