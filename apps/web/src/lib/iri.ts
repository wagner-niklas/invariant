import { linkOptions, type LinkOptions } from '@tanstack/react-router';
import { parseSearch } from './search';

/** Where a link leads: a page of the app with what it asks for, checked by the types. */
export type AppLink = LinkOptions;

export const VOCABULARY = 'https://w3id.org/invariant/ns#';

const PREFIXES: [namespace: string, prefix: string][] = [
  ['http://www.w3.org/2004/02/skos/core#', 'skos:'], ['http://www.w3.org/2000/01/rdf-schema#', 'rdfs:'], ['http://www.w3.org/1999/02/22-rdf-syntax-ns#', 'rdf:'],
  ['http://www.w3.org/2002/07/owl#', 'owl:'], ['http://www.w3.org/ns/prov#', 'prov:'], ['http://www.w3.org/ns/dcat#', 'dcat:'], ['http://purl.org/dc/terms/', 'dct:'],
  [VOCABULARY, 'inv:'], ['http://www.wikidata.org/entity/', 'wd:'], ['http://dbpedia.org/resource/', 'dbr:'], ['https://sws.geonames.org/', 'gn:'],
  ['http://www.w3.org/2001/XMLSchema#', 'xsd:'], ['http://www.w3.org/ns/shacl#', 'sh:'], ['http://www.w3.org/ns/org#', 'org:'],
];

/** Short, readable form of an IRI. */
export function shortIri(iri: string | null | undefined, base?: string) {
  if (!iri) return '';
  for (const [ns, prefix] of PREFIXES) if (iri.startsWith(ns)) return prefix + iri.slice(ns.length);
  if (base && iri.startsWith(base)) {
    const local = iri.slice(base.length);
    try { return '…/' + decodeURIComponent(local); } catch { return '…/' + local; }
  }
  return iri;
}

export const isWeb = (iri: string) => /^https?:\/\//i.test(iri);
export const resourceLink = (iri: string) => linkOptions({ to: '/resource', search: { iri } });
/** A link to another site; it opens in a new tab. */
const outside = (href: string) => ({ to: href as '/', target: '_blank', rel: 'noopener noreferrer' }) as AppLink;

/** An address that arrives as text: another site, or a path of this app with what it asks for. */
export function linkFromText(href: string): AppLink {
  if (/^[a-z][a-z0-9+.-]*:/i.test(href)) return outside(href);
  const { pathname, search, hash } = new URL(href, 'http://app');
  return { to: pathname as '/', search: parseSearch(search) as never, hash: hash.slice(1) || undefined };
}

/** Where an IRI is read in the app; IRIs of others lead to their own site. */
export function linkFor(iri: string, base: string): AppLink {
  if (!iri) return linkOptions({ to: '/' });
  if (!base || !iri.startsWith(base)) return isWeb(iri) ? outside(iri) : resourceLink(iri);
  const [root, ...rest] = iri.slice(base.length).split('/');
  const table = iri.slice(0, iri.lastIndexOf('/'));
  switch (root) {
    // Without a name it is the glossary itself, not a page in it.
    case 'concept': return !rest[0] ? resourceLink(iri) : linkOptions({ to: '/concepts', search: { iri } });
    case 'source': return linkOptions({ to: '/asset', search: { iri: rest.length === 5 ? table : iri } });
    case 'view': return linkOptions({ to: '/asset', search: { iri: rest.length === 2 ? table : iri } });
    case 'document': return linkOptions({ to: '/asset', search: { iri } });
    case 'domain': return linkOptions({ to: '/domains', search: { d: rest.join('/') } });
    case 'codelist': return linkOptions({ to: '/entities', search: { set: iri } });
    case 'metric': return linkOptions({ to: '/metrics' });
    case 'rule': return linkOptions({ to: '/rules' });
    default: return resourceLink(iri);
  }
}
