// A vocabulary somebody has already: classes, terms and lists as RDF. What it names is then looked
// for in the connected sources, so that nobody has to know where to go next.
import { useNavigate } from '@tanstack/react-router';
import { useState } from 'react';
import { toast } from 'sonner';
import { useSession } from '@/app/session';
import { SubmitButton, useAction } from '@/components/action';
import type { FormProps } from '@/components/create/create';
import { useDiscovery } from '@/components/discovery';
import { FileDrop } from '@/components/file-drop';
import { CheckLabel, FormField, onSubmit } from '@/components/form';
import { FieldDescription, FieldGroup } from '@/components/ui/field';
import { api, post } from '@/lib/api';
import { count, errorText } from '@/lib/format';

const ACCEPT = { 'text/turtle': ['.ttl'], 'application/rdf+xml': ['.rdf', '.owl', '.xml'], 'application/ld+json': ['.jsonld'], 'application/json': ['.json'], 'application/trig': ['.trig'], 'application/n-quads': ['.nq'], 'application/n-triples': ['.nt'], 'application/yaml': ['.yamlld', '.yaml', '.yml'], 'application/zip': ['.zip'] };

export default function OntologyForm({ onDone }: FormProps) {
  const { status, can } = useSession();
  const { progress } = useDiscovery();
  const navigate = useNavigate();
  const [files, setFiles] = useState<File[]>([]);
  const [wanted, setWanted] = useState(true);
  const { run, pending } = useAction();
  const file = files[0];
  const may = can('query') && can('review') && status.sources.some((s) => s.connected) && !progress?.running;
  async function upload(file: File) {
    const revision = await api<{ number: number; added: number }>('/api/import', { method: 'POST', body: await file.arrayBuffer(), headers: { 'Content-Type': 'application/octet-stream', 'X-Filename': encodeURIComponent(file.name) } });
    // It is published by now, whatever becomes of the search.
    const failed = may && wanted ? await post('/api/discovery', { paid: false }).then(() => null, errorText) : null;
    return { ...revision, failed };
  }
  return (
    <form onSubmit={onSubmit(() => file && run(() => upload(file), { onDone: ({ number, added, failed }) => {
      toast.success(`Published ${count(added, 'statement')} as revision ${number}`);
      if (failed) toast.error(`Your sources were not searched: ${failed}`);
      onDone();
      if (may && wanted) void navigate({ to: '/' });
    } }))}><FieldGroup>
      <FormField label="File"><FileDrop single files={files} onFiles={setFiles} accept={ACCEPT} hint="RDF as Turtle, RDF/XML (.rdf, .owl), JSON-LD, YAML-LD, TriG, N-Quads or N-Triples, or a zip of several" disabled={pending} /></FormField>
      {may && <CheckLabel title="Reads the distinct values of columns that fit. Sources that are paid by use are left out." checked={wanted} onCheckedChange={setWanted}>Then look for its terms and lists in my sources</CheckLabel>}
      <FieldDescription>The file is published as a revision in your name and can be rolled back. What is found in your sources waits in Review.</FieldDescription>
      <SubmitButton title={file ? 'Publishes the file as a new revision' : 'Choose a file first'} pending={pending} disabled={!file} className="self-start">Upload</SubmitButton>
    </FieldGroup></form>
  );
}
