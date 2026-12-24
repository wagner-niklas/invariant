import { Button } from '@/components/ui/button';
import { fmtNum } from '@/lib/format';

/** Under a list that the server gives in parts; nothing where one part is all. */
export function Pager({ offset, size, total, onOffset }: { offset: number; size: number; total: number; onOffset: (offset: number) => void }) {
  if (total <= size) return null;
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 border-t px-4 py-2 text-xs">
      <p className="text-muted-foreground tabular-nums">{fmtNum(offset + 1)} to {fmtNum(Math.min(offset + size, total))} of {fmtNum(total)}</p>
      <div className="flex gap-2">
        <Button title="Previous page" size="sm" variant="outline" disabled={!offset} onClick={() => onOffset(Math.max(0, offset - size))}>Previous</Button>
        <Button title="Next page" size="sm" variant="outline" disabled={offset + size >= total} onClick={() => onOffset(offset + size)}>Next</Button>
      </div>
    </div>
  );
}
