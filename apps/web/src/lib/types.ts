// The parts of the server's JSON that the UI reads.
export type Scope = 'read' | 'query' | 'review' | 'publish' | 'admin';
export interface Ref { iri: string; label: string }
interface NotedRef extends Ref { note: string }

export interface Me { name: string; email: string | null; scopes: Scope[]; origin: string; expires_at: string | null; /** The largest files that may be uploaded, in bytes. Null: as large as the disk allows. */ max_table_bytes: number | null; max_file_bytes: number }
export type ProposalStatus = 'pending' | 'approved' | 'rejected' | 'published';
export interface Counts extends Record<ProposalStatus, number> { /** Waiting and found by Invariant or a model, not sent by a person. */ found: number; /** Those of them that are relationships. */ connections: number; /** The found ones by kind. */ kinds: Partial<Record<string, number>> }
export interface Status {
  revision: number; quads: number; review: Counts; sources: Source[]; base_iri: string; public_url: string; version: string;
  /** Where Power BI and other PostgreSQL clients connect. */ postgres?: { port: number; here_only: boolean; encrypted: boolean } | null;
  resolver: { entities: number; aliases: number; field_values: number; build_ms: number };
}

export interface TableRef { source: string; catalog: string | null; schema: string | null; table: string }
export interface SourceConfig {
  id: string; kind: string; title: string; domain: string; schema_domains: Record<string, string>; schemas: string[];
  selected_tables: TableRef[] | null; /** Columns of selected tables that are left out everywhere. */ excluded_columns: { table: TableRef; column: string }[]; settings: Record<string, string>;
}
export interface Source {
  config: SourceConfig; secrets_set: string[]; connected: boolean; /** An attempt is running or about to. */ connecting: boolean; error: string | null; /** Why the graph does not show the selected tables. */ graph_error: string | null; discovered_at: string | null;
  permissions: { read_only_enforced: boolean; mechanism: string; warnings: string[] } | null;
  /** The work of a source that is paid by use, and its daily limit in minutes if somebody set one. */ today: { minutes: number; queries: number; limit: number | null } | null;
}
export interface Extraction { decision: string; sensitivity?: string; distinct?: number }
export interface TableMeta {
  table_ref: TableRef; name: string; kind: string; comment: string | null; rows: number | null; native_id: string | null; domain: string;
  primary_key: string[] | null;
  foreign_keys: { columns: string[]; references: TableRef; referenced_columns: string[] }[] | null;
  columns: { name: string; type: string; /** Calculated by a metric view for a group of rows. */ measure: boolean; selected: boolean; comment: string | null }[];
}
/** Tables come with their columns only when one source or table is asked for. */
export interface Sources { sources: Source[]; metadata: Record<string, { tables: TableMeta[]; lineage: unknown[] | null }> }

export interface Asset {
  id: string; kind: 'table' | 'view' | 'document'; name: string; source: string | null; location: string; selected: boolean;
  status: string; last_synchronized: string | null; table_ref: TableRef | null;
}
export interface View { iri: string; name: string; title: string; description: string; domain: string; concept: string | null; sql: string; based_on: string[]; columns: { name: string; data_type: string }[] }
export interface Doc { iri: string; id: string; title: string; media_type: string; bytes: number; owner: string }
export interface Catalog {
  assets: Asset[]; sources: Source[]; views: View[]; documents: Doc[];
  history: { source: string; at: string; connected: boolean; error: string | null; tables: number }[];
}
export interface AssetPage { description: string; markdown: string; version: string | number | null; concepts: [Ref, string][] }

/** `fixed` things come with Invariant and cannot be moved. */
export interface DomainMember extends NotedRef { fixed?: boolean; /** The domain that looks after it, where this one only includes it. */ home?: string | null }
export interface Domain {
  slug: string; title: string; description: string; parent: string | null; tables: DomainMember[]; pages: DomainMember[];
  semantic_resources?: DomainMember[]; sets: DomainMember[]; metrics: DomainMember[]; rules: DomainMember[]; views: DomainMember[]; documents: DomainMember[];
}
export interface DomainTable { iri: string; source: string; schema: string; name: string; domain: string }

