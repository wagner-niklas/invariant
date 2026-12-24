// Documents are published as they are uploaded: they are facts about a file, not a claim.
import { useState } from 'react';
import { toast } from 'sonner';
import { useSession } from '@/app/session';
import { SubmitButton, useAction } from '@/components/action';
import type { FormProps } from '@/components/create/create';
import { DomainSelect } from '@/components/domain-select';
import { FileDrop, fileSize } from '@/components/file-drop';
import { FormField, onSubmit } from '@/components/form';
import { Notice } from '@/components/page';
import { FieldDescription, FieldGroup } from '@/components/ui/field';
import { api, url } from '@/lib/api';
import { count, errorText } from '@/lib/format';

const ACCEPT = { 'text/markdown': ['.md', '.markdown'], 'text/plain': ['.txt'], 'application/pdf': ['.pdf'] };

export default function DocumentForm({ context, onDone }: FormProps) {
  const [files, setFiles] = useState<File[]>([]);
  const [domain, setDomain] = useState(context.domain ?? 'shared');
  const [failed, setFailed] = useState<string[]>([]);
  const { run, pending } = useAction();
  const most = useSession().me.max_file_bytes;
  async function upload() {
    const errors: string[] = [], left: File[] = [];
    for (const file of files) {
      try { await api(url('/api/documents', { name: file.name, domain }), { method: 'POST', body: file }); } catch (e) { errors.push(`${file.name}: ${errorText(e)}`); left.push(file); }
    }
    return { errors, left, done: files.length - left.length };
  }
  return (
    <form onSubmit={onSubmit(() => run(upload, { onDone: ({ errors, left, done }) => {
      if (done) toast.success(`Uploaded ${count(done, 'document')}`);
      setFailed(errors);
      // Trying again sends only what is still missing.
      setFiles(left);
      if (!errors.length) onDone();
    } }))}><FieldGroup>
      <FormField label="Files"><FileDrop files={files} onFiles={(f) => { setFiles(f); setFailed([]); }} accept={ACCEPT} maxSize={most} hint={`Markdown, text or PDF, up to ${fileSize(most)} each`} disabled={pending} /></FormField>
      <FormField label="Domain"><DomainSelect value={domain} onValueChange={setDomain} /></FormField>
      <FieldDescription>The files and their text are stored on this server. They are sent to a model only if you approve that for a named document.</FieldDescription>
      {failed.length > 0 && <Notice tone="error" title="Not uploaded">{failed.map((f) => <p key={f}>{f}</p>)}</Notice>}
      <SubmitButton title="Puts the chosen files on this server" pending={pending} disabled={!files.length} className="self-start">{failed.length ? 'Try again' : files.length > 1 ? `Upload ${files.length} files` : 'Upload'}</SubmitButton>
    </FieldGroup></form>
  );
}
