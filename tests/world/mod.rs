//! A made-up chemical group, as such companies really are: SAP with its own names, a plant system,
//! a CRM, a purchasing tool and a list of holdings. No key is declared, nothing is described, and
//! the same companies are in four systems, written differently each time.
//!
//! All names are generated. `INVARIANT_WORLD=<folder> bun run test messy_world` leaves the
//! databases there, to look at them in the app.

pub mod freight;
pub mod works;

use rusqlite::{Connection, params_from_iter};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The same numbers on every run.
pub struct Dice(pub u64);
impl Dice {
    pub fn next(&mut self, below: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % below.max(1) as u64) as usize
    }
    pub fn of<'a, T: ?Sized>(&mut self, all: &[&'a T]) -> &'a T {
        all[self.next(all.len())]
    }
    pub fn percent(&mut self, p: usize) -> bool {
        self.next(100) < p
    }
}

/// A company of the real world. Records of it are in several systems.
#[derive(Clone, Debug)]
pub struct Company {
    pub name: String,
    pub form: &'static str,
    pub city: &'static str,
    pub zip: String,
    pub country: &'static str,
    pub vat: String,
}

/// What is true, to measure what was found.
#[derive(Default)]
pub struct Truth {
    /// What a column holds, one of these words: `old.T010.F001` -> `customer number`.
    pub meanings: BTreeMap<String, &'static str>,
    /// `sap.KNA1` -> key -> number of the company.
    pub records: BTreeMap<&'static str, BTreeMap<String, usize>>,
    /// Joins: `from table.column` -> `to table.column`; with more columns separated by `+`.
    pub joins: BTreeSet<(String, String)>,
    /// (parent, child, share in percent)
    pub holdings: Vec<(usize, usize, f64)>,
    pub companies: Vec<Company>,
}

const PLACES: [(&str, &str, &[&str]); 8] = [
    ("DE", "GmbH", &["Köln", "München", "Düsseldorf", "Hamburg", "Mannheim", "Münster", "Leipzig"]),
    ("DE", "AG", &["Frankfurt am Main", "Stuttgart", "Essen"]),
    ("DE", "GmbH & Co. KG", &["Bielefeld", "Würzburg", "Osnabrück", "Göttingen"]),
    ("FR", "S.A.S.", &["Lyon", "Paris", "Strasbourg"]),
    ("IT", "S.p.A.", &["Milano", "Torino"]),
    ("US", "Inc.", &["Houston", "Cleveland", "Newark"]),
    ("NL", "B.V.", &["Rotterdam", "Arnhem"]),
    ("GB", "Ltd.", &["Leeds", "Manchester"]),
];
const START: [&str; 28] = [
    "Falk", "Brenn", "Müll", "Stein", "Kör", "Lind", "Wester", "Hag", "Schön", "Vogt", "Rau", "Tann", "Eber", "Gär", "Holl", "Kesten", "Mor", "Neu", "Ost", "Pfeif", "Quer", "Ross", "Silber", "Thal",
    "Ulm", "Wieg", "Zell", "Bär",
];
const END: [&str; 20] = ["ner", "berg", "er", "mann", "ing", "feld", "hoff", "bach", "stedt", "ler", "wald", "meier", "horst", "au", "burg", "kamp", "rich", "brock", "hausen", "ert"];
const TRADE: [&str; 16] = [
    "Pumpen",
    "Chemie",
    "Logistik",
    "Kunststoffe",
    "Anlagenbau",
    "Coatings",
    "Verpackungen",
    "Metallbau",
    "Polymers",
    "Automation",
    "Ventile",
    "Labortechnik",
    "Energie",
    "Industrieservice",
    "Catalysts",
    "Farben",
];

