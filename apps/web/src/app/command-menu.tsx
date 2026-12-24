import { useQuery } from '@tanstack/react-query';
import { Plus, Search } from 'lucide-react';
import { useDeferredValue, useEffect, useState } from 'react';
import { useNavigate } from '@tanstack/react-router';
import { PAGES, sectionOf } from '@/app/nav';
import { useSession } from '@/app/session';
import { Loading } from '@/components/loading';
import { Skeleton } from '@/components/ui/skeleton';
import { KINDS, useCreate, useKinds, type CreateKind } from '@/components/create/create';
import { Button } from '@/components/ui/button';
import { Command, CommandDialog, CommandGroup, CommandInput, CommandItem, CommandList, CommandShortcut } from '@/components/ui/command';
import { Kbd } from '@/components/ui/kbd';
import { url, query } from '@/lib/api';
import { linkFor, resourceLink, type AppLink } from '@/lib/iri';

export interface Hit { kind: string; iri: string; title: string; snippet: string | null }
export const HIT_KIND: Record<string, string> = { page: 'Concept', entity: 'Entity', table: 'Table', view: 'View', document: 'Document' };
export const hitLink = (hit: Hit, base: string) => (hit.kind === 'entity' ? resourceLink(hit.iri) : linkFor(hit.iri, base));

/** Jump to a page, or find anything published. */
export function CommandMenu() {
  const { base } = useSession();
  const navigate = useNavigate();
  const [open, setOpen] = useState(false);
  const [text, setText] = useState('');
  const term = useDeferredValue(text.trim());
  const { data, isFetching } = useQuery({ ...query<{ hits: Hit[] }>(url('/api/find', { q: term })), enabled: open && term.length > 1, placeholderData: (previous) => previous });
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => { if (e.key.toLowerCase() === 'k' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); setOpen((o) => !o); } };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, []);
  const go = (link: AppLink) => { setOpen(false); setText(''); void navigate(link); };
  const pages = PAGES.filter((p) => `${p.title} ${p.keywords ?? ''}`.toLowerCase().includes(text.trim().toLowerCase()));
  const create = useCreate();
  // "new", "add metric" or just "metric" leads to the forms; without words only pages are listed.
  const words = text.trim().toLowerCase().replace(/^(new|add|create)\b\s*/, '');
  const kinds = useKinds().filter((k) => text.trim() && `${KINDS[k].title} ${KINDS[k].keywords}`.toLowerCase().includes(words));
  const start = (kind: CreateKind) => { setOpen(false); setText(''); create(kind); };
  const hits = term.length > 1 ? data?.hits.slice(0, 8) ?? [] : [];
  // The best match is preselected, also when it arrives after the fixed entries.
  const asked = kinds.length > 0 && words !== text.trim().toLowerCase();
  const best = asked ? `new ${kinds[0]}` : hits[0] ? hits[0].kind + hits[0].iri : pages[0]?.path ?? (kinds[0] ? `new ${kinds[0]}` : 'ask');
  const [selected, setSelected] = useState(best);
  useEffect(() => setSelected(best), [best, text]);
  const creating = kinds.length > 0 && (
    <CommandGroup heading="Create">
      {kinds.map((k) => <CommandItem key={k} value={`new ${k}`} onSelect={() => start(k)}><Plus />New {KINDS[k].title.toLowerCase()}</CommandItem>)}
    </CommandGroup>
  );
  return (
    <>
      <Button title="Search pages and everything published (⌘K)" variant="outline" onClick={() => setOpen(true)} className="text-muted-foreground w-full max-w-80 min-w-0 shrink justify-start font-normal">
        <Search />Search<span className="ml-auto hidden items-center gap-1 sm:flex"><Kbd>⌘K</Kbd></span>
      </Button>
      <CommandDialog open={open} onOpenChange={setOpen} title="Search" description="Find a page, a concept, an entity or a table">
        <Command shouldFilter={false} value={selected} onValueChange={setSelected}>
          <CommandInput placeholder="Search, or type what you want to create" value={text} onValueChange={setText} />
          <CommandList>
            {asked && creating}
            {isFetching && !hits.length && term.length > 1 && <CommandGroup heading="Published"><Loading label="Searching" className="gap-3 px-2 py-2">{['w-1/2', 'w-2/3', 'w-2/5'].map((w) => <Skeleton key={w} className={`h-4 ${w}`} />)}</Loading></CommandGroup>}
            {hits.length > 0 && (
              <CommandGroup heading="Published">
                {hits.map((hit) => (
                  <CommandItem key={hit.kind + hit.iri} value={hit.kind + hit.iri} onSelect={() => go(hitLink(hit, base))}>
                    <span className="truncate">{hit.title}</span><CommandShortcut className="tracking-normal">{HIT_KIND[hit.kind] ?? hit.kind}</CommandShortcut>
                  </CommandItem>
                ))}
              </CommandGroup>
            )}
            {pages.length > 0 && (
              <CommandGroup heading="Go to">
                {pages.map(({ path, title, icon: Icon }) => <CommandItem key={path} value={path} onSelect={() => go({ to: path })}><Icon />{title}{sectionOf(path) && <CommandShortcut className="tracking-normal">{sectionOf(path)!.title}</CommandShortcut>}</CommandItem>)}
              </CommandGroup>
            )}
            {!asked && creating}
            {text.trim() && (
              <CommandGroup heading="More">
                <CommandItem value="all" onSelect={() => go({ to: '/search', search: { q: text.trim() } })}><Search />See all results for “{text.trim()}”</CommandItem>
              </CommandGroup>
            )}
          </CommandList>
        </Command>
      </CommandDialog>
    </>
  );
}
