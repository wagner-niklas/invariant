// A field for writing SQL and SPARQL: CodeMirror inside shadcn's Input Group.
import type { EditorView } from '@codemirror/view';
import { cn } from 'cn';
import { lazy, Suspense, useId, useRef, type ReactNode } from 'react';
import { CodeBlockCopyButton } from '@/components/ui/code-block';
import { InputGroup, InputGroupAddon, InputGroupText } from '@/components/ui/input-group';
import { Skeleton } from '@/components/ui/skeleton';
import { QueryError } from '@/components/query-error';
import { useVocabulary } from '@/lib/vocabulary';
import type { Mark } from '@/components/code-mirror';

const Editor = lazy(() => import('@/components/code-mirror'));

interface Props {
  value: string; onValueChange: (value: string) => void; language: 'sql' | 'sparql';
  title?: ReactNode; actions?: ReactNode; footer?: ReactNode; /** The least height; the field grows with its text. */ rows?: number; error?: string; /** Shown under the error. */ errorAction?: ReactNode; placeholder?: string; required?: boolean;
  /** Places to underline. */ marks?: Mark[]; onSelected?: (text: string) => void; onReady?: (view: EditorView) => void; /** Shown under the text. */ status?: ReactNode;
  id?: string; 'aria-describedby'?: string; 'aria-label'?: string; className?: string;
}

export function CodeEditor({ value, onValueChange, language, title, actions, footer, rows = 6, error, errorAction, className, placeholder, required, marks, onSelected, onReady, status, id, 'aria-label': label, 'aria-describedby': describedBy }: Props) {
  const errorId = useId();
  const view = useRef<EditorView | null>(null);
  const vocabulary = useVocabulary();
  const minHeight = `${rows * 1.25 + 1}rem`;
  const attributes = {
    ...(label ? { 'aria-label': label } : id ? { 'aria-labelledby': `${id}-label` } : {}),
    ...(describedBy || error ? { 'aria-describedby': [describedBy, error && errorId].filter(Boolean).join(' ') } : {}),
    ...(error ? { 'aria-invalid': 'true' } : {}), ...(required ? { 'aria-required': 'true' } : {}),
    autocapitalize: 'off', autocorrect: 'off', spellcheck: 'false',
  };
  // Clicking the bars around the text goes on writing, as in shadcn's own group.
  const focus = (e: React.MouseEvent<HTMLDivElement>) => { if (!(e.target as HTMLElement).closest('button, a, label, input, [role=checkbox]')) view.current?.focus(); };
  return (
    <InputGroup className={cn('bg-card hover:bg-card border-border has-[.cm-focused]:border-ring has-[.cm-focused]:ring-ring/30 h-auto flex-col rounded-xl has-[.cm-focused]:ring-3', error && 'border-destructive/50', className)}>
      {(title || actions) && (
        <InputGroupAddon align="block-start" className="bg-muted/50 rounded-t-xl border-b" onClick={focus}>
          <InputGroupText className="font-medium">{title}</InputGroupText>
          <span className="ml-auto flex items-center gap-1">{actions}<CodeBlockCopyButton type="button" value={value} /></span>
        </InputGroupAddon>
      )}
      <Suspense fallback={<div className="w-full p-3" style={{ height: minHeight }}><Skeleton className="h-4 w-1/2" /></div>}>
        <Editor value={value} onValueChange={onValueChange} language={language} vocabulary={vocabulary} marks={marks} onSelected={onSelected} minHeight={minHeight} placeholder={placeholder} attributes={attributes} onReady={(v) => { view.current = v; onReady?.(v); }} />
      </Suspense>
      {/* Lets the label focus the editor and the form say that it has to be filled in. */}
      {(id || required) && <input id={id} required={required} tabIndex={-1} aria-hidden value={value.trim()} onChange={() => {}} onFocus={() => view.current?.focus()} className="pointer-events-none absolute bottom-2 left-4 size-px opacity-0" />}
      {error && <QueryError attached last={!footer} id={errorId} message={error} action={errorAction} />}
      {status}
      {footer && <InputGroupAddon align="block-end" className="bg-muted/50 rounded-b-xl **:data-[slot=checkbox]:border-muted-foreground/40 flex-wrap border-t" onClick={focus}>{footer}</InputGroupAddon>}
    </InputGroup>
  );
}
