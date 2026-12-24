-- PostgreSQL: the airports of the world, by OurAirports. The files are loaded as they are published.
CREATE ROLE demo LOGIN PASSWORD 'demo';
ALTER ROLE demo SET default_transaction_read_only = on;
CREATE DATABASE airports;
\connect airports

CREATE TABLE countries (
  id integer PRIMARY KEY,
  code text NOT NULL UNIQUE,
  name text NOT NULL,
  continent text,
  wikipedia_link text,
  keywords text
);
CREATE TABLE airports (
  id integer PRIMARY KEY,
  ident text NOT NULL UNIQUE,
  type text,
  name text,
  latitude_deg double precision,
  longitude_deg double precision,
  elevation_ft integer,
  continent text,
  iso_country text,
  iso_region text,
  municipality text,
  scheduled_service text,
  icao_code text,
  iata_code text,
  gps_code text,
  local_code text,
  home_link text,
  wikipedia_link text,
  keywords text
);
CREATE TABLE runways (
  id integer PRIMARY KEY,
  airport_ref integer,
  airport_ident text,
  length_ft integer,
  width_ft integer,
  surface text,
  lighted smallint,
  closed smallint,
  le_ident text,
  le_latitude_deg double precision,
  le_longitude_deg double precision,
  le_elevation_ft integer,
  "le_heading_degT" double precision,
  le_displaced_threshold_ft integer,
  he_ident text,
  he_latitude_deg double precision,
  he_longitude_deg double precision,
  he_elevation_ft integer,
  "he_heading_degT" double precision,
  he_displaced_threshold_ft integer
);

\copy countries FROM '/data/countries.csv' WITH (FORMAT csv, HEADER)
\copy airports FROM '/data/airports.csv' WITH (FORMAT csv, HEADER)
\copy runways FROM '/data/runways.csv' WITH (FORMAT csv, HEADER)
-- Heliports and fields that no airline uses: 9 of 10 rows, and nobody else here knows them.
DELETE FROM airports WHERE iata_code IS NULL AND scheduled_service = 'no' AND type NOT IN ('large_airport', 'medium_airport');
DELETE FROM runways r WHERE NOT EXISTS (SELECT FROM airports a WHERE a.id = r.airport_ref);

COMMENT ON COLUMN airports.ident IS 'The ICAO code, or a local code where there is none';
COMMENT ON COLUMN airports.iso_country IS 'ISO 3166-1 alpha-2';
COMMENT ON COLUMN airports.municipality IS 'The main town the airport serves, not always where it is';

GRANT SELECT ON ALL TABLES IN SCHEMA public TO demo;
VACUUM ANALYZE;
