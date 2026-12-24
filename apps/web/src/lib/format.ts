import type { Fact } from '@/lib/types';

export const fmtNum = (n: number | null | undefined) => (n == null ? '—' : Number(n).toLocaleString('en-GB'));
/** A calculated number: cents for large ones, four digits that count for small ones. */
export const fmtResult = (n: number | null, digits?: number) => (n == null ? '—' : n.toLocaleString('en-GB', digits ? { maximumSignificantDigits: digits } : Math.abs(n) >= 1 ? { maximumFractionDigits: 2 } : { maximumSignificantDigits: 4 }));
export const count = (n: number, one: string, many = `${one}s`) => `${fmtNum(n)} ${n === 1 ? one : many}`;

export function fmtTime(iso: string | null | undefined) {
  if (!iso) return '—';
  const date = new Date(iso);
  const seconds = (Date.now() - date.getTime()) / 1000;
  if (seconds < 60) return 'just now';
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)} h ago`;
  return fmtDate(iso);
}
export const fmtDate = (iso: string) => new Date(iso).toLocaleDateString('en-GB', { day: 'numeric', month: 'short', year: 'numeric' });
export const errorText = (error: unknown) => (error instanceof Error ? error.message : String(error));

export const splitList = (text: string) => text.split(',').map((x) => x.trim()).filter(Boolean);

export function download(name: string, content: BlobPart, type = 'application/octet-stream') {
  const link = document.createElement('a');
  link.href = URL.createObjectURL(new Blob([content], { type }));
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 4000);
}

export function base64Bytes(text: string) {
  return Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
}

/** A value from Wikidata, for reading. */
export function fmtFact(f: Fact | undefined) {
  if (!f) return '—';
  if ('number' in f) return fmtNum(f.number);
  if ('item' in f) return f.item.label;
  if ('point' in f) return f.point.map((x) => x.toFixed(2)).join(', ');
  return 'date' in f ? (f.date.length === 4 ? f.date : fmtDate(f.date)) : f.text;
}
