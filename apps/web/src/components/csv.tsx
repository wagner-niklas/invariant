// Files as tables: uploading them, giving a table a new version, its earlier versions, and deleting it.
import { Download, History, RefreshCw, Table2, Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useDropzone } from 'react-dropzone';
import { useNavigate } from '@tanstack/react-router';
import { toast } from 'sonner';
import { useSession } from '@/app/session';
import { ActionButton, SubmitButton, useAction } from '@/components/action';
import { confirm } from '@/components/confirm';
import { FileDrop, fileSize } from '@/components/file-drop';
import { Choice, FormField, SidePanel, onSubmit } from '@/components/form';
import { Notice } from '@/components/page';
import { Button } from '@/components/ui/button';
import { FieldDescription, FieldGroup } from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import { Spinner } from '@/components/ui/spinner';
import { api, del, post, request, url, useApi } from '@/lib/api';
import { count, download, errorText, fmtTime } from '@/lib/format';
import type { Catalog, Source, SourceConfig } from '@/lib/types';

const ACCEPT = {
  'text/csv': ['.csv'], 'text/tab-separated-values': ['.tsv'], 'text/plain': ['.txt'], 'application/vnd.apache.parquet': ['.parquet'],
  'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet': ['.xlsx'], 'application/vnd.ms-excel.sheet.macroEnabled.12': ['.xlsm'],
};
export interface CsvFile {
  name: string; rows: number; bytes: number; uploaded_at: string; uploaded_by: string;
  /** Kept as it was uploaded. */ original?: string | null;
  /** The sheet of a workbook. */ sheet?: string | null;
  delta?: { version: number } | null;
  /** The versions before, the newest first. */ earlier?: CsvFile[];
}
export interface CsvFiles { files: Record<string, CsvFile>; used: { bytes: number; limit: number | null }; place: string }
interface Changes { added: string[]; removed: string[]; retyped: [name: string, before: string, after: string][]; rows_before: number; rows_after: number }
interface Uploaded { applied: boolean; table: string; file: CsvFile; changes: Changes | null; status: Source | null; /** One of them has to be chosen. */ sheets?: string[] }

export const filesPath = (source: string) => `/api/sources/${encodeURIComponent(source)}/files` as const;
const send = (source: string, file: File, params: Record<string, string> = {}) => api<Uploaded>(url(filesPath(source), { name: file.name, ...params }), { method: 'POST', body: file });
const problem = (s: Source | null) => (s && !s.connected ? s.error ?? 'The table could not be opened.' : s?.graph_error);

/** Adds files to a source for uploads: the given one, one that is there already, or a new one. */
export function CsvUpload({ source, onDone }: { source?: string; onDone: (source: string) => void }) {
  const { sources } = useApi<Catalog>('/api/data');
  const most = useSession().me.max_table_bytes ?? undefined;
  const existing = sources.filter((s) => s.config.kind === 'csv');
  const [files, setFiles] = useState<File[]>([]);
  const [target, setTarget] = useState(source ?? existing[0]?.config.id ?? '');
  const [title, setTitle] = useState('Uploaded files');
  const [failed, setFailed] = useState<string[]>([]);
  const { run, pending } = useAction();

  async function upload() {
    let id = target;
    if (!id) {
      const name = title.trim() || 'Uploaded files';
      const base = name.normalize('NFKD').toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^[^a-z]+|_+$/g, '') || 'files';
      const taken = new Set(sources.map((s) => s.config.id));
      id = base;
      for (let n = 2; taken.has(id); n++) id = `${base}_${n}`;
      const config: SourceConfig = { id, kind: 'csv', title: name, domain: 'default', schemas: [], schema_domains: {}, selected_tables: [], excluded_columns: [], settings: {} };
      const made = await post<Source>('/api/sources', { config, secrets: {} });
      if (!made.connected) throw new Error(made.error ?? 'The source could not be created.');
      setTarget(id);
    }
    const errors: string[] = [], left: File[] = [];
    let done = 0;
    for (const file of files) {
      try {
        const first = await send(id, file);
        // Of a workbook with several sheets each becomes a table.
        for (const r of first.sheets?.length ? first.sheets.map((sheet) => () => send(id, file, { sheet })) : [async () => first]) {
          const wrong = problem((await r()).status);
          if (wrong) errors.push(`${file.name} is stored, but: ${wrong}`);
          done++;
        }
      } catch (e) { errors.push(`${file.name}: ${errorText(e)}`); left.push(file); }
    }
    return { id, errors, left, done };
  }

  return (
    <form onSubmit={onSubmit(() => run(upload, { onFail: (e) => setFailed([e]), onDone: ({ id, errors, left, done }) => {
      if (done) toast.success(`Added ${count(done, 'table')}`);
      setFailed(errors);
      setFiles(left); // trying again sends only what is still missing
      if (!errors.length) onDone(id);
    } }))}><FieldGroup>
      <FormField label="Files"><FileDrop files={files} onFiles={(f) => { setFiles(f); setFailed([]); }} accept={ACCEPT} maxSize={most} hint={`CSV, Excel or Parquet${most ? `, up to ${fileSize(most)} each` : ''}. The first line holds the column names.`} disabled={pending} /></FormField>
      {!source && existing.length > 0 && <FormField label="Add to"><Choice title="The source these files are added to" value={target} onValueChange={setTarget} className="w-full" options={[...existing.map((s) => ({ value: s.config.id, label: s.config.title || s.config.id })), { value: '', label: 'A new source' }]} /></FormField>}
      {!target && <FormField label="Name of the source" hint="Keeps files together that belong together. You can add more files later."><Input required value={title} onChange={(e) => setTitle(e.target.value)} /></FormField>}
      <FieldDescription>Each file or sheet becomes a table. The file is kept as it is too, on this server or in its object storage. Separator, encoding and column types are recognised; numbers with a leading zero, such as postcodes, stay text.</FieldDescription>
      {failed.length > 0 && <Notice tone="error" title="Not everything worked">{failed.map((f) => <p key={f}>{f}</p>)}</Notice>}
      <SubmitButton title="Stores the chosen files and makes tables of them" pending={pending} disabled={!files.length} className="self-start">{files.length > 1 ? `Upload ${files.length} files` : 'Upload'}</SubmitButton>
    </FieldGroup></form>
  );
}

