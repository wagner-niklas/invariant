// What stands in for content that is still loading: shadcn's Skeleton in the shape of what comes.
// Placeholders fade in after a moment, so quick answers show none at all.
import { cn } from 'cn';
import type { ReactNode } from 'react';
import { sectionOf, TITLES } from '@/app/nav';
import { Mark } from '@/brand/logo';
import { SectionTabs } from '@/components/section-page';
import { Page, Panel } from '@/components/page';
import { Skeleton } from '@/components/ui/skeleton';
import { Tabs } from '@/components/ui/tabs';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';

const range = (n: number) => Array.from({ length: n }, (_, i) => i);
const WIDTHS = ['w-3/5', 'w-4/5', 'w-1/2', 'w-2/3', 'w-3/4'];
const width = (i: number) => WIDTHS[i % WIDTHS.length];

/** Around placeholders: says once that something loads. */
export function Loading({ children, className, label = 'Loading' }: { children: ReactNode; className?: string; label?: string }) {
  return <div role="status" aria-label={label} className={cn('loading-in flex min-w-0 flex-col gap-5', className)}>{children}</div>;
}

/** The app icon at work, in the middle of what it stands for. */
export function LoadingMark({ label = 'Loading', className }: { label?: string; className?: string }) {
  return <div role="status" aria-label={label} className={cn('loading-in grid size-full place-items-center', className)}><Mark className="logo-working w-16" /></div>;
}

export function TextLines({ lines = 3 }: { lines?: number }) {
  return <div className="flex flex-col gap-2.5">{range(lines).map((i) => <Skeleton key={i} className={cn('h-4', i === lines - 1 ? 'w-2/5' : i % 2 ? 'w-11/12' : 'w-full')} />)}</div>;
}

export function TableRows({ rows = 6, columns = 4, bare }: { rows?: number; columns?: number; bare?: boolean }) {
  const table = (
    <Table>
      <TableHeader><TableRow className="hover:bg-transparent">{range(columns).map((c) => <TableHead key={c} className={c > 1 ? 'max-sm:hidden' : undefined}><Skeleton className="h-3 w-16" /></TableHead>)}</TableRow></TableHeader>
      <TableBody>{range(rows).map((r) => <TableRow key={r} className="hover:bg-transparent">{range(columns).map((c) => <TableCell key={c} className={cn('py-3', c > 1 && 'max-sm:hidden')}><Skeleton className={cn('h-4', width(r + c * 2))} /></TableCell>)}</TableRow>)}</TableBody>
    </Table>
  );
  return bare ? table : <Panel flush>{table}</Panel>;
}

export function ListRows({ rows = 5 }: { rows?: number }) {
  return <div className="flex flex-col gap-4">{range(rows).map((i) => <div key={i} className="flex flex-col gap-2"><Skeleton className={cn('h-4', width(i))} /><Skeleton className="h-3 w-1/4" /></div>)}</div>;
}

export function FormFields({ fields = 3 }: { fields?: number }) {
  return <div className="flex flex-col gap-6">{range(fields).map((i) => <div key={i} className="flex flex-col gap-2.5"><Skeleton className="h-3.5 w-24" /><Skeleton className={cn('rounded-lg', i === 1 ? 'h-20' : 'h-9')} /></div>)}<Skeleton className="h-9 w-28 rounded-lg" /></div>;
}

export function CodeLines({ lines = 4 }: { lines?: number }) {
  return <div className="bg-card flex flex-col gap-2.5 rounded-lg border p-4">{range(lines).map((i) => <Skeleton key={i} className={cn('h-3', width(i))} />)}</div>;
}

/** A Panel with a title and some lines. */
export function PanelLines({ lines = 3 }: { lines?: number }) {
  return <Panel><Skeleton className="h-4 w-40" /><TextLines lines={lines} /></Panel>;
}

