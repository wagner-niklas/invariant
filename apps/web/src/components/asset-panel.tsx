// The views or documents there are, as a short list.
import { linkFor } from '@/lib/iri';
import type { LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { DataTable } from '@/components/data-table';
import { Panel } from '@/components/page';
import { fmtTime } from '@/lib/format';
import type { Asset } from '@/lib/types';

export function AssetPanel({ title, empty, icon: Icon, assets, action }: { title: string; empty: string; icon: LucideIcon; assets: Asset[]; action: ReactNode }) {
  const { base } = useSession();
  if (!assets.length) return action ? <Panel title={title} actions={action}><p className="text-muted-foreground">{empty}</p></Panel> : null;
  return (
    <DataTable title={title} actions={action} rows={assets} rowId={(a) => a.id} sort={{ id: 'name' }} search={(a) => a.name} searchLabel={`Find in ${title.toLowerCase()}`}
      columns={[
        { id: 'name', title: 'Name', value: (a) => a.name, cell: (a) => <Link {...linkFor(a.id, base)} className="link inline-flex items-center gap-2 wrap-anywhere"><Icon className="text-muted-foreground size-4 shrink-0" />{a.name}</Link> },
        { id: 'status', title: 'Status', className: 'capitalize', value: (a) => a.status, cell: (a) => a.status },
        ...(title === 'Documents' ? [{ id: 'when', title: 'Uploaded', className: 'text-muted-foreground', value: (a: Asset) => a.last_synchronized, cell: (a: Asset) => fmtTime(a.last_synchronized) }] : []),
      ]} />
  );
}
