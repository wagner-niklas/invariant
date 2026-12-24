// Keeping an answer: a number that has to stand later is saved with all that led to it.
import { BookmarkCheck } from 'lucide-react';
import { useState } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { toast } from 'sonner';
import { SubmitButton, useAction } from '@/components/action';
import { FormField, onSubmit, SidePanel } from '@/components/form';
import { Button } from '@/components/ui/button';
import { FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { post } from '@/lib/api';
import type { SavedResult } from '@/lib/types';

export function SaveResult({ sql, params }: { sql: string; params: unknown }) {
  const [open, setOpen] = useState(false);
  const [title, setTitle] = useState('');
  const [note, setNote] = useState('');
  const navigate = useNavigate();
  const { run, pending } = useAction();
  const save = () => run(() => post<SavedResult>('/api/results', { title: title.trim(), note: note.trim(), sql, params }), {
    onDone: (r) => { setOpen(false); toast.success('Result saved', { action: { label: 'Open', onClick: () => void navigate({ to: '/results', search: { id: r.id } }) } }); },
  });
  return (
    <>
      <Button type="button" size="sm" variant="outline" title="Runs the query again and keeps the answer, the query and what the sources were asked" onClick={() => setOpen(true)}><BookmarkCheck />Save</Button>
      <SidePanel open={open} onOpenChange={setOpen} title="Save this result" description="The rows are kept as they are now, with the query, the definitions of its metrics and the revision. A saved result never changes.">
        <form onSubmit={onSubmit(save)}><FieldGroup>
          <FormField label="Title"><Input required autoFocus maxLength={200} value={title} onChange={(e) => setTitle(e.target.value)} /></FormField>
          <FormField label="Note" hint="What it is for, or what to know about it."><Textarea value={note} onChange={(e) => setNote(e.target.value)} /></FormField>
          <SubmitButton title="Runs the query again and keeps the answer" pending={pending} className="self-start">Save</SubmitButton>
        </FieldGroup></form>
      </SidePanel>
    </>
  );
}
