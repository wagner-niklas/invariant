// Statements about an IRI, grouped by named graph. Used by the resource page and the graph.
import { Plus } from 'lucide-react';
import { createContext, useContext, useState, type ReactNode } from 'react';
import { Link } from '@tanstack/react-router';
import { useSession } from '@/app/session';
import { SubmitButton, useAction } from '@/components/action';
import { onSubmit } from '@/components/form';
import { RawIri, SmartLink } from '@/components/links';
import { Panel } from '@/components/page';
import { Badge } from '@/components/ui/badge';
import { Input } from '@/components/ui/input';
import { Table, TableBody, TableCell, TableRow } from '@/components/ui/table';
import { post } from '@/lib/api';
import { fmtNum } from '@/lib/format';
import { shortIri, VOCABULARY, resourceLink, linkFor } from '@/lib/iri';
import type { Entity, Places, Resource, SparqlTerm, Statement } from '@/lib/types';
import { Tip } from '@/components/ui/tip';

/** What the IRIs on the page are called. */
const Names = createContext<Record<string, string>>({});

const vocabularyHref = (iri: string) => `/vocab/invariant#${encodeURIComponent(iri.slice(VOCABULARY.length))}`;

/** The published vocabulary is served outside the app, so it opens in a tab of its own. */
function VocabularyLink({ iri }: { iri: string }) {
  return <a href={vocabularyHref(iri)} target="_blank" rel="noopener noreferrer" className="link">{shortIri(iri)}</a>;
}

function Term({ term: o }: { term: SparqlTerm }) {
  const { base } = useSession();
  const names = useContext(Names);
  if (o.type === 'triple') return <>{'<<( '}<Term term={o.value.subject} /> <Term term={o.value.predicate} /> <Term term={o.value.object} />{' )>>'}</>;
  if (o.type === 'bnode') return `_:${o.value}`;
  if (o.type !== 'uri') return <>{o.value}{(o['xml:lang'] || (o.datatype && !o.datatype.endsWith('#string'))) && <span className="text-muted-foreground text-xs"> {o['xml:lang'] ? `@${o['xml:lang']}` : shortIri(o.datatype)}</span>}</>;
  if (o.value.startsWith(VOCABULARY)) return <VocabularyLink iri={o.value} />;
  if (names[o.value]) return <Tip text={o.value}><SmartLink link={resourceLink(o.value)}>{names[o.value]}</SmartLink></Tip>;
  return o.value.startsWith(base) || /^https?:/i.test(o.value) ? <RawIri iri={o.value} /> : o.value;
}

function Row({ predicate, children }: { predicate: ReactNode; children: ReactNode }) {
  return <TableRow><TableCell className="text-muted-foreground w-2/5 wrap-anywhere @lg:w-56">{predicate}</TableCell><TableCell className="wrap-anywhere">{children}</TableCell></TableRow>;
}

function Graph({ name, statements, iri }: { name: string; statements: Statement[]; iri: string }) {
  const { base } = useSession();
  const subjects = new Map<string, Statement[]>();
  for (const s of statements) subjects.set(s.s ?? iri, [...(subjects.get(s.s ?? iri) ?? []), s]);
  return (
    <Panel flush title={!name ? 'Default graph' : name.startsWith('_:') ? name : <SmartLink link={resourceLink(name)}>{shortIri(name, base)}</SmartLink>}>
      {[...subjects].map(([subject, list]) => (
        <div key={subject} className="border-t" id={subject.startsWith(`${iri}#`) ? subject.slice(iri.length + 1) : undefined}>
          {subject !== iri && <p className="px-4 pt-3 font-medium wrap-anywhere">{subject.startsWith('_:') ? subject : <SmartLink link={resourceLink(subject)}>{shortIri(subject, base)}</SmartLink>}</p>}
          <Table className="table-fixed"><TableBody>{list.map((s, i) => <Row key={i} predicate={s.p.startsWith(VOCABULARY) ? <VocabularyLink iri={s.p} /> : shortIri(s.p)}><Term term={s.o} /></Row>)}</TableBody></Table>
        </div>
      ))}
    </Panel>
  );
}

