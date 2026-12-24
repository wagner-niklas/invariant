//! A third made-up company, a carrier. It was written after everything it tests, and nothing was
//! adjusted to it before the first run: what is found here is what to expect of a stranger.

use super::{Db, Dice, Truth, companies, written};
use std::collections::BTreeMap;
use std::path::Path;

pub const SYSTEMS: [(&str, &str); 4] = [("depot", "Depot terminal"), ("rides", "Transport planning"), ("portal", "Customer portal"), ("legal", "Legal entities")];

macro_rules! row {
    ($($x:expr),* $(,)?) => { vec![$($x.to_string()),*] };
}

pub fn build(dir: &Path) -> Truth {
    let mut dice = Dice(977);
    let mut t = Truth { companies: companies(&mut dice, 500), ..Default::default() };
    let d = &mut dice;
    let dotted = |d: &mut Dice| format!("{:02}.{:02}.20{:02}", 1 + d.next(28), 1 + d.next(12), 20 + d.next(5));
    let shipper = |i: usize| format!("SH{:05}", 3_117 + i * 11);
    let hub = |i: usize| ["HAM", "MUC", "LEJ", "CGN", "STR", "RTM", "LYS", "MIL", "WAW"][i % 9];
    let parcel = |i: usize| format!("{:012}", 340_000_000_000usize + i * 977);
    let truck = |i: usize| format!("TR-{}", 501 + i * 3);
    let senders: Vec<usize> = (0..450).map(|_| 20 + d.next(400)).collect();
    let mut joins = |a: &str, b: &str| {
        t.joins.insert((a.to_string(), b.to_string()));
    };
    for (a, b) in [
        ("depot.A02.K2", "depot.A01.K1"),
        ("depot.A02.V1", "depot.A03.K1"),
        ("depot.A02.V2", "depot.A03.K1"),
        ("depot.A04.K1", "depot.A02.K1"),
        ("depot.A04.V1", "depot.A03.K1"),
        ("rides.STP.VEH", "rides.VEH_MST.VEH_ID"),
        ("rides.TOUR.VEH_ID", "rides.VEH_MST.VEH_ID"),
        ("rides.STP.HB+DAY+SEQ_NO", "rides.TOUR.HUB_CD+TOUR_DT+TOUR_NO"),
        ("rides.TOUR.HUB_CD", "depot.A03.K1"),
        ("rides.STP.HB", "depot.A03.K1"),
        ("portal.shipments.shipper_number", "depot.A01.K1"),
        ("portal.shipments.tracking_number", "depot.A02.K1"),
        ("portal.claims.shipment_id", "portal.shipments.id"),
        ("legal.R2.P", "legal.R1.N"),
        ("legal.R2.Q", "legal.R1.N"),
    ] {
        joins(a, b);
    }
    {
        let db = Db::new(dir, "depot");
        let mut seen = BTreeMap::new();
        db.table(
            "A01",
            "K1 V1 V2 V3 V4 V5 V6",
            senders.iter().enumerate().map(|(i, &c)| {
                seen.insert(shipper(i), c);
                let c = &t.companies[c];
                row![shipper(i), written(c, d), c.zip, c.city, c.country, format!("0621 / {}", 100_000 + d.next(800_000)), if d.percent(60) { format!("versand{i}@kunde.example") } else { "∅".into() }]
            }),
        );
        t.records.insert("depot.A01", seen);
        db.table(
            "A02",
            "K1 K2 V1 V2 V3:REAL V4 V5",
            (0..12_000).map(|i| row![parcel(i), shipper(d.next(450)), hub(d.next(9)), hub(d.next(9)), 1 + d.next(31), dotted(d), ["KGM", "LBR"][usize::from(d.percent(2))]]),
        );
        db.table("A03", "K1 V1 V2", (0..9).map(|i| row![hub(i), format!("Umschlag {}", i + 1), ["DE", "DE", "DE", "DE", "DE", "NL", "FR", "IT", "PL"][i]]));
        db.table(
            "A04",
            "K1 V1 V2 V3",
            (0..12_000).flat_map(|i| [0, 1].map(|k| (i, k))).map(|(i, k)| row![parcel(i), hub(d.next(9)), format!("2024-0{}-1{} 0{}:30:00", 1 + d.next(9), d.next(9), d.next(9)), ["IN", "OUT"][k]]),
        );
    }
    {
        let db = Db::new(dir, "rides");
        db.table("VEH_MST", "VEH_ID LIC_PLT CAP_KG:INTEGER", (0..160).map(|i| row![truck(i), format!("MA-X {}", 100 + i), 7_500 + 500 * d.next(20)]));
        let tours: Vec<(usize, String, usize)> = (0..4000).map(|i| (i % 9, format!("2024-{:02}-{:02}", 1 + (i / 9) % 12, 1 + (i / 108) % 28), 1 + i / 3024)).collect();
        db.table("TOUR", "CRT_BY HUB_CD TOUR_DT TOUR_NO:INTEGER VEH_ID KM:INTEGER", tours.iter().map(|(h, day, n)| row!["sys", hub(*h), day, n, truck(d.next(160)), 40 + d.next(700)]));
        db.table(
            "STP",
            "ROW_ID:INTEGER VEH SEQ_NO:INTEGER DAY HB ARR_TM",
            tours.iter().enumerate().flat_map(|(i, (h, day, n))| [1, 2, 3].map(|k| row![i * 3 + k, truck(d.next(160)), n, day, hub(*h), format!("{day} 0{}:10:00", 5 + k)])).collect::<Vec<_>>(),
        );
    }
    {
        let db = Db::new(dir, "portal");
        db.table(
            "shipments",
            "id:INTEGER shipper_number tracking_number destination_country currency declared_value:REAL",
            (0..5000).map(|i| row![i + 1, shipper(d.next(450)), parcel(d.next(12_000)), ["DE", "NL", "FR", "IT", "PL", "AT"][d.next(6)], ["EUR", "PLN"][d.next(2)], d.next(900)]),
        );
        db.table("claims", "id:INTEGER shipment_id:INTEGER reason contact", (0..700).map(|i| row![i + 1, 1 + d.next(5000), ["lost", "damaged", "late"][d.next(3)], format!("person{i}@mail.example")]));
    }
    {
        let db = Db::new(dir, "legal");
        let number = |i: usize| format!("E-{:03}", 40 + i * 7);
        let mut seen = BTreeMap::new();
        db.table(
            "R1",
            "N T S L",
            (0..30).map(|i| {
                seen.insert(number(i), i);
                let c = &t.companies[i];
                row![number(i), format!("{} {}", c.name, c.form), c.city, c.country]
            }),
        );
        t.records.insert("legal.R1", seen);
        for child in 1..30 {
            t.holdings.push((if child < 5 { 0 } else { 1 + d.next(4) }, child, [100.0, 75.0, 60.0][d.next(3)]));
        }
        db.table("R2", "P Q Z:REAL", t.holdings.iter().map(|(p, c, s)| row![number(*p), number(*c), s]));
    }
    for (c, m) in [
        ("depot.A01.K1", "shipper number"),
        ("depot.A01.V1", "company name"),
        ("depot.A01.V3", "city"),
        ("depot.A01.V4", "country"),
        ("depot.A01.V5", "phone"),
        ("depot.A01.V6", "email"),
        ("depot.A02.K1", "tracking number"),
        ("depot.A02.K2", "shipper number"),
        ("depot.A02.V1", "hub"),
        ("depot.A02.V2", "hub"),
        ("depot.A02.V4", "date"),
        ("depot.A02.V5", "unit"),
        ("depot.A03.K1", "hub"),
        ("depot.A03.V2", "country"),
        ("depot.A04.K1", "tracking number"),
        ("depot.A04.V1", "hub"),
        ("depot.A04.V2", "time"),
        ("rides.STP.HB", "hub"),
        ("rides.STP.VEH", "vehicle"),
        ("rides.VEH_MST.VEH_ID", "vehicle"),
        ("legal.R1.T", "company name"),
        ("legal.R1.S", "city"),
        ("legal.R1.L", "country"),
    ] {
        t.meanings.insert(c.into(), m);
    }
    t
}
