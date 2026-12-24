-- PostgreSQL: solar systems sold in four American states, by Berkeley Lab. A sales department would
-- prepare them like this: facts with keys, and what the keys stand for. sales.mjs only moved the
-- values into these tables. Whatever is odd about one of them is published like that.
CREATE ROLE demo LOGIN PASSWORD 'demo';
ALTER ROLE demo SET default_transaction_read_only = on;
CREATE DATABASE sales;
\connect sales

CREATE TABLE dim_installer (
  installer_key integer PRIMARY KEY,
  installer_name text
);
CREATE TABLE dim_module (
  module_key integer PRIMARY KEY,
  mfr text,
  model text,
  tech text
);
CREATE TABLE dim_inverter (
  inverter_key integer PRIMARY KEY,
  mfr text,
  model text
);
CREATE TABLE dim_place (
  place_key integer PRIMARY KEY,
  city text,
  zip text,
  state_cd text,
  utility text
);
CREATE TABLE dim_date (
  date_key integer PRIMARY KEY,
  day date,
  yr integer,
  qtr integer,
  mon integer
);
CREATE TABLE fact_system (
  system_key integer PRIMARY KEY,
  data_provider text,
  system_id text,
  date_key integer REFERENCES dim_date,
  place_key integer REFERENCES dim_place,
  installer_key integer REFERENCES dim_installer,
  module_key integer REFERENCES dim_module,
  module_qty integer,
  inverter_key integer REFERENCES dim_inverter,
  inverter_qty integer,
  cust_seg text,
  tech_type text,
  tpo smallint,
  size_dc_kw double precision,
  total_price double precision,
  rebate double precision
);
CREATE TABLE fact_extra_module (
  system_key integer REFERENCES fact_system,
  line_no smallint,
  module_key integer REFERENCES dim_module,
  module_qty integer,
  PRIMARY KEY (system_key, line_no)
);
CREATE TABLE fact_extra_inverter (
  system_key integer REFERENCES fact_system,
  line_no smallint,
  inverter_key integer REFERENCES dim_inverter,
  inverter_qty integer,
  PRIMARY KEY (system_key, line_no)
);

\copy dim_installer FROM '/data/dim_installer.csv' WITH (FORMAT csv, HEADER)
\copy dim_module FROM '/data/dim_module.csv' WITH (FORMAT csv, HEADER)
\copy dim_inverter FROM '/data/dim_inverter.csv' WITH (FORMAT csv, HEADER)
\copy dim_place FROM '/data/dim_place.csv' WITH (FORMAT csv, HEADER)
\copy dim_date FROM '/data/dim_date.csv' WITH (FORMAT csv, HEADER)
\copy fact_system FROM '/data/fact_system.csv' WITH (FORMAT csv, HEADER)
\copy fact_extra_module FROM '/data/fact_extra_module.csv' WITH (FORMAT csv, HEADER)
\copy fact_extra_inverter FROM '/data/fact_extra_inverter.csv' WITH (FORMAT csv, HEADER)

COMMENT ON TABLE fact_system IS 'One solar system that was installed, with its main module and inverter';
COMMENT ON COLUMN fact_system.total_price IS 'What the customer paid in US dollars, before incentives. -1 where nobody said';
COMMENT ON COLUMN fact_system.tpo IS 'Owned by a third party: 1 yes, 0 no, -1 unknown';
COMMENT ON TABLE fact_extra_module IS 'The second and third kind of module of a system';
COMMENT ON TABLE fact_extra_inverter IS 'The second and third kind of inverter of a system';

GRANT SELECT ON ALL TABLES IN SCHEMA public TO demo;
VACUUM ANALYZE;
