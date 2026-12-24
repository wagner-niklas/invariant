// Query results: a plain table for previews, and the full view with CSV and provenance.
import { Download } from 'lucide-react';
import { useMemo, type ReactNode } from 'react';
import { ActionButton } from '@/components/action';
import { RawIri } from '@/components/links';
import { Code, CodeView, type CodeLanguage } from '@/components/code';
import { DataTable, type Column } from '@/components/data-table';
import { Panel, type Tone } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { ItemGroup } from '@/components/ui/item';
import { request } from '@/lib/api';
import { count, download, fmtNum, fmtTime } from '@/lib/format';
import { isWeb } from '@/lib/iri';
import type { QueryResult, SparqlResult, SparqlTerm } from '@/lib/types';

function Value({ value }: { value: unknown }) {
  if (value == null) return <span className="text-muted-foreground">∅</span>;
  if (typeof value === 'string' && isWeb(value)) return <RawIri iri={value} />;
  return typeof value === 'object' ? JSON.stringify(value) : String(value);
}

const NUMBER = /^-?\d+(\.\d+)?([eE][+-]?\d+)?$/;

/** The rows of a result: any column sorts, and many columns can be hidden. */
export function Rows({ columns, rows, ...props }: { columns: string[]; rows: unknown[][]; title?: ReactNode; description?: ReactNode; actions?: ReactNode }) {
  const known = useMemo(() => {
    const data = rows.map((cells, index) => ({ cells, index }));
    const cols = columns.map((title, i): Column<(typeof data)[number]> => {
      // Exact decimals arrive as text and still sort as numbers.
      const numeric = rows.every((r) => r[i] == null || typeof r[i] === 'number' || (typeof r[i] === 'string' && NUMBER.test(r[i])));
      return {
        id: String(i), title, header: <span className="normal-case">{title}</span>, className: 'max-w-md', align: rows.some((r) => typeof r[i] === 'number') ? 'right' : undefined, cell: ({ cells }) => <Value value={cells[i]} />,
        value: ({ cells }) => (cells[i] == null ? null : numeric ? Number(cells[i]) : typeof cells[i] === 'object' ? JSON.stringify(cells[i]) : String(cells[i])),
      };
    });
    return { data, cols };
  }, [columns, rows]);
  return <DataTable {...props} rows={known.data} columns={known.cols} rowId={(r) => String(r.index)} hideable={columns.length > 6} empty="No rows." />;
}

/** A source stops when there are enough rows to show, so nobody may know how many more there are. */
const rowsOf = ({ row_count, truncated, total }: Pick<QueryResult, 'row_count' | 'truncated'> & { total?: number }) => (truncated ? `First ${count(row_count, 'row')}${total ? ` of ${fmtNum(total)}` : ', there are more'}` : count(row_count, 'row'));

/** What was run, to run it again for all of its rows. */
interface Asked { language: 'sql' | 'sparql'; query: string; params: unknown }
type Table = Pick<QueryResult, 'columns' | 'rows' | 'row_count' | 'truncated' | 'millis' | 'revision'> & { total?: number };

/** Runs the query again and saves everything it returns. A file that was cut off is not saved. */
function DownloadAll({ about: { language, query, params }, file }: { about: Asked; file: string }) {
  return (
    <ActionButton title="Runs the query again and downloads everything it returns" size="sm" variant="outline" icon={<Download />}
      action={async () => (await request(`/api/${language}/download`, { method: 'POST', body: { [language === 'sql' ? 'sql' : 'query']: query, params } })).blob()} onDone={(all) => download(file, all, all.type)}>Download all</ActionButton>
  );
}

export function PreviewTable({ result }: { result: QueryResult }) {
  return (
    <div className="flex flex-col gap-2">
      <Rows columns={result.columns} rows={result.rows} />
      <p className="text-muted-foreground text-xs">{rowsOf(result)} · {result.millis.toFixed(0)} ms · revision {result.revision}</p>
    </div>
  );
}

