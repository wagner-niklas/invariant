// How far reading, comparing and connecting is, wherever it was started from.
import { useQuery } from '@tanstack/react-query';
import { useEffect, useRef } from 'react';
import { Notice } from '@/components/page';
import { Item, ItemContent, ItemDescription, ItemTitle } from '@/components/ui/item';
import { Progress } from '@/components/ui/progress';
import { Spinner } from '@/components/ui/spinner';
import { refresh, query } from '@/lib/api';
import type { Discovery } from '@/lib/types';

export function useDiscovery() {
  const { data } = useQuery({ ...query<Discovery>('/api/discovery'), refetchInterval: (q) => (q.state.data?.progress.running ? 700 : false) });
  const running = !!data?.progress.running, before = useRef(running);
  // What it made is on every page.
  useEffect(() => { if (before.current && !running) void refresh(); before.current = running; }, [running]);
  return { ...data };
}

export function Working() {
  const { progress: p } = useDiscovery();
  const errors = Object.entries(p?.errors ?? {});
  if (!p?.running && !errors.length) return null;
  return (
    <>
      {p!.running && (
        <Item variant="outline" size="sm" className="bg-card" role="status">
          <ItemContent className="gap-2"><ItemTitle className="flex items-center gap-2"><Spinner />{p!.step || 'Reading'}</ItemTitle>
            {p!.of > 0 && <Progress aria-label="Progress" value={(p!.done / p!.of) * 100} />}
            <ItemDescription className="tabular-nums">{p!.of > 0 && `${p!.done} of ${p!.of}. `}You can leave this page; it goes on.</ItemDescription></ItemContent>
        </Item>
      )}
      {!p!.running && errors.map(([at, message]) => <Notice key={at} tone="warning" title={`${at}: not everything could be read`}>{message}</Notice>)}
    </>
  );
}
