// shadcn's tooltip around one element. What takes a `title` in `components/ui` uses it, so the
// browser never shows its own box. Without a text the element is as it was.
import * as React from 'react';
import { Slot } from 'radix-ui';
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip';

/** The tooltip must not say what state the element is in or which part it is: tabs, toggles,
 * checkboxes and fields say that themselves, with the same attributes. */
function Unmarked({ 'data-state': _, 'data-slot': __, ...props }: React.ComponentProps<typeof Slot.Root> & { 'data-state'?: string; 'data-slot'?: string }) {
  return <Slot.Root {...props} />;
}

/** Other props are for `children`, from a trigger around this one. */
export function Tip({ text, side, children, ...props }: React.ComponentProps<typeof Slot.Root> & { text?: React.ReactNode; side?: React.ComponentProps<typeof TooltipContent>['side'] }) {
  return (
    <Tooltip>
      {/* Focus that comes back after a click, as when a menu closes, shows nothing. */}
      <TooltipTrigger asChild onFocus={(e) => { if (!e.target.matches(':focus-visible')) e.preventDefault(); }}>
        <Unmarked {...props} data-tip={text ? '' : undefined}>{children}</Unmarked>
      </TooltipTrigger>
      {text ? <TooltipContent side={side} className="whitespace-pre-line wrap-anywhere">{text}</TooltipContent> : null}
    </Tooltip>
  );
}