export type PageStatus = 'draft' | 'published' | 'certified' | 'deprecated';
export interface Concept {
  iri: string; version: string | number; title: string; synonyms: string[]; definition: string; domain: string; owner: string; markdown: string;
  status: PageStatus; held_in: Ref[]; values: Ref | null; value_count: number; broader: Ref[]; narrower: Ref[]; related: Ref[];
  sources: Ref[]; assets: Ref[]; formalized_by?: Ref[]; metric: MetricInfo | null; evidence: { quote: string; source: string; freshness: string }[];
}
/** The one reviewed calculation of a term. */
export interface MetricInfo { iri: string; name: string; sql: string; unit: string; data_type: string; base: Ref; columns: Ref[]; broken: string | null }
export type Metric = Concept & { metric: MetricInfo };
export interface MetricPreview { value: number | null; current: number | null; base: string; columns: string[]; data_type: string }
export type Severity = 'info' | 'warn' | 'block';
export interface Rule {
  iri: string; slug: string; title: string; definition: string; domain: string; owner: string; severity: Severity; applies_to: Ref[];
  select: string | null; builtin: boolean;
  status: { error: string | null; violations: number; columns: string[]; sample: string[][]; checked_at: string; revision: number } | null;
}
export interface ColumnUse {
  iri: string; table: string; table_iri: string; column: string; data_type: string; decision: Extraction;
  state: 'on' | 'off' | 'waiting_on' | 'waiting_off' | 'suggested' | 'blocked'; set: [string, string] | null; scheme?: [string, string] | null; new_set: boolean; pages: [string, string][];
  /** A waiting proposal that puts one dictionary in the place of this column's. */ merge: string | null;
}
export interface ColumnRef { table: TableRef; column: string }
/** One column holds the keys of another table. */
export interface Relationship { from: ColumnRef; to: ColumnRef; from_iri: string; to_iri: string; /** More columns that belong to the key. */ with?: [string, string][]; /** Where a key of several columns is described. */ join?: string; /** A foreign key of the source itself. */ declared: boolean; /** Reads both tables together. */ sql: string }
export interface FoundRelationship { id: string; title: string; confidence: number; from: string; to: string; with?: [string, string][] | null; subject: string; object: string; flags: string[]; why: string | null; /** Who proposed it: `rules` for what was found in the data. */ by: string }
interface Some<T> { rows: T[]; total: number }
export interface TableRelationships { points_to: Some<Relationship>; used_by: Some<Relationship>; waiting: Some<FoundRelationship>; likely: number; search: RelationSearch }
export interface RelationshipCounts { in_use: number; waiting: number; /** Hardly need a second look. */ likely: number; /** What a search would read in sources that are paid by use. */ plan: { tables: number; rows: number; /** Null: until it is done. */ minutes: number | null } | null; search: RelationSearch }
export interface RelationSearch { running: boolean; done: number; of: number; error: string | null; last: { at: string; millis: number; tables: number; columns: number; sources: number; found: number; proposed: number; reused: number; /** Tables of which only the first rows were read. */ sampled: number; left: number; stopped: boolean; skipped: number; why: string | null } | null }
export interface EntitySet { iri: string; title: string; values: number; columns: [string, string][] }
export type ValueSource = 'dictionary' | 'exception' | 'no_meaning' | 'open';
export interface ColumnValue { value: string; rows: number; entry: [string, string] | null; how: ValueSource }
export interface Member { iri: string; label: string; codes: string[]; labels: [string, string | null][]; mapped: [string, string][]; links: [string, string][] }
/** One value from Wikidata: `{ number: 1505036 }`, `{ item: { id, label } }`. */
export type Fact = { item: { id: string; label: string } } | { number: number } | { date: string } | { point: [number, number] } | { text: string };
/** One thing that a provider of knowledge has and that may be the same. */
export interface LinkOption { id: string; iri: string; label: string; description: string; score: number; agrees: boolean | null; likely: boolean; why: string[]; names: Record<string, string>; facts: Record<string, Fact[]> }
export interface LinkMatch { entry: string; label: string; state: 'linked' | 'sure' | 'choose' | 'none'; options: LinkOption[] }
interface LinkFact { id: string; label: string; kind: string; filled: number; of: number; suggested: boolean; /** Read again: different there now, or no longer said. */ changed: number; gone: number }
/** A published fact that is said differently there by now. */
interface FactChange { entry: string; label: string; fact: string; before: Fact[]; after: Fact[] }
export interface LinkPlan {
  list: string; title: string; provider: string; provider_title: string; /** Names leave the server for this host. */ host: string | null; names: [string, string][]; /** Those without a name, that are looked for by their identifier. */ numbered: [string, string][]; /** Their identifiers, sent only if somebody agrees to that. */ identifiers: { title: string; id: string; values: Record<string, string[]>; ignore: string[] }[]; mapped: [string, string][]; known: [string, string, string][]; without_name: number; not_in_data: number;
  beside: { column: string; beside: string }[]; /** Own properties that are compared here. */ compared: string[]; /** What somebody said they are there. */ class: [id: string, label: string] | null; languages: string[]; own_things: string | null; refused: string | null;
}
export interface LinkJob { provider: string; state: 'running' | 'done' | 'failed'; step: string; done: number; total: number; by: string; error: string | null; found: { kind: [string, string] | null; matches: LinkMatch[]; facts: LinkFact[]; notes: string[]; at: string; /** Published facts were read again. */ again: boolean; changes: FactChange[] } | null }
/** `old`: how many were read so long ago that they may be wrong by now. */
export interface KnownFact { property: string; label: string; entries: number; provider: string; read: string | null; old: number }
interface LinkedFacts { linked: number; facts: KnownFact[]; values: Record<string, Record<string, Fact>>; query: string | null }
export interface Links { plan: LinkPlan; job: LinkJob | null; known: LinkedFacts }
/** Who can say more about the organisation's things. */
export interface KnowledgeProvider { id: string; title: string; description: string; host: string | null; identifiers: string; licence: string | null; version: string | null; entries: number | null; refused: string | null; /** Entities, and entries of dictionaries for values. */ linked: number; linked_values: number; can: ('names' | 'numbers' | 'facts' | 'languages' | 'meanings')[]; /** When it answered last, and what went wrong. */ last: [at: string, error: string | null] | null }
export interface SemanticResource { iri: string; label: string; roles: string[] }

