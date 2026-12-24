// The one list of domains that pages, rules, views and documents choose from.
import { useQuery } from '@tanstack/react-query';
import { Choice } from '@/components/form';
import { query } from '@/lib/api';
import type { Domain, DomainTable } from '@/lib/types';

interface WaitingDomain { slug: string; title: string; parent: string | null; proposal: string }
export interface DomainsReply { domains: Domain[]; tables: DomainTable[]; /** New ones that somebody has to approve. */ waiting: WaitingDomain[] }

/** Domains as a two-level list, parents before children. */
export function domainTree(domains: Domain[]) {
  const byTitle = (a: Domain, b: Domain) => a.title.localeCompare(b.title);
  const known = new Set(domains.map((d) => d.slug));
  return domains.filter((d) => d.slug !== 'shared' && !(d.parent && known.has(d.parent))).sort(byTitle).flatMap((d) => [
    { ...d, label: d.title, depth: 0 },
    ...domains.filter((c) => c.parent === d.slug).sort(byTitle).map((c) => ({ ...c, label: `${d.title} / ${c.title}`, depth: 1 })),
  ]);
}

export function DomainSelect({ id, value, onValueChange }: { id?: string; value: string; onValueChange: (value: string) => void }) {
  const { data } = useQuery(query<DomainsReply>('/api/domains'));
  const options = [{ value: 'shared', label: 'Shared' }, ...domainTree(data?.domains ?? []).map((d) => ({ value: d.slug, label: d.label })), ...(data?.waiting ?? []).map((d) => ({ value: d.slug, label: `${d.title} (waits for review)` }))];
  // Keep the saved value selectable while the list loads, and if it is no longer listed.
  if (value && !options.some((o) => o.value === value)) options.push({ value, label: value });
  return <Choice title="The domain that looks after it" id={id} label="Domain" value={value || 'shared'} onValueChange={onValueChange} options={options} className="w-full" />;
}
