-- SQL Server: birds and other animals that aircraft hit, as reported to the FAA. The file is loaded
-- as it is published, with its own short names and with NA for what nobody knew.
CREATE DATABASE safety;
GO
USE safety;
GO
CREATE TABLE strikes (
  incident_date varchar(30),
  state varchar(10),
  airport_id varchar(10),
  airport varchar(80),
  operator varchar(60),
  atype varchar(40),
  type_eng varchar(4),
  species_id varchar(10),
  species varchar(80),
  damage varchar(4),
  num_engs varchar(4),
  incident_month tinyint,
  incident_year smallint,
  time_of_day varchar(10),
  time varchar(10),
  height varchar(10),
  speed varchar(10),
  phase_of_flt varchar(20),
  sky varchar(20),
  precip varchar(30),
  cost_repairs_infl_adj varchar(20)
);
BULK INSERT strikes FROM '/data/strikes.csv' WITH (FORMAT = 'CSV', FIRSTROW = 2, ROWTERMINATOR = '0x0a', TABLOCK);
GO
CREATE LOGIN demo WITH PASSWORD = 'demo', CHECK_POLICY = OFF, DEFAULT_DATABASE = safety;
CREATE USER demo FOR LOGIN demo;
GRANT SELECT, VIEW DEFINITION TO demo;
GO
