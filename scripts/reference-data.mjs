// Writes the reference datasets in tests/data/reference: small tables with known answers, to try the app
// with and to measure what it finds. The same files on every run.
//
//   bun scripts/reference-data.mjs          writes them
//   bun scripts/reference-data.mjs --check  says whether they are as this script writes them
//
// Everything is made up except public codes and names: municipality keys, CAS numbers and countries.
// Numbers beside them, such as populations, are invented.

import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

const root = join(import.meta.dirname, '..', 'tests', 'data', 'reference');
const check = process.argv.includes('--check');
let wrong = 0;

function put(path, text) {
  const file = join(root, path);
  if (check) {
    if (!existsSync(file) || readFileSync(file, 'utf8') !== text) { wrong += 1; console.error(`${path} is different`); }
    return;
  }
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, text);
}

let seed = 1;
const dice = (n) => { seed = (seed * 48271) % 2147483647; return seed % n; };
const pick = (list) => list[dice(list.length)];
const pad = (n, width) => String(n).padStart(width, '0');
const day = (n) => new Date(Date.UTC(2026, 0, 1 + n)).toISOString().slice(0, 10);
const cell = (v) => v == null ? '' : /[",\n]/.test(v) ? `"${String(v).replaceAll('"', '""')}"` : String(v);

/** `tables`: "system.table" -> rows. Each system is a folder that can be connected as lakehouse files. */
function dataset(name, about, tables, expected) {
  for (const [at, rows] of Object.entries(tables)) {
    const [system, table] = at.split('.');
    const columns = Object.keys(rows[0]);
    put(`${name}/${system}/files/${table}.csv`, [columns, ...rows.map((r) => columns.map((c) => r[c]))].map((r) => r.map(cell).join(',')).join('\n') + '\n');
  }
  put(`${name}/expected.json`, JSON.stringify({ about, systems: [...new Set(Object.keys(tables).map((t) => t.split('.')[0]))], ...expected }, null, 1) + '\n');
}

// Customers and orders: the same companies in three systems

seed = 11;
{
  const lands = [['DE', 'Germany', 'GmbH', ['Köln', 'München', 'Hamburg', 'Leipzig', 'Bremen']], ['FR', 'France', 'SARL', ['Lyon', 'Paris', 'Lille']], ['NL', 'Netherlands', 'B.V.', ['Rotterdam', 'Utrecht']], ['IT', 'Italy', 'S.r.l.', ['Milano', 'Torino']]];
  const first = ['Alder', 'Birke', 'Cedar', 'Dorn', 'Esche', 'Falken', 'Ginster', 'Hasel', 'Iris', 'Kiefer', 'Linden', 'Mohn', 'Nessel', 'Orchid', 'Pappel', 'Quitten', 'Rosen', 'Salbei', 'Tannen', 'Ulmen'];
  const trade = ['Bikes', 'Foods', 'Interiors', 'Lighting', 'Optics', 'Papers', 'Textiles', 'Tools', 'Toys', 'Travel'];
  const real = [];
  const names = new Set();
  while (real.length < 160) {
    const [code, land, form, towns] = pick(lands);
    // Every 16th has the name of another one, in another country: two different companies.
    const twin = real.length % 16 === 15 ? real[dice(real.length)] : null;
    const base = twin ? twin.base : `${pick(first)} ${pick(trade)}`;
    if (names.has(base + code) || (!twin && [...names].some((n) => n.startsWith(base)))) continue;
    names.add(base + code);
    real.push({ base, form, code, land, town: pick(towns), vat: `${code}${100000000 + dice(899999999)}` });
  }
  const spelt = (c) => pick([`${c.base} ${c.form}`, `${c.base} ${c.form}`, `${c.base.toUpperCase()} ${c.form.toUpperCase()}`, c.base, `${c.base.replace(' ', '-')} ${c.form}`]);
  const clients = [], customers = [], accounts = [], records = { 'crm.clients': {}, 'shop.customers': {}, 'billing.accounts': {} };
  real.forEach((c, i) => {
    if (i < 130) { const id = `C-${pad(i + 1, 4)}`; clients.push({ client_id: id, company_name: `${c.base} ${c.form}`, city: c.town, country: c.code, vat_id: c.vat, client_since: day(-dice(2000)) }); records['crm.clients'][id] = i; }
    if (i >= 30) { const id = 70000 + i; customers.push({ customer_no: id, name: spelt(c), town: c.town, country_name: c.land, tax_number: dice(10) < 7 ? c.vat : null }); records['shop.customers'][id] = i; }
    if (i % 2 === 0) { const id = `A${900 + i}`; accounts.push({ account: id, account_holder: spelt(c), vat_registration: c.vat, payment_terms: pick(['N30', 'N60', 'COD']) }); records['billing.accounts'][id] = i; }
  });
  const orders = Array.from({ length: 1200 }, (_, i) => ({ order_no: 500001 + i, customer_no: pick(customers).customer_no, order_date: day(dice(300)), amount: (dice(90000) / 100 + 5).toFixed(2), currency: 'EUR' }));
  const invoices = orders.filter((_, i) => i % 3 === 0).map((o, i) => ({ invoice_no: `R${20000 + i}`, order_no: o.order_no, account: pick(accounts).account, paid: dice(2) ? 'yes' : 'no' }));
  const german = new Set(customers.filter((c) => c.country_name === 'Germany').map((c) => c.customer_no));
  dataset('customers-and-orders', 'The same companies in a CRM, a shop and a billing system, spelt differently. Some companies share a name but not a country.', {
    'crm.clients': clients, 'shop.customers': customers, 'shop.orders': orders, 'billing.accounts': accounts, 'billing.invoices': invoices,
  }, {
    relationships: [['shop.orders.customer_no', 'shop.customers.customer_no'], ['billing.invoices.order_no', 'shop.orders.order_no'], ['billing.invoices.account', 'billing.accounts.account']],
    also_true: [['billing.accounts.vat_registration', 'crm.clients.vat_id'], ['crm.clients.vat_id', 'shop.customers.tax_number'], ['billing.accounts.vat_registration', 'shop.customers.tax_number']],
    types: [{ title: 'Company', identifiers: ['crm.clients.client_id', 'shop.customers.customer_no', 'billing.accounts.account'], records }],
    questions: [{ sql: "SELECT count(*) AS orders FROM shop.files.orders o JOIN shop.files.customers c ON o.customer_no = c.customer_no WHERE LABEL(c.country_name) = 'Germany'", rows: [[orders.filter((o) => german.has(o.customer_no)).length]] }],
  });
}

// Municipalities: keys that lost their zero, and numbers that disagree

seed = 22;
{
  const towns = Object.entries({ '01002000': 'Kiel', '01003000': 'Lübeck', '02000000': 'Hamburg', '03241001': 'Hannover', '04011000': 'Bremen', '05111000': 'Düsseldorf', '05112000': 'Duisburg', '05113000': 'Essen', '05124000': 'Wuppertal', '05314000': 'Bonn', '05315000': 'Köln', '05515000': 'Münster', '05711000': 'Bielefeld', '05911000': 'Bochum', '05913000': 'Dortmund', '06412000': 'Frankfurt am Main', '06414000': 'Wiesbaden', '07315000': 'Mainz', '08111000': 'Stuttgart', '08212000': 'Karlsruhe', '08222000': 'Mannheim', '09162000': 'München', '09564000': 'Nürnberg', '09761000': 'Augsburg', '11000000': 'Berlin', '12054000': 'Potsdam', '13003000': 'Rostock', '14612000': 'Dresden', '14713000': 'Leipzig', '16051000': 'Erfurt' })
    .sort().map(([ags, name]) => ({ ags, municipality: name, population: 150000 + dice(1500000) }));
  const conflicts = new Set(['11000000', '05315000', '02000000']);
  const locations = Array.from({ length: 90 }, (_, i) => ({ location_no: 100 + i, gemeindeschluessel: Number((i < 30 ? towns[i] : pick(towns)).ags), opened: day(-dice(3000)), staff: 5 + dice(60) }));
  const market = towns.map((t) => ({ regional_key: t.ags, inhabitants: t.population + (conflicts.has(t.ags) ? 12345 : 0), purchasing_power: 85 + dice(40) }));
  const koeln = towns.find((t) => t.municipality === 'Köln'), kiel = towns.find((t) => t.municipality === 'Kiel');
  dataset('municipalities', 'German municipality keys in three systems. In one, a spreadsheet dropped the zero at the start. Two sources disagree about three populations. The populations are invented.', {
    'registry.municipalities': towns, 'company.locations': locations, 'market.regions': market,
  }, {
    relationships: [['market.regions.regional_key', 'registry.municipalities.ags']],
    also_true: [['company.locations.gemeindeschluessel', 'market.regions.regional_key'], ['company.locations.gemeindeschluessel', 'registry.municipalities.ags']],
    types: [{
      title: 'Municipality', identifiers: ['registry.municipalities.ags', 'company.locations.gemeindeschluessel', 'market.regions.regional_key'], label: 'registry.municipalities.municipality', ignore: ['leading_zeros'], entities: 30,
      properties: [{ title: 'Population', datatype: 'integer', columns: ['registry.municipalities.population', 'market.regions.inhabitants'], values: 27, differing: 3 }],
    }],
    questions: [{ sql: "SELECT LABEL(gemeindeschluessel) AS town, PROPERTY(gemeindeschluessel, 'Population') AS people, count(*) AS n FROM company.files.locations WHERE gemeindeschluessel IN (5315000, 1002000) GROUP BY 1, 2 ORDER BY 1",
      rows: [['Kiel', kiel.population, locations.filter((l) => l.gemeindeschluessel === 1002000).length], [koeln.municipality, null, locations.filter((l) => l.gemeindeschluessel === 5315000).length]] }],
  });
}

// Industrial sensors: things that no table lists

seed = 33;
{
  const sensors = Array.from({ length: 24 }, (_, i) => `S-${pad(i + 1, 3)}`);
  const measurements = Array.from({ length: 720 }, (_, i) => ({ timestamp: `${day(Math.floor(i / 24))}T${pad(i % 24, 2)}:00:00`, sensor_id: sensors[i % 24], temperature: (18 + dice(120) / 10).toFixed(1) }));
  const visits = Array.from({ length: 60 }, (_, i) => ({ visit_no: 9000 + i, sensor: pick(sensors.slice(0, 20)), visited_on: day(dice(30)), finding: pick(['ok', 'cleaned', 'replaced battery', 'recalibrated']) }));
  dataset('industrial-sensors', 'Measurements and maintenance visits of 24 sensors. No table lists the sensors and none has a name.', { 'plant.measurements': measurements, 'maintenance.visits': visits }, {
    relationships: [],
    types: [{ title: 'Sensor', identifiers: ['plant.measurements.sensor_id', 'maintenance.visits.sensor'], entities: 24 }],
    questions: [{ sql: 'SELECT count(DISTINCT LABEL(v.sensor)) AS n FROM maintenance.files.visits v JOIN plant.files.measurements m ON ENTITY(v.sensor) = ENTITY(m.sensor_id)', rows: [[new Set(visits.map((v) => v.sensor)).size]] }],
  });
}

// Equipment and components: a table that points at itself

seed = 44;
{
  const kinds = ['Line', 'Press', 'Conveyor', 'Oven', 'Robot', 'Mixer', 'Pump station'];
  const equipment = Array.from({ length: 80 }, (_, i) => ({ equipment_no: `EQ-${1000 + i}`, description: `${i < 8 ? 'Line' : kinds[1 + (i % 6)]} ${i + 1}`, parent_equipment: i < 8 ? null : `EQ-${1000 + (i < 32 ? i % 8 : 8 + (i % 24))}`, commissioned: day(-dice(4000)) }));
  const components = Array.from({ length: 300 }, (_, i) => ({ component_no: 40000 + i, equipment_no: pick(equipment).equipment_no, component: pick(['Bearing', 'Motor', 'Valve', 'Belt', 'Gearbox', 'Seal']), maker: pick(['Aldermann', 'Bexon', 'Corvita', 'Dynaro']) }));
  const work = Array.from({ length: 220 }, (_, i) => ({ work_order: `WO${3000 + i}`, equipment: pick(equipment).equipment_no, component_no: dice(3) ? pick(components).component_no : null, hours: (dice(80) / 10 + 0.5).toFixed(1) }));
  const press = equipment.find((e) => e.description.startsWith('Press'));
  dataset('equipment-and-components', 'Lines, the machines in them, their parts and the work done on them. A machine names the one it belongs to.', { 'erp.equipment': equipment, 'erp.components': components, 'maintenance.work_orders': work }, {
    relationships: [['erp.equipment.parent_equipment', 'erp.equipment.equipment_no'], ['erp.components.equipment_no', 'erp.equipment.equipment_no'], ['maintenance.work_orders.equipment', 'erp.equipment.equipment_no'], ['maintenance.work_orders.component_no', 'erp.components.component_no']],
    types: [{ title: 'Equipment', identifiers: ['erp.equipment.equipment_no'], label: 'erp.equipment.description', entities: 80, properties: [{ title: 'Part of', role: 'relationship', to: 'Equipment', columns: ['erp.equipment.parent_equipment'], values: 72 }] }],
    questions: [{ sql: `SELECT LABEL(equipment_no) AS machine, count(*) AS parts FROM erp.files.components WHERE equipment_no = '${press.equipment_no}' GROUP BY 1`, rows: [[press.description, components.filter((c) => c.equipment_no === press.equipment_no).length]] }],
  });
}

// Shipping addresses: one row names two places, and two places share a name

seed = 55;
{
  const names = ['Altdorf', 'Neustadt', 'Bergheim', 'Neustadt', 'Seefeld', 'Altdorf', 'Marktheim', 'Rosenau', 'Steinach', 'Neustadt', 'Waldkirch', 'Brunnthal', 'Lindach', 'Moosburg', 'Talheim', 'Weiden', 'Auerbach', 'Birkenau', 'Hofheim', 'Kirchberg'];
  const places = names.map((place, i) => ({ place_code: `PL${pad(i + 1, 3)}`, place, district: `District ${1 + (i % 7)}` }));
  const deliveries = Array.from({ length: 400 }, (_, i) => { const [b, s] = [pick(places), pick(places)]; return { delivery_no: 7000 + i, billing_place: b.place_code, billing_city: b.place, billing_zone: `B${b.place_code.slice(-2)}`, shipping_place: s.place_code, shipping_city: s.place, shipping_zone: `S${s.place_code.slice(-2)}`, weight_kg: 1 + dice(400) }; });
  const one = deliveries[0];
  dataset('shipping-addresses', 'Every delivery names a billing place and a shipping place. Three places are called Neustadt and two Altdorf: only the code tells them apart.', { 'master.places': places, 'logistics.deliveries': deliveries }, {
    relationships: [['logistics.deliveries.billing_place', 'master.places.place_code'], ['logistics.deliveries.shipping_place', 'master.places.place_code']],
    types: [{
      title: 'Place', identifiers: ['master.places.place_code', 'logistics.deliveries.billing_place', 'logistics.deliveries.shipping_place'], label: 'master.places.place', entities: 20,
      properties: [{ title: 'Billing zone', datatype: 'string', columns: ['logistics.deliveries.billing_zone'], values: 20, sample: [one.billing_place, one.billing_zone] }, { title: 'Shipping zone', datatype: 'string', columns: ['logistics.deliveries.shipping_zone'], values: 20, sample: [one.shipping_place, one.shipping_zone] }],
    }],
    questions: [{ sql: "SELECT count(DISTINCT ENTITY(place_code)) AS n FROM master.files.places WHERE place = 'Neustadt'", rows: [[3]] },
      { sql: 'SELECT count(*) AS n FROM logistics.files.deliveries WHERE ENTITY(billing_place) = ENTITY(shipping_place)', rows: [[deliveries.filter((d) => d.billing_place === d.shipping_place).length]] }],
  });
}

// Chemical substances: identifiers and words the engine does not know

seed = 66;
{
  const list = { 'Acetone': '67-64-1', 'Ethanol': '64-17-5', 'Water': '7732-18-5', 'Methanol': '67-56-1', 'Toluene': '108-88-3', 'Benzene': '71-43-2', 'Sodium chloride': '7647-14-5', 'Sodium hydroxide': '1310-73-2', 'Sulfuric acid': '7664-93-9', 'Hydrogen chloride': '7647-01-0', 'Ammonia': '7664-41-7', 'Acetic acid': '64-19-7', 'Formaldehyde': '50-00-0', 'Hexane': '110-54-3', 'Isopropanol': '67-63-0', 'Ethyl acetate': '141-78-6', 'Dichloromethane': '75-09-2', 'Acetonitrile': '75-05-8', 'Hydrogen peroxide': '7722-84-1', 'Styrene': '100-42-5', 'Phenol': '108-95-2', 'Aniline': '62-53-3', 'Glycerol': '56-81-5', 'Urea': '57-13-6', 'Citric acid': '77-92-9' };
  for (const [name, cas] of Object.entries(list)) {
    const d = cas.replaceAll('-', '');
    const sum = [...d.slice(0, -1)].reverse().reduce((s, x, i) => s + (i + 1) * Number(x), 0) % 10;
    if (sum !== Number(d.at(-1))) throw new Error(`${name}: ${cas} is no CAS number`);
  }
  const substances = Object.entries(list).map(([substance, cas_no]) => ({ cas_no, substance, storage_class: pick(['3', '8A', '10', '12']), max_storage_kg: 100 * (1 + dice(50)) }));
  const stock = Array.from({ length: 260 }, (_, i) => ({ batch: `B${pad(i + 1, 5)}`, cas: pick(substances.slice(0, 22)).cas_no, tank: `T${1 + dice(12)}`, kg: 10 + dice(900) }));
  const tests = Array.from({ length: 180 }, (_, i) => ({ test_no: 100 + i, batch: pick(stock).batch, purity: (95 + dice(500) / 100).toFixed(2) }));
  dataset('chemical-substances', 'Substances by CAS number in a safety register, their batches in stock and laboratory tests.', { 'safety.substances': substances, 'warehouse.stock': stock, 'laboratory.tests': tests }, {
    relationships: [['warehouse.stock.cas', 'safety.substances.cas_no'], ['laboratory.tests.batch', 'warehouse.stock.batch']],
    types: [{ title: 'Substance', identifiers: ['safety.substances.cas_no', 'warehouse.stock.cas'], label: 'safety.substances.substance', entities: 25, properties: [{ title: 'Storage limit', datatype: 'integer', columns: ['safety.substances.max_storage_kg'], values: 25, external: 'https://example.org/chemistry#storageLimit' }] }],
    questions: [{ sql: "SELECT sum(kg) AS kg FROM warehouse.files.stock WHERE LABEL(cas) = 'Acetone'", rows: [[stock.filter((s) => s.cas === '67-64-1').reduce((n, s) => n + s.kg, 0)]] }],
  });
}

if (wrong) process.exit(1);
console.log(check ? 'The reference datasets are up to date.' : 'Written to tests/data/reference.');