/** Something edited by name, description and links, without a page of its own. */
export interface Thing {
  iri: string; kind: 'glossary' | 'dictionary' | 'entry' | 'class' | 'object_property' | 'datatype_property' | 'entity' | 'concept' | 'rule' | 'view'; version: string;
  name: string; description: string; synonyms: string[]; codes: string[]; links: Record<string, Ref[]>; /** Why it cannot be deleted. */ in_use: string | null;
}

export interface Proposal {
  id: string; kind: string; domain: string; title: string; subject: string; object: string; confidence: number; status: ProposalStatus;
  evidence: { label: string; detail: string; weight: number | null }[]; proposed_by: string; created_at: string; flags: string[];
  reviewed_by: string | null; reviewed_at: string | null; published_in: number | null; note: string | null; added_count: number; removed_count: number;
  payload: { value?: string; /** The values a choice is for. */ values?: string[]; rows?: number; /** `table.column` */ place?: string; field?: string; candidates?: [iri: string, label: string][]; lang?: string; link_type?: string; set_title?: string; thing?: boolean; page?: { markdown?: string }; asset_page?: { markdown?: string }; metric?: { name: string; sql: string; unit: string } } | null;
}

/** What a change does to the graph, one line for each kind of thing. */
export interface Effect { lines: { what: string; title: string; added: number; changed: number; removed: number; examples: string[] }[]; technical: number; warnings: string[] }

export interface Revision {
  number: number; kind: string; author: string; message: string; created_at: string; added: number; removed: number;
  proposals: string[]; rolled_back_to: number | null;
}
export interface Layer { layer: string; index: number; title: string; quads: number; /** Nodes on a plane, mapped values or rules. */ items: number; graphs: { iri: string; name: string; quads: number }[] }