const some = (names: string[]) => `${names.slice(0, 5).join(', ')}${names.length > 5 ? ` and ${names.length - 5} more` : ''}`;
function whatChanges({ removed, retyped, rows_after, rows_before }: Changes) {
  return [
    removed.length ? `${removed.length === 1 ? 'This column is' : 'These columns are'} missing: ${some(removed)}.` : '',
    retyped.length ? `Another type: ${some(retyped.map(([name, a, b]) => `${name} (${a} → ${b})`))}.` : '',
    rows_before && !rows_after ? 'It has no rows.' : '',
    'Definitions and queries that use them may stop working.',
  ].filter(Boolean).join(' ');
}

/** What an uploaded table was made from, with a new version or its removal one click away. */
export function CsvActions({ source, table, file }: { source: string; table: string; file: CsvFile }) {
  const { run, pending } = useAction();
  const [shown, setShown] = useState(false);
  const most = useSession().me.max_table_bytes;
  const { getInputProps, open } = useDropzone({ accept: ACCEPT, multiple: false, noClick: true, noDrag: true, noKeyboard: true, onDropAccepted: ([next]) => { if (next) void run(() => update(next)); } });
  async function update(next: File) {
    if (most && next.size > most) throw new Error(`${next.name} is larger than ${fileSize(most)}.`);
    let r = await send(source, next, { replace: table });
    if (r.sheets?.length) throw new Error(`${next.name} has several sheets, and none is called like the one before: ${some(r.sheets)}.`);
    if (!r.applied && r.changes) {
      if (!await confirm({ title: `Update ${table} anyway?`, description: `${next.name} differs from the table. ${whatChanges(r.changes)}`, confirmLabel: 'Update anyway', destructive: true })) return;
      r = await send(source, next, { replace: table, accept: 'true' });
    }
    const wrong = problem(r.status);
    if (wrong) throw new Error(`The new file is stored, but: ${wrong}`);
    toast.success(`${table} now holds ${count(r.file.rows, 'row')}${r.changes?.added.length ? `. New: ${some(r.changes.added)}` : ''}`);
  }
  return (
    <div className="flex items-center gap-1">
      <input {...getInputProps({ 'aria-label': `New version of ${table}` })} />
      <Button size="sm" variant="outline" disabled={pending} aria-busy={pending} title={`${file.name}, uploaded ${fmtTime(file.uploaded_at)} by ${file.uploaded_by.replace(/^\w+:/, '')}`} onClick={open}>{pending ? <Spinner /> : <RefreshCw />}Update</Button>
      <Button size="icon-sm" variant="ghost" aria-label={`Versions of ${table}`} title="The versions of this table and their files" onClick={() => setShown(true)}><History /></Button>
      <ActionButton size="icon-sm" variant="ghost" icon={<Trash2 />} aria-label={`Delete ${table}`} title="Delete" success="Table deleted" action={() => del(`${filesPath(source)}/${encodeURIComponent(table)}`)}
        ask={{ title: `Delete ${table}?`, description: `The uploaded files of all its versions are deleted and cannot be restored. Definitions and queries that use the table stop working.`, confirmLabel: 'Delete table', destructive: true }} />
      <SidePanel open={shown} onOpenChange={setShown} title={`Versions of ${table}`} description="Every upload is a version. Queries use the newest one, unless they name another. How long earlier versions stay is set at the source.">
        <ul className="divide-y">{[file, ...(file.earlier ?? [])].map((f, i) => <Version key={f.uploaded_at} source={source} table={table} file={f} current={!i} />)}</ul>
      </SidePanel>
    </div>
  );
}

function Version({ source, table, file, current }: { source: string; table: string; file: CsvFile; current: boolean }) {
  const navigate = useNavigate();
  const version = file.delta?.version ?? 1;
  const name = `"${source}"."files"."${table.replaceAll('"', '""')}"`;
  return (
    <li className="flex items-center gap-2 py-3">
      <div className="min-w-0 grow">
        <div className="font-medium">Version {version}{current && <span className="text-muted-foreground font-normal"> in use</span>}</div>
        <div className="text-muted-foreground text-xs wrap-anywhere">{file.name}{file.sheet ? `, sheet ${file.sheet}` : ''}, {count(file.rows, 'row')}, {fileSize(file.bytes)}</div>
        <div className="text-muted-foreground text-xs">{fmtTime(file.uploaded_at)} by {file.uploaded_by.replace(/^\w+:/, '')}</div>
      </div>
      <Button size="icon-sm" variant="ghost" aria-label={`Query version ${version}`} title="Opens a query on this version" onClick={() => void navigate({ to: '/query', search: { lang: 'sql' }, state: { sql: `SELECT * FROM ${name}${current ? '' : ` VERSION AS OF ${version}`} LIMIT 100` } })}><Table2 /></Button>
      {file.original && <ActionButton size="icon-sm" variant="ghost" icon={<Download />} aria-label={`Download the file of version ${version}`} title="The file as it was uploaded" action={async () => (await request(url(`${filesPath(source)}/${encodeURIComponent(table)}`, { version: String(version) }))).blob()} onDone={(b) => download(file.name, b, 'application/octet-stream')} />}
    </li>
  );
}
