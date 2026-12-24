//! A second made-up company, and nothing in it is SAP: an old system whose tables are called `T010`
//! and whose columns are called `F001`, an accounting package with its own short forms and keys of
//! several columns that every table calls differently, a laboratory, a web shop with clear names,
//! and a list of holdings that says nothing about itself.
//!
//! It was written before the code that has to cope with it.

use super::{Db, Dice, Truth, companies, written};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::path::Path;

pub const SYSTEMS: [(&str, &str); 5] = [("old", "Order system 1994"), ("books", "Accounting"), ("lab", "Laboratory"), ("shop", "Web shop"), ("own", "Holdings")];

macro_rules! row {
    ($($x:expr),* $(,)?) => { vec![$($x.to_string()),*] };
}

pub fn build(dir: &Path) -> Truth {
    let mut dice = Dice(41);
    let mut t = Truth { companies: companies(&mut dice, 700), ..Default::default() };
    let d = &mut dice;
    let day = |d: &mut Dice| format!("20{:02}{:02}{:02}", 19 + d.next(6), 1 + d.next(12), 1 + d.next(28));
    let iso = |d: &mut Dice| format!("20{:02}-{:02}-{:02}", 19 + d.next(6), 1 + d.next(12), 1 + d.next(28));

    let buyers: Vec<usize> = (0..600).map(|_| 40 + d.next(500)).collect();
    let buyer = |i: usize| format!("{}", 210_004 + i * 9);
    let article = |i: usize| format!("{}-{:04}", ["VT", "PX", "GR"][i % 3], 1000 + i * 7);
    let depot = |i: usize| format!("D{:02}", 11 + i * 3);
    let firm = |i: usize| format!("{:03}", 110 + i * 5);
    let account = |i: usize| format!("{}", 40_010 + i * 130);
    let unit = |i: usize| ["KGM", "LTR", "MTR", "PCE"][i % 4];

    // Nothing in the names
    {
        let db = Db::new(dir, "old");
        let mut seen = BTreeMap::new();
        db.table(
            "T010",
            "F001 F002 F003 F004 F005 F006 F007 F008 F009",
            buyers.iter().enumerate().map(|(i, &c)| {
                seen.insert(buyer(i), c);
                let c = &t.companies[c];
                row![buyer(i), written(c, d), c.city.to_uppercase(), c.country, c.zip, c.vat, format!("einkauf{i}@firma{}.example", i % 90), day(d), if d.percent(90) { "J" } else { "N" }]
            }),
        );
        t.records.insert("old.T010", seen);
        db.table("T020", "F001 F002 F003 F004", (0..900).map(|i| row![article(i), format!("Teil {i} verzinkt"), unit(i), day(d)]));
        db.table("T021", "F001 F002", (0..14).map(|i| row![depot(i), format!("Halle {}", i + 1)]));
        db.table("T022", "F001 F002 F003:INTEGER", (0..14).flat_map(|k| (0..300).map(move |i| (k, i * 3 + k % 3))).map(|(k, i)| row![depot(k), article(i % 900), d.next(5000)]));
        db.table(
            "T100",
            "F001 F002 F003 F004 F005",
            (0..5000).map(|i| row![format!("A{:07}", 1_300_000 + i * 3), buyer(d.next(600)), day(d), ["EUR", "USD", "GBP", "CHF", "PLN"][d.next(5)], depot(d.next(14))]),
        );
        db.table(
            "T101",
            "F001 F002 F003 F004:INTEGER F005:REAL",
            (0..5000).flat_map(|i| (1..=1 + i % 3).map(move |p| (i, p))).map(|(i, p)| row![format!("A{:07}", 1_300_000 + i * 3), p * 10, article(d.next(900)), 1 + d.next(90), 3 + d.next(700)]),
        );
        // The system describes itself, though not all of itself.
        let words = [
            ("T020", "", "Articles", "Artikel"),
            ("T020", "F001", "Article number", "Artikelnummer"),
            ("T020", "F002", "Article name", "Artikelbezeichnung"),
            ("T020", "F003", "Base unit", "Basiseinheit"),
            ("T020", "F004", "Created on", "Angelegt am"),
            ("T021", "", "Depots", "Lager"),
            ("T021", "F001", "Depot", "Lager"),
            ("T021", "F002", "Depot name", "Lagername"),
            ("T022", "", "Stock by depot", "Bestand je Lager"),
            ("T022", "F003", "Quantity in stock", "Bestand"),
            ("T101", "", "Order lines", "Auftragspositionen"),
            ("T101", "F002", "Line", "Position"),
            ("T101", "F004", "Quantity ordered", "Bestellmenge"),
            ("T101", "F005", "Unit price", "Einzelpreis"),
        ];
        db.table("T900", "F001 F002 F003 F004", words.iter().flat_map(|(a, b, en, de)| [row![a, b, "E", en], row![a, b, "D", de]]));
        for (a, b) in [("T022.F001", "T021.F001"), ("T022.F002", "T020.F001"), ("T100.F002", "T010.F001"), ("T100.F005", "T021.F001"), ("T101.F001", "T100.F001"), ("T101.F003", "T020.F001")] {
            t.joins.insert((format!("old.{a}"), format!("old.{b}")));
        }
        for (c, m) in [
            ("T010.F001", "customer number"),
            ("T010.F002", "company name"),
            ("T010.F003", "city"),
            ("T010.F004", "country"),
            ("T010.F006", "vat"),
            ("T010.F007", "email"),
            ("T010.F008", "date"),
            ("T020.F001", "article number"),
            ("T020.F002", "article name"),
            ("T020.F003", "unit"),
            ("T020.F004", "created"),
            ("T021.F001", "depot"),
            ("T021.F002", "depot name"),
            ("T022.F001", "depot"),
            ("T022.F002", "article number"),
            ("T022.F003", "quantity"),
            ("T100.F002", "customer number"),
            ("T100.F003", "date"),
            ("T100.F004", "currency"),
            ("T100.F005", "depot"),
            ("T101.F002", "line"),
            ("T101.F003", "article number"),
            ("T101.F004", "quantity"),
            ("T101.F005", "price"),
        ] {
            t.meanings.insert(format!("old.{c}"), m);
        }
    }

    // Its own short forms
    {
        let db = Db::new(dir, "books");
        db.table(
            "FIRM",
            "UPD_TS UPD_BY FIRM_NO FIRM_TXT CTRY_CD CURR_CD",
            (0..12).map(|i| {
                let c = &t.companies[i];
                row![iso(d), "job", firm(i), format!("{} {}", c.name, c.form), c.country, "EUR"]
            }),
        );
        t.records.insert("books.FIRM", (0..12).map(|i| (firm(i), i)).collect());
        db.table("LEDG", "UPD_TS UPD_BY ACCT_NO ACCT_TXT ACCT_TYP", (0..240).map(|i| row![iso(d), "job", account(i), format!("Ledger account {i}"), ["A", "L", "P"][i % 3]]));
        // A voucher number starts again for each firm and year, and the key is not at the start.
        let vouchers: Vec<(String, String, String)> = (0..7200).map(|i| (firm(i % 12), format!("{}", 2021 + (i / 12) % 4), format!("{}", 500_001 + i / 48))).collect();
        db.table(
            "VCH_HDR",
            "UPD_TS UPD_BY VCH_TYP FIRM_NO FSC_YR VCH_NO PST_DT CUST_REF",
            vouchers.iter().map(|(f, y, n)| row![iso(d), "job", ["IN", "PY", "CR"][d.next(3)], f, y, n, day(d), buyer(d.next(600))]),
        );
        db.table(
            "VCH_LIN",
            "LIN_ID:INTEGER COMPANY VOUCHER YEAR LEDGER_ACCOUNT AMT:REAL DRCR",
            vouchers.iter().enumerate().flat_map(|(i, (f, y, n))| [(1, "D"), (2, "C")].map(|(k, s)| row![i * 2 + k, f, n, y, account(d.next(240)), 5 + d.next(9000), s])).collect::<Vec<_>>(),
        );
        for (a, b) in
            [("VCH_HDR.FIRM_NO", "FIRM.FIRM_NO"), ("VCH_LIN.COMPANY", "FIRM.FIRM_NO"), ("VCH_LIN.LEDGER_ACCOUNT", "LEDG.ACCT_NO"), ("VCH_LIN.COMPANY+YEAR+VOUCHER", "VCH_HDR.FIRM_NO+FSC_YR+VCH_NO")]
        {
            t.joins.insert((format!("books.{a}"), format!("books.{b}")));
        }
        t.joins.insert(("books.VCH_HDR.CUST_REF".into(), "old.T010.F001".into()));
        for (c, m) in [("VCH_HDR.FSC_YR", "year"), ("VCH_HDR.VCH_NO", "voucher"), ("VCH_HDR.PST_DT", "date"), ("LEDG.ACCT_NO", "account"), ("FIRM.CURR_CD", "currency"), ("FIRM.CTRY_CD", "country")] {
            t.meanings.insert(format!("books.{c}"), m);
        }
    }

    // A laboratory
    {
        let db = Db::new(dir, "lab");
        let sample = |i: usize| format!("{:08x}-{:04x}-4{:03x}-a{:03x}-{:012x}", i * 7_919 + 77, i % 65_536, i % 4096, (i * 31) % 4096, i * 104_729 + 5);
        db.table(
            "SMPL",
            "SMPL_UID ART_ID DRWN_AT USR_FLD1 USR_FLD2",
            (0..2500).map(|i| {
                row![
                    sample(i),
                    article(d.next(900)),
                    format!("{}T0{}:15:00", iso(d), d.next(9)),
                    format!("+49 621 {:06}", 100_000 + d.next(899_999)),
                    format!("DE{:02} 5001 0517 {:04} {:04} {:02}", 10 + d.next(89), d.next(9999), d.next(9999), d.next(99))
                ]
            }),
        );
        db.table(
            "MEAS",
            "SMPL_UID CHAR_ID VAL:REAL UOM",
            (0..2500).flat_map(|i| (0..4).map(move |k| (i, k))).map(|(i, k)| row![sample(i), format!("CH{:03}", 5 + k * 6), d.next(900), ["mg/l", "%", "mm", "°C"][k]]),
        );
        db.table("CHARC", "CHAR_ID CHAR_TXT", (0..20).map(|k| row![format!("CH{:03}", 5 + k * 6), format!("Property {k}")]));
        for (a, b) in [("lab.MEAS.SMPL_UID", "lab.SMPL.SMPL_UID"), ("lab.MEAS.CHAR_ID", "lab.CHARC.CHAR_ID"), ("lab.SMPL.ART_ID", "old.T020.F001")] {
            t.joins.insert((a.into(), b.into()));
        }
        for (c, m) in [("SMPL.USR_FLD1", "phone"), ("SMPL.USR_FLD2", "bank account"), ("MEAS.UOM", "unit"), ("SMPL.DRWN_AT", "time")] {
            t.meanings.insert(format!("lab.{c}"), m);
        }
    }

    // Clear names, and keys that count
    {
        let db = Db::new(dir, "shop");
        let mut seen = BTreeMap::new();
        db.table(
            "customers",
            "id:INTEGER company_name city country_code customer_number",
            (0..400).map(|i| {
                let known = (i % 2 == 0).then(|| d.next(600));
                let c = known.map_or_else(|| 40 + d.next(600), |k| buyers[k]);
                seen.insert((i + 1).to_string(), c);
                let c = &t.companies[c];
                row![i + 1, written(c, d), c.city, c.country, known.map_or("∅".into(), buyer)]
            }),
        );
        t.records.insert("shop.customers", seen);
        db.table("orders", "id:INTEGER customer_id:INTEGER ordered_at total:REAL", (0..3000).map(|i| row![i + 1, 1 + d.next(400), iso(d), d.next(9000)]));
        db.table("order_items", "id:INTEGER order_id:INTEGER article_number quantity:INTEGER", (0..6000).map(|i| row![i + 1, 1 + d.next(3000), article(d.next(900)), 1 + d.next(9)]));
        for (a, b) in [
            ("shop.orders.customer_id", "shop.customers.id"),
            ("shop.order_items.order_id", "shop.orders.id"),
            ("shop.order_items.article_number", "old.T020.F001"),
            ("shop.customers.customer_number", "old.T010.F001"),
        ] {
            t.joins.insert((a.into(), b.into()));
        }
    }

    // Who owns whom
    {
        let db = Db::new(dir, "own");
        let number = |i: usize| format!("U{:03}", 7 + i * 4);
        let mut seen = BTreeMap::new();
        db.table(
            "X1",
            "A B C D",
            (0..36).map(|i| {
                seen.insert(number(i), i);
                let c = &t.companies[i];
                row![number(i), format!("{} {}", c.name, c.form), c.city, c.country]
            }),
        );
        t.records.insert("own.X1", seen);
        for child in 1..36 {
            let parent = if child < 7 { 0 } else { 1 + d.next(6) };
            t.holdings.push((parent, child, [100.0, 100.0, 80.0, 51.0, 50.0][d.next(5)]));
        }
        db.table("X2", "A B C:REAL", t.holdings.iter().map(|(p, c, s)| row![number(*c), number(*p), s]));
        for (a, b) in [("own.X2.A", "own.X1.A"), ("own.X2.B", "own.X1.A")] {
            t.joins.insert((a.into(), b.into()));
        }
        for (c, m) in [("X1.B", "company name"), ("X1.C", "city"), ("X1.D", "country")] {
            t.meanings.insert(format!("own.{c}"), m);
        }
    }
    t
}