/** Something about a query: where it is and corrections to choose from. */
export interface Problem { message: string; range: { start: number; end: number } | null; fixes: { title: string; query: string }[] }
/** What looking a query over tells, without reading a row. */
export interface Checked { problem: Problem | null; notes: Problem[]; params: string[]; columns: [name: string, type: string][] }
export interface NamedColumn { name: string; type: string; measure: boolean; /** Its IRI, when its values have a dictionary. */ values: string | null; /** The table and column it refers to. */ to: [table: string, column: string] | null }
export interface NamedTable { iri: string; name: string; view: boolean; place: string; sql: string; /** The shortest name that is unique. */ short: string; /** The prefix in SPARQL. */ prefix: string; /** A metric view. */ measured: boolean }
/** The columns of a table, and which tables refer to it: their name, their column, the column here. */
export interface NamedColumns { iri: string; columns: NamedColumn[]; used_by: [table: string, column: string, to: string][] }
interface UsedTerm { term: string; iri: string; uses: number }
/** Everything a query can name. */
export interface Vocabulary {
  revision: number; tables: NamedTable[]; metrics: { name: string; title: string; query: string }[];
  prefixes: [prefix: string, iri: string][]; terms: { classes: UsedTerm[]; properties: UsedTerm[] };
}
export interface QueryResult {
  columns: string[]; rows: unknown[][]; row_count: number; truncated: boolean; millis: number; revision: number;
  source_calls?: { source: string; rows: number; millis: number; statement: string; params?: string[]; pushed_filters?: string[]; join_filter?: string | null; /** When, if that was for an earlier question. */ read_at?: string; /** With whose rights it ran. */ account?: string }[];
  graph_calls?: { revision: number; rows: number; millis: number; sparql: string }[];
  rewritten?: string | null; plan?: string | null;
  /** The query with full names, when it was written with short ones. */ read_as?: string | null;
  notes?: Problem[];
}
/** An answer that was kept. It never changes. */
export interface SavedResult {
  id: string; title: string; note: string; sql: string; params: Record<string, unknown>; revision: number;
  metrics: { name: string; sql: string }[]; asked: { source: string; statement: string; rows: number }[];
  columns: string[]; types: string[]; rows: unknown[][]; row_count: number; saved_by: string; saved_at: string;
  level: number; digest: string; approved_by: string | null; approved_at: string | null;
}
export type SparqlTerm =
  | { type: 'uri' | 'bnode' | 'literal'; value: string; datatype?: string; 'xml:lang'?: string; 'its:dir'?: string }
  | /** A triple term of RDF 1.2. */ { type: 'triple'; value: { subject: SparqlTerm; predicate: SparqlTerm; object: SparqlTerm } };
export interface SparqlResult extends Pick<QueryResult, 'millis' | 'revision' | 'source_calls' | 'graph_calls' | 'rewritten' | 'notes'> {
  /** The SQL that read tables named as prefixes. */ sql?: string[];
  result:
    | { type: 'results'; count: number; truncated: boolean; json: { boolean: boolean } | { boolean?: undefined; head: { vars: string[] }; results: { bindings: Record<string, SparqlTerm>[] } } }
    | { type: 'graph'; count: number; truncated: boolean; nquads: string };
}
interface QueryPlan { language: 'sql' | 'sparql'; explanation: string; query: string }
export interface Answer {
  question: string; note: string | null; plan: QueryPlan | null; result: QueryResult | null;
  pages: { iri: string; title: string; matched: string; definition: string }[];
  entities: { iri: string; label: string; matched: string; columns: { table: string; column: string }[] }[];
}

export interface Provider { kind: string; title: string; about: string; enabled: boolean; model: string; endpoint: string; needs_key: boolean; custom_endpoint: boolean; key_set: boolean; ready: boolean; default: boolean }
export interface ModelOption { id: string; name: string; context: number | null }
export interface Disclosure {
  id: string; status: 'pending' | 'sent' | 'denied' | 'failed'; task: string; provider: string; model: string; endpoint: string; bytes: number;
  purpose: string; created_by: string; created_at: string; decided_by: string | null; items: { count: number; label: string }[]; withheld: string[];
  system: string; user: string; sha256: string; error: string | null;
  result: {
    proposals: unknown[]; ignored: string[]; millis: number; served_by: string | null;
    answer: (QueryPlan & { pages: { iri: string; title: string }[]; error: string | null; result: QueryResult }) | null;
    help: { explanation: string; query: string | null } | null;
  } | null;
}

