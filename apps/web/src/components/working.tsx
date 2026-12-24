import { Mark } from '@/brand/logo';

/** The curves light up from the core outwards, for work that takes longer than a moment. */
export function Working({ label }: { label: string }) {
  return <div role="status" className="text-muted-foreground flex items-center gap-3 py-4"><Mark className="logo-working w-9" /><span className="shimmer">{label}…</span></div>;
}
