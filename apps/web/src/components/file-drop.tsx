// Choosing files: react-dropzone on shadcn's Empty, with the chosen files below.
import { cn } from 'cn';
import { FileText, Upload, X } from 'lucide-react';
import { useState } from 'react';
import { useDropzone, type Accept } from 'react-dropzone';
import { Notice } from '@/components/page';
import { Button } from '@/components/ui/button';
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from '@/components/ui/empty';
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemMedia, ItemTitle } from '@/components/ui/item';

export const fileSize = (bytes: number) => (bytes < 1000 ? `${bytes} bytes` : bytes < 1e6 ? `${(bytes / 1e3).toFixed(0)} kB` : bytes < 1e9 ? `${(bytes / 1e6).toFixed(1)} MB` : `${(bytes / 1e9).toFixed(1)} GB`);

interface Props { files: File[]; onFiles: (files: File[]) => void; accept: Accept; maxSize?: number; /** A new file takes the place of the last one. */ single?: boolean; hint: string; disabled?: boolean; id?: string; 'aria-describedby'?: string }

export function FileDrop({ files, onFiles, accept, maxSize, single, hint, disabled, id, 'aria-describedby': describedBy }: Props) {
  const [refused, setRefused] = useState<string[]>([]);
  const { getRootProps, getInputProps, isDragActive } = useDropzone({
    accept, maxSize, disabled, multiple: !single,
    onDrop: (added, rejected) => {
      setRefused(rejected.map(({ file, errors }) => `${file.name} ${errors.some((e) => e.code === 'file-too-large') ? `is larger than ${fileSize(maxSize!)}` : errors.some((e) => e.code === 'too-many-files') ? 'came with others: choose one file' : 'is not a file of this kind'}`));
      // The same name again means a newer choice of that file.
      if (added.length) onFiles(single ? added : [...files.filter((f) => !added.some((a) => a.name === f.name)), ...added]);
    },
  });
  return (
    <div className="flex flex-col gap-3">
      <Empty {...getRootProps({ role: 'button', title: `Choose files. ${hint}`, 'aria-label': `Choose files. ${hint}`, 'aria-describedby': describedBy })} className={cn('focus-visible:border-ring focus-visible:ring-ring/30 hover:bg-muted/50 cursor-pointer border border-dashed py-8 transition-colors outline-none focus-visible:ring-3', isDragActive && 'border-primary bg-primary/5', disabled && 'pointer-events-none opacity-50')}>
        <input {...getInputProps({ id })} />
        <EmptyHeader>
          <EmptyMedia variant="icon"><Upload /></EmptyMedia>
          <EmptyTitle>{isDragActive ? 'Drop to add' : `Drop ${single ? 'a file' : 'files'} here, or click to choose`}</EmptyTitle>
          <EmptyDescription>{hint}</EmptyDescription>
        </EmptyHeader>
      </Empty>
      {refused.length > 0 && <Notice tone="error" title="Not added">{refused.map((r) => <p key={r}>{r}</p>)}</Notice>}
      {files.length > 0 && (
        <ItemGroup className="gap-2!">
          {files.map((f) => (
            <Item key={f.name} role="listitem" variant="outline" size="xs">
              <ItemMedia variant="icon"><FileText /></ItemMedia>
              <ItemContent className="min-w-0"><ItemTitle className="line-clamp-none wrap-anywhere">{f.name}</ItemTitle><ItemDescription className="text-xs">{fileSize(f.size)}</ItemDescription></ItemContent>
              <ItemActions><Button title={`Leaves ${f.name} out`} type="button" size="icon-sm" variant="ghost" aria-label={`Remove ${f.name}`} disabled={disabled} onClick={() => onFiles(files.filter((x) => x !== f))}><X /></Button></ItemActions>
            </Item>
          ))}
        </ItemGroup>
      )}
    </div>
  );
}