export interface Entity { iri: string; label: string; labels: [string, string | null][]; scheme: string | null; links: { relation: string; target: string }[] }

export interface Statement { s?: string; p: string; o: SparqlTerm }
export interface Resource {
  iri: string; graphs: Record<string, Statement[]>; incoming: { s: string; p: string }[]; omitted_statements?: number; entity: Entity | null;
  /** What IRIs of this organisation are called. */ names?: Record<string, string>; /** Where an entity is in the data. */ places?: Places | null;
}
export interface Places {
  values_total: number; values: { table: string; table_iri: string; column: string; value: string }[];
}

/** How far the names of a source or table are understood. */
export interface Ready { tables: number; columns: number; clear: number; suggested: number; unclear: number; protected: number; /** Protected by name only. */ undecided: number; connected: number }
export interface NameRow {
  iri: string; table: string; table_iri: string; source: string; /** Nothing for the table itself. */ column: string | null; data_type: string; rows: number | null; comment: string; title: string; description: string;
  sensitivity: string; decided: boolean; state: 'clear' | 'suggested' | 'unclear'; suggestion?: { name: string; description: string; sure: boolean; because: string; unknown: string[] };
}
export interface NameChange { iri: string; title?: string | null; description?: string | null; sensitivity?: string | null }
export interface NameImport { changes: NameChange[]; unknown: string[]; same: number }
export interface Abbreviation { short: string; name: string; description: string; source: string | null }
export interface GlossaryState { entries: Abbreviation[]; unknown: { short: string; uses: number; examples: string[] }[]; unknown_total: number }