const csvCell = (v: unknown) => (v == null ? '' : /[",\n]/.test(String(v)) ? `"${String(v).replace(/"/g, '""')}"` : String(v));
const toCsv = (columns: string[], rows: unknown[][]) => [columns, ...rows].map((r) => r.map(csvCell).join(',')).join('\n') + '\n';

const plain = (t?: SparqlTerm): string | null => (!t ? null : t.type === 'triple' ? `<<( ${plain(t.value.subject)} ${plain(t.value.predicate)} ${plain(t.value.object)} )>>` : t.value);

/** SPARQL results in the shape of a SQL result, or null for a graph of quads. */
function asTable({ result, millis, revision }: SparqlResult): Table | null {
  if (result.type !== 'results') return null;
  const { json } = result;
  const columns = json.boolean !== undefined ? ['result'] : json.head.vars;
  const rows = json.boolean !== undefined ? [[String(json.boolean)]] : json.results.bindings.map((b) => columns.map((v) => plain(b[v])));
  return { columns, rows, row_count: rows.length, truncated: result.truncated, total: result.count, millis, revision };
}

/** `actions` stand with the download, above the rows. */
export function ResultView({ result, about, actions }: { result: QueryResult | SparqlResult; about?: Asked | null; actions?: ReactNode }) {
  if ('result' in result) {
    const table = asTable(result);
    if (table) return <><ResultPanel {...table} about={about} actions={actions} /><Provenance result={result} /></>;
    const graph = result.result as Extract<SparqlResult['result'], { type: 'graph' }>;
    return <><Panel title={count(graph.count, 'quad')} description={graph.truncated ? `The first ${fmtNum(graph.nquads.split('\n').length - 1)} are shown.` : undefined} actions={graph.truncated && about && <DownloadAll about={about} file="invariant-result.nq" />}><CodeView code={graph.nquads} language="turtle" /></Panel><Provenance result={result} /></>;
  }
  return <><ResultPanel {...result} about={about} actions={actions} /><Provenance result={result} /></>;
}

function ResultPanel({ columns, rows, row_count, truncated, total, millis, revision, about, actions }: Table & { about?: Asked | null; actions?: ReactNode }) {
  // There are more and nobody counted them: the title stays short, so that the buttons beside it have room.
  const uncounted = truncated && !total;
  return (
    <Rows columns={columns} rows={rows} title={uncounted ? `First ${count(row_count, 'row')}` : rowsOf({ row_count, truncated, total })} description={`${uncounted ? 'There are more · ' : ''}${millis.toFixed(1)} ms · revision ${revision}`}
      actions={<div className="flex flex-wrap items-center justify-end gap-2">
        {actions}
        {truncated && about ? <DownloadAll about={about} file="invariant-result.csv" /> : <Button title="Downloads the rows shown here as a CSV file" size="sm" variant="outline" onClick={() => download('invariant-result.csv', toCsv(columns, rows), 'text/csv')}><Download />Download CSV</Button>}
      </div>} />
  );
}

function Call({ tone = 'secondary', name, meta, code, language, children }: { tone?: Tone; name: string; meta?: string; code: string; language?: CodeLanguage; children?: ReactNode }) {
  return (
    <div role="listitem" className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2"><Badge variant={tone}>{name}</Badge>{meta && <span className="text-muted-foreground text-xs tabular-nums">{meta}</span>}</div>
      <CodeView wrap code={code} language={language} contentClassName="max-h-64" />
      {children}
    </div>
  );
}

/** Every live source call and graph call behind an answer. */
function Provenance({ result: r }: { result: Pick<QueryResult, 'source_calls' | 'graph_calls' | 'rewritten' | 'plan' | 'read_as'> & Pick<SparqlResult, 'sql'> }) {
  if (!r.source_calls?.length && !r.graph_calls?.length && !r.rewritten && !r.plan && !r.read_as) return null;
  return (
    <Panel title="How this was answered">
      <ItemGroup>
        {r.read_as && <Call name="With full names" code={r.read_as} language="sql" />}
        {r.sql?.map((code, i) => <Call key={`t${i}`} name="Tables read as SQL" code={code} language="sql" />)}
        {r.source_calls?.map((c, i) => (
          <Call key={`s${i}`} tone="info" name={`Source ${c.source}`} meta={[c.millis ? `${count(c.rows, 'row')} · ${c.millis.toFixed(1)} ms` : '', c.read_at ? `read ${fmtTime(c.read_at)}` : '', 'read-only'].filter(Boolean).join(' · ')} code={c.statement} language="sql">
            {!!c.params?.length && <p className="text-muted-foreground text-xs">Bound parameters: {c.params.join(', ')}</p>}
            {!!c.pushed_filters?.length && <p className="text-xs">Filters pushed to the source: <Code>{c.pushed_filters.join(' AND ')}</Code></p>}
            {c.account && <p className="text-xs">Ran as: {c.account}</p>}
            {c.join_filter && <p className="text-xs">Join keys pushed to the source: <Code>{c.join_filter}</Code></p>}
          </Call>
        ))}
        {r.graph_calls?.map((c, i) => <Call key={`g${i}`} tone="accent" name={`Graph r${c.revision}`} meta={`${count(c.rows, 'row')} · ${c.millis.toFixed(1)} ms`} code={c.sparql} language="sparql" />)}
        {r.rewritten && <Call name="Rewritten SPARQL" code={r.rewritten} language="sparql" />}
        {r.plan && <Call name="Physical plan" code={r.plan} />}
      </ItemGroup>
    </Panel>
  );
}
