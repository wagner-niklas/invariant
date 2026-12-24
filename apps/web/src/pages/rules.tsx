// Rules: documented definitions with an optional SHACL-SPARQL check.
import { getRouteApi } from '@tanstack/react-router';
import { ListChecks, Play, Plus } from 'lucide-react';
import { useSession } from '@/app/session';
import { ActionButton } from '@/components/action';
import { DeleteButton } from '@/components/change-form';
import { OpenForm, useCreate } from '@/components/create/create';
import { Places } from '@/components/places';
import { SectionPage } from '@/components/section-page';
import { IriLink } from '@/components/links';
import { CodeView } from '@/components/code';
import { useMore } from '@/components/more';
import { Details, EmptyState, Notice, Panel } from '@/components/page';
import { Rows } from '@/components/result-table';
import { RuleState, SeverityTag } from '@/components/tags';
import { Button } from '@/components/ui/button';
import { Item, ItemContent, ItemDescription, ItemGroup, ItemTitle } from '@/components/ui/item';
import { post, useApi } from '@/lib/api';
import { count, fmtTime } from '@/lib/format';
import type { Rule } from '@/lib/types';

const route = getRouteApi('/rules');

export default function Rules() {
  const { can } = useSession();
  const target = route.useSearch().target;
  const { rules } = useApi<{ rules: Rule[] }>('/api/rules');
  const create = useCreate();
  const own = rules.filter((r) => !r.builtin), builtin = rules.filter((r) => r.builtin);
  const { shown, more } = useMore(own, 30);
  const add = can('review') && <Button title="Something that has to be true of the data" onClick={() => create('rule')}><Plus />New rule</Button>;
  return (
    <SectionPage tab="/rules" description="What must be true, in words and, where possible, as a check on the graph. A failing blocking rule stops publication."
      actions={can('review') && own.length > 0 && <><ActionButton title="Checks all rules against the data now" icon={<Play />} action={() => post<{ checked: number }>('/api/rules/check')} success={(r) => `Checked ${count(r.checked, 'rule')}`}>Check now</ActionButton>{add}</>}>
      {own.length ? shown.map((r) => <RuleItem key={r.iri} rule={r} onEdit={() => create('rule', { rule: r })} />)
        : <Panel><EmptyState icon={ListChecks} title="No rules of your own yet" action={add}>Write down what must be true for your data and terms. You can change or remove a rule at any time.</EmptyState></Panel>}
      {more}
      {builtin.length > 0 && <BuiltIn rules={builtin} />}
      {target && <OpenForm kind="rule" to="/rules" context={{ applies_to: target }} />}
    </SectionPage>
  );
}

function RuleItem({ rule: r, onEdit }: { rule: Rule; onEdit: () => void }) {
  const { can } = useSession();
  const s = r.status;
  return (
    <Panel title={<span className="flex flex-wrap items-center gap-2">{r.title}<SeverityTag severity={r.severity} /><RuleState rule={r} /></span>}
      description={<>Applies to {r.applies_to.slice(0, 10).map((t, i) => <span key={t.iri}>{i > 0 && ', '}<IriLink iri={t.iri} className="font-normal">{t.label}</IriLink></span>)}{r.applies_to.length > 10 && ` and ${r.applies_to.length - 10} more`}{s && <> · checked {fmtTime(s.checked_at)} at revision {s.revision}</>}</>}
      actions={can('review') && <>
        <Button title="Change what it checks and how serious it is" size="sm" variant="outline" onClick={onEdit}>Edit</Button>
        <DeleteButton size="sm" path="/api/rules/retire" body={{ slug: r.slug }} name={r.title} effect="The rule no longer applies and is no longer checked." />
      </>}>
      <p className="max-w-prose leading-relaxed">{r.definition}</p>
      <p className="text-muted-foreground"><Places iri={r.iri} name={r.title} /></p>
      {s?.error && <Notice tone="error">{s.error}</Notice>}
      {(r.select || !!s?.sample?.length) && <div className="flex flex-col gap-1">
        {r.select && <Details label="Show the check"><CodeView code={r.select} language="sparql" /></Details>}
        {!!s?.sample?.length && <Details label="Show violations"><Rows columns={s.columns} rows={s.sample} /></Details>}
      </div>}
    </Panel>
  );
}

/** Invariant's own rules: part of the program, so there is nothing to edit. */
function BuiltIn({ rules }: { rules: Rule[] }) {
  return (
    <Panel flush title="Built-in rules" description="They keep the graph correct and run each time something is published. They are part of Invariant and cannot be edited or switched off.">
      <ItemGroup className="gap-0! divide-y border-t">
        {rules.map((r) => <Item key={r.iri} role="listitem" size="sm" className="rounded-none"><ItemContent className="min-w-0"><ItemTitle className="line-clamp-none wrap-anywhere">{r.title}</ItemTitle><ItemDescription className="line-clamp-none">{r.definition}</ItemDescription></ItemContent></Item>)}
      </ItemGroup>
    </Panel>
  );
}