export interface Progress { running: boolean; at: string; done: number; of: number; step: string; errors: Record<string, string> }
export interface Named { iri: string; name: string }
interface EntityKind { title: string; list: string; slug: string | null }
export interface EntityRoles { key: string; name: string; names_in?: { table: string; key: string; language?: string }; /** The columns that are compared, by property. */ traits: Record<string, string>; /** The column says by itself which things there are; the table does not have to list each once. */ identifies?: boolean }
export interface ListedTable { table: string; on: boolean; roles: EntityRoles; because: string }
export interface EntityType { slug: string; title: string; strategy: { people: boolean; repeats: boolean; without?: string[]; traits: Record<string, { name: string; how: string }>; sure: number }; tables: ListedTable[]; chosen: boolean; off: boolean; list: string; entries: number; /** No table lists them: their names are the values of these columns. */ named_by?: string[]; /** Why the names cannot be used. */ refused: string | null; paid: boolean }
export interface Compared { at: string; records: number; entities: number; several: number; open: number; kinds: Record<string, number>; notes: string[]; /** Nothing changed since it was published. */ published: boolean }
export interface EntityTypes { types: EntityType[]; /** Entities of each list, as the page of entities shows them. */ counts: Record<string, number>; last: Record<string, Compared>; /** Columns that seem to say a defined property, by type. */ fits: Record<string, number>; progress: Progress }
export interface OneType { type: EntityType; progress: Progress; last: Compared | null; published: { entities: number; records: number }; /** What was found waits in Review. */ waiting: string | null }
export type PropertyRole = 'identifier' | 'label' | 'attribute' | 'relationship';
/** A column that seems to say a property too. */
export interface PropertyFit { column: string; name: string; source_title: string; because: string; score: number; likely: boolean; paid: boolean; /** It fits only where zeros in front do not matter. */ zeros: boolean; ways?: Way[] }
/** An identifier of a table that a column can belong to, where there are several. */
export interface Way { column: string; name: string; on: boolean }
/** What does not matter when two identifiers are compared. */
export type Ignore = 'leading_zeros' | 'case' | 'separators';
/** What one column says about a thing, and whether that is its value. */
export interface Observed { value: string; column: string; name: string; source_title: string; counts: boolean }
export interface EntityProperty {
  /** Why it is suggested, where nobody has confirmed it. */ because?: string;
  iri: string; title: string; description: string; role: PropertyRole; datatype: string | null; to: EntityKind | null; external: { iri: string; id: string; page: string; vocabulary: string } | null;
  columns: { column: string; name: string; source_title: string; /** The table lists the things. */ lists: boolean; paid: boolean; ways?: Way[] }[]; standing: 'live' | 'waiting' | 'found'; proposal: string | null; /** It waits to be removed. */ leaves: boolean;
  values: number; fits: PropertyFit[]; compared: { same: number; different: number; only_there: number; examples: [name: string, here: string, there: string][] } | null;
  ignore: Ignore[]; /** The column that counts where several say something different. */ preferred: string | null; differing: number; differ: { iri: string; name: string; said: Observed[] }[];
}
type Called = { iri: string; label: string };
export type OutsideRule = { rule: 'pattern'; pattern: string } | { rule: 'once' | 'unique' } | { rule: 'between'; least: number | null; most: number | null } | { rule: 'one_of'; values: string[] } | { rule: 'about' | 'names'; classes: Called[] };
/** A class or property of another vocabulary, as that describes it. */
export interface OutsideMeaning { provider: string; iri: string; id: string; page: string; vocabulary: string; is: 'class' | 'property'; label: string; description: string; datatype: string | null; /** Its values are things. */ things: boolean; rules: OutsideRule[]; because: string; /** What does not fit the values here. */ misfits: string[] }
export interface Alignment { of: string; /** What one of them is called. */ one: string; class: Called | null; page: string | null; classes: OutsideMeaning[]; properties: Record<string, OutsideMeaning[]>; ask: { provider: string; title: string; host: string | null; /** The words leave the server. */ tells: boolean }[]; waiting: string | null }
/** A property that a column can say. */
export interface PropertyChoice { slug: string; type_title: string; iri: string; title: string; role: PropertyRole; assigned: boolean; waiting: boolean; because: string | null; likely: boolean; /** Changing its columns reads a source that is paid by use. */ paid: boolean; ways?: Way[] }
/** What the columns of a table say about things, and everything they could say. */
/** `closed`: the types that a secret column can say nothing about. */
export interface ColumnSays { properties: PropertyChoice[]; columns: Record<string, PropertyChoice[]>; closed: Record<string, string[]> }
export interface EntityRecord { table: string; table_iri: string; key: string; name: string; traits: Record<string, string> }
export interface EntityQuestion { a: EntityRecord; b: EntityRecord; behind: [number, number]; score: number; why: string }
export interface EntityGroup { name: string; records: EntityRecord[]; systems: number; /** Why two of its records are one, by their place in it. */ because: { a: number; b: number; why: string }[] }

export type ExtractAs = 'identifier' | 'entity' | 'dictionary' | 'nothing';
export interface Extract {
  iri: string; source: string; source_title: string; table: string; table_iri: string; table_title: string; column: string; title: string; data_type: string; values: number | null;
  now: ExtractAs; suggested: ExtractAs; state: 'on' | 'suggested' | 'left_out' | 'waiting' | 'nothing'; of: { list: string; title: string; slug: string | null; new: boolean } | null; why: string; options: ExtractAs[]; paid: boolean;
}
export interface ExtractReply { columns: Extract[]; total: number; counts: { all: number; on: number; suggested: number; nothing: number; paid: number }; progress: Progress }

