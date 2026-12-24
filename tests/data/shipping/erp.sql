-- Invariant offline demo: a small ERP with a shipping domain and an unrelated HR domain.
-- Deterministic (no random()), so every run produces the same shipment IDs.

CREATE SCHEMA sales;
CREATE SCHEMA hr;

COMMENT ON SCHEMA sales IS 'Order-to-delivery data owned by Logistics.';
COMMENT ON SCHEMA hr IS 'Personnel data owned by People Operations.';

CREATE TABLE sales.customers (
    customer_id   text PRIMARY KEY,
    name          text NOT NULL,
    email         text,
    country       text NOT NULL,
    segment       text NOT NULL,
    created_on    date NOT NULL
);
COMMENT ON TABLE sales.customers IS 'Parties that buy from us and receive shipments.';
COMMENT ON COLUMN sales.customers.country IS 'Country of the customer''s registered address, as typed by sales staff.';

CREATE TABLE sales.shipments (
    shipment_id      text PRIMARY KEY,
    customer_id      text NOT NULL REFERENCES sales.customers(customer_id),
    ship_to_country  text NOT NULL,
    ship_to_state    text,
    carrier          text NOT NULL,
    shipped_on       date NOT NULL,
    weight_kg        numeric(10,2) NOT NULL CHECK (weight_kg > 0)
);
COMMENT ON TABLE sales.shipments IS 'One row per shipment leaving a warehouse.';
COMMENT ON COLUMN sales.shipments.ship_to_country IS 'Destination country. Free text from three order channels: ISO codes, English and German names.';
COMMENT ON COLUMN sales.shipments.ship_to_state IS 'Destination state or province, where the carrier needs one.';
CREATE INDEX shipments_country_idx ON sales.shipments (ship_to_country);

INSERT INTO sales.customers
SELECT
    'C' || lpad(i::text, 5, '0'),
    (ARRAY['Brandt','Okafor','Lindqvist','Moreau','Tanaka','Silva','Novak','Haddad','Keller','Rossi'])[1 + i % 10]
        || ' ' || (ARRAY['GmbH','Ltd','SARL','Inc','BV','AG','LLC','SA'])[1 + (i * 3) % 8],
    'buyer' || i || '@example.com',
    (ARRAY['DE','Germany','US','FR','GB','NL'])[1 + (i * 5) % 6],
    (ARRAY['retail','wholesale','enterprise'])[1 + i % 3],
    date '2021-01-01' + (i * 3)
FROM generate_series(1, 400) AS i;

INSERT INTO sales.shipments
SELECT
    'SHP-' || lpad(i::text, 6, '0'),
    'C' || lpad((1 + (i * 37) % 400)::text, 5, '0'),
    c.country,
    CASE WHEN c.country IN ('US','United States','USA')
         THEN (ARRAY['DE','CA','NY','TX','GA'])[1 + (i / 15) % 5] END,
    (ARRAY['DHL','UPS','FedEx','DB Schenker','La Poste'])[1 + (i * 13) % 5],
    date '2024-01-01' + (i % 540),
    round((1 + (i * 7919) % 2500) / 10.0, 2)
FROM generate_series(1, 6000) AS i
CROSS JOIN LATERAL (
    SELECT (ARRAY['DE','Germany','Deutschland','US','United States','USA','FR','France',
                  'GB','United Kingdom','NL','DE','Germany','US','Allemagne'])[1 + (i * 7) % 15] AS country
) c;

CREATE VIEW sales.shipments_by_destination AS
SELECT ship_to_country, ship_to_state, count(*) AS shipments, sum(weight_kg) AS weight_kg
FROM sales.shipments
GROUP BY ship_to_country, ship_to_state;
COMMENT ON VIEW sales.shipments_by_destination IS 'Shipment volume per raw destination value.';

CREATE TABLE hr.employees (
    employee_id   text PRIMARY KEY,
    full_name     text NOT NULL,
    email         text NOT NULL,
    salary        numeric(10,2) NOT NULL,
    work_country  text NOT NULL,
    department    text NOT NULL
);
COMMENT ON TABLE hr.employees IS 'Current employees.';

INSERT INTO hr.employees
SELECT
    'E' || lpad(i::text, 4, '0'),
    'Employee ' || i,
    'employee' || i || '@example.org',
    40000 + (i * 977) % 60000,
    (ARRAY['DE','US','FR'])[1 + i % 3],
    (ARRAY['Logistics','Finance','Engineering','People'])[1 + i % 4]
FROM generate_series(1, 120) AS i;

ANALYZE;

-- Invariant connects with this role. It can read, and nothing else.
CREATE ROLE invariant_reader LOGIN PASSWORD 'invariant-demo-reader';
GRANT CONNECT ON DATABASE erp TO invariant_reader;
GRANT USAGE ON SCHEMA sales, hr TO invariant_reader;
GRANT SELECT ON ALL TABLES IN SCHEMA sales, hr TO invariant_reader;
ALTER ROLE invariant_reader SET default_transaction_read_only = on;