const Aside = ({ children, side }: { children: ReactNode; side: ReactNode }) => <div className="grid items-start gap-6 lg:grid-cols-[minmax(20rem,2fr)_minmax(0,3fr)]">{side}<div className="min-w-0 max-lg:hidden">{children}</div></div>;
const BODIES: Record<string, () => ReactNode> = {
  '/': () => <><Panel><Skeleton className="h-4 w-32" /><ListRows rows={3} /></Panel><div className="grid gap-4 sm:grid-cols-3">{range(3).map((i) => <Panel key={i}><Skeleton className="h-3.5 w-24" /><Skeleton className="h-7 w-16" /><Skeleton className="h-3 w-32 max-w-full" /></Panel>)}</div><Panel><Skeleton className="h-4 w-24" /><ListRows /></Panel></>,
  '/query': () => <div className="grid items-start gap-6 lg:grid-cols-[17rem_minmax(0,1fr)]"><div className="max-lg:hidden"><Panel><ListRows rows={7} /></Panel></div><CodeLines lines={8} /></div>,
  '/domains': () => <div className="grid items-start gap-6 md:grid-cols-[13rem_minmax(0,1fr)]"><div className="flex flex-col gap-2">{range(5).map((i) => <Skeleton key={i} className="h-8 rounded-lg" />)}</div><div className="flex flex-col gap-5"><PanelLines /><PanelLines /></div></div>,
  '/review': () => <><Skeleton className="h-9 w-96 max-w-full rounded-lg" /><Aside side={<Panel><ListRows rows={7} /></Panel>}><Panel><Skeleton className="h-6 w-1/2" /><TextLines lines={4} /><TableRows bare rows={3} columns={2} /></Panel></Aside></>,
  '/concepts': () => <Panel><ListRows rows={6} /></Panel>,
  '/metrics': () => <>{range(3).map((i) => <PanelLines key={i} />)}</>,
  '/rules': () => <>{range(3).map((i) => <PanelLines key={i} />)}</>,
  '/search': () => <><Skeleton className="h-10 rounded-lg" /><Panel><ListRows /></Panel></>,
  '/export': () => <><Panel><FormFields fields={2} /></Panel><PanelLines /></>,
  '/models': () => <><Panel><ListRows rows={4} /></Panel><Panel><FormFields fields={2} /></Panel></>,
  '/access': () => <><PanelLines /><PanelLines /><TableRows rows={3} /></>,
};
const CONCEPT = <div className="grid items-start gap-6 lg:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">{[3, 2].map((n) => <div key={n} className="flex flex-col gap-6">{range(3).map((i) => <PanelLines key={i} lines={n} />)}</div>)}</div>;
const TABLE = () => <TableRows rows={8} />;

/** A page before its data is there. Its title shows at once where the address already tells it. */
export function PageSkeleton({ path = location.pathname, search = '' }: { path?: string; search?: string }) {
  if (path === '/graph') return <LoadingMark label="Loading the graph" className="h-[calc(100svh-3rem)]" />;
  const section = sectionOf(path);
  // These pages are about one thing, whose name is not known yet.
  const one = (/[?&](iri|set|id|type)=/.test(search) || (path === '/sources' && /[?&]source=/.test(search))) || ['/asset', '/resource', '/linking', '/authorize'].includes(path);
  const title = one ? undefined : section?.title ?? TITLES[path];
  return (
    <Page wide={['/query', '/review', '/tables', '/extraction', '/entities'].includes(path)} role="status" aria-label="Loading">
      <div className="flex flex-col gap-2.5">
        {one && <Skeleton className="loading-in h-3.5 w-40" />}
        {title ? <h1 className="text-2xl font-semibold tracking-tight">{title}</h1> : <Skeleton className="loading-in h-8 w-64 max-w-full" />}
        <Skeleton className="loading-in h-4 w-[32rem] max-w-full" />
      </div>
      {section && !one && <Tabs value={path} activationMode="manual"><SectionTabs section={section} tab={path} /></Tabs>}
      <div className="loading-in flex flex-col gap-5">{one && path === '/concepts' ? CONCEPT : one ? <><PanelLines lines={2} /><TableRows rows={6} /></> : (BODIES[path] ?? TABLE)()}</div>
    </Page>
  );
}
