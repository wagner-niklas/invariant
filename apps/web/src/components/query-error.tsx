// Why a query did not run: shadcn's Alert, on its own or attached to the editor it belongs to.
import { cn } from 'cn';
import { CircleAlert } from 'lucide-react';
import type { ReactNode } from 'react';
import { Alert, AlertAction, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { CodeBlockCopyButton } from '@/components/ui/code-block';

export function QueryError({ message, title = 'The query did not run', attached, last, id, action }: { message: string; title?: string; attached?: boolean; last?: boolean; id?: string; action?: ReactNode }) {
  // The first line says what is wrong; the lines after it list what would have worked.
  const [first, ...rest] = message.trim().split('\n');
  const more = rest.join('\n').trim();
  return (
    <Alert id={id} variant="destructive" className={cn('bg-destructive/5 dark:bg-destructive/10 pr-12!', attached ? cn('rounded-none border-0 border-t px-3', last && 'rounded-b-xl') : 'border-destructive/30')}>
      <CircleAlert aria-hidden />
      <AlertTitle>{title}</AlertTitle>
      <AlertDescription className="text-foreground! min-w-0 space-y-1.5 text-wrap!">
        <p className="mb-0! font-mono text-[0.75rem] leading-relaxed wrap-anywhere whitespace-pre-wrap">{first}</p>
        {more && <p className="text-muted-foreground max-h-32 overflow-y-auto text-xs leading-relaxed wrap-anywhere whitespace-pre-wrap" tabIndex={0}>{more}</p>}
        {action && <div className="pt-1">{action}</div>}
      </AlertDescription>
      <AlertAction><CodeBlockCopyButton type="button" value={message} aria-label="Copy error" /></AlertAction>
    </Alert>
  );
}
