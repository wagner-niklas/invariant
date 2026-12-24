// What is wrong or surprising in a query, with corrections to click. No model is involved.
import { cn } from 'cn';
import { Check, CircleAlert, Info } from 'lucide-react';
import { Button } from '@/components/ui/button';
import type { Problem } from '@/lib/types';

export const Fixes = ({ fixes, disabled, onFix }: { fixes: Problem['fixes']; disabled?: boolean; onFix: (query: string) => void }) => fixes.map((f) => <Button title="Changes the query this way" key={f.title} type="button" size="xs" variant="outline" disabled={disabled} onClick={() => onFix(f.query)}><Check />{f.title}</Button>);

export function QueryProblem({ problem: p, note, disabled, onFix, className }: { problem: Problem; note?: boolean; /** The query changed since. */ disabled?: boolean; onFix: (query: string) => void; className?: string }) {
  const [first, ...rest] = p.message.trim().split('\n');
  const Icon = note ? Info : CircleAlert;
  return (
    <div className={cn('flex min-w-0 items-start gap-2 text-xs leading-relaxed', className)}>
      <Icon aria-hidden className={cn('mt-0.5 size-3.5 shrink-0', note ? 'text-warning' : 'text-destructive')} />
      <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1.5">
        <span className="min-w-0 wrap-anywhere">{first}{rest.length > 0 && <span className="text-muted-foreground line-clamp-3 whitespace-pre-wrap">{rest.join('\n')}</span>}</span>
        {p.fixes.length > 0 && <span className="flex flex-wrap gap-1.5"><Fixes fixes={p.fixes} disabled={disabled} onFix={onFix} /></span>}
      </div>
    </div>
  );
}
