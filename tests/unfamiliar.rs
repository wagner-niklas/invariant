//! Discovery on data from fields that no rule names. The right answers were written down before the
//! first run. Two rules were changed after the first five (`SEEN`), so these say how it does on data
//! that was looked at; the others say how it does on data that was not. Where a rule is changed
//! because of one of the others, move it to the first and add a new one.

use crate::knowledge::build;
use crate::review::at_rest;
use invariant_engine::app::App;
use invariant_query::uploads::UploadRequest;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Numbers that look mixed and are always the same.
fn mix(i: usize, of: usize) -> usize {
    (i.wrapping_mul(7919).wrapping_add(i / 7 * 31).wrapping_add(13)) % of
}

/// `system`, `table`, the head and the rows.
type Table = (&'static str, &'static str, &'static str, Vec<String>);

struct Field {
    name: &'static str,
    tables: Vec<Table>,
    /// Kinds of things with a column that identifies each, and the columns that say more.
    types: &'static [(&'static [&'static str], &'static [&'static str])],
    /// Lists of people. They are found, and counted neither as right nor as wrong.
    people: &'static [&'static str],
}

const SEEN: [&str; 5] = ["library", "wind farm", "museum", "school", "laboratory"];

fn fields() -> Vec<Field> {
    let rows = |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>();
    const WORD: [&str; 12] = ["River", "Stone", "Winter", "Garden", "Silent", "Copper", "Island", "Northern", "Paper", "Burning", "Hidden", "Glass"];
    const NOUN: [&str; 9] = ["House", "Road", "Letters", "Harbour", "Mountain", "Orchard", "Voyage", "Machine", "Archive"];
    let title = |i: usize| format!("{} {}", WORD[i % 12], NOUN[(i / 12) % 9]);
    let isbn = |i: usize| {
        let n = format!("978{:09}", 316_140_000 + i * 7_321);
        let s: u32 = n.bytes().enumerate().map(|(k, b)| u32::from(b - b'0') * if k % 2 == 0 { 1 } else { 3 }).sum();
        format!("{n}{}", (10 - s % 10) % 10)
    };
    let reader = |i: usize| format!("R{:05}", 20_417 + i * 37);
    let turbine = |i: usize| format!("WTG-{:03}", 101 + i * 3);
    let work = |i: usize| format!("OB{:04}", 1203 + i * 11);
    let imo = |i: usize| {
        let n = 912_340 + i * 137;
        let s: usize = format!("{n}").bytes().enumerate().map(|(k, b)| usize::from(b - b'0') * (7 - k)).sum();
        format!("{n}{}", s % 10)
    };
    let course = |i: usize| format!("{}{}", ["MAT", "PHY", "HIS", "BIO"][i % 4], 101 + i * 7);
    vec![
        Field {
            name: "library",
            tables: vec![
                ("catalogue", "books", "isbn,title,pages,year", rows(90, &|i| format!("{},{},{},{}", isbn(i), title(i), 80 + mix(i, 700), 1950 + mix(i, 70)))),
                ("catalogue", "copies", "copy_id,isbn,shelf", rows(200, &|i| format!("C{:06},{},{}{}", 500_211 + i * 13, isbn(mix(i, 90)), ["A", "B", "C"][i % 3], i % 9))),
                (
                    "desk",
                    "loans",
                    "loan_id,copy_id,reader_no,loaned_on",
                    rows(400, &|i| format!("{},C{:06},{},2025-{:02}-{:02}", 90_001 + i, 500_211 + mix(i, 200) * 13, reader(mix(i, 60)), 1 + i % 12, 1 + i % 28)),
                ),
                ("desk", "fines", "fine_id,reader_no,amount", rows(80, &|i| format!("F{:05},{},{}.50", 311 + i * 3, reader(mix(i * 3, 60)), 1 + mix(i, 9)))),
            ],
            types: &[(&["catalogue.books.isbn"], &["catalogue.books.pages", "catalogue.books.year"]), (&["desk.loans.reader_no", "desk.fines.reader_no"], &[])],
            people: &[],
        },
        Field {
            name: "wind farm",
            tables: vec![
                (
                    "scada",
                    "readings",
                    "read_at,turbine_id,wind_speed,power_kw",
                    rows(600, &|i| format!("2025-03-{:02}T{:02}:00:00,{},{}.{},{}", 1 + i / 24, i % 24, turbine(mix(i, 40)), 3 + mix(i, 14), i % 10, mix(i, 3000))),
                ),
                (
                    "service",
                    "jobs",
                    "job_no,turbine,technician_id,done_on,cost",
                    rows(150, &|i| format!("J{:05},{},T{:03},2025-04-{:02},{}", 7004 + i * 3, turbine(mix(i * 5, 40)), 210 + mix(i, 15) * 7, 1 + i % 28, 100 + mix(i, 900))),
                ),
                (
                    "hr",
                    "technicians",
                    "technician_id,first_name,last_name,base",
                    rows(15, &|i| {
                        format!(
                            "T{:03},{},{},{}",
                            210 + i * 7,
                            ["Ana", "Ben", "Cem", "Dora", "Emil"][i % 5],
                            ["Albers", "Brandt", "Costa", "Dahl", "Engel", "Fuchs", "Grau", "Hahn", "Iversen", "Jung", "Kern", "Lorenz", "Mohr", "Nagel", "Otte"][i],
                            ["North", "South"][i % 2]
                        )
                    }),
                ),
            ],
            types: &[(&["scada.readings.turbine_id", "service.jobs.turbine"], &[])],
            people: &["hr.technicians.technician_id"],
        },
        Field {
            name: "museum",
            tables: vec![
                (
                    "museo",
                    "obras",
                    "codigo_obra,titulo,anio,tecnica,altura_cm",
                    rows(70, &|i| {
                        format!(
                            "{},{},{},{},{}",
                            work(i),
                            ["La casa", "El rio", "Noche en", "Retrato de", "Mercado de", "Puerto de", "Jardin de"][i % 7].to_string()
                                + " "
                                + ["Lima", "invierno", "piedra", "Elena", "plata", "verano", "sal", "humo", "Teresa", "cobre"][i / 7],
                            1820 + mix(i, 150),
                            ["oleo", "acuarela", "grabado"][i % 3],
                            20 + mix(i, 180)
                        )
                    }),
                ),
                (
                    "prestamos",
                    "envios",
                    "id_envio,codigo_obra,destino,fecha",
                    rows(110, &|i| format!("E{:05},{},{},2025-05-{:02}", 818 + i * 7, work(mix(i, 70)), ["Museo del Norte", "Galeria Azul", "Casa Mayor"][i % 3], 1 + i % 28)),
                ),
            ],
            types: &[(&["museo.obras.codigo_obra"], &["museo.obras.anio", "museo.obras.tecnica", "museo.obras.altura_cm"])],
            people: &[],
        },
        Field {
            // Terms, grades and states are in both tables too, and are no things.
            name: "school",
            tables: vec![
                (
                    "grades",
                    "results",
                    "course_code,term,attempt,grade",
                    rows(500, &|i| format!("{},{}-{},{},{}", course(mix(i, 32)), 2018 + i % 7, ["S1", "S2"][i % 2], 1 + i % 2, ["A", "B", "C", "D", "E"][mix(i, 5)])),
                ),
                (
                    "rooms",
                    "timetable",
                    "slot_no,course_code,term,room,state",
                    rows(260, &|i| format!("S{:05},{},{}-{},H{},{}", 4411 + i * 3, course(mix(i * 3, 32)), 2018 + i % 7, ["S1", "S2"][i % 2], 1 + i % 8, ["planned", "held", "moved"][i % 3])),
                ),
            ],
            types: &[(&["grades.results.course_code", "rooms.timetable.course_code"], &[])],
            people: &[],
        },
        Field {
            // Two systems that count from one: the same small numbers are no evidence.
            name: "laboratory",
            tables: vec![
                (
                    "bench",
                    "measurements",
                    "measurement_no,device_id,analyte,result,unit",
                    rows(300, &|i| format!("{},{},{},{}.{},mg/l", 60_001 + i, 1 + mix(i, 20), ["glucose", "sodium", "iron", "urea"][i % 4], 1 + mix(i, 90), i % 10)),
                ),
                ("bench", "calibrations", "calibration_no,device_id,passed", rows(90, &|i| format!("K{:04},{},{}", 377 + i * 7, 1 + mix(i * 3, 20), ["yes", "no"][usize::from(i % 9 == 0)]))),
                ("office", "printers", "device_id,floor,pages", rows(20, &|i| format!("{},{},{}", 1 + i, 1 + i % 4, 1000 + mix(i, 9000)))),
            ],
            types: &[(&["bench.measurements.device_id", "bench.calibrations.device_id"], &[])],
            people: &[],
        },
        Field {
            name: "port",
            tables: vec![
                (
                    "harbour",
                    "calls",
                    "call_no,vessel_imo,berth,arrived_on",
                    rows(240, &|i| format!("{},{},{},2025-{:02}-{:02}", 30_551 + i * 3, imo(mix(i, 45)), ["N1", "N2", "S1", "S2"][i % 4], 1 + i % 12, 1 + i % 28)),
                ),
                (
                    "customs",
                    "declarations",
                    "declaration_no,imo_number,goods_code,tonnes",
                    rows(300, &|i| format!("D{:06},{},{},{}", 118 + i * 17, imo(mix(i * 3, 45)), 7201 + mix(i, 30) * 13, 5 + mix(i, 800))),
                ),
                (
                    "customs",
                    "tariff",
                    "goods_code,goods,duty",
                    rows(30, &|i| {
                        format!("{},{} {},{}.5", 7201 + i * 13, ["Steel", "Cotton", "Timber", "Coffee", "Rubber"][i % 5], ["coils", "bales", "sheets", "sacks", "blocks", "pallets"][i / 5], i % 9)
                    }),
                ),
            ],
            types: &[(&["harbour.calls.vessel_imo", "customs.declarations.imo_number"], &[]), (&["customs.tariff.goods_code"], &["customs.tariff.duty"])],
            people: &[],
        },
        Field {
            name: "german shop",
            tables: vec![
                (
                    "kasse",
                    "bons",
                    "bon_nr,filiale_nr,artikel_nr,menge,betrag",
                    rows(500, &|i| format!("{},F{:03},{},{},{}.99", 880_101 + i, 104 + mix(i, 18) * 5, 40_020 + mix(i, 80) * 9, 1 + i % 5, 1 + mix(i, 60))),
                ),
                ("lager", "bestand", "filiale_nr,artikel_nr,menge", rows(300, &|i| format!("F{:03},{},{}", 104 + (i % 18) * 5, 40_020 + (i * 7 % 80) * 9, mix(i, 90)))),
                (
                    "stamm",
                    "artikel",
                    "artikel_nr,bezeichnung,preis,warengruppe",
                    rows(80, &|i| {
                        format!(
                            "{},{} {},{}.49,{}",
                            40_020 + i * 9,
                            ["Roter", "Blauer", "Kleiner", "Grosser", "Alter", "Neuer", "Runder", "Flacher"][i % 8],
                            ["Tisch", "Stuhl", "Teller", "Becher", "Korb", "Schrank", "Spiegel", "Teppich", "Topf", "Schirm"][i / 8],
                            3 + mix(i, 90),
                            ["Moebel", "Kueche", "Deko"][i % 3]
                        )
                    }),
                ),
            ],
            types: &[
                (&["stamm.artikel.artikel_nr", "kasse.bons.artikel_nr", "lager.bestand.artikel_nr"], &["stamm.artikel.preis", "stamm.artikel.warengruppe"]),
                (&["kasse.bons.filiale_nr", "lager.bestand.filiale_nr"], &[]),
            ],
            people: &[],
        },
        Field {
            name: "beekeeper",
            tables: vec![
                (
                    "field",
                    "inspections",
                    "inspection_id,hive,queen_seen,frames,weather",
                    rows(130, &|i| format!("{},H-{:02},{},{},{}", 2_001 + i, 3 + mix(i, 16) * 2, ["yes", "no"][i % 2], 4 + mix(i, 7), ["sun", "cloud", "wind"][i % 3])),
                ),
                (
                    "sales",
                    "harvests",
                    "batch_no,hive_code,kg,sort",
                    rows(60, &|i| format!("B{:04},H-{:02},{}.{},{}", 512 + i * 3, 3 + mix(i * 3, 16) * 2, 8 + mix(i, 12), i % 10, ["linden", "heather", "clover"][i % 3])),
                ),
            ],
            types: &[(&["field.inspections.hive", "sales.harvests.hive_code"], &[])],
            people: &[],
        },
    ]
}

async fn open(f: &Field) -> (tempfile::TempDir, Arc<App>) {
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    for id in f.tables.iter().map(|t| t.0).collect::<BTreeSet<_>>() {
        let config = serde_json::from_value(json!({"id": id, "kind": "csv", "title": id, "domain": "general", "selected_tables": []})).unwrap();
        assert!(app.upsert_source(config, None).await.unwrap().connected);
        for (_, table, head, rows) in f.tables.iter().filter(|t| t.0 == id) {
            let r = app
                .upload_csv(id, format!("{head}\n{}\n", rows.join("\n")).into_bytes(), UploadRequest { name: &format!("{table}.csv"), replace: None, sheet: None, accept: false, who: "test" })
                .await
                .unwrap();
            assert!(r.applied);
        }
    }
    (dir, app)
}

/// `system.table.column` of an IRI.
fn short(iri: &str) -> String {
    let p: Vec<&str> = iri.rsplit('/').take(4).collect();
    format!("{}.{}.{}", p[3], p[1], p[0])
}

#[derive(Default)]
struct Found {
    right: usize,
    missed: Vec<String>,
    wrong: Vec<String>,
    said: usize,
    unsaid: Vec<String>,
    too_much: Vec<String>,
}

async fn measured(f: Field) -> Found {
    let (_dir, app) = open(&f).await;
    at_rest(&app).await;
    app.find_relations().await.unwrap();
    build(&app).await;
    let mut out = Found::default();
    // A column is found where the type lists it, or where it points at a column that does.
    let relations: Vec<(String, String)> =
        app.relations().iter().map(|r| (format!("{}.{}.{}", r.from.table.source, r.from.table.table, r.from.column), format!("{}.{}.{}", r.to.table.source, r.to.table.table, r.to.column))).collect();
    let types: Vec<_> = app.entity_types().into_iter().filter(|t| !t.off).map(|t| (t.on().map(|l| short(&format!("{}/{}", l.table, l.roles.key))).collect::<BTreeSet<_>>(), t)).collect();
    for (keys, t) in &types {
        println!("{}: {} {} {:?} {:?}", f.name, t.title, t.entries, keys, t.refused);
        for l in t.on() {
            assert!(!l.because.is_empty(), "every suggestion says why");
        }
    }
    for (ids, more) in f.types {
        let has = |keys: &BTreeSet<String>| ids.iter().all(|i| keys.contains(*i) || relations.iter().any(|(a, b)| a == i && keys.contains(b)));
        let Some((_, t)) = types.iter().find(|(k, _)| has(k)) else {
            out.missed.push(ids.join(", "));
            continue;
        };
        assert!(t.entries > 0, "{}: {} can be reviewed and published", f.name, t.title);
        out.right += 1;
        let said: BTreeSet<String> = app
            .properties(&t.slug)
            .unwrap()
            .iter()
            .filter(|p| p.role == invariant_engine::discovery::properties::PropertyRole::Attribute)
            .flat_map(|p| p.columns.iter().map(|c| short(&c.column)))
            .collect();
        for m in *more {
            if said.contains(*m) { out.said += 1 } else { out.unsaid.push(m.to_string()) }
        }
        out.too_much.extend(said.into_iter().filter(|s| !more.contains(&s.as_str())));
    }
    for (keys, t) in &types {
        if keys.iter().all(|k| f.people.contains(&k.as_str())) {
            continue;
        }
        if !f.types.iter().any(|(ids, _)| keys.iter().all(|k| ids.contains(&k.as_str()))) {
            out.wrong.push(format!("{} {keys:?}", t.title))
        }
    }
    for p in f.people {
        assert!(types.iter().any(|(k, _)| k.contains(*p)), "{}: people are found", f.name);
    }
    out
}

/// The numbers as a table, and those that must not get worse.
pub async fn unfamiliar() -> (String, [usize; 6]) {
    let all = futures::future::join_all(fields().into_iter().map(|f| tokio::spawn(async move { (f.name, measured(f).await) }))).await;
    let mut sum = [0; 6];
    let mut out = String::from("| Field | Looked at when rules were made | Types right / wrong / missed | Properties right / wrong / missed |\n|---|---|---|---|\n");
    for r in all {
        let (name, f) = r.unwrap();
        println!("RESULT {name}: types {} right, missed {:?}, wrong {:?}; properties {} right, missed {:?}, wrong {:?}", f.right, f.missed, f.wrong, f.said, f.unsaid, f.too_much);
        out += &format!(
            "| {name} | {} | {} / {} / {} | {} / {} / {} |\n",
            if SEEN.contains(&name) { "yes" } else { "no" },
            f.right,
            f.wrong.len(),
            f.missed.len(),
            f.said,
            f.too_much.len(),
            f.unsaid.len()
        );
        for (s, n) in sum.iter_mut().zip([f.right, f.missed.len(), f.wrong.len(), f.said, f.unsaid.len(), f.too_much.len()]) {
            *s += n
        }
    }
    println!("TOTAL {sum:?}\n{out}");
    (out, sum)
}

#[tokio::test(flavor = "multi_thread")]
async fn unfamiliar_data() {
    let (out, [right, missed, wrong, said, unsaid, too_much]) = unfamiliar().await;
    // A wrong suggestion costs trust, a missing one costs a minute.
    assert_eq!((wrong, too_much), (0, 0), "{out}");
    assert!(right >= 10 && missed <= 1 && said >= 8 && unsaid == 0, "{out}");
}
