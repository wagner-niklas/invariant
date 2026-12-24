// Generated from openapi.json by scripts/api-types.mjs. Do not edit.

export interface Schemas {
  Accept: { ids?: string[]; likely?: number | null; table?: string | null };
  Accept2: { list: string; links: Schemas["Choice2"][]; facts?: string[]; names?: boolean };
  AcceptNames: { source?: string | null; table?: string | null; seen: number };
  Add: { column: string; property: string };
  AliasReq: { entity: string; alias: string; lang?: string };
  As: ("nothing" | "identifier" | "entity" | "dictionary");
  AssetSpec: { asset: string; expected?: string | null; description?: string; markdown?: string; domain?: string };
  Assign: { slug: string; property: string; column: string; on: boolean; about?: string | null; paid?: boolean };
  AssignReq: { items?: string[]; add?: boolean; leave?: string[] };
  Build: { paid?: boolean };
  Bulk: { ids: string[]; approve: boolean };
  Change: { iri: string; title?: string | null; description?: string | null; sensitivity?: string | null };
  ChangePassword: { current: string; password: string };
  Changes: { changes: Schemas["Change"][] };
  CheckReq: { language: string; query: string; params?: Record<string, unknown> };
  Choice: { title?: string | null; tables?: Schemas["Listed"][] | null; strategy?: (Schemas["Strategy"] | null); off?: boolean };
  Choice2: { entry: string; item: string };
  ColumnRef: { table: Schemas["TableRef"]; column: string };
  Columns: { columns: string[] };
  Decide: { approve: boolean; note?: string | null; link_type?: string | null };
  Decide2: ({ pairs: ([[string, string], [string, string]])[]; same: boolean } | { why: string; seen: number; same: boolean } | { take_out: [string, string] });
  Define: { property: Schemas["Spec"]; paid?: boolean };
  Detail: "everything" | "tables" | "domains";
  DomainReq: { title: string; description?: string; parent?: string | null };
  EditSpec: { iri: string; expected?: string | null; name: string; description?: string; synonyms?: string[]; codes?: string[]; links?: Record<string, string[]> };
  Entries: { entries: Schemas["Entry"][] };
  Entry: { short: string; name: string; description?: string; source?: string | null };
  Explained: { language: string; query: string; params?: Record<string, unknown> };
  ExportRequest: { revision?: number | null; domain?: string | null; graphs?: string[]; subjects?: string[]; include_dependencies?: boolean; format?: (Schemas["Format"] | null) };
  Extracting: { columns?: string[]; as?: (Schemas["As"] | null); paid?: boolean };
  Find: { types: string[]; review?: boolean };
  Format: "json_ld" | "trig" | "n_quads" | "turtle_per_graph" | "yaml_ld" | "ossie" | "okf" | "r2rml";
  HelpTask: "explain" | "fix";
  How: ("identifier" | "scope" | "fact");
  Ignore: ("leading_zeros" | "case" | "separators");
  Invite: { email: string; scopes: Schemas["Scope"][] };
  Iri: { iri: string };
  Is: "class" | "property";
  IssueReq: { name: string; scopes: Schemas["Scope"][]; ttl_days?: number | null };
  LinkSearch: { list: string; provider?: string; names?: string[]; identifiers?: boolean; numbers?: string[]; languages?: string[]; facts?: string[]; entries?: string[] };
  Links: { origin: string; chatgpt?: string | null; claude?: string | null };
  Listed: { table: string; on: boolean; roles: Schemas["Roles"]; because?: string };
  LlmAsk: { provider: Schemas["ProviderKind"]; question: string };
  LlmConfigReq: { enabled: boolean; model: string; endpoint?: string | null; api_key?: string | null };
  LlmDraft: { provider: Schemas["ProviderKind"]; document: string };
  LlmModelsReq: { api_key?: string | null; endpoint?: string | null };
  LlmQuery: { provider: Schemas["ProviderKind"]; task: Schemas["HelpTask"]; language: string; query: string; params?: Record<string, unknown>; error?: string };
  MatchingReq: { column: string; on: boolean };
  MeaningReq: { column: string; values: string[]; meaning: Schemas["ValueMeaning"] };
  MetricSpec: { name?: string; concept?: string; title?: string; synonyms?: string[]; definition?: string; domain?: string; owner?: string; sql: string; unit?: string };
  MetricSql: { sql: string; name?: string | null };
  Name: { name: string };
  NamesIn: { table: string; key: string; language?: string | null };
  New: { title: string; columns?: string[]; label?: string | null; tables?: Schemas["Listed"][] | null; strategy?: (Schemas["Strategy"] | null) };
  OfColumn: { property: string; column?: string };
  Only: { column: string; entities: string[] };
  Owners: { people?: Record<string, string[]>; domains?: Record<string, string> };
  PageSpec: { id?: string; expected?: string | null; title: string; synonyms?: string[]; definition?: string; domain?: string; owner?: string; markdown?: string; status?: string; held_in?: string[]; values?: string | null; broader?: string[]; related?: string[]; sources?: string[]; assets?: string[] };
  PageStatus: { iri: string; status: string; expected?: string | null };
  Pair: { from: string; to: string; with?: ([string, string])[]; join?: string | null };
  PlaceReq: { iri: string; home: string; also?: string[] };
  PrepareReq: { provider: Schemas["ProviderKind"]; sources?: string[]; include_values?: boolean; max_values_per_field?: number | null };
  PropertyRole: ("attribute" | "identifier" | "label" | "relationship");
  ProposalKind: ("concept_match" | "code_list_binding" | "value_mapping" | "alias" | "external_link" | "schema_change" | "stale_link" | "ambiguity" | "relationship" | "view" | "metric" | "rule" | "knowledge" | "semantic_resource" | "asset_page" | "entity_set" | "world_links" | "names" | "unbinding" | "entities" | "domain");
  ProviderKind: ("open_ai" | "anthropic" | "open_router" | "local" | "open_ai_compatible");
  PublishReq: { message?: string | null };
  PublishThese: { ids: string[]; message?: string | null };
  Question: { question: string };
  Removal: { iri: string; expected?: string | null };
  ResourceSpec: ({ kind: "class"; parent?: string | null; concept?: string | null } | { kind: "entity"; class?: string | null } | { kind: "object_property"; domain_class?: string | null; range_class?: string | null; concept?: string | null } | { kind: "datatype_property"; domain_class?: string | null; datatype?: string | null; concept?: string | null }) & ({ label: string; description?: string; language?: string | null; domain?: string });
  Rights: { scopes: Schemas["Scope"][] };
  Roles: { key: string; name?: string; identifies?: boolean; names_in?: (Schemas["NamesIn"] | null); traits?: Record<string, string> };
  RollbackReq: { target: number };
  RuleSpec: { slug?: string; title: string; definition: string; domain?: string; owner?: string; severity?: string; applies_to: string[]; select?: string | null };
  Same: { class?: string | null; properties?: Record<string, string> };
  Same2: { entities: string[]; same: boolean };
  SaveResult: { title: string; note?: string; sql: string; params?: Record<string, unknown> };
  SaveSource: { config: Schemas["SourceConfig"]; secrets?: Record<string, string> };
  Scope: ("read" | "query" | "review" | "publish" | "admin");
  Seek: { provider?: string; is?: Schemas["Is"]; words?: string; iri?: string; property?: string | null };
  SetChoice: ({ existing: string } | { new: string });
  SetReq: { set: Schemas["SetChoice"] };
  ShareLink: { url: string };
  SignIn: { email: string; password: string };
  SignUp: { email: string; name: string; password: string };
  Slug: { slug: string };
  SourceConfig: { id: string; kind: Schemas["SourceKind"]; title: string; domain: string; schema_domains?: Record<string, string>; schemas?: string[]; selected_tables?: Schemas["TableRef"][] | null; excluded_columns?: Schemas["ColumnRef"][]; settings?: Record<string, string> };
  SourceKind: ("postgres" | "mysql" | "sqlite" | "databricks" | "snowflake" | "lakehouse" | "document_store" | "rdf_endpoint" | "sqlserver" | "csv");
  SparqlReq: { query: string; fresh?: boolean; params?: Record<string, unknown>; max_rows?: number | null };
  Spec: { iri?: string | null; title?: string; description?: string; role?: Schemas["PropertyRole"]; datatype?: string | null; to?: string | null; external?: string | null; columns?: string[]; ignore?: Schemas["Ignore"][] | null; preferred?: string | null; about?: Record<string, string> };
  Sql: { sql: string };
  SqlReq: { sql: string; params?: Record<string, unknown>; explain?: boolean; fresh?: boolean; max_rows?: number | null };
  Status: "pending" | "approved" | "rejected" | "published" | "superseded";
  Strategy: { people?: boolean; repeats?: boolean; traits?: Record<string, Schemas["Trait"]>; sure?: number; ignore?: Schemas["Ignore"][]; without?: string[] };
  TableRef: { source: string; catalog: string; schema: string; table: string };
  TableSelection: { tables: Schemas["TableRef"][]; excluded_columns?: Schemas["ColumnRef"][] | null };
  Trait: { name: string; how: Schemas["How"]; ignore?: Schemas["Ignore"][] | null };
  UseLink: { link: string; email?: string | null; name?: string; password?: string };
  ValueMeaning: ({ entry: string } | "nothing" | "dictionary");
  ViewColumn: { name: string; data_type: string };
  ViewSpec: { name: string; title: string; description?: string; domain: string; concept?: string | null; sql: string; columns?: Schemas["ViewColumn"][]; based_on?: string[] };
  Want: { table: string; only?: Schemas["Only"][]; add?: Schemas["Add"][]; by?: string[]; measure?: string | null };
  Word: { columns: string[]; title?: string | null; on?: boolean };
}

