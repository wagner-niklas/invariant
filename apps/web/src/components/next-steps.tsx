// What is left to do, in the order of the work: from the first source to the first metric.
import type { AppLink } from '@/lib/iri';
import { ArrowRight, Check } from 'lucide-react';
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { Panel } from '@/components/page';
import { Button } from '@/components/ui/button';
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemTitle } from '@/components/ui/item';
import { useApis } from '@/lib/api';
import { count } from '@/lib/format';
import type { Catalog, Concept, Discover, ExtractReply, GlossaryState, Ready, RelationshipCounts } from '@/lib/types';

const SHOWN = 5;
interface Step { when: boolean; title: string; text: string; link: AppLink; action: string }

export function NextSteps() {
  const { status, can } = useSession();
  const [{ sources: ready }, { assets }, relations, words, { attention, page }, { counts }, { pages }] = useApis<[{ sources: Record<string, Ready> }, Catalog, RelationshipCounts, GlossaryState, Discover, ExtractReply, { pages: Concept[] }]>('/api/readiness', '/api/data', '/api/relations', '/api/glossary', '/api/discover', '/api/extraction?limit=1', '/api/pages');
  const [all, setAll] = useState(false);
  const { found, connections, approved, pending } = status.review;
  const sum = (f: (r: Ready) => number) => Object.values(ready).reduce((n, r) => n + f(r), 0);
  const suggested = sum((r) => r.suggested), undecided = sum((r) => r.undecided), alone = sum((r) => r.tables - r.connected);
  const tables = assets.filter((a) => a.kind === 'table'), selected = tables.some((a) => a.selected);
  const types = attention.filter((a) => a.id.startsWith('type:')), questions = types.reduce((n, t) => n + t.count, 0);
  const others = found - connections;
  const steps: Step[] = [
    { when: !status.sources.length && can('admin'), title: 'Connect your first source', text: 'A database, lakehouse files or a file of your own. Invariant only reads.', link: { to: '/sources' }, action: 'Connect' },
    { when: tables.length > 0 && !selected, title: 'Choose the tables you want to use', text: 'Open a source and select its tables and columns.', link: { to: '/sources' }, action: 'Choose' },
    { when: approved > 0, title: `${count(approved, 'approved change')} not published`, text: 'Queries and agents only see what is published.', link: { to: '/review', search: { status: 'approved' } }, action: 'Publish' },
    { when: pending > found, title: `${count(pending - found, 'change')} ${pending - found === 1 ? 'waits' : 'wait'} for review`, text: 'Sent by people or agents, or read from columns somebody chose. They are live after somebody approved them.', link: { to: '/review' }, action: 'Review' },
    { when: suggested > 0, title: `${count(suggested, 'name')} can be explained`, text: 'Recovered from what the tables hold and what they are connected to. Accept them together or correct them.', link: { to: '/tables', search: { show: 'suggested' } }, action: 'Look at them' },
    { when: connections > 0 || (alone > 1 && !relations.search.last && !relations.in_use), title: connections ? `${count(connections, 'relationship')} between tables found` : 'Relationships between tables are not searched yet', text: 'Which column holds the key of which table, also between systems.', link: { to: '/relationships' }, action: connections ? 'Look at them' : 'Search' },
    { when: undecided > 0, title: `${count(undecided, 'column')} may hold a secret`, text: 'Until you decide, only administrators see them.', link: { to: '/tables', search: { show: 'protected' } }, action: 'Decide' },
    { when: words.unknown_total > 0, title: `${count(words.unknown_total, 'abbreviation')} nobody has explained`, text: 'Explain each once. It then counts for every column that uses it.', link: { to: '/tables', search: { view: 'words' } }, action: 'Explain' },
    // The kinds that were recognised are one step under Discoveries already.
    { when: counts.suggested > 0 && !page.findings.some((f) => f.action.do === 'build'), title: `${count(counts.suggested, 'column')} can give entities or a dictionary`, text: 'Each says which table or value it was recognised by. Accept them together or correct them.', link: { to: '/extraction', search: { show: 'suggested' } }, action: 'Look at them' },
    { when: questions > 0, title: `${count(questions, 'question')} about ${types.slice(0, 2).map((t) => t.title.toLowerCase()).join(' and ')}${types.length > 2 ? ' and others' : ''}`, text: 'They may be the same in the real world. Only a person can tell.', link: types.length === 1 ? { to: '/entities', search: { type: types[0]!.id.slice(5) } } : { to: '/entities', search: { state: 'ambiguous' } }, action: 'Answer' },
    { when: others > 0, title: `${count(others, 'other suggestion')}`, text: 'For example values that no dictionary explains yet.', link: { to: '/review', search: { status: 'suggested' } }, action: 'Look at them' },
    { when: selected && !pages.length, title: 'Write your first concept', text: 'Say what a term means and which table holds it.', link: { to: '/concepts' }, action: 'Start' },
    { when: pages.length > 0 && !pages.some((p) => p.metric), title: 'Define your first metric', text: 'One calculation under a name that everybody uses.', link: { to: '/metrics' }, action: 'Start' },
  ];
  const open = steps.filter((s) => s.when);
  return (
    <Panel title="Needs your attention">
      {!open.length ? <p className="flex items-center gap-2"><Check className="text-success size-4" />Nothing waits for you.</p> : (
        <ItemGroup className="gap-2!">
          {open.slice(0, all ? undefined : SHOWN).map((s) => (
            <Item key={s.title} role="listitem" variant="outline" size="sm">
              <ItemContent className="min-w-0"><ItemTitle className="line-clamp-none">{s.title}</ItemTitle><ItemDescription className="line-clamp-none">{s.text}</ItemDescription></ItemContent>
              <ItemActions><Button title="Opens the page where this is done" asChild size="sm" variant="outline"><Link {...s.link}>{s.action}<ArrowRight /></Link></Button></ItemActions>
            </Item>
          ))}
        </ItemGroup>
      )}
      {open.length > SHOWN && !all && <Button title="Show the rest" variant="ghost" size="sm" className="self-start" onClick={() => setAll(true)}>{open.length - SHOWN} more</Button>}
    </Panel>
  );
}
