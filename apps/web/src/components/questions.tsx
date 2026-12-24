// Questions that can be asked right away: each is a query that was written from what is known, and
// opens in Query with its text.
import { useQuery } from '@tanstack/react-query';
import { ArrowRight } from 'lucide-react';
import { Link, linkOptions } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { Panel } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { query, url } from '@/lib/api';
import type { Question } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

export const askLink = (q: Question) => linkOptions({ to: '/query', search: { lang: q.language }, state: { [q.language]: q.query } });

export function QuestionList({ questions }: { questions: Question[] }) {
  return (
    <ul className="-mx-2.5 flex flex-col">
      {questions.map((q) => (
        <li key={q.title + q.query}><Tip text={q.query}><Link {...askLink(q)} className="hover:bg-muted focus-visible:ring-ring/40 flex items-center gap-3 rounded-lg px-2.5 py-2 outline-none focus-visible:ring-2">
          <span className="min-w-0 flex-1 wrap-anywhere">{q.title}</span><Badge title="The language of the query" variant="outline">{q.language === 'sql' ? 'SQL' : 'SPARQL'}</Badge><ArrowRight className="text-muted-foreground size-4 shrink-0" />
        </Link></Tip></li>
      ))}
    </ul>
  );
}

/** What can be asked about a kind of entity. */
export function KindQuestions({ list, title }: { list: string; title: string }) {
  const { can } = useSession();
  const { data } = useQuery({ ...query<{ questions: Question[] }>(url('/api/questions', { list })), enabled: can('query') });
  if (!data?.questions.length) return null;
  return <Panel title={`Ask about ${title.toLowerCase()}`} description="Each opens as a query you can run or change."><QuestionList questions={data.questions} /></Panel>;
}
