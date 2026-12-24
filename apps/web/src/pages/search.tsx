import { getRouteApi, Link } from '@tanstack/react-router';
import { useQuery } from '@tanstack/react-query';
import { cn } from 'cn';
import { SearchX } from 'lucide-react';
import { Fragment, useDeferredValue, useEffect, useState } from 'react';
import { HIT_KIND, hitLink, type Hit } from '@/app/command-menu';
import { useSession } from '@/app/session';
import { ListRows, Loading } from '@/components/loading';
import { EmptyState, Notice, Page, PageHeader, Panel, SearchInput } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemSeparator, ItemTitle } from '@/components/ui/item';
import { url, query } from '@/lib/api';

const route = getRouteApi('/search');

export default function Search() {
  const { base } = useSession();
  const navigate = route.useNavigate();
  const asked = route.useSearch().q ?? '';
  const [text, setText] = useState(asked);
  // A new search from the command menu replaces the text; typing here updates the address.
  const [seen, setSeen] = useState(asked);
  if (asked !== seen) { setSeen(asked); if (asked !== text.trim()) setText(asked); }
  const term = useDeferredValue(text.trim());
  useEffect(() => {
    const timer = setTimeout(() => { if (term !== asked) void navigate({ search: { q: term || undefined }, replace: true }); }, 300);
    return () => clearTimeout(timer);
  }, [term, asked, navigate]);
  const { data, error, isPlaceholderData } = useQuery({ ...query<{ hits: Hit[] }>(url('/api/find', { q: term })), enabled: !!term, placeholderData: (previous) => previous });
  return (
    <Page>
      <PageHeader title="Search" description="Everything published: concepts, entities, tables, views and documents. It runs on this server and never calls a model." />
      <SearchInput label="Search" value={text} onValueChange={setText} autoFocus className="h-10 sm:w-full" />
      {error && <Notice tone="error">{error.message}</Notice>}
      {term && !data && !error && <Loading label="Searching"><Panel><ListRows /></Panel></Loading>}
      {term && data && (data.hits.length ? (
        <Panel flush aria-busy={isPlaceholderData} className={cn('transition-opacity', isPlaceholderData && 'opacity-60')}>
          <ItemGroup className="gap-0!">
            {data.hits.map((hit, i) => (
              <Fragment key={hit.kind + hit.iri}>
                {i > 0 && <ItemSeparator className="my-0" />}
                <div role="listitem"><Item asChild className="rounded-none"><Link {...hitLink(hit, base)}>
                  <ItemContent className="min-w-0"><ItemTitle className="line-clamp-none wrap-anywhere">{hit.title}</ItemTitle>{hit.snippet && <ItemDescription className="max-w-prose">{hit.snippet}</ItemDescription>}</ItemContent>
                  <ItemActions><Badge title="What was found" variant="secondary">{HIT_KIND[hit.kind] ?? hit.kind}</Badge></ItemActions>
                </Link></Item></div>
              </Fragment>
            ))}
          </ItemGroup>
        </Panel>
      ) : <Panel><EmptyState icon={SearchX} title="Nothing matches">Try fewer or different words. Only published content is searched.</EmptyState></Panel>)}
    </Page>
  );
}
