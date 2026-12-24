// The columns of one table, each with what is extracted from it and the concepts it holds.
import { useQuery } from '@tanstack/react-query';
import { useState } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { useCreate } from '@/components/create/create';
import { DataTable } from '@/components/data-table';
import { useDiscovery, Working } from '@/components/discovery';
import { ColumnProperty } from '@/components/column-property';
import { asUse, ExtractChoice, useExtract } from '@/components/extract-choice';
import { IriLink } from '@/components/links';
import { Button } from '@/components/ui/button';
import { ValuesPanel } from '@/components/value-meaning';
import { post, url, useApis, query } from '@/lib/api';
import { count } from '@/lib/format';
import type { Asset, ColumnSays, ColumnUse, ExtractReply, TableMeta } from '@/lib/types';

export function ColumnMatching({ asset, meta: table }: { asset: Asset; meta: TableMeta }) {
  // Columns left out of a selected table cannot be used; the page of the source brings them back.
  const meta = { ...table, columns: table.columns.filter((c) => (c.selected || !asset.selected) && !c.measure) };
  const left = asset.selected ? table.columns.filter((c) => !c.selected).length : 0;
  const { can } = useSession();
  const create = useCreate();
  const [{ columns }, { columns: extracts }] = useApis<[{ columns: ColumnUse[] }, ExtractReply]>(url('/api/columns', { table: asset.id }), url('/api/extraction', { table: asset.id, limit: '5000' }));
  const { data: says } = useQuery({ ...query<ColumnSays>(url('/api/columns/properties', { table: asset.id })), enabled: asset.selected });
  const uses = new Map(columns.map((c) => [c.column, c])), gives = new Map(extracts.map((e) => [e.column, e]));
  const [viewing, setViewing] = useState<ColumnUse | null>(null);
  const { busy, choose } = useExtract();
  const running = useDiscovery().progress?.running ?? false;
  const may = can('review') && asset.selected && !busy && !running;
  // What costs money is asked for one by one.
  const suggested = extracts.filter((e) => e.state === 'suggested' && !e.paid);
  const on = extracts.filter((e) => e.now !== 'nothing').length;
  return (
    <>
      {asset.selected && <Working />}
      <DataTable title="Columns" description={asset.selected ? `${on} of ${meta.columns.length} are extracted` : count(meta.columns.length, 'column')} rows={meta.columns} rowId={(c) => c.name} pageSize={50} searchLabel="Filter columns" search={(c) => `${c.name} ${c.comment ?? ''}`} empty="No column matches."
        actions={may && can('publish') && can('query') && suggested.length > 0 && <ActionButton title="Reads the values of all suggested columns of this table. What is found waits in Review." size="sm" variant="outline" action={() => post('/api/extraction', { columns: suggested.map((e) => e.iri), paid: false })} success="Reading has started">Extract {suggested.length} suggested</ActionButton>}
        footer={<>{left > 0 && <>{count(left, 'column')} not selected. <Link className="link" to="/sources" search={{ source: table.table_ref.source }}>Change the selection</Link>. </>}Distinct values are collected from extracted columns, never rows. <Link className="link" to="/extraction" search={{ table: asset.id }}>Why each one</Link></>}
        columns={[
          { id: 'name', title: 'Column', value: (c) => c.name, cell: (c) => <><span className="font-mono text-xs">{c.name}</span>{c.comment && <div className="text-muted-foreground max-w-prose text-xs">{c.comment}</div>}</> },
          { id: 'type', title: 'Type', className: 'text-muted-foreground max-md:hidden', value: (c) => c.type, cell: (c) => c.type },
          { id: 'gives', title: 'Extract as', cell: (c) => { const e = gives.get(c.name); return e ? <div className="flex flex-wrap items-center gap-2"><ExtractChoice e={e} busy={busy === e.iri} disabled={!may} onChoose={(as) => void choose(e, as)} />{e.now !== 'nothing' && !!e.values && <Button title="Shows the values and what they mean" size="xs" variant="outline" aria-label={`Values of ${c.name}`} onClick={() => setViewing(asUse(e))}>Values</Button>}</div> : '—'; } },
          ...(says?.properties.length ? [{ id: 'property', title: 'Property', cell: (c: TableMeta['columns'][number]) => { const e = gives.get(c.name); return e && <ColumnProperty column={e.iri} name={c.name} paid={e.paid} says={says} may={can('review') && can('query')} />; } }] : []),
          { id: 'concept', title: 'Concept', value: (c) => uses.get(c.name)?.pages[0]?.[1], cell: (c) => { const use = uses.get(c.name); return <>{use?.pages.map(([iri, label]) => <div key={iri}><IriLink iri={iri}>{label}</IriLink></div>)}{use && !use.pages.length && can('review') && <Button title="Writes a concept that says what this column means" size="sm" variant="ghost" className="text-muted-foreground -my-1.5 -ml-2" onClick={() => create('concept', { held_in: [use.iri] })}>Explain</Button>}</>; } },
        ]} />
      <ValuesPanel column={viewing} onClose={() => setViewing(null)} />
    </>
  );
}
