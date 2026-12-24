import { GraphStar, BookOpen, Boxes, CircleCheck, Code2, Database, Download, FolderTree, History, KeyRound, LayoutGrid, Link2, ListChecks, Pickaxe, Settings, Shapes, ShieldCheck, Sigma, Sparkles, Table2, type LucideIcon } from 'lucide-react';
import type { FileRouteTypes } from '@/routeTree.gen';

export interface NavItem { path: FileRouteTypes['to']; title: string; /** What is there, shown on hover. */ about: string; icon: LucideIcon; keywords?: string }
/** One entry of the menu that has several tabs. Every tab keeps its own address. */
export interface Section { title: string; about: string; icon: LucideIcon; tabs: NavItem[]; /** Pages about one thing that are reached from here. */ inside: FileRouteTypes['to'][] }

/** What data there is: where it comes from, what it is called, how it belongs together and what
 * is taken out of it. */
const SOURCES: Section = {
  title: 'Sources', about: 'Your data: where it comes from, what it is called and how it belongs together', icon: Database, inside: ['/asset'], tabs: [
    { path: '/sources', title: 'Connections', about: 'The systems your data lives in, and which tables are used', icon: Database, keywords: 'sources data connect postgres mysql mariadb sql server mssql azure sqlite snowflake databricks lakehouse files documents upload csv' },
    { path: '/tables', title: 'Tables & columns', about: 'Names and descriptions of tables and columns', icon: Table2, keywords: 'sources data schema names descriptions views abbreviations glossary secret protected select' },
    { path: '/relationships', title: 'Relationships', about: 'Which columns hold the keys of another table', icon: Link2, keywords: 'sources connections foreign keys joins cross-source' },
    { path: '/extraction', title: 'Extraction', about: 'Which columns entities and codes are read from', icon: Pickaxe, keywords: 'sources entities identifiers value dictionaries codes columns matching' },
  ],
};
const KNOWLEDGE: Section = {
  title: 'Knowledge', about: 'What your data means: entities, concepts, metrics, rules and domains', icon: BookOpen, inside: ['/resource', '/linking'], tabs: [
    { path: '/entities', title: 'Values', about: 'The entities and dictionaries of your data, from all sources', icon: Boxes, keywords: 'knowledge things records duplicates same properties wikidata links identity' },
    { path: '/concepts', title: 'Concepts', about: 'What the words of your organisation mean', icon: BookOpen, keywords: 'knowledge definitions glossary terms' },
    { path: '/metrics', title: 'Metrics', about: 'Figures with one agreed calculation', icon: Sigma, keywords: 'knowledge definitions measures kpi calculation sql' },
    { path: '/rules', title: 'Rules', about: 'What has to be true of the data, and whether it is', icon: ListChecks, keywords: 'knowledge definitions shacl checks' },
    { path: '/domains', title: 'Domains', about: 'The areas everything is sorted into', icon: FolderTree, keywords: 'knowledge definitions areas subdomains' },
    { path: '/ontology', title: 'Advanced', about: 'The formal classes and properties behind it all', icon: Shapes, keywords: 'knowledge definitions ontology owl formal classes and properties' },
  ],
};
const SETTINGS: Section = {
  title: 'Settings', about: 'Access, models, revisions, export and standards', icon: Settings, inside: [], tabs: [
    { path: '/access', title: 'Access', about: 'Tokens and connections for people and agents', icon: KeyRound, keywords: 'settings tokens mcp agents plugins chatgpt claude oauth' },
    { path: '/models', title: 'Models', about: 'Language models that may help, and what was sent to them', icon: Sparkles, keywords: 'settings llm provider ai' },
    { path: '/revisions', title: 'Revisions', about: 'Everything that was published, and the way back', icon: History, keywords: 'settings history rollback published' },
    { path: '/export', title: 'Export', about: 'Take the knowledge with you as files', icon: Download, keywords: 'settings import rdf json-ld okf ossie' },
    { path: '/conformance', title: 'Conformance', about: 'How well the published knowledge follows the standards', icon: ShieldCheck, keywords: 'settings standards validation shacl skos' },
  ],
};
const SECTIONS = [SOURCES, KNOWLEDGE, SETTINGS];
export const sectionOf = (path: string) => SECTIONS.find((s) => s.tabs.some((t) => t.path === path));

export const REVIEW: NavItem = { path: '/review', title: 'Review', about: 'Changes that wait for a decision. Nothing is live before.', icon: CircleCheck, keywords: 'proposals suggestions approve publish waiting rejected' };
/** The menu, in the order of the work. Nothing is live before it went through Review. */
export const MENU: (NavItem | Section)[] = [
  { path: '/', title: 'Overview', about: 'What you have, and what to do next', icon: LayoutGrid, keywords: 'home discover next steps activity' },
  SOURCES,
  KNOWLEDGE,
  REVIEW,
  { path: '/graph', title: 'Graph', about: 'How everything is connected, as a picture', icon: GraphStar, keywords: 'network planes relationships paths' },
  { path: '/query', title: 'Query', about: 'Ask your data and knowledge with SQL or SPARQL', icon: Code2, keywords: 'ask sql sparql questions' },
];
export const MENU_END: (NavItem | Section)[] = [SETTINGS];
/** Every page there is, for the search. */
export const PAGES: NavItem[] = [...MENU, ...MENU_END].flatMap((x) => ('tabs' in x ? x.tabs : [x]));

/** Where suggestions of a kind are offered. Review has all of them. */
const PLACES: Record<string, string[]> = {
  '/tables': ['names', 'asset_page', 'schema_change', 'view'],
  '/relationships': ['relationship'],
  '/extraction': ['code_list_binding', 'value_mapping', 'ambiguity', 'entity_set', 'unbinding'],
  '/entities': ['entities', 'alias', 'external_link', 'world_links', 'stale_link'],
  '/concepts': ['knowledge', 'concept_match'],
  '/metrics': ['metric'],
  '/rules': ['rule'],
  '/domains': ['domain'],
  '/ontology': ['semantic_resource'],
};
export const kindsAt = (path: string) => PLACES[path] ?? [];
export const placeOf = (kind: string) => PAGES.find((p) => kindsAt(p.path).includes(kind));

export const TITLES: Record<string, string> = {
  ...Object.fromEntries(PAGES.map((i) => [i.path, i.title])),
  '/ontology': 'Classes and properties',
  '/search': 'Search', '/linking': 'Find more about entities', '/asset': 'Asset', '/resource': 'Resource', '/authorize': 'Authorize',
};
