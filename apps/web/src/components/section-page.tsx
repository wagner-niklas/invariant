import { Table2 } from 'lucide-react';
import type { ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { kindsAt, sectionOf, type Section } from '@/app/nav';
import { useSession } from '@/app/session';
import { EmptyState, Page, PageHeader, Panel } from '@/components/page';
import { Suggested } from '@/components/suggested';
import { Button } from '@/components/ui/button';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { fmtNum } from '@/lib/format';

/** What a tab of Sources shows while there are no tables to work on. */
export const NoTables = ({ children }: { children: string }) => (
  <Panel><EmptyState icon={Table2} title="No tables chosen yet" action={<Button title="Opens the sources, where tables are chosen" asChild variant="outline"><Link to="/sources">Go to Connections</Link></Button>}>{children}</EmptyState></Panel>
);

/** How many suggestions a tab has. */
function useSuggested() {
  const { kinds } = useSession().status.review;
  return (tab: string) => kindsAt(tab).reduce((n, k) => n + (kinds[k] ?? 0), 0);
}

/** The tabs themselves, which are also there while a tab loads. */
export function SectionTabs({ section, tab }: { section: Section; tab: string }) {
  const waiting = useSuggested();
  return (
    <TabsList aria-label={section.title} className="no-scrollbar max-w-full justify-start overflow-x-auto">
      {/* On a phone the open one can be outside of what is seen. */}
      {section.tabs.map((t) => (
        <TabsTrigger title={t.about} key={t.path} value={t.path} asChild className="flex-none px-3">
          <Link to={t.path} ref={t.path === tab ? (a) => { const list = a?.parentElement; if (a && list) list.scrollLeft = a.offsetLeft - (list.clientWidth - a.offsetWidth) / 2; } : undefined}>
            {t.title}{waiting(t.path) > 0 && <span className="text-muted-foreground tabular-nums" aria-label={`${waiting(t.path)} to look at`}>{fmtNum(waiting(t.path))}</span>}
          </Link>
        </TabsTrigger>
      ))}
    </TabsList>
  );
}

/** One tab of Sources, Knowledge or Settings, with what was found and belongs there. Every tab keeps its own address. */
export function SectionPage({ tab, description, actions, wide, children }: { tab: string; description: ReactNode; actions?: ReactNode; wide?: boolean; children: ReactNode }) {
  const section = sectionOf(tab)!;
  return (
    <Page wide={wide}>
      <PageHeader title={section.title} description={description} actions={actions} />
      <Tabs value={tab} activationMode="manual" className="gap-5">
        <SectionTabs section={section} tab={tab} />
        <TabsContent value={tab} className="flex min-w-0 flex-col gap-5"><Suggested tab={tab} />{children}</TabsContent>
      </Tabs>
    </Page>
  );
}