export function Statements({ resource: r, compact }: { resource: Resource; compact?: boolean }) {
  const { base } = useSession();
  const graphs = Object.entries(r.graphs ?? {});
  const incoming = r.incoming ?? [];
  return (
    <Names.Provider value={r.names ?? {}}><div className="@container flex flex-col gap-6">
      {/* A concept page is a skos:Concept too, but its names are edited on the page, not as aliases. */}
      {r.entity && !r.entity.iri.startsWith(`${base}concept/`) && <EntityPanel entity={r.entity} />}
      {r.places && <InData places={r.places} />}
      {!graphs.length && !incoming.length && <p className="text-muted-foreground">Nothing is published about this IRI.</p>}
      {graphs.map(([name, statements]) => <Graph key={name} name={name} statements={statements} iri={r.iri} />)}
      {!!r.omitted_statements && <p className="text-muted-foreground">{fmtNum(r.omitted_statements)} more statements are available in the RDF download.</p>}
      {incoming.length > 0 && (
        <Panel flush title={`Referenced by ${incoming.length}${incoming.length >= 200 ? '+' : ''}`}>
          <Table className="table-fixed border-t"><TableBody>{incoming.slice(0, compact ? 25 : 200).map((s, i) => <Row key={i} predicate={shortIri(s.p)}><SmartLink link={resourceLink(s.s)}>{r.names?.[s.s] ?? shortIri(s.s, base)}</SmartLink></Row>)}</TableBody></Table>
        </Panel>
      )}
    </div></Names.Provider>
  );
}

/** The raw values that mean it. */
function InData({ places: p }: { places: Places }) {
  const { base } = useSession();
  if (!p.values.length) return null;
  return (
    <Panel flush title="In your data"><Table className="table-fixed border-t"><TableBody>
      {p.values.map((x) => <Row key={`${x.table} ${x.column} ${x.value}`} predicate={<Link className="link font-mono text-xs" {...linkFor(x.table_iri, base)}>{x.table.replaceAll('"', '')}</Link>}><span className="text-muted-foreground font-mono text-xs">{x.column}</span> <span className="font-mono text-xs">{x.value}</span></Row>)}
      {p.values_total > p.values.length && <Row predicate="">and {fmtNum(p.values_total - p.values.length)} more</Row>}
    </TableBody></Table></Panel>
  );
}

function EntityPanel({ entity }: { entity: Entity }) {
  const { can } = useSession();
  const [alias, setAlias] = useState('');
  const [lang, setLang] = useState('en');
  const { run, pending } = useAction();
  return (
    <Panel title="Also known as">
      <div className="flex flex-wrap gap-1.5">{entity.labels.map(([text, language], i) => <Badge variant="secondary" key={i}>{text}{language && <span className="opacity-60">{language}</span>}</Badge>)}</div>
      {entity.links.length > 0 && <div className="flex flex-wrap gap-x-4 gap-y-1">{entity.links.map((l) => <span key={l.target}><span className="text-muted-foreground">{l.relation} </span><SmartLink href={l.target}>{shortIri(l.target)}</SmartLink></span>)}</div>}
      {can('review') && (
        <form className="flex flex-wrap gap-2" onSubmit={onSubmit(() => alias.trim() && run(() => post('/api/aliases', { entity: entity.iri, alias: alias.trim(), lang: lang.trim() || 'en' }), { success: 'Alias proposed. It changes answers only after it is approved and published.', onDone: () => setAlias('') }))}>
          <Input className="min-w-36 flex-1" placeholder="New alias" aria-label="Alias" value={alias} onChange={(e) => setAlias(e.target.value)} />
          <Input className="w-16" aria-label="Language tag" value={lang} onChange={(e) => setLang(e.target.value)} />
          <SubmitButton title="Sends the other name to Review" pending={pending} variant="outline" icon={<Plus />}>Propose alias</SubmitButton>
        </form>
      )}
    </Panel>
  );
}