fn companies(dice: &mut Dice, n: usize) -> Vec<Company> {
    let mut out: Vec<Company> = vec![];
    let mut taken = BTreeSet::new();
    while out.len() < n {
        let (country, form, cities) = PLACES[dice.next(PLACES.len())];
        let name = format!("{}{} {}", dice.of(&START), dice.of(&END), dice.of(&TRADE));
        // The same name in another country is another company, as in every group.
        let twin = !out.is_empty() && dice.percent(6);
        let name = if twin { out[dice.next(out.len())].name.clone() } else { name };
        if !taken.insert((name.clone(), country)) {
            continue;
        }
        out.push(Company { name, form, city: dice.of(cities), zip: format!("{:05}", 10_000 + dice.next(89_999)), country, vat: format!("{country}{:09}", 100_000_000 + dice.next(899_999_999)) });
    }
    out
}

/// A name as somebody else typed it.
pub fn written(c: &Company, dice: &mut Dice) -> String {
    let plain = |s: &str| s.replace('ü', "ue").replace('ö', "oe").replace('ä', "ae").replace('Ü', "Ue").replace('ß', "ss");
    let form = match (c.form, dice.next(3)) {
        ("GmbH", 1) => "Gesellschaft mbH",
        ("GmbH & Co. KG", 1) => "GmbH + Co KG",
        ("GmbH & Co. KG", 2) => "GmbH&Co.KG",
        ("S.A.S.", 1) => "SAS",
        ("S.p.A.", 1) => "SpA",
        ("Inc.", 1) => "Incorporated",
        ("Ltd.", 1) => "Limited",
        ("B.V.", 1) => "BV",
        (f, _) => f,
    };
    match dice.next(8) {
        0 => plain(&format!("{} {form}", c.name)).to_uppercase(),
        1 => plain(&format!("{} {form}", c.name)),
        2 => c.name.clone(),
        3 => format!("{} {form}, {}", c.name, c.city),
        4 => {
            // Two letters changed places.
            let mut l: Vec<char> = c.name.chars().collect();
            l.swap(3, 4);
            format!("{} {form}", l.into_iter().collect::<String>())
        }
        5 => format!("Fa. {} {form}", c.name),
        6 => format!("{} {form}", c.name.replace(' ', "-")),
        _ => format!("{} {form}", c.name),
    }
}

struct Db {
    db: Connection,
}

impl Db {
    fn new(dir: &Path, name: &str) -> Db {
        let path = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&path);
        let db = Connection::open(path).unwrap();
        db.execute_batch("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; BEGIN").unwrap();
        Db { db }
    }
    /// `columns`: `NAME` for text, `NAME:REAL` and `NAME:INTEGER` for others.
    fn table(&self, name: &str, columns: &str, rows: impl IntoIterator<Item = Vec<String>>) {
        let c: Vec<(&str, &str)> = columns.split_whitespace().map(|c| c.split_once(':').unwrap_or((c, "TEXT"))).collect();
        self.db.execute_batch(&format!("CREATE TABLE \"{name}\" ({})", c.iter().map(|(n, t)| format!("\"{n}\" {t}")).collect::<Vec<_>>().join(", "))).unwrap();
        let mut insert = self.db.prepare(&format!("INSERT INTO \"{name}\" VALUES ({})", vec!["?"; c.len()].join(", "))).unwrap();
        for r in rows {
            assert_eq!(r.len(), c.len(), "{name}");
            // SAP has no NULL: what is not known is empty. The others have it.
            insert.execute(params_from_iter(r.into_iter().map(|v| if v == "∅" { None } else { Some(v) }))).unwrap();
        }
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        self.db.execute_batch("COMMIT").unwrap();
    }
}

macro_rules! row {
    ($($x:expr),* $(,)?) => { vec![$($x.to_string()),*] };
}

/// The names of the databases, with their titles.
pub const SYSTEMS: [(&str, &str); 5] = [("sap", "SAP ERP"), ("plant", "Plant data"), ("crm", "CRM"), ("buying", "Purchasing"), ("group", "Group structure")];

