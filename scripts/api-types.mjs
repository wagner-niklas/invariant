// Writes the types of the web app's API client from apps/web/openapi.json, which the server
// generates from its routes. `bun run api-types`; with `--check` it fails when the file is stale.
import { readFileSync, writeFileSync } from 'node:fs';

const at = (path) => new URL(`../apps/web/${path}`, import.meta.url);
const document = JSON.parse(readFileSync(at('openapi.json'), 'utf8'));
const target = at('src/lib/openapi.ts');

const name = (text) => (/^[A-Za-z_$][\w$]*$/.test(text) ? text : JSON.stringify(text));
const either = (types) => [...new Set(types)].join(' | ') || 'never';

/** A JSON Schema as a TypeScript type. */
function type(schema) {
  if (schema === true || schema === undefined) return 'unknown';
  if (schema === false) return 'never';
  if (schema.$ref) return `Schemas[${JSON.stringify(schema.$ref.split('/').pop())}]`;
  if ('const' in schema) return JSON.stringify(schema.const);
  if (schema.enum) return either(schema.enum.map((v) => JSON.stringify(v)));
  const alternatives = schema.anyOf ?? schema.oneOf;
  const own = shape(schema);
  const all = [...(schema.allOf ?? []).map(type), ...(alternatives ? [either(alternatives.map(type))] : [])];
  if (!all.length) return own ?? 'unknown';
  return [...all, ...(own ? [own] : [])].map((t) => (t.includes('|') ? `(${t})` : t)).join(' & ');
}

function shape(schema) {
  const kinds = [schema.type].flat().filter(Boolean);
  if (kinds.length > 1) return either(kinds.map((kind) => shape({ ...schema, type: kind })));
  const kind = kinds[0] ?? (schema.properties ? 'object' : undefined);
  if (kind === 'string') return 'string';
  if (kind === 'integer' || kind === 'number') return 'number';
  if (kind === 'boolean') return 'boolean';
  if (kind === 'null') return 'null';
  if (kind === 'array') {
    if (schema.prefixItems) return `[${schema.prefixItems.map(type).join(', ')}]`;
    const item = type(schema.items);
    return item.includes(' ') ? `(${item})[]` : `${item}[]`;
  }
  if (kind !== 'object') return undefined;
  const required = new Set(schema.required ?? []);
  const fields = Object.entries(schema.properties ?? {}).map(([key, value]) => `${name(key)}${required.has(key) ? '' : '?'}: ${type(value)}`);
  const rest = schema.additionalProperties;
  if (!fields.length) return rest === false ? 'Record<string, never>' : `Record<string, ${type(rest ?? true)}>`;
  return `{ ${fields.join('; ')} }`;
}

const schemas = Object.entries(document.components.schemas).sort().map(([key, schema]) => `  ${name(key)}: ${type(schema)};`);
const paths = Object.entries(document.paths).map(([path, methods]) => {
  const described = Object.entries(methods).map(([method, operation]) => {
    const query = (operation.parameters ?? []).filter((p) => p.in === 'query').map((p) => `${name(p.name)}${p.required ? '' : '?'}: ${type(p.schema)}`);
    const body = operation.requestBody?.content['application/json'].schema;
    const reply = operation.responses['200'].content?.['application/json'].schema;
    return `    ${method}: { query: ${query.length ? `{ ${query.join('; ')} }` : 'never'}; body: ${body ? type(body) : 'never'}; reply: ${type(reply)} };`;
  });
  return `  ${JSON.stringify(path)}: {\n${described.join('\n')}\n  };`;
});

const out = `// Generated from openapi.json by scripts/api-types.mjs. Do not edit.

export interface Schemas {
${schemas.join('\n')}
}

export interface Paths {
${paths.join('\n')}
}
`;

if (process.argv.includes('--check')) {
  let current = '';
  try { current = readFileSync(target, 'utf8'); } catch { /* not written yet */ }
  if (current !== out) {
    console.error('apps/web/src/lib/openapi.ts is out of date: bun run api-types');
    process.exit(1);
  }
} else {
  writeFileSync(target, out);
}
