// Query: write SQL or SPARQL about everything that is connected. The names are at hand, mistakes
// are found while you type, and a model is asked only when you want one to help.
import { getRouteApi, useRouterState } from '@tanstack/react-router';
import { keepPreviousData, useQuery } from '@tanstack/react-query';
import type { EditorView } from '@codemirror/view';
import { Blocks, ChevronDown, Copy, Ellipsis, PanelLeft, Play, RefreshCw, Sparkles, Square, Table2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { useSession } from '@/app/session';
import { SubmitButton } from '@/components/action';
import { CodeEditor } from '@/components/code-editor';
import { useCreate } from '@/components/create/create';
import { onSubmit } from '@/components/form';
import { Notice, Page, PageHeader } from '@/components/page';
import { ParamFields } from '@/components/param-fields';
import { QueryBasis } from '@/components/query-basis';
import { QueryBuilder } from '@/components/query-builder';
import { QueryData } from '@/components/query-data';
import { QueryHelp, type HelpRequest } from '@/components/query-help';
import { Fixes, QueryProblem } from '@/components/query-problem';
import { ResultView } from '@/components/result-table';
import { SaveResult } from '@/components/save-result';
import { Button } from '@/components/ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuTrigger, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuSeparator, DropdownMenuCheckboxItem } from '@/components/ui/dropdown-menu';
import { Input } from '@/components/ui/input';
import { InputGroupButton } from '@/components/ui/input-group';
import { Kbd } from '@/components/ui/kbd';
import { Sheet, SheetContent, SheetHeader, SheetTitle, SheetTrigger } from '@/components/ui/sheet';
import { Tabs, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { Working } from '@/components/working';
import { ApiError, post, query } from '@/lib/api';
import { errorText, fmtNum, fmtTime } from '@/lib/format';
import { NOT_RUN, loadText, remember, setLanguage, setText, startRun, useQueryStore, useRecent, type Language, type QueryText } from '@/lib/query-store';
import type { Checked, Provider, QueryResult, SparqlResult } from '@/lib/types';
import { insertion } from '@/lib/vocabulary';

/** The rows that are sent to be looked at, unless more are asked for with one query. All of them can
 * be downloaded. More than the most would be slow to hold in a browser. */
const ROWS = 1000, MOST_ROWS = 100_000, LIMITS = [100, ROWS, 10_000, MOST_ROWS];
interface Example { title: string; query: string }

/** The last Wednesday that is a week old: the day of the week on which European patents appear. */
function patentDay() {
  const day = new Date(Date.now() - 7 * 86_400_000);
  day.setUTCDate(day.getUTCDate() - ((day.getUTCDay() + 4) % 7));
  return day.toISOString().slice(0, 10);
}

/** A question for a publisher of open data, in both languages. It runs with nothing connected. */
function openData(title: string, publisher: string, asked: string, sql: [select: string, rest: string], order = ''): Record<Language, Example> {
  const note = `SERVICE asks ${publisher} while the query runs. Only what is between its braces is sent.`;
  return {
    sql: { title, query: `-- ${note}
-- To combine it with your data, JOIN a table on a column that both have.
${sql[0]}
FROM SPARQL_TABLE('
${asked}')
${sql[1]}` },
    sparql: { title, query: `# ${note}
${asked}${order && `\n${order}`}` },
  };
}

const OPEN_DATA = [
  openData('Countries by population (Wikidata)', 'Wikidata', `SELECT ?country ?population WHERE {
  SERVICE <https://query.wikidata.org/sparql> {
    ?c <http://www.wikidata.org/prop/direct/P31> <http://www.wikidata.org/entity/Q3624078> ;
       <http://www.wikidata.org/prop/direct/P1082> ?population ;
       <http://www.w3.org/2000/01/rdf-schema#label> ?country .
    # Not those that have ended.
    FILTER NOT EXISTS { ?c <http://www.wikidata.org/prop/direct/P576> ?end }
    FILTER(LANG(?country) = "en")
  }
}`, ['SELECT country, MAX(population) AS population', 'GROUP BY country\nORDER BY population DESC\nLIMIT 20'], 'ORDER BY DESC(?population)\nLIMIT 20'),
  openData('New European patents (EPO)', 'the European Patent Office', `SELECT ?number ?title WHERE {
  SERVICE <https://data.epo.org/linked-data/query> {
    SELECT ?number ?title WHERE {
      # B1 is a patent that was granted.
      ?p <http://data.epo.org/linked-data/def/patent/publicationDate> "${patentDay()}"^^<http://www.w3.org/2001/XMLSchema#date> ;
         <http://data.epo.org/linked-data/def/patent/publicationAuthority> <http://data.epo.org/linked-data/id/st3/EP> ;
         <http://data.epo.org/linked-data/def/patent/publicationKind> <http://data.epo.org/linked-data/def/patent/publicationKind_B1> ;
         <http://data.epo.org/linked-data/def/patent/publicationNumber> ?number ;
         <http://data.epo.org/linked-data/def/patent/titleOfInvention> ?title .
      FILTER(LANG(?title) = "en")
    }
    LIMIT 20
  }
}`, ['SELECT number, title', 'ORDER BY number']),
  openData('UK house prices by month (HM Land Registry)', 'HM Land Registry', `SELECT ?month ?price WHERE {
  SERVICE <https://landregistry.data.gov.uk/landregistry/query> {
    ?o <http://landregistry.data.gov.uk/def/ukhpi/refRegion> <http://landregistry.data.gov.uk/id/region/united-kingdom> ;
       <http://landregistry.data.gov.uk/def/ukhpi/refMonth> ?month ;
       <http://landregistry.data.gov.uk/def/ukhpi/averagePrice> ?price .
  }
}`, ['SELECT month, price', 'ORDER BY month DESC\nLIMIT 24'], 'ORDER BY DESC(?month)\nLIMIT 24'),
];

const route = getRouteApi('/query');

export default function Query() {
  const { can } = useSession();
  const navigate = route.useNavigate();
  const last = useQueryStore((s) => s.language);
  const { lang } = route.useSearch();
  // Another page may hand over a query to look at.
  const given = useRouterState({ select: (s) => s.location.state });
  const language = lang ?? (given.sparql ? 'sparql' : given.sql ? 'sql' : last);
  useEffect(() => { setLanguage(language); }, [language]);
  useEffect(() => {
    for (const l of ['sql', 'sparql'] as const) if (given[l] && given[l] !== useQueryStore.getState().texts[l]?.q) loadText(l, { q: given[l], p: '{}' });
  }, [given]);
  if (!can('query')) return <Page><PageHeader title="Query" /><Notice tone="error">Querying needs the query scope.</Notice></Page>;
  return (
    <Page wide>
      <Tabs value={language} onValueChange={(l) => void navigate({ search: { lang: l as Language } })}>
        <div className="flex flex-wrap items-center gap-x-5 gap-y-2"><h1 className="text-2xl font-semibold tracking-tight">Query</h1><TabsList><TabsTrigger title="For tables, views and metrics" value="sql">SQL</TabsTrigger><TabsTrigger title="For the knowledge graph" value="sparql">SPARQL</TabsTrigger></TabsList></div>
      </Tabs>
      <Workbench key={language} language={language} />
    </Page>
  );
}

/** Waits until typing pauses. */
function useSettled<T>(value: T, ms: number) {
  const [settled, setSettled] = useState(value);
  useEffect(() => { const timer = setTimeout(() => setSettled(value), ms); return () => clearTimeout(timer); }, [value, ms]);
  return settled;
}

/** What is wrong or surprising in the text, found without reading a row. */
function useCheck(language: Language, text: QueryText) {
  const { status } = useSession();
  const settled = useSettled(JSON.stringify([text.q, text.p]), 450);
  const { data } = useQuery({
    queryKey: ['query-check', status.revision, language, settled], staleTime: 60_000, retry: false, placeholderData: keepPreviousData,
    queryFn: async () => {
      const [q, p] = JSON.parse(settled) as [string, string];
      return { q, ...await post<Checked>('/api/query/check', { language, query: q, params: JSON.parse(p || '{}') }) };
    },
  });
  return { checked: data, current: data?.q === text.q };
}

const STARTS = /^\s*(--|#|\(|(select|with|ask|construct|describe|prefix|base|explain|values)\b)/i;

/** How many rows of the answer are shown: one of the usual numbers, or one that is typed. */
function RowLimit({ limit, onChange }: { limit: number; onChange: (rows: number) => void }) {
  const [open, setOpen] = useState(false);
  const [typed, setTyped] = useState('');
  const custom = Math.floor(Number(typed)), valid = custom >= 1 && custom <= MOST_ROWS;
  const choose = (rows: number) => { onChange(rows); setTyped(''); setOpen(false); };
  return (
    <DropdownMenu open={open} onOpenChange={setOpen}>
      <DropdownMenuTrigger asChild><InputGroupButton size="sm" title="The most rows shown for this query. A download has all of them." className="px-2 tabular-nums">Limit ({fmtNum(limit)})<ChevronDown /></InputGroupButton></DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-44">
        <DropdownMenuRadioGroup value={String(limit)} onValueChange={(v) => choose(Number(v))}>
          {LIMITS.map((n) => <DropdownMenuRadioItem key={n} value={String(n)} title={`Shows up to ${fmtNum(n)} rows`}>{fmtNum(n)}{n === ROWS && <span className="text-muted-foreground ml-1">default</span>}</DropdownMenuRadioItem>)}
        </DropdownMenuRadioGroup>
        <DropdownMenuSeparator />
        {/* The menu would take the keys for finding its items, and Enter would run the query. */}
        <Input type="number" min={1} max={MOST_ROWS} aria-label="Custom limit" placeholder="Custom" value={typed} onChange={(e) => setTyped(e.target.value)} className="h-8 tabular-nums"
          onKeyDown={(e) => { if (e.key !== 'Escape') e.stopPropagation(); if (e.key === 'Enter') { e.preventDefault(); if (valid) choose(custom); } }} />
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function Workbench({ language }: { language: Language }) {
  const { can } = useSession();
  const create = useCreate();
  const examples = useQuery(query<Record<Language, Example[]>>('/api/query/examples')).data?.[language] ?? [];
  const recent = useRecent((s) => s.all).filter((r) => r.language === language).slice(0, 15);
  const stored = useQueryStore((s) => s.texts[language]);
  const text = stored ?? { q: examples[0]?.query ?? '', p: '{}' };
  const { pending, result, error, problem, about, stop } = useQueryStore((s) => s.runs[language]) ?? NOT_RUN;
  const loaded = useQueryStore((s) => s.loaded);
  const { checked, current } = useCheck(language, text);
  const providers = useQuery(query<{ providers: Provider[] }>('/api/llm/providers')).data?.providers.filter((p) => p.ready) ?? [];
  const [help, setHelp] = useState<{ id: number; request: HelpRequest } | null>(null);
  const [explain, setExplain] = useState(false);
  const [selected, setSelected] = useState('');
  // Asked for with this query only: another one that is opened starts at the usual number again.
  const [asked, setAsked] = useState({ for: loaded, rows: ROWS });
  const limit = asked.for === loaded ? asked.rows : ROWS;
  const [browsing, setBrowsing] = useState(false);
  const [building, setBuilding] = useState(false);
  const form = useRef<HTMLFormElement>(null);
  const view = useRef<EditorView | null>(null);
  const part = selected.trim() !== text.q.trim() && STARTS.test(selected) ? selected : '';
  // The error of a run is about its text; once that changed, the check speaks.
  const failed = !!error && (about?.query === text.q || !!about && text.q.includes(about.query));
  const wrong = failed ? undefined : checked?.problem ?? undefined;
  // Notes about what ran are shown with its result.
  const notes = failed || wrong || (result && about?.query === text.q) ? [] : checked?.notes ?? [];
  /** When the oldest rows were read that were there already. */
  const earlier = result?.source_calls?.flatMap((c) => c.read_at ?? []).sort()[0];
  const names = checked?.params ?? [];
  /** The values of what is written `$name`; others are kept for when it is written again. */
  const params = (q = text.q) => Object.fromEntries(Object.entries(JSON.parse(text.p || '{}') as Record<string, unknown>).filter(([name]) => new RegExp(`\\$${name}(?!\\w)`).test(q)));

  async function execute(q = text.q, fresh = false) {
    const bound = params(q), about = { query: q, params: bound };
    const { finish, signal } = startRun(language, about);
    remember(language, { q, p: text.p });
    try {
      finish({ result: await (language === 'sql' ? post<QueryResult>('/api/sql', { sql: q, params: bound, explain, fresh, max_rows: limit }, signal) : post<SparqlResult>('/api/sparql', { query: q, params: bound, fresh, max_rows: limit }, signal)) });
    } catch (e) {
      finish({ error: errorText(e), problem: e instanceof ApiError ? e.problem : undefined });
    }
  }
  /** Replaces the query and offers the way back. */
  function use(next: QueryText, run: boolean) {
    const before = text;
    loadText(language, next);
    setHelp(null);
    if (before.q.trim() && before.q !== next.q) toast('The query was replaced', { action: { label: 'Undo', onClick: () => loadText(language, before) } });
    if (run) void execute(next.q);
  }
  function fix(q: string, run: boolean) {
    // A selected part was run: only that part is replaced.
    const whole = about && about.query !== text.q && failed ? text.q.replace(about.query, () => q) : q;
    use({ ...text, q: whole }, run);
  }
  function insert(name: string, column = false) {
    const v = view.current;
    if (!v) return;
    const { from, to } = v.state.selection.main, untouched = from === 0 && to === 0;
    const at = untouched ? v.state.doc.length : from, { drop, text } = insertion(language, v.state.sliceDoc(0, at), name, column);
    v.dispatch({ changes: { from: at - drop, to: untouched ? at : to, insert: text }, selection: { anchor: at - drop + text.length }, scrollIntoView: true, userEvent: 'input' });
    v.focus();
  }
  function ask(task: HelpRequest['task']) {
    const subject = task === 'fix' && failed && about ? about : { query: text.q, params: params() };
    setHelp({ id: (help?.id ?? 0) + 1, request: { task, ...subject, error: task === 'fix' ? (failed ? error : wrong?.message ?? '') : '' } });
  }
  const askFix = providers.length > 0 && <Button type="button" size="xs" variant="ghost" title="You see what would be sent before it is sent" onClick={() => ask('fix')}><Sparkles />Ask a model</Button>;
  const data = <QueryData language={language} onInsert={(name, column) => { setBrowsing(false); insert(name, column); }} onShow={(q) => { setBrowsing(false); use({ q, p: '{}' }, true); }} />;
  const marks = [...(failed && about?.query === text.q ? [problem] : [wrong]).flatMap((p) => (p?.range && (failed || current) ? [p.range] : [])), ...(current ? notes : []).flatMap((n) => (n.range ? [{ ...n.range, note: true }] : []))];
  return (
    <div className="flex min-w-0 flex-col gap-5">
      {/* The list stands beside the editor only: an answer is read at the full width. */}
      <div className="grid gap-6 lg:min-h-[max(24rem,50svh)] lg:grid-cols-[17rem_minmax(0,1fr)]">
        {/* However long the list is, it is as tall as the editor and scrolls inside. */}
        <aside aria-label="Data" className="relative max-lg:hidden"><div className="bg-card absolute inset-0 flex min-h-0 flex-col rounded-xl border p-3">{data}</div></aside>
        <form ref={form} className="flex min-w-0 flex-col gap-3" onSubmit={onSubmit(() => void execute(part || text.q))} onKeyDown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); if (text.q.trim()) form.current?.requestSubmit(); } }}>
          <CodeEditor language={language} rows={8} className="lg:flex-1 lg:[&>div:has(>.cm-editor)]:flex-1 lg:[&>div>.cm-editor]:h-full lg:[&_.cm-content]:min-h-full" aria-label={language === 'sql' ? 'SQL query' : 'SPARQL query'} placeholder={language === 'sql' ? 'SELECT … FROM …' : 'SELECT … WHERE { … }'}
            value={text.q} onValueChange={(q) => setText(language, { ...text, q })} marks={marks} onSelected={setSelected} onReady={(v) => { view.current = v; }}
            error={failed ? error : ''} errorAction={(!!problem?.fixes.length || askFix) && <div className="flex flex-wrap gap-1.5"><Fixes fixes={problem?.fixes ?? []} onFix={(q) => fix(q, true)} />{askFix}</div>}
            status={(wrong || notes.length > 0 || (!!checked?.columns.length && current && !result)) && (
              <div className="flex w-full flex-col gap-2 px-3 pb-3" aria-live="polite">
                {wrong && <QueryProblem problem={wrong} disabled={!current} onFix={(q) => fix(q, false)} />}
                {notes.map((n) => <QueryProblem key={n.message} note problem={n} disabled={!current} onFix={(q) => fix(q, false)} />)}
                {!wrong && !!checked?.columns.length && <p className="text-muted-foreground truncate text-xs">Returns {checked.columns.map(([name]) => name).join(', ')}</p>}
              </div>
            )}
            footer={<div className="@container flex w-full min-w-0 flex-wrap items-center gap-1">
              <Sheet open={browsing} onOpenChange={setBrowsing}>
                <SheetTrigger asChild><InputGroupButton size="sm" title="Tables and columns to put into the query" aria-label="Data" className="lg:hidden"><PanelLeft /><span className="hidden @lg:inline">Data</span></InputGroupButton></SheetTrigger>
                <SheetContent side="left" className="p-4" aria-describedby={undefined}><SheetHeader className="p-0 pb-2"><SheetTitle>Data</SheetTitle></SheetHeader>{data}</SheetContent>
              </Sheet>
              <DropdownMenu>
                <DropdownMenuTrigger asChild><InputGroupButton size="sm" title="Queries made from your data, those you ran before, and help putting one together" className="px-2">Examples<ChevronDown /></InputGroupButton></DropdownMenuTrigger>
                <DropdownMenuContent align="start" className="max-h-96 w-80 max-w-[calc(100vw-2rem)]">
                  {language === 'sql' && <DropdownMenuItem title="Choose what you want to know and get the SQL" onSelect={() => setBuilding(true)}><Blocks />Put together</DropdownMenuItem>}
                  {language === 'sql' && <DropdownMenuSeparator />}
                  {examples.length > 0 && <DropdownMenuLabel>From your data</DropdownMenuLabel>}
                  {examples.map((e) => <DropdownMenuItem title={e.query} key={e.title} onSelect={() => use({ q: e.query, p: '{}' }, false)}>{e.title}</DropdownMenuItem>)}
                  {examples.length > 0 && <DropdownMenuSeparator />}
                  <DropdownMenuLabel>Open data</DropdownMenuLabel>
                  {OPEN_DATA.map(({ [language]: e }) => <DropdownMenuItem title={e.query} key={e.title} onSelect={() => use({ q: e.query, p: '{}' }, false)}>{e.title}</DropdownMenuItem>)}
                  {recent.length > 0 && <DropdownMenuSeparator />}
                  {recent.length > 0 && <DropdownMenuLabel>Recent</DropdownMenuLabel>}
                  {recent.map((r) => <DropdownMenuItem key={r.at} title={r.q} onSelect={() => use({ q: r.q, p: r.p }, false)}><span className="truncate font-mono text-xs">{r.q.replace(/^\s*(--|#).*$/gm, '').replace(/\s+/g, ' ').trim()}</span></DropdownMenuItem>)}
                </DropdownMenuContent>
              </DropdownMenu>
              <DropdownMenu>
                <DropdownMenuTrigger asChild><InputGroupButton size="icon-sm" title="More" aria-label="More"><Ellipsis /></InputGroupButton></DropdownMenuTrigger>
                <DropdownMenuContent align="start" className="w-52">
                  <DropdownMenuItem disabled={!text.q.trim()} onSelect={() => void navigator.clipboard.writeText(text.q).then(() => toast('Query copied'))}><Copy />Copy query</DropdownMenuItem>
                  {providers.length > 0 && <DropdownMenuItem disabled={!text.q.trim()} title="Let a model describe what this query does" onSelect={() => ask('explain')}><Sparkles />Explain</DropdownMenuItem>}
                  {language === 'sql' && can('review') && <DropdownMenuItem disabled={!text.q.trim() || !!wrong || names.length > 0} title={names.length > 0 ? 'A view cannot have parameters' : 'Use this query like a table'} onSelect={() => create('view', { sql: text.q })}><Table2 />Save as view</DropdownMenuItem>}
                  {language === 'sql' && <><DropdownMenuSeparator /><DropdownMenuCheckboxItem title="Also shows how the query is carried out" checked={explain} onCheckedChange={setExplain}>Show plan</DropdownMenuCheckboxItem></>}
                </DropdownMenuContent>
              </DropdownMenu>
              <div className="ml-auto flex items-center gap-1">
                <RowLimit limit={limit} onChange={(n) => setAsked({ for: loaded, rows: n })} />
                <SubmitButton title={part ? 'Runs only what is selected (⌘ Enter)' : 'Runs the query (⌘ Enter)'} size="sm" pending={pending} disabled={!text.q.trim()} icon={<Play />}>{part ? 'Run selection' : 'Run'}<Kbd className="bg-primary-foreground/15 text-primary-foreground hidden @xl:inline-flex">⌘↵</Kbd></SubmitButton>
              </div>
            </div>} />
          <ParamFields key={loaded} names={names} json={text.p} optional={language === 'sparql'} onJson={(p) => setText(language, { ...text, p })} />
        </form>
      </div>
        {help && providers.length > 0 && <QueryHelp key={help.id} request={help.request} language={language} providers={providers} current={text.q} onUse={(q, run) => fix(q, run)} onClose={() => setHelp(null)} />}
        {pending ? <div className="flex items-center gap-3"><Working label="Running" />{stop && <Button type="button" size="sm" variant="outline" title="Ends the query, also at the sources it reads" onClick={stop}><Square />Stop</Button>}</div> : result && <>
          {result.notes?.map((n) => <QueryProblem key={n.message} note problem={n} disabled={about?.query !== text.q} onFix={(q) => fix(q, true)} className="bg-card rounded-xl border p-3" />)}
          {about && <QueryBasis key={about.query} language={language} about={about} />}
          {earlier && about && <div className="text-muted-foreground flex flex-wrap items-center gap-2 text-sm"><span>The rows were read {fmtTime(earlier)}, when the same was asked.</span><Button type="button" size="xs" variant="outline" title="Reads the sources again" onClick={() => void execute(about.query, true)}><RefreshCw />Read again</Button></div>}
          <ResultView result={result} about={about && { language, ...about }} actions={language === 'sql' && about && 'row_count' in result && <SaveResult key={about.query} sql={about.query} params={about.params} />} />
        </>}
        <QueryBuilder open={building} onOpenChange={setBuilding} onWritten={(q) => { setBuilding(false); use({ q, p: '{}' }, false); }} />
    </div>
  );
}