pub fn build(dir: &Path) -> Truth {
    let mut dice = Dice(7);
    let mut t = Truth { companies: companies(&mut dice, 1500), ..Default::default() };
    let d = &mut dice;
    let date = |d: &mut Dice| format!("20{:02}{:02}{:02}", 21 + d.next(5), 1 + d.next(12), 1 + d.next(28));

    // The first 60 are the group itself. The first of all is the holding.
    t.companies[0] = Company { name: "Nordlicht Chemie".into(), form: "SE", city: "Mannheim", zip: "68159".into(), country: "DE", vat: "DE811223344".into() };
    let group = 60;
    for child in 1..group {
        let parent = if child < 12 { 0 } else { 1 + d.next(11) };
        let share = [100.0, 100.0, 100.0, 75.0, 51.0, 50.0, 25.1][d.next(7)];
        t.holdings.push((parent, child, share));
    }
    // One company belongs to two others of the group, together completely.
    t.holdings.retain(|h| h.1 != 40);
    t.holdings.extend([(2, 40, 60.0), (3, 40, 40.0)]);

    let code = |i: usize| format!("{:04}", 1000 + i * 10);
    let codes: Vec<usize> = (0..25).collect();
    let customers: Vec<usize> = (0..1200).map(|i| if i < 40 { i } else { 60 + d.next(900) }).collect();
    let vendors: Vec<usize> = (0..800).map(|_| 760 + d.next(740)).collect();
    let kunnr = |i: usize| format!("{:010}", 100_001 + i);
    let lifnr = |i: usize| format!("{:010}", 300_001 + i);
    let matnr = |i: usize| format!("{:018}", 1_000_000 + i * 3);
    let accounts: Vec<String> = (0..300).map(|i| format!("{:010}", 100_000 + i * 700)).collect();
    let centres: Vec<String> = (0..120).map(|i| format!("{:010}", 4_100 + i * 10)).collect();
    let plants: Vec<String> = ["LU01", "MA02", "KL03", "RT04", "HO05", "LY06", "MI07", "LE08", "ES09", "NW10"].map(String::from).to_vec();

    // SAP
    {
        let db = Db::new(dir, "sap");
        db.table(
            "T001",
            "MANDT BUKRS BUTXT ORT01 LAND1 WAERS SPRAS KTOPL",
            codes.iter().map(|&i| {
                let c = &t.companies[i];
                row!["100", code(i), format!("{} {}", c.name, c.form), c.city, c.country, if c.country == "US" { "USD" } else { "EUR" }, "D", "NLKP"]
            }),
        );
        db.table(
            "T001W",
            "MANDT WERKS NAME1 ORT01 LAND1 VKORG",
            plants.iter().enumerate().map(|(i, p)| row!["100", p, format!("Werk {}", i + 1), t.companies[i].city, t.companies[i].country, code(i % 25)]),
        );
        db.table(
            "T003T",
            "MANDT SPRAS BLART LTEXT",
            [("SA", "Sachkontenbeleg"), ("DR", "Debitorenrechnung"), ("KR", "Kreditorenrechnung"), ("DZ", "Debitorenzahlung"), ("KZ", "Kreditorenzahlung")]
                .iter()
                .flat_map(|(a, b)| [row!["100", "D", a, b], row!["100", "E", a, format!("{b} (E)")]]),
        );
        let mut seen = BTreeMap::new();
        db.table(
            "KNA1",
            "MANDT KUNNR LAND1 NAME1 NAME2 ORT01 PSTLZ STRAS TELF1 STCEG KTOKD ERDAT ERNAM",
            customers.iter().enumerate().map(|(i, &c)| {
                seen.insert(kunnr(i), c);
                let c = &t.companies[c];
                row![
                    "100",
                    kunnr(i),
                    c.country,
                    written(c, d),
                    "",
                    if d.percent(50) { c.city.to_uppercase() } else { c.city.into() },
                    c.zip,
                    format!("Industriestr. {}", 1 + d.next(200)),
                    format!("+49 621 {:06}", d.next(999_999)),
                    if d.percent(45) { c.vat.clone() } else { String::new() },
                    "0001",
                    date(d),
                    "MIGRATION"
                ]
            }),
        );
        t.records.insert("sap.KNA1", std::mem::take(&mut seen));
        db.table(
            "KNB1",
            "MANDT KUNNR BUKRS AKONT ZTERM ERDAT",
            (0..1200).flat_map(|i| {
                let n = 1 + d.next(3);
                (0..n).map(|k| row!["100", kunnr(i), code((i + k * 7) % 25), accounts[d.next(12)], "ZB30", date(d)]).collect::<Vec<_>>()
            }),
        );
        db.table(
            "LFA1",
            "MANDT LIFNR LAND1 NAME1 ORT01 PSTLZ STRAS STCEG KTOKK ERDAT",
            vendors.iter().enumerate().map(|(i, &c)| {
                seen.insert(lifnr(i), c);
                let c = &t.companies[c];
                row!["100", lifnr(i), c.country, written(c, d), c.city, c.zip, format!("Hafenweg {}", 1 + d.next(90)), if d.percent(45) { c.vat.clone() } else { String::new() }, "KRED", date(d)]
            }),
        );
        t.records.insert("sap.LFA1", std::mem::take(&mut seen));
        db.table(
            "MARA",
            "MANDT MATNR MTART MATKL MEINS BRGEW:REAL ERSDA",
            (0..2000).map(|i| row!["100", matnr(i), ["ROH", "FERT", "HALB", "VERP"][d.next(4)], format!("{:03}", 1 + d.next(40)), ["KG", "L", "ST"][d.next(3)], d.next(1000), date(d)]),
        );
        db.table(
            "MAKT",
            "MANDT MATNR SPRAS MAKTX",
            (0..2000).flat_map(|i| [row!["100", matnr(i), "D", format!("Rohstoff {i} techn. rein")], row!["100", matnr(i), "E", format!("Raw material {i} techn. pure")]]),
        );
        db.table(
            "MARC",
            "MANDT MATNR WERKS EKGRP DISPO",
            (0..2000).flat_map(|i| [0, 1].map(|k| row!["100", matnr(i), plants[(i + k * 3) % 10], format!("{:03}", 1 + i % 17), format!("{:03}", 100 + i % 9)])),
        );
        db.table("SKA1", "MANDT KTOPL SAKNR XBILK GVTYP", accounts.iter().enumerate().map(|(i, a)| row!["100", "NLKP", a, if i < 150 { "X" } else { "" }, ""]));
        db.table(
            "SKAT",
            "MANDT SPRAS KTOPL SAKNR TXT20 TXT50",
            accounts.iter().enumerate().flat_map(|(i, a)| {
                [row!["100", "D", "NLKP", a, format!("Konto {i}"), format!("Sachkonto Nummer {i}")], row!["100", "E", "NLKP", a, format!("Account {i}"), format!("G/L account number {i}")]]
            }),
        );
        db.table(
            "CSKS",
            "MANDT KOKRS KOSTL DATBI DATAB BUKRS VERAK",
            centres.iter().enumerate().map(|(i, c)| row!["100", "NL00", c, "99991231", "20100101", code(i % 25), format!("Verantwortlich {i}")]),
        );
        db.table("CSKT", "MANDT SPRAS KOKRS KOSTL DATBI KTEXT", centres.iter().enumerate().map(|(i, c)| row!["100", "D", "NL00", c, "99991231", format!("Kostenstelle {i}")]));
        // Numbers of documents start again in each company code and year.
        let docs: Vec<(String, String, String)> = (0..9000).map(|i| (code(i % 25), format!("{:010}", 1_800_000_000usize + i / 75), format!("{}", 2023 + (i / 25) % 3))).collect();
        db.table(
            "BKPF",
            "MANDT BUKRS BELNR GJAHR BLART BUDAT WAERS USNAM",
            docs.iter().map(|(b, n, y)| row!["100", b, n, y, ["SA", "DR", "KR", "DZ", "KZ"][d.next(5)], format!("{y}{:02}{:02}", 1 + d.next(12), 1 + d.next(28)), "EUR", "BATCH"]),
        );
        db.table(
            "BSEG",
            "MANDT BUKRS BELNR GJAHR BUZEI KOART SHKZG HKONT KUNNR LIFNR KOSTL DMBTR:REAL",
            docs.iter()
                .flat_map(|(b, n, y)| {
                    let amount = 10 + d.next(90_000);
                    let (k, partner) = (d.next(3), d.next(800));
                    [
                        row![
                            "100",
                            b,
                            n,
                            y,
                            "001",
                            ["D", "K", "S"][k],
                            "S",
                            accounts[d.next(300)],
                            if k == 0 { kunnr(partner) } else { String::new() },
                            if k == 1 { lifnr(partner) } else { String::new() },
                            "",
                            amount
                        ],
                        row!["100", b, n, y, "002", "S", "H", accounts[d.next(300)], "", "", centres[d.next(120)], amount],
                    ]
                })
                .collect::<Vec<_>>(),
        );
        db.table(
            "VBAK",
            "MANDT VBELN ERDAT AUART VKORG KUNNR NETWR:REAL WAERK",
            (0..5000).map(|i| row!["100", format!("{:010}", 4_500_001 + i * 7), date(d), "TA", code(d.next(25)), kunnr(d.next(1200)), 100 + d.next(80_000), "EUR"]),
        );
        db.table(
            "VBAP",
            "MANDT VBELN POSNR MATNR WERKS KWMENG:REAL NETWR:REAL",
            (0..5000)
                .flat_map(|i| [10, 20].map(|p| row!["100", format!("{:010}", 4_500_001 + i * 7), format!("{p:06}"), matnr(d.next(2000)), plants[d.next(10)], 1 + d.next(500), 50 + d.next(40_000)])),
        );
        db.table("EKKO", "MANDT EBELN BUKRS BSART LIFNR BEDAT", (0..4000).map(|i| row!["100", format!("{:010}", 4_700_000_001usize + i * 3), code(d.next(25)), "NB", lifnr(d.next(800)), date(d)]));
        db.table(
            "EKPO",
            "MANDT EBELN EBELP MATNR WERKS MENGE:REAL NETPR:REAL",
            (0..4000).flat_map(|i| {
                [10, 20].map(|p| row!["100", format!("{:010}", 4_700_000_001usize + i * 3), format!("{p:05}"), matnr(d.next(2000)), plants[d.next(10)], 1 + d.next(500), 5 + d.next(900)])
            }),
        );
        db.table(
            "PA0002",
            "MANDT PERNR BEGDA ENDDA NACHN VORNA GBDAT",
            (0..500).map(|i| row!["100", format!("{:08}", 20_001 + i), "20100101", "99991231", format!("Muster{i}"), "Kim", format!("19{:02}0{}15", 60 + d.next(40), 1 + d.next(9))]),
        );
        // Somebody's own table, with nothing in its names.
        db.table("ZZ_MAP_07", "F1 F2 F3", (0..120).map(|i| row![centres[i], plants[i % 10], if i % 2 == 0 { "FIX" } else { "VAR" }]));
        for (a, b) in [
            ("KNB1.KUNNR", "KNA1.KUNNR"),
            ("KNB1.BUKRS", "T001.BUKRS"),
            ("MAKT.MATNR", "MARA.MATNR"),
            ("MARC.MATNR", "MARA.MATNR"),
            ("MARC.WERKS", "T001W.WERKS"),
            ("SKAT.SAKNR", "SKA1.SAKNR"),
            ("KNB1.AKONT", "SKA1.SAKNR"),
            ("CSKT.KOSTL", "CSKS.KOSTL"),
            ("CSKS.BUKRS", "T001.BUKRS"),
            ("BKPF.BUKRS", "T001.BUKRS"),
            ("BSEG.BUKRS", "T001.BUKRS"),
            ("BSEG.BUKRS+BELNR+GJAHR", "BKPF.BUKRS+BELNR+GJAHR"),
            ("BSEG.HKONT", "SKA1.SAKNR"),
            ("BSEG.KUNNR", "KNA1.KUNNR"),
            ("BSEG.LIFNR", "LFA1.LIFNR"),
            ("BSEG.KOSTL", "CSKS.KOSTL"),
            ("VBAK.KUNNR", "KNA1.KUNNR"),
            ("VBAK.VKORG", "T001.BUKRS"),
            ("T001W.VKORG", "T001.BUKRS"),
            ("VBAP.VBELN", "VBAK.VBELN"),
            ("VBAP.MATNR", "MARA.MATNR"),
            ("VBAP.WERKS", "T001W.WERKS"),
            ("EKKO.BUKRS", "T001.BUKRS"),
            ("EKKO.LIFNR", "LFA1.LIFNR"),
            ("EKPO.EBELN", "EKKO.EBELN"),
            ("EKPO.MATNR", "MARA.MATNR"),
            ("EKPO.WERKS", "T001W.WERKS"),
            ("ZZ_MAP_07.F1", "CSKS.KOSTL"),
            ("ZZ_MAP_07.F2", "T001W.WERKS"),
        ] {
            t.joins.insert((format!("sap.{a}"), format!("sap.{b}")));
        }
    }

    // Plant
    {
        let db = Db::new(dir, "plant");
        let tags: Vec<String> = (0..600).map(|i| format!("{}-{}{:03}", ["LU01", "MA02", "KL03"][i % 3], ["TIC", "FIC", "PIC", "LIC", "TI", "AI"][i % 6], 100 + i)).collect();
        db.table(
            "ANL",
            "ANL_KZ ANL_BEZ WRK KST INBETR_DAT",
            (0..90).map(|i| row![format!("{}-A{:03}", plants[i % 10], i), format!("Kolonne {i}"), plants[i % 10], centres[i % 120].trim_start_matches('0'), format!("{}-01-01", 1980 + i % 40)]),
        );
        db.table(
            "TAG_MST",
            "TAG_ID TAG_BEZ EINH ANL_KZ GW_MIN:REAL GW_MAX:REAL",
            tags.iter().enumerate().map(|(i, g)| {
                row![
                    g,
                    ["Temp. Kopf", "Durchfl. Zulauf", "Druck Sumpf", "Füllst. Vorlage", "Temp. Sumpf", "Analyse O2"][i % 6],
                    ["degC", "m3/h", "barg", "%", "degC", "ppm"][i % 6],
                    format!("{}-A{:03}", plants[(i % 90) % 10], i % 90),
                    0,
                    100 + d.next(300)
                ]
            }),
        );
        db.table(
            "MESSW",
            "TAG_ID TS WERT:REAL QUAL",
            (0..40_000).map(|i| row![tags[i % 600], format!("2025-{:02}-{:02}T{:02}:00:00", 1 + i % 12, 1 + (i / 12) % 28, i % 24), d.next(4000), if d.percent(98) { "G" } else { "B" }]),
        );
        db.table(
            "WO_HDR",
            "WO_NO:INTEGER ANL_KZ WO_TYP ERST_DAT KST PRIO:INTEGER",
            (0..3000).map(|i| {
                let a = d.next(90);
                row![70_000 + i, format!("{}-A{a:03}", plants[a % 10]), ["PM", "CM", "INSP"][d.next(3)], "2025-03-01", centres[d.next(120)].trim_start_matches('0'), 1 + d.next(4)]
            }),
        );
        for (a, b) in [
            ("plant.TAG_MST.ANL_KZ", "plant.ANL.ANL_KZ"),
            ("plant.MESSW.TAG_ID", "plant.TAG_MST.TAG_ID"),
            ("plant.WO_HDR.ANL_KZ", "plant.ANL.ANL_KZ"),
            ("plant.ANL.WRK", "sap.T001W.WERKS"),
            ("plant.ANL.KST", "sap.CSKS.KOSTL"),
            ("plant.WO_HDR.KST", "sap.CSKS.KOSTL"),
        ] {
            t.joins.insert((a.into(), b.into()));
        }
    }

    // CRM
    {
        let db = Db::new(dir, "crm");
        let mut seen = BTreeMap::new();
        db.table(
            "accounts",
            "id:INTEGER account_name city country zip sap_kd_nr vat_id segment",
            (0..900).map(|i| {
                // Four of ten are known to SAP, and somebody typed the number without its zeros.
                let known = (i % 5 < 2).then(|| d.next(1200));
                let c = known.map_or_else(|| 60 + d.next(1100), |k| customers[k]);
                seen.insert((i + 1).to_string(), c);
                let c = &t.companies[c];
                row![
                    i + 1,
                    written(c, d),
                    if d.percent(80) { c.city } else { "∅" },
                    c.country,
                    if d.percent(60) { c.zip.as_str() } else { "∅" },
                    known.map_or("∅".into(), |k| (100_001 + k).to_string()),
                    if d.percent(30) { c.vat.as_str() } else { "∅" },
                    ["A", "B", "C"][d.next(3)]
                ]
            }),
        );
        t.records.insert("crm.accounts", seen);
        db.table(
            "contacts",
            "id:INTEGER account_id:INTEGER first_name last_name email",
            (0..1800).map(|i| row![i + 1, 1 + d.next(900), "Alex", format!("Beispiel{i}"), format!("alex{i}@example.test")]),
        );
        db.table(
            "opportunities",
            "id:INTEGER account_id:INTEGER stage exp_rev_eur:REAL close_dt",
            (0..2500).map(|i| row![i + 1, 1 + d.next(900), ["open", "won", "lost"][d.next(3)], d.next(500_000), "2025-06-30"]),
        );
        for (a, b) in [("crm.contacts.account_id", "crm.accounts.id"), ("crm.opportunities.account_id", "crm.accounts.id"), ("crm.accounts.sap_kd_nr", "sap.KNA1.KUNNR")] {
            t.joins.insert((a.into(), b.into()));
        }
    }

    // Purchasing
    {
        let db = Db::new(dir, "buying");
        let mut seen = BTreeMap::new();
        db.table(
            "SUPPL",
            "SUPPL_NO SUPPL_NM CTRY CITY UST_ID RISK_CD",
            (0..500).map(|i| {
                let c = 760 + d.next(740);
                let key = format!("S-{:05}", i * 37 % 99_991);
                seen.insert(key.clone(), c);
                let c = &t.companies[c];
                row![key, written(c, d), c.country, c.city, if d.percent(40) { c.vat.as_str() } else { "∅" }, ["L", "M", "H"][d.next(3)]]
            }),
        );
        t.records.insert("buying.SUPPL", seen);
        db.table(
            "CONTR",
            "CONTR_NO SUPPL_NO VAL_FROM VAL_TO AMT_EUR:REAL",
            (0..900).map(|i| row![format!("C{:06}", i * 7919 % 999_983), format!("S-{:05}", d.next(500) * 37 % 99_991), "2024-01-01", "2026-12-31", d.next(900_000)]),
        );
        t.joins.insert(("buying.CONTR.SUPPL_NO".into(), "buying.SUPPL.SUPPL_NO".into()));
    }

    // Holdings
    {
        let db = Db::new(dir, "group");
        let number = |i: usize| format!("G{:04}", 100 + i * 3);
        let mut seen = BTreeMap::new();
        db.table(
            "GES",
            "GES_NR GES_NAME SITZ LAND BUKRS",
            (0..group).map(|i| {
                seen.insert(number(i), i);
                let c = &t.companies[i];
                row![number(i), format!("{} {}", c.name, c.form), c.city, c.country, if i < 25 { code(i) } else { "∅".into() }]
            }),
        );
        t.records.insert("group.GES", seen);
        db.table(
            "BETEILIGUNG",
            "GES_MUTTER GES_TOCHTER ANTEIL_PRZ:REAL GUELTIG_AB KONS_ART",
            t.holdings.iter().map(|(p, c, s)| row![number(*p), number(*c), s, "2020-01-01", if *s > 50.0 { "VK" } else { "EQ" }]),
        );
        for (a, b) in [("group.BETEILIGUNG.GES_MUTTER", "group.GES.GES_NR"), ("group.BETEILIGUNG.GES_TOCHTER", "group.GES.GES_NR"), ("group.GES.BUKRS", "sap.T001.BUKRS")] {
            t.joins.insert((a.into(), b.into()));
        }
    }
    t
}
