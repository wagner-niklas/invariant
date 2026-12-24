// `await confirm({...})` from any handler; ConfirmHost renders the dialog once in the shell.
import { create } from 'zustand';
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from '@/components/ui/alert-dialog';
import { Tip } from '@/components/ui/tip';

export interface ConfirmOptions { title: string; description: string; confirmLabel?: string; destructive?: boolean }
// `shown` keeps the text in place while the dialog fades out.
const useStore = create<{ answer: ((ok: boolean) => void) | null; shown: ConfirmOptions | null }>()(() => ({ answer: null, shown: null }));

export function confirm(options: ConfirmOptions) {
  settle(false);
  return new Promise<boolean>((answer) => useStore.setState({ answer, shown: options }));
}

function settle(ok: boolean) {
  const { answer } = useStore.getState();
  useStore.setState({ answer: null });
  answer?.(ok);
}

export function ConfirmHost() {
  const { answer, shown } = useStore();
  return (
    <AlertDialog open={!!answer} onOpenChange={(next) => { if (!next) settle(false); }}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{shown?.title}</AlertDialogTitle>
          <AlertDialogDescription>{shown?.description}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <Tip text="Closes this. Nothing is changed."><AlertDialogCancel>Cancel</AlertDialogCancel></Tip>
          <Tip text={shown?.destructive ? 'Does it now. Read above what is lost.' : 'Goes ahead with what is described above'}><AlertDialogAction variant={shown?.destructive ? 'destructive' : 'default'} onClick={() => settle(true)}>{shown?.confirmLabel ?? 'Continue'}</AlertDialogAction></Tip>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
