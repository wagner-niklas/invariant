// Code on a page: shadcn's Code Block with highlighting, inline code, and one line to copy.
import { cn } from 'cn';
import type { ComponentProps, ReactNode } from 'react';
import { CodeBlock, CodeBlockActions, CodeBlockContent, CodeBlockCopyButton, CodeBlockHeader, CodeBlockLine, CodeBlockTitle } from '@/components/ui/code-block';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { useHighlightedCode } from '@/hooks/use-highlighted-code';

export type CodeLanguage = 'bash' | 'json' | 'markdown' | 'sparql' | 'sql' | 'turtle' | 'yaml';
const HIGHLIGHT_LIMIT = 60_000; // Longer text is shown plain, so that the page stays responsive.

interface Props { code: string; language?: string; title?: ReactNode; actions?: ReactNode; wrap?: boolean; lineNumbers?: boolean; /** Lines of a change, in one colour. */ change?: 'added' | 'removed'; className?: string; contentClassName?: string; 'aria-label'?: string }

export function CodeView({ code, language, title, actions, wrap, lineNumbers, change, className, contentClassName, ...props }: Props) {
  const rich = (!!language || !!change) && code.length <= HIGHLIGHT_LIMIT;
  const buttons = <CodeBlockActions>{actions}<CodeBlockCopyButton type="button" value={code} /></CodeBlockActions>;
  return (
    <CodeBlock size="sm" className={className} {...props}>
      {title ? <CodeBlockHeader><CodeBlockTitle>{title}</CodeBlockTitle>{buttons}</CodeBlockHeader> : buttons}
      <CodeBlockContent wrap={wrap} lineNumbers={lineNumbers} className={cn('max-h-96', contentClassName)}>
        {rich ? <Lines code={code} language={language ?? ''} change={change} /> : code}
      </CodeBlockContent>
    </CodeBlock>
  );
}

function Lines({ code, language, change }: { code: string; language: string; change?: 'added' | 'removed' }) {
  return useHighlightedCode(code, language).map((line, i) => <CodeBlockLine key={i} variant={change ?? 'default'}>{line}</CodeBlockLine>);
}

/** Inline code, as in shadcn's typography. */
export function Code({ className, ...props }: ComponentProps<'code'>) {
  return <code className={cn('bg-muted relative rounded px-[0.3rem] py-[0.2rem] font-mono text-[0.92em] wrap-anywhere', className)} {...props} />;
}

/** An address or a token in one line, with a copy button. */
export function CopyLine({ text, label }: { text: string; label: string }) {
  return (
    <InputGroup>
      <InputGroupInput readOnly aria-label={label} value={text} onFocus={(e) => e.target.select()} className="font-mono text-xs md:text-xs" />
      <InputGroupAddon align="inline-end"><CodeBlockCopyButton type="button" value={text} /></InputGroupAddon>
    </InputGroup>
  );
}
