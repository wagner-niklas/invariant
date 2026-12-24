-- MySQL: the electrical data of solar modules and inverters, from the libraries of the System Advisor
-- Model (NREL). The names of the columns are theirs. The files have two more lines with units and
-- names of variables below the first.
CREATE DATABASE engineering CHARACTER SET utf8mb4;
USE engineering;

CREATE TABLE pv_modules (
  Name VARCHAR(160) NOT NULL,
  Manufacturer VARCHAR(120),
  Technology VARCHAR(20),
  Bifacial TINYINT,
  STC DOUBLE COMMENT 'Power under standard test conditions, W',
  PTC DOUBLE,
  A_c DOUBLE,
  Length DOUBLE,
  Width DOUBLE,
  N_s INT COMMENT 'Cells in series',
  I_sc_ref DOUBLE COMMENT 'Short-circuit current, A',
  V_oc_ref DOUBLE COMMENT 'Open-circuit voltage, V',
  I_mp_ref DOUBLE COMMENT 'Current at maximum power, A',
  V_mp_ref DOUBLE COMMENT 'Voltage at maximum power, V',
  beta_oc DOUBLE,
  T_NOCT DOUBLE,
  gamma_pmp DOUBLE,
  KEY (Name)
);
CREATE TABLE inverters (
  Name VARCHAR(160) NOT NULL PRIMARY KEY,
  Vac DOUBLE,
  Pso DOUBLE,
  Paco DOUBLE COMMENT 'Maximum AC power, W',
  Pdco DOUBLE,
  Vdco DOUBLE,
  Vdcmax DOUBLE COMMENT 'Maximum DC voltage, V',
  Idcmax DOUBLE COMMENT 'Maximum DC current, A',
  Mppt_low DOUBLE,
  Mppt_high DOUBLE,
  CEC_Date VARCHAR(20)
);

LOAD DATA INFILE '/data/modules.csv' INTO TABLE pv_modules CHARACTER SET utf8mb4
  FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '"' IGNORE 3 LINES
  (Name, Manufacturer, Technology, Bifacial, STC, PTC, A_c, @length, @width, @cells, I_sc_ref, V_oc_ref, I_mp_ref, V_mp_ref,
   @alpha, beta_oc, T_NOCT, @a, @il, @io, @rs, @rsh, @adj, gamma_pmp, @bipv, @version, @date, @x, @y, @z)
  SET Length = NULLIF(@length, ''), Width = NULLIF(@width, ''), N_s = NULLIF(@cells, '');
LOAD DATA INFILE '/data/inverters.csv' INTO TABLE inverters CHARACTER SET utf8mb4
  FIELDS TERMINATED BY ',' OPTIONALLY ENCLOSED BY '"' IGNORE 3 LINES
  (Name, Vac, Pso, Paco, Pdco, Vdco, @c0, @c1, @c2, @c3, @pnt, Vdcmax, Idcmax, Mppt_low, Mppt_high, CEC_Date, @hybrid);
ANALYZE TABLE pv_modules, inverters;

CREATE USER 'demo'@'%' IDENTIFIED BY 'demo';
GRANT SELECT, SHOW VIEW ON engineering.* TO 'demo'@'%';
