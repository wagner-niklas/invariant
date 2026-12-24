// Several entities side by side: what is the same about them stands in one line.
import { resourceLink } from '@/lib/iri';
import type { ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { SmartLink } from '@/components/links';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { url, useApis } from '@/lib/api';
import { count } from '@/lib/format';
import type { EntityPage } from '@/lib/types';

export function CompareEntities({ iris, footer }: { iris: string[]; footer?: ReactNode }) {
  const pages = useApis<{ entity: EntityPage | null }[]>(...iris.map((iri) => url('/api/entity', { iri }))).flatMap((r) => (r.entity ? [r.entity] : []));
  const lines = (all: ReactNode[]) => (all.length ? <ul className="flex flex-col gap-0.5">{all.map((x, i) => <li key={i} className="wrap-anywhere">{x}</li>)}</ul> : <span className="text-muted-foreground">—</span>);
  const related = [...new Map(pages.flatMap((p) => p.related.filter((r) => !r.incoming).map((r) => [r.property, r.title] as const)))];
  const rows: [string, (p: EntityPage) => ReactNode][] = [
    ['Type', (p) => lines(p.kinds.map((k) => k.title))],
    ['Other names', (p) => lines(p.aliases.slice(0, 8))],
    ['Identifiers', (p) => lines(p.identifiers.slice(0, 8))],
    ...related.map(([property, title]): [string, (p: EntityPage) => ReactNode] => [title, (p) => lines(p.related.filter((r) => r.property === property && !r.incoming).flatMap((r) => r.entries.slice(0, 5).map((e) => <Link key={e.iri} className="link" {...resourceLink(e.iri)}>{e.name}</Link>)))]),
    ['Records', (p) => lines(p.held.filter((h) => h.record).slice(0, 8).map((h) => <><span className="text-muted-foreground">{h.source_title}, {h.table_title}:</span> <span className="font-mono text-xs">{h.values.slice(0, 3).join(', ')}{h.values.length > 3 && ` +${h.values.length - 3}`}</span></>))],
    ['Named in', (p) => { const n = p.held.filter((h) => !h.record).length; return n ? count(n, 'column') : <span className="text-muted-foreground">—</span>; }],
    ['Elsewhere', (p) => lines(p.elsewhere.map((x) => <SmartLink key={x.iri} href={x.iri}>{x.source}: {x.name}</SmartLink>))],
  ];
  return (
    <div className="flex flex-col gap-5">
      <div className="overflow-x-auto rounded-xl border">
        <Table>
          <TableHeader><TableRow className="hover:bg-transparent"><TableHead className="w-28" />{pages.map((p) => <TableHead key={p.iri} className="min-w-44 whitespace-normal"><Link className="link" {...resourceLink(p.iri)}>{p.name}</Link></TableHead>)}</TableRow></TableHeader>
          <TableBody>{rows.map(([title, cell]) => <TableRow key={title}><TableCell className="text-muted-foreground align-top text-xs">{title}</TableCell>{pages.map((p) => <TableCell key={p.iri} className="align-top whitespace-normal">{cell(p)}</TableCell>)}</TableRow>)}</TableBody>
        </Table>
      </div>
      {footer}
    </div>
  );
}