export type LinkState = 'linked' | 'ambiguous' | 'unmatched';
interface Doubt { with: Named | null; why: string; provider: string | null }
export interface EntityEntry { iri: string; name: string; kind: EntityKind; aliases: number; sources: string[]; columns: number; state: LinkState; links: string[]; doubts: Doubt[] }
export interface EntityList { entries: EntityEntry[]; total: number; counts: Record<'all' | 'absent' | LinkState, number>; kinds: [EntityKind, number][]; dictionaries: string[]; not_compared: [string, string][] }
export interface Question { title: string; language: 'sql' | 'sparql'; query: string; tables: string[] }
export interface EntityHeld { /** Names it when its rows are asked for. */ id: string; column_iri: string; table_iri: string; table: string; table_title: string; column: string; source: string; source_title: string; values: string[]; /** Rows of the table are such things. */ record: boolean; through: string | null; /** The rows belong to it by way of another table, unless that one lists the thing itself. */ way?: { title: string; column: string; record: boolean }; /** Reading it costs money. */ paid: boolean }
export type Counted = { state: 'rows'; rows: number } | { state: 'paid' | 'slow' };
/** What most of a kind have and this one does not. Without a property: a link to the same thing elsewhere. */
interface Missing { property: string | null; title: string; have: number; of: number; kind: string; from: Origin[] }
export interface EntityRelated { property: string; title: string; incoming: boolean; to: EntityKind | null; total: number; entries: Named[]; from: Origin[] }
/** A column that a fact was read from. */
export interface Origin { column: string; name: string; source_title: string }
export interface EntityPage {
  iri: string; name: string; kinds: EntityKind[]; aliases: string[]; note: string | null; identifiers: string[]; facts: { property: string; title: string; value: string; number: boolean; from?: Origin[] }[]; differing: { property: string; title: string; said: Observed[] }[]; related: EntityRelated[];
  elsewhere: { iri: string; name: string; source: string; relation: string; licence: string | null; retrieved: string | null; facts: { property: string; title: string; value: string; number: boolean; iri: string | null; /** The property here that says the same. */ own?: string; agrees?: boolean }[]; provider: string | null; /** Titles of facts that may be outdated. */ old: string[] }[];
  doubts: Doubt[]; held: EntityHeld[]; beyond: EntityHeld[]; missing: Missing[]; questions: Question[]; revision: number;
}
export interface EntityChange { revision: number; at: string; by: string; message: string; added: number; removed: number }
export interface Step { from: Named; title: string; incoming: boolean; to: Named }

// The first page and the graph of kinds
type FindingAction = { do: 'entity' | 'relationship'; iri: string } | { do: 'list'; list: string } | { do: 'type'; slug: string } | { do: 'enrich'; list: string; provider: string } | { do: 'review'; id: string } | { do: 'build' };
export interface Finding { id: string; kind: string; title: string; detail: string; evidence: string[]; action: FindingAction }
export interface Stage { id: string; title: string; state: 'todo' | 'running' | 'partly' | 'done' | 'none'; found: string; from: string; open: string | null; at: string | null }
/** How much is published. Counted in one place on the server, so every page shows the same. */
interface Totals {
  entities: number; /** Those that a connected column names. */ in_data: number; linked_entities: number; /** One entity can have several. */ external_links: number;
  /** Between entities. */ relationships: number; relationship_kinds: number; table_relationships: number;
}
export interface Discover { page: { revision: number; tiles: { title: string; list: string; slug: string | null; entries: number; in_data: number; sources: string[] }[]; findings: Finding[]; counts: Totals }; attention: { id: string; title: string; count: number }[] }
export interface Discovery { stages: Stage[]; progress: Progress; /** Sources that are paid by use. */ paid: string[] }
export interface KnowledgeGraph { revision: number; nodes: { id: string; title: string; entries: number; slug: string | null; state: 'published' | 'found' | 'external'; sources: string[] }[]; edges: { id: string; from: string; to: string; title: string; count: number; state: 'published' | 'found' | 'external'; kind: string; because: string[] }[] }
/** What a column says about the things of its table. */
export interface Meaning { iri: string; title: string; kind: string; from: string; from_list: string; from_title: string; to: string | null; to_title: string; columns: { column: string; name: string; because: string }[]; published: number; on: boolean }
export interface QuestionParts { table: string; title: string; columns: { iri: string; name: string; title: string; number: boolean; list: string | null; list_title: string | null; knows: [property: string, title: string, from: string][] }[]; metrics: string[] }
export interface Basis {
  tables: { iri: string; name: string; title: string; source: string; live: boolean; structure_at: string | null }[]; views: string[]; metrics: { iri: string; title: string }[];
  included: { column: string; meanings: [{ iri: string; title: string }, string[]][]; plain: string[] }[]; lists: { column: string; column_iri: string; list: { iri: string; title: string } | null; known: number; unresolved: number; examples: string[] }[];
  joins: { from: string; to: string; known: boolean }[]; graph: boolean; revision: number; published_at: string | null;
}
