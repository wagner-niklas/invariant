// Columns to choose from. There can be very many, so they are searched on the server.
import { useQuery } from '@tanstack/react-query';
import { useEffect, useState } from 'react';
import { query, url } from '@/lib/api';
import type { ColumnUse } from '@/lib/types';

/** `table.column` as its IRI says it, or nothing if this is not a column. */
function columnName(iri: string) {
  const [, kind, path] = /\/(source|view)\/(.+)$/.exec(iri) ?? [];
  const parts = path?.split('/').map((p) => { try { return decodeURIComponent(p); } catch { return p; } }) ?? [];
  if (kind === 'view' && parts.length === 2) return `views.${parts.join('.')}`;
  return kind === 'source' && parts.length === 5 ? [parts[0], ...parts.slice(2)].join('.') : undefined;
}

/** The text somebody stopped typing. */
export function useSettled(text: string, ms = 200) {
  const [settled, setSettled] = useState(text);
  useEffect(() => { const timer = setTimeout(() => setSettled(text), ms); return () => clearTimeout(timer); }, [text, ms]);
  return settled;
}

/** Options for a Picker: what matches the text typed into it, and what is chosen already. */
export function useColumnOptions(chosen: string[]) {
  const [term, setTerm] = useState('');
  const asked = useSettled(term.trim());
  const { data, isFetching } = useQuery({ ...query<{ columns: ColumnUse[] }>(url('/api/columns', { q: asked, limit: '50' }), { live: false }), enabled: asked.length > 1, placeholderData: (previous) => previous });
  const found = (data?.columns ?? []).map((c) => ({ id: c.iri, label: `${c.table}.${c.column}`, hint: `Column, ${c.data_type}` }));
  const known = new Set(found.map((c) => c.id));
  const kept = chosen.flatMap((iri) => { const label = known.has(iri) ? undefined : columnName(iri); return label ? [{ id: iri, label, hint: 'Column' }] : []; });
  return { columns: [...found, ...kept], onSearch: setTerm, searching: isFetching || term.trim() !== asked };
}
