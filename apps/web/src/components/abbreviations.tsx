// What short forms mean. One explanation counts for every table and column that uses it.
import { getRouteApi, Link } from '@tanstack/react-router';
import { Trash2 } from 'lucide-react';
import { useState } from 'react';
import { useSession } from '@/app/session';
import { ActionButton, useAction } from '@/components/action';
import { useWaits, WAITS } from '@/components/change-form';
import { DataTable } from '@/components/data-table';
import { Choice, onSubmit } from '@/components/form';
import { Panel } from '@/components/page';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Spinner } from '@/components/ui/spinner';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { post, useApis } from '@/lib/api';
import { count, fmtNum } from '@/lib/format';
import type { Abbreviation, Catalog, GlossaryState } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

const route = getRouteApi('/tables');

export function Abbreviations() {
  const { can } = useSession();
  const waits = useWaits();
  const asked = route.useSearch().short?.toUpperCase() ?? '';
  const [{ entries, unknown, unknown_total }, { sources }] = useApis<[GlossaryState, Catalog]>('/api/glossary', '/api/data');
  const [drafts, setDrafts] = useState<Record<string, Abbreviation>>({});
  const [own, setOwn] = useState<Abbreviation>({ short: asked && !unknown.some((u) => u.short === asked) ? asked : '', name: '', description: '', source: null });
  const { run, pending } = useAction();
  const may = can('review');
  const where = [{ value: '', label: 'Everywhere' }, ...sources.map((s) => ({ value: s.config.id, label: `Only in ${s.config.title || s.config.id}` }))];
  const write = (list: Abbreviation[], done: () => void) => run(() => post<{ proposal: string }>('/api/glossary', { entries: list }), { onDone: (r) => { waits(r.proposal); done(); } });
  const filled = Object.values(drafts).filter((d) => d.name.trim());
  const rows = [...unknown].sort((a, b) => Number(b.short === asked) - Number(a.short === asked));
  const set = (short: string, change: Partial<Abbreviation>) => setDrafts((all) => ({ ...all, [short]: { ...(all[short] ?? { short, name: '', description: '', source: null }), ...change } }));
  return (
    <>
      <Panel flush title="Not explained" description={unknown_total ? `${count(unknown_total, 'short form')} in names that nobody has explained, the most used first.` : undefined}
        actions={filled.length > 0 && <Button title="Sends the meanings you typed to Review" size="sm" disabled={pending} onClick={() => write(filled, () => setDrafts({}))}>{pending && <Spinner />}Send {fmtNum(filled.length)} to review</Button>}>
        {!rows.length ? <p className="text-muted-foreground px-4 pb-4">Every short form in your names is explained.</p> : (
          <form onSubmit={onSubmit(() => { if (filled.length) void write(filled, () => setDrafts({})); })}>
            <Table className="min-w-[52rem] table-fixed">
              <TableHeader><TableRow className="hover:bg-transparent"><TableHead className="w-28">Short form</TableHead><TableHead className="w-[24%]">Used in</TableHead><TableHead className="w-[24%]">It means</TableHead><TableHead>More about it</TableHead><TableHead className="w-44">Where</TableHead></TableRow></TableHeader>
              <TableBody>{rows.map((u) => (
                <TableRow key={u.short}>
                  <TableCell className="font-mono text-xs font-medium">{u.short}</TableCell>
                  <TableCell className="text-muted-foreground text-xs"><Tip text={u.examples.join(', ')}><span className="block truncate">{u.examples.join(', ')}</span></Tip><Link className="link" to="/tables" search={{ short: u.short }}>{count(u.uses, 'name')}</Link></TableCell>
                  <TableCell><Input autoFocus={u.short === asked} className="h-8" disabled={!may} aria-label={`Meaning of ${u.short}`} value={drafts[u.short]?.name ?? ''} onChange={(e) => set(u.short, { name: e.target.value })} /></TableCell>
                  <TableCell><Input className="h-8" disabled={!may} aria-label={`More about ${u.short}`} value={drafts[u.short]?.description ?? ''} onChange={(e) => set(u.short, { description: e.target.value })} /></TableCell>
                  <TableCell><Choice title="The one source where it means this, or everywhere" size="sm" className="w-full" disabled={!may} label={`Where ${u.short} means this`} value={drafts[u.short]?.source ?? ''} options={where} onValueChange={(v) => set(u.short, { source: v || null })} /></TableCell>
                </TableRow>
              ))}</TableBody>
            </Table>
            <button type="submit" hidden />
          </form>
        )}
      </Panel>
      {may && (
        <Panel title="Add one" description="Also for whole names, or to correct what Invariant assumes. Your explanation comes before the built-in ones.">
          <form className="flex flex-wrap items-end gap-2" onSubmit={onSubmit(() => void write([own], () => setOwn({ short: '', name: '', description: '', source: null })))}>
            <Input className="w-36 font-mono" aria-label="Short form" placeholder="Short form" value={own.short} onChange={(e) => setOwn({ ...own, short: e.target.value })} />
            <Input className="w-56" aria-label="It means" placeholder="It means" value={own.name} onChange={(e) => setOwn({ ...own, name: e.target.value })} />
            <Input className="min-w-48 flex-1" aria-label="More about it" placeholder="More about it" value={own.description} onChange={(e) => setOwn({ ...own, description: e.target.value })} />
            <Choice title="The one source where it means this, or everywhere" label="Where" value={own.source ?? ''} options={where} onValueChange={(v) => setOwn({ ...own, source: v || null })} />
            <Button title="Sends this abbreviation to Review" type="submit" disabled={pending || !own.short.trim() || !own.name.trim()}>Send to review</Button>
          </form>
        </Panel>
      )}
      <DataTable title="Explained here" rows={entries} rowId={(e) => `${e.short} ${e.source ?? ''}`} sort={{ id: 'short' }} searchLabel="Find" search={(e) => `${e.short} ${e.name} ${e.description}`} empty="Nothing yet. Common abbreviations in German and English are built in, and others are learned from descriptions in your data."
        columns={[
          { id: 'short', title: 'Short form', value: (e) => e.short, cell: (e) => <span className="font-mono text-xs">{e.short}</span> },
          { id: 'name', title: 'It means', value: (e) => e.name, cell: (e) => <>{e.name}{e.description && <div className="text-muted-foreground max-w-prose text-xs whitespace-normal">{e.description}</div>}</> },
          { id: 'source', title: 'Where', className: 'text-muted-foreground', value: (e) => e.source ?? '', cell: (e) => (e.source ? sources.find((s) => s.config.id === e.source)?.config.title || e.source : 'Everywhere') },
          ...(may ? [{ id: 'remove', title: '', align: 'right' as const, cell: (e: Abbreviation) => <><Button title="Change what it means" size="sm" variant="ghost" onClick={() => { setOwn(e); scrollTo({ top: 0 }); }}>Edit</Button><ActionButton title={`Removes the meaning of ${e.short}`} size="sm" variant="ghost" icon={<Trash2 />} aria-label={`Remove ${e.short}`} action={() => post('/api/glossary', { entries: [{ ...e, name: '', description: '' }] })} success={WAITS} /></> }] : []),
        ]} />
    </>
  );
}
