// Writes the tables of the demo from the files as they are published. No value is changed.
// start.sh downloads what it reads, and runs it.
import { parquetReadObjects } from './.data/hyparquet/src/index.js';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const cell = (v) => {
  if (v === null || v === undefined) return '';
  const s = String(v);
  return s === '' || /[",\r\n]/.test(s) ? `"${s.replaceAll('"', '""')}"` : s;
};
const line = (row) => `${row.map(cell).join(',')}\n`;

/** The entries of a dimension: each gets a number when it is first met. */
function dimension(...columns) {
  const keys = new Map(), rows = [];
  return {
    columns,
    rows,
    key(...values) {
      const id = JSON.stringify(values);
      if (!keys.has(id)) {
        keys.set(id, rows.length + 1);
        rows.push([rows.length + 1, ...values]);
      }
      return keys.get(id);
    },
  };
}

async function sales(data, states) {
  const installers = dimension('installer_key', 'installer_name');
  const modules = dimension('module_key', 'mfr', 'model', 'tech');
  const inverters = dimension('inverter_key', 'mfr', 'model');
  const places = dimension('place_key', 'city', 'zip', 'state_cd', 'utility');
  const days = new Map();
  const facts = [], extraModules = [], extraInverters = [];
  const module = (r, n) => modules.key(r[`module_manufacturer_${n}`], r[`module_model_${n}`], r[`technology_module_${n}`]);
  const inverter = (r, n) => inverters.key(r[`inverter_manufacturer_${n}`], r[`inverter_model_${n}`]);
  // A place for a second product that has neither a model nor a number is empty.
  const used = (r, kind, n) => r[`${kind}_model_${n}`] !== '-1' || r[`${kind}_quantity_${n}`] > 0;

  for (const state of states) {
    const bytes = readFileSync(join(data, `sales-${state}.parquet`));
    const file = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    for (const r of await parquetReadObjects({ file })) {
      const day = r.installation_date?.toISOString().slice(0, 10), date = day ? Number(day.replaceAll('-', '')) : null;
      if (day && !days.has(date)) {
        const [y, m] = day.split('-').map(Number);
        days.set(date, [date, day, y, Math.ceil(m / 3), m]);
      }
      const key = facts.length + 1;
      facts.push([
        key, r.data_provider_1, r.system_id_1, date,
        places.key(r.city, r.zip_code, state, r.utility_service_territory), installers.key(r.installer_name),
        module(r, 1), r.module_quantity_1, inverter(r, 1), r.inverter_quantity_1,
        r.customer_segment, r.technology_type, r.third_party_owned, r.pv_system_size_dc, r.total_installed_price, r.rebate_or_grant,
      ]);
      for (const n of [2, 3]) {
        if (used(r, 'module', n)) extraModules.push([key, n, module(r, n), r[`module_quantity_${n}`]]);
        if (used(r, 'inverter', n)) extraInverters.push([key, n, inverter(r, n), r[`inverter_quantity_${n}`]]);
      }
    }
  }
  const write = (name, columns, rows) => writeFileSync(join(data, `${name}.csv`), line(columns) + rows.map(line).join(''));
  for (const [name, d] of Object.entries({ dim_installer: installers, dim_module: modules, dim_inverter: inverters, dim_place: places })) write(name, d.columns, d.rows);
  write('dim_date', ['date_key', 'day', 'yr', 'qtr', 'mon'], [...days.values()].sort((a, b) => a[0] - b[0]));
  write('fact_system', ['system_key', 'data_provider', 'system_id', 'date_key', 'place_key', 'installer_key', 'module_key', 'module_qty', 'inverter_key', 'inverter_qty', 'cust_seg', 'tech_type', 'tpo', 'size_dc_kw', 'total_price', 'rebate'], facts);
  write('fact_extra_module', ['system_key', 'line_no', 'module_key', 'module_qty'], extraModules);
  write('fact_extra_inverter', ['system_key', 'line_no', 'inverter_key', 'inverter_qty'], extraInverters);
}

/** The registers of every SunSpec model: where a value is, counted from the start of the model. */
async function registers(data, to) {
  const archive = new Bun.Archive(readFileSync(join(data, 'sunspec.tar.gz')));
  const rows = [];
  for (const [path, file] of await archive.files('*/json/model_*.json')) {
    const model = JSON.parse(await file.text());
    // After a group that repeats, the place depends on how often it does.
    const walk = (group, at) => {
      for (const p of group.points ?? []) {
        rows.push([model.id, model.group.label ?? model.group.name, group.name, at, p.size, p.name, p.label, p.desc, p.type, p.units, p.sf, p.access === 'RW' ? 'RW' : 'R', p.mandatory === 'M' ? 'M' : 'O']);
        if (at !== null) at += p.size;
      }
      for (const g of group.groups ?? []) at = walk(g, at) !== null && (g.count ?? 1) === 1 ? at + size(g) : null;
      return at;
    };
    const size = (g) => (g.points ?? []).reduce((n, p) => n + p.size, 0) + (g.groups ?? []).reduce((n, x) => n + size(x), 0);
    walk(model.group, 0);
  }
  rows.sort((a, b) => a[0] - b[0]);
  writeFileSync(to, line(['model_id', 'model', 'grp', 'offset', 'size', 'point', 'label', 'description', 'type', 'units', 'scale_point', 'access', 'mandatory']) + rows.map(line).join(''));
}

const here = import.meta.dirname, data = join(here, '.data');
await Promise.all([sales(data, ['AZ', 'CO', 'MA', 'NY']), registers(data, join(here, 'registers.csv'))]);
