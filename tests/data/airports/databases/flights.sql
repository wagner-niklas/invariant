-- MySQL: airlines and the routes they fly, by OpenFlights. The files are loaded as they are published:
-- \N is how they write a missing value, and nobody has cleaned up the rest.
CREATE DATABASE flights CHARACTER SET utf8mb4;
USE flights;

CREATE TABLE airlines (
  airline_id INT PRIMARY KEY,
  name VARCHAR(120),
  alias VARCHAR(120),
  iata VARCHAR(8),
  icao VARCHAR(8),
  callsign VARCHAR(80),
  country VARCHAR(80),
  active CHAR(1)
);
CREATE TABLE airports (
  airport_id INT PRIMARY KEY,
  name VARCHAR(120),
  city VARCHAR(80),
  country VARCHAR(80),
  iata VARCHAR(8),
  icao VARCHAR(8),
  latitude DOUBLE,
  longitude DOUBLE,
  altitude INT,
  utc_offset VARCHAR(8),
  dst VARCHAR(4),
  tz VARCHAR(60),
  type VARCHAR(20),
  source VARCHAR(20)
);
CREATE TABLE planes (
  name VARCHAR(80),
  iata VARCHAR(8),
  icao VARCHAR(8)
);
CREATE TABLE routes (
  airline VARCHAR(8),
  airline_id INT,
  src_apt VARCHAR(8),
  src_apt_id INT,
  dst_apt VARCHAR(8),
  dst_apt_id INT,
  codeshare VARCHAR(4),
  stops INT,
  equipment VARCHAR(80)
);

LOAD DATA INFILE '/data/airlines.dat' INTO TABLE airlines CHARACTER SET utf8mb4 FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '"';
LOAD DATA INFILE '/data/airports.dat' INTO TABLE airports CHARACTER SET utf8mb4 FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '"';
LOAD DATA INFILE '/data/planes.dat' INTO TABLE planes CHARACTER SET utf8mb4 FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '"';
LOAD DATA INFILE '/data/routes.dat' INTO TABLE routes CHARACTER SET utf8mb4 FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '"' LINES TERMINATED BY '\r\n';
ANALYZE TABLE airlines, airports, planes, routes;

CREATE USER 'demo'@'%' IDENTIFIED BY 'demo';
GRANT SELECT, SHOW VIEW ON flights.* TO 'demo'@'%';