/// Takes the names away from one database: its tables become `T01`, its columns `C01`. Returns
/// what each was called.
pub fn nameless(dir: &Path, system: &str, t: &mut Truth) -> BTreeMap<String, String> {
    let db = Connection::open(dir.join(format!("{system}.db"))).unwrap();
    let list = |sql: &str| -> Vec<String> { db.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect() };
    let mut was = BTreeMap::new();
    let mut now: BTreeMap<String, String> = BTreeMap::new();
    for (i, table) in list("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY rowid").into_iter().enumerate() {
        let new = format!("T{:02}", i + 1);
        for (k, c) in list(&format!("SELECT name FROM pragma_table_info('{table}')")).into_iter().enumerate() {
            db.execute_batch(&format!("ALTER TABLE \"{table}\" RENAME COLUMN \"{c}\" TO \"C{:02}\"", k + 1)).unwrap();
            now.insert(format!("{system}.{table}.{c}"), format!("{system}.{new}.C{:02}", k + 1));
            was.insert(format!("{system}.{new}.C{:02}", k + 1), format!("{table}.{c}"));
        }
        db.execute_batch(&format!("ALTER TABLE \"{table}\" RENAME TO \"{new}\"")).unwrap();
    }
    let renamed = |c: &String| {
        let mut parts = c.split('+');
        let Some(first) = parts.next().and_then(|f| now.get(f)) else { return c.clone() };
        let table = c.rsplit_once('.').unwrap().0;
        std::iter::once(first.clone()).chain(parts.map(|p| now[&format!("{table}.{p}")].rsplit_once('.').unwrap().1.to_string())).collect::<Vec<_>>().join("+")
    };
    t.joins = t.joins.iter().map(|(a, b)| (renamed(a), renamed(b))).collect();
    was
}