export interface Paths {
  "/api/accounts": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["Invite"]; reply: unknown };
  };
  "/api/accounts/{id}": {
    put: { query: never; body: Schemas["Rights"]; reply: unknown };
    delete: { query: never; body: never; reply: unknown };
  };
  "/api/accounts/{id}/link": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/activity": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/aliases": {
    post: { query: never; body: Schemas["AliasReq"]; reply: unknown };
  };
  "/api/archive": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/ask": {
    post: { query: never; body: Schemas["Question"]; reply: unknown };
  };
  "/api/asset-page": {
    get: { query: { iri: string }; body: never; reply: unknown };
    post: { query: never; body: Schemas["AssetSpec"]; reply: unknown };
  };
  "/api/audit": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/auth": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/auth/change-password": {
    post: { query: never; body: Schemas["ChangePassword"]; reply: unknown };
  };
  "/api/auth/events": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/auth/link": {
    post: { query: never; body: Schemas["UseLink"]; reply: unknown };
  };
  "/api/auth/oidc": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/auth/oidc/callback": {
    get: { query: { code?: string; state?: string }; body: never; reply: unknown };
  };
  "/api/auth/password": {
    post: { query: never; body: Schemas["UseLink"]; reply: unknown };
  };
  "/api/auth/sign-in": {
    post: { query: never; body: Schemas["SignIn"]; reply: unknown };
  };
  "/api/auth/sign-out": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/auth/sign-up": {
    post: { query: never; body: Schemas["SignUp"]; reply: unknown };
  };
  "/api/columns": {
    get: { query: { source?: string | null; table?: string | null; iri?: string | null; q?: string; matched?: boolean; suggested?: boolean; limit?: number | null }; body: never; reply: unknown };
  };
  "/api/columns/matching": {
    post: { query: never; body: Schemas["MatchingReq"]; reply: unknown };
  };
  "/api/columns/properties": {
    get: { query: { table: string }; body: never; reply: unknown };
  };
  "/api/columns/property": {
    post: { query: never; body: Schemas["Assign"]; reply: unknown };
  };
  "/api/columns/values": {
    get: { query: { iri: string }; body: never; reply: unknown };
    post: { query: never; body: Schemas["MeaningReq"]; reply: unknown };
  };
  "/api/conformance": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/data": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/data/sources/{id}/selection": {
    put: { query: never; body: Schemas["TableSelection"]; reply: unknown };
  };
  "/api/discover": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/discovery": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["Build"]; reply: unknown };
  };
  "/api/documents": {
    get: { query: never; body: never; reply: unknown };
    post: { query: { name: string; domain?: string }; body: never; reply: unknown };
  };
  "/api/documents/{id}": {
    delete: { query: never; body: never; reply: unknown };
  };
  "/api/documents/{id}/file": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/documents/{id}/text": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/domains": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["DomainReq"]; reply: unknown };
  };
  "/api/domains/{slug}": {
    put: { query: never; body: Schemas["DomainReq"]; reply: unknown };
    delete: { query: never; body: never; reply: unknown };
  };
  "/api/domains/{slug}/items": {
    post: { query: never; body: Schemas["AssignReq"]; reply: unknown };
  };
  "/api/edit": {
    get: { query: { iri: string }; body: never; reply: unknown };
    post: { query: never; body: Schemas["EditSpec"]; reply: unknown };
  };
  "/api/edit/delete": {
    post: { query: never; body: Schemas["Removal"]; reply: unknown };
  };
  "/api/entities": {
    get: { query: { q?: string; list?: string | null; source?: string | null; read?: string; state?: string; sort?: string; offset?: number; limit?: number | null }; body: never; reply: unknown };
  };
  "/api/entities/same": {
    post: { query: never; body: Schemas["Same2"]; reply: unknown };
  };
  "/api/entity": {
    get: { query: { iri: string }; body: never; reply: unknown };
  };
  "/api/entity-sets": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/entity-sets/members": {
    get: { query: { iri: string; q?: string; limit?: number | null }; body: never; reply: unknown };
  };
  "/api/entity-types": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["New"]; reply: unknown };
  };
  "/api/entity-types/find": {
    post: { query: never; body: Schemas["Find"]; reply: unknown };
  };
  "/api/entity-types/{slug}": {
    get: { query: never; body: never; reply: unknown };
    put: { query: never; body: Schemas["Choice"]; reply: unknown };
  };
  "/api/entity-types/{slug}/decide": {
    post: { query: never; body: Schemas["Decide2"]; reply: unknown };
  };
  "/api/entity-types/{slug}/groups": {
    get: { query: { q?: string; several?: boolean; why?: string | null; offset?: number; limit?: number }; body: never; reply: unknown };
  };
  "/api/entity-types/{slug}/meanings": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["Seek"]; reply: unknown };
  };
  "/api/entity-types/{slug}/meanings/choose": {
    post: { query: never; body: Schemas["Same"]; reply: unknown };
  };
  "/api/entity-types/{slug}/properties": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["Define"]; reply: unknown };
  };
  "/api/entity-types/{slug}/properties/decline": {
    post: { query: never; body: Schemas["OfColumn"]; reply: unknown };
  };
  "/api/entity-types/{slug}/properties/remove": {
    post: { query: never; body: Schemas["OfColumn"]; reply: unknown };
  };
  "/api/entity-types/{slug}/propose": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/entity-types/{slug}/questions": {
    get: { query: { q?: string; several?: boolean; why?: string | null; offset?: number; limit?: number }; body: never; reply: unknown };
  };
  "/api/entity-types/{slug}/ways": {
    post: { query: never; body: Schemas["Columns"]; reply: unknown };
  };
  "/api/entity/count": {
    get: { query: { iri: string; of: string; pay?: boolean }; body: never; reply: unknown };
  };
  "/api/entity/history": {
    get: { query: { iri: string; before?: number | null }; body: never; reply: unknown };
  };
  "/api/entity/related": {
    get: { query: { iri: string; property: string; incoming?: boolean; list?: string | null; q?: string; offset?: number; limit?: number }; body: never; reply: unknown };
  };
  "/api/entity/rows": {
    get: { query: { iri: string; column: string }; body: never; reply: unknown };
  };
  "/api/entity/way": {
    get: { query: { from: string; to: string }; body: never; reply: unknown };
  };
  "/api/events": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/export": {
    post: { query: never; body: Schemas["ExportRequest"]; reply: unknown };
  };
  "/api/export/plan": {
    post: { query: never; body: Schemas["ExportRequest"]; reply: unknown };
  };
  "/api/extract": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/extraction": {
    get: { query: { source?: string | null; table?: string | null; q?: string; show?: string; offset?: number; limit?: number | null }; body: never; reply: unknown };
    post: { query: never; body: Schemas["Extracting"]; reply: unknown };
  };
  "/api/find": {
    get: { query: { q: string; limit?: number | null }; body: never; reply: unknown };
  };
  "/api/glossary": {
    get: { query: { source?: string | null }; body: never; reply: unknown };
    post: { query: never; body: Schemas["Entries"]; reply: unknown };
  };
  "/api/graph": {
    get: { query: { domain?: string | null; focus?: string | null; detail?: (Schemas["Detail"] | null); open?: string | null }; body: never; reply: unknown };
  };
  "/api/graph/knowledge": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/import": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/knowledge/links": {
    get: { query: { list: string; provider?: string }; body: never; reply: unknown };
    post: { query: never; body: Schemas["LinkSearch"]; reply: unknown };
  };
  "/api/knowledge/links/accept": {
    post: { query: { publish?: boolean }; body: Schemas["Accept2"]; reply: unknown };
  };
  "/api/knowledge/providers": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/layers": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/llm/ask": {
    post: { query: never; body: Schemas["LlmAsk"]; reply: unknown };
  };
  "/api/llm/disclosures": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["PrepareReq"]; reply: unknown };
  };
  "/api/llm/disclosures/{id}/approve": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/llm/disclosures/{id}/deny": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/llm/draft": {
    post: { query: never; body: Schemas["LlmDraft"]; reply: unknown };
  };
  "/api/llm/providers": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/llm/providers/{kind}": {
    put: { query: never; body: Schemas["LlmConfigReq"]; reply: unknown };
  };
  "/api/llm/providers/{kind}/default": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/llm/providers/{kind}/models": {
    post: { query: never; body: Schemas["LlmModelsReq"]; reply: unknown };
  };
  "/api/llm/query": {
    post: { query: never; body: Schemas["LlmQuery"]; reply: unknown };
  };
  "/api/maintain": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/me": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/metrics": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["MetricSpec"]; reply: unknown };
  };
  "/api/metrics/preview": {
    post: { query: never; body: Schemas["MetricSql"]; reply: unknown };
  };
  "/api/metrics/retire": {
    post: { query: never; body: Schemas["Name"]; reply: unknown };
  };
  "/api/names": {
    get: { query: { source?: string | null; table?: string | null; q?: string; show?: string; short?: string | null; offset?: number; limit?: number | null }; body: never; reply: unknown };
    post: { query: never; body: Schemas["Changes"]; reply: unknown };
  };
  "/api/names/accept": {
    post: { query: never; body: Schemas["AcceptNames"]; reply: unknown };
  };
  "/api/names/file": {
    get: { query: { source?: string | null; table?: string | null; q?: string; show?: string; short?: string | null; offset?: number; limit?: number | null }; body: never; reply: unknown };
    post: { query: never; body: never; reply: unknown };
  };
  "/api/openapi.json": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/owners": {
    get: { query: never; body: never; reply: unknown };
    put: { query: never; body: Schemas["Owners"]; reply: unknown };
  };
  "/api/pages": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["PageSpec"]; reply: unknown };
  };
  "/api/pages/get": {
    get: { query: { iri: string }; body: never; reply: unknown };
  };
  "/api/pages/retire": {
    post: { query: never; body: Schemas["Iri"]; reply: unknown };
  };
  "/api/pages/status": {
    post: { query: never; body: Schemas["PageStatus"]; reply: unknown };
  };
  "/api/places": {
    put: { query: never; body: Schemas["PlaceReq"]; reply: unknown };
  };
  "/api/plugins": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/plugins/{provider}": {
    get: { query: never; body: never; reply: unknown };
    put: { query: never; body: Schemas["ShareLink"]; reply: Schemas["Links"] };
  };
  "/api/proposals": {
    get: { query: { status?: (Schemas["Status"] | null); kind?: (Schemas["ProposalKind"] | null); found?: boolean | null; id?: string | null }; body: never; reply: unknown };
  };
  "/api/proposals/bulk": {
    post: { query: never; body: Schemas["Bulk"]; reply: unknown };
  };
  "/api/proposals/publish": {
    post: { query: never; body: Schemas["PublishThese"]; reply: unknown };
  };
  "/api/proposals/{id}": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/proposals/{id}/decide": {
    post: { query: never; body: Schemas["Decide"]; reply: unknown };
  };
  "/api/proposals/{id}/edit": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["EditSpec"]; reply: unknown };
  };
  "/api/proposals/{id}/entity-set": {
    post: { query: never; body: Schemas["SetReq"]; reply: unknown };
  };
  "/api/publish": {
    post: { query: never; body: Schemas["PublishReq"]; reply: unknown };
  };
  "/api/query/basis": {
    post: { query: never; body: Schemas["Explained"]; reply: unknown };
  };
  "/api/query/check": {
    post: { query: never; body: Schemas["CheckReq"]; reply: unknown };
  };
  "/api/query/columns": {
    get: { query: { table?: string | null; q?: string }; body: never; reply: unknown };
  };
  "/api/query/examples": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/query/names": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/query/values": {
    get: { query: { column: string; q?: string; labels?: boolean }; body: never; reply: unknown };
  };
  "/api/questions": {
    get: { query: { list?: string | null; relationship?: string | null }; body: never; reply: unknown };
  };
  "/api/questions/parts": {
    get: { query: { table: string }; body: never; reply: unknown };
  };
  "/api/questions/write": {
    post: { query: never; body: Schemas["Want"]; reply: unknown };
  };
  "/api/readiness": {
    get: { query: { source?: string | null }; body: never; reply: unknown };
  };
  "/api/relations": {
    get: { query: { table?: string | null; q?: string; limit?: number | null; waiting?: boolean; in_use?: boolean }; body: never; reply: unknown };
    post: { query: never; body: Schemas["Pair"]; reply: unknown };
  };
  "/api/relations/accept": {
    post: { query: never; body: Schemas["Accept"]; reply: unknown };
  };
  "/api/relations/find": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/relations/remove": {
    post: { query: never; body: Schemas["Pair"]; reply: unknown };
  };
  "/api/relations/stop": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/relationships/meaning": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/relationships/wording": {
    put: { query: never; body: Schemas["Word"]; reply: unknown };
  };
  "/api/resolve": {
    get: { query: { value: string; field?: string | null }; body: never; reply: unknown };
  };
  "/api/resource": {
    get: { query: { iri: string }; body: never; reply: unknown };
  };
  "/api/results": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["SaveResult"]; reply: unknown };
  };
  "/api/results/{id}": {
    get: { query: never; body: never; reply: unknown };
    delete: { query: never; body: never; reply: unknown };
  };
  "/api/results/{id}/approve": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/results/{id}/compare": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/results/{id}/reproduce": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/revisions": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/revisions/{n}": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/rollback": {
    post: { query: never; body: Schemas["RollbackReq"]; reply: unknown };
  };
  "/api/rules": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["RuleSpec"]; reply: unknown };
  };
  "/api/rules/check": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/rules/retire": {
    post: { query: never; body: Schemas["Slug"]; reply: unknown };
  };
  "/api/search": {
    get: { query: { q: string; limit?: number | null }; body: never; reply: unknown };
  };
  "/api/semantic-resources": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["ResourceSpec"]; reply: unknown };
  };
  "/api/sources": {
    get: { query: { source?: string | null; table?: string | null }; body: never; reply: unknown };
    post: { query: never; body: Schemas["SaveSource"]; reply: unknown };
  };
  "/api/sources/{id}": {
    delete: { query: never; body: never; reply: unknown };
  };
  "/api/sources/{id}/connect": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/sources/{id}/discover": {
    post: { query: never; body: never; reply: unknown };
  };
  "/api/sources/{id}/files": {
    get: { query: never; body: never; reply: unknown };
    post: { query: { name: string; replace?: string | null; accept?: boolean; sheet?: string | null }; body: never; reply: unknown };
  };
  "/api/sources/{id}/files/{table}": {
    get: { query: { version?: number | null }; body: never; reply: unknown };
    delete: { query: never; body: never; reply: unknown };
  };
  "/api/sparql": {
    post: { query: never; body: Schemas["SparqlReq"]; reply: unknown };
  };
  "/api/sparql/download": {
    post: { query: never; body: Schemas["SparqlReq"]; reply: unknown };
  };
  "/api/sql": {
    post: { query: never; body: Schemas["SqlReq"]; reply: unknown };
  };
  "/api/sql/download": {
    post: { query: never; body: Schemas["SqlReq"]; reply: unknown };
  };
  "/api/status": {
    get: { query: never; body: never; reply: unknown };
  };
  "/api/tokens": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["IssueReq"]; reply: unknown };
  };
  "/api/tokens/{id}": {
    delete: { query: never; body: never; reply: unknown };
  };
  "/api/validation/shapes": {
    get: { query: never; body: never; reply: unknown };
    put: { query: never; body: never; reply: unknown };
  };
  "/api/views": {
    get: { query: never; body: never; reply: unknown };
    post: { query: never; body: Schemas["ViewSpec"]; reply: unknown };
  };
  "/api/views/preview": {
    post: { query: never; body: Schemas["Sql"]; reply: unknown };
  };
  "/api/views/retire": {
    post: { query: never; body: Schemas["Name"]; reply: unknown };
  };
  "/docs/mcp": {
    get: { query: never; body: never; reply: unknown };
  };
}
