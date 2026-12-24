// Running a change: pending state, result toast, error toast, and a refresh of what is on screen.
import { useState, type ComponentProps, type ReactNode } from 'react';
import { toast } from 'sonner';
import { confirm, type ConfirmOptions } from '@/components/confirm';
import { Button } from '@/components/ui/button';
import { Spinner } from '@/components/ui/spinner';
import { refresh } from '@/lib/api';
import { errorText } from '@/lib/format';

interface ActionOptions<T> {
  success?: string | ((result: T) => string);
  onDone?: (result: T) => void;
  /** Handles the error in place of the toast. */
  onFail?: (message: string) => void;
}

export function useAction() {
  const [pending, setPending] = useState(false);
  async function run<T>(action: () => Promise<T>, { success, onDone, onFail }: ActionOptions<T> = {}) {
    setPending(true);
    try {
      const result = await action();
      if (success) toast.success(typeof success === 'function' ? success(result) : success);
      void refresh();
      onDone?.(result);
    } catch (error) {
      if (onFail) onFail(errorText(error)); else toast.error(errorText(error), { duration: 9000 });
    } finally {
      setPending(false);
    }
  }
  return { run, pending };
}

interface Props<T> extends Omit<ComponentProps<typeof Button>, 'onClick'>, ActionOptions<T> { action: () => Promise<T>; icon?: ReactNode; ask?: ConfirmOptions }

/** A button that runs one change, asking first when `ask` is given. */
export function ActionButton<T>({ action, success, onDone, onFail, icon, ask, children, disabled, variant = 'outline', ...props }: Props<T>) {
  const { run, pending } = useAction();
  return (
    <Button type="button" variant={variant} disabled={disabled || pending} aria-busy={pending} {...props}
      onClick={async () => { if (!ask || await confirm(ask)) await run(action, { success, onDone, onFail }); }}>
      {pending ? <Spinner /> : icon}{children}
    </Button>
  );
}

export function SubmitButton({ pending, icon, children, disabled, ...props }: ComponentProps<typeof Button> & { pending?: boolean; icon?: ReactNode }) {
  return <Button type="submit" disabled={disabled || pending} aria-busy={pending} {...props}>{pending ? <Spinner /> : icon}{children}</Button>;
}
