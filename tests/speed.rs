//! How long the engine takes as the data grows, and what it needs. Not a check: it prints numbers.
//!
//! `bun run test speed --ignored --nocapture`

use crate::discovery::connect_in;
use crate::review::{at_rest, publish_all};
use invariant_engine::app::App;
use invariant_query::hybrid::Params;
use rusqlite::Connection;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

/// The MiB that this program holds. What it gave back can still count as resident on a Mac, so
/// there it asks for the footprint.
fn memory() -> usize {
    let me = std::process::id().to_string();
    let out = |program: &str, args: &[&str]| std::process::Command::new(program).args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    let told = out("footprint", &["-p", &me, "-f", "bytes"]);
    let words: Vec<&str> = told.split_whitespace().collect();
    if let Some(at) = words.iter().position(|w| *w == "Footprint:") {
        return words[at + 1].parse::<usize>().unwrap() / 1024 / 1024;
    }
    out("ps", &["-o", "rss=", "-p", &me]).trim().parse::<usize>().unwrap() / 1024
}

/// Two systems with the same parts, each with its own numbers, and what was sold of them.
fn data(dir: &Path, n: usize) {
    let (a, b) = (["Steel", "Brass", "Oak", "Nylon", "Glass", "Copper", "Rubber", "Zinc"], ["Bolt", "Hinge", "Panel", "Valve", "Wheel", "Spring", "Clamp", "Rod", "Plate"]);
    let name = |i: usize| format!("{} {} {}", a[i % 8], b[i / 8 % 9], i / 72);
    for (source, second) in [("shop", false), ("plant", true)] {
        let mut db = Connection::open(dir.join(format!("{source}.db"))).unwrap();
        db.execute_batch(if second { "CREATE TABLE materials (material TEXT PRIMARY KEY, description TEXT, gtin TEXT, weight REAL);" } else { "CREATE TABLE parts (part INTEGER PRIMARY KEY, part_name TEXT, gtin TEXT, price REAL); CREATE TABLE sales (sale INTEGER PRIMARY KEY, part INTEGER REFERENCES parts (part), pieces INTEGER, state TEXT);" }).unwrap();
        let t = db.transaction().unwrap();
        for i in 0..n {
            let gtin = format!("4{:012}", i * 7919 + 1_000_003);
            if second {
                if i % 4 != 0 {
                    t.execute("INSERT INTO materials VALUES (?,?,?,?)", (format!("M-{:07}", i * 3), name(i).to_uppercase(), gtin, i as f64 / 8.0)).unwrap();
                }
            } else {
                t.execute("INSERT INTO parts VALUES (?,?,?,?)", (i as i64 + 1, name(i), gtin, i as f64 / 4.0)).unwrap();
            }
        }
        if !second {
            for i in 0..n * 5 {
                t.execute("INSERT INTO sales VALUES (?,?,?,?)", (i as i64 + 1, (i * 31 % n) as i64 + 1, (i % 9) as i64, ["open", "paid", "sent"][i % 3])).unwrap();
            }
        }
        t.commit().unwrap();
    }
}

async fn build(app: &Arc<App>) {
    app.start_building(false, "human:test").unwrap();
    at_rest(app).await;
}

async fn measured(n: usize) {
    let tmp = tempfile::tempdir().unwrap();
    data(tmp.path(), n);
    let mut line: Vec<(&str, f64, usize)> = vec![];
    let mut t = Instant::now();
    let mut lap = |what: &'static str, line: &mut Vec<(&str, f64, usize)>| {
        line.push((what, t.elapsed().as_secs_f64() * 1000.0, memory()));
        t = Instant::now();
    };
    let app = connect_in(Some(&tmp.path().join("data")), tmp.path(), &[("shop", "Shop"), ("plant", "Plant")]).await;
    lap("connect", &mut line);
    app.find_relations().await.unwrap();
    at_rest(&app).await;
    lap("find relationships", &mut line);
    let ids: Vec<String> = app.waiting_relations(None).into_iter().map(|p| p.id).collect();
    if !ids.is_empty() {
        app.accept_relations(&ids, "human:test").await.unwrap();
    }
    build(&app).await;
    lap("read and match", &mut line);
    publish_all(&app).await;
    lap("publish", &mut line);
    build(&app).await;
    publish_all(&app).await;
    lap("the same again", &mut line);
    build(&app).await;
    lap("and again", &mut line);
    Connection::open(tmp.path().join("shop.db")).unwrap().execute_batch("UPDATE parts SET part_name = 'Steel Bolt Special' WHERE part = 1").unwrap();
    build(&app).await;
    lap("one row changed: match", &mut line);
    publish_all(&app).await;
    lap("one row changed: publish", &mut line);
    let of = app.entity_types().into_iter().map(|t| format!("{} {}", t.title, t.entries)).collect::<Vec<_>>().join(", ");
    eprintln!("\n{n} parts, {of}, {} statements, {} MiB", app.ks.len(), memory());
    for (what, ms, mib) in line {
        eprintln!("  {what:<28}{ms:>9.0} ms {mib:>6} MiB");
    }

    let none = Params::new();
    let queries = [
        ("sum of a table", "SELECT state, SUM(pieces) FROM sales GROUP BY state"),
        ("join of two tables", "SELECT p.part_name, SUM(s.pieces) AS n FROM sales s JOIN parts p ON p.part = s.part GROUP BY p.part_name ORDER BY n DESC LIMIT 10"),
        ("join of two databases", "SELECT COUNT(*), SUM(m.weight) FROM parts p JOIN materials m ON m.gtin = p.gtin"),
        ("one part, by its name", "SELECT SUM(pieces) FROM sales WHERE LABEL(part) = 'Brass Hinge 2'"),
        ("totals by name", "SELECT LABEL(part) AS part, SUM(pieces) AS n FROM sales GROUP BY 1 ORDER BY n DESC LIMIT 10"),
    ];
    for (what, sql) in queries {
        let mut all = vec![];
        for _ in 0..5 {
            let t = Instant::now();
            let r = app.engine.sql(sql, &none, 100, false).await.unwrap();
            all.push((t.elapsed().as_secs_f64() * 1000.0, r.source_calls.iter().map(|c| c.rows).sum::<usize>()));
        }
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        eprintln!("  {what:<28}{:>9.1} ms, {} rows read", all[2].0, all[2].1);
    }
    // The same work by one after the other and by sixteen at once, while somebody publishes.
    let (what, sql) = queries[3];
    let t = Instant::now();
    for _ in 0..64 {
        app.engine.sql(sql, &none, 100, false).await.unwrap();
    }
    let alone = 64.0 / t.elapsed().as_secs_f64();
    let t = Instant::now();
    let users: Vec<_> = (0..16)
        .map(|_| {
            let app = app.clone();
            tokio::spawn(async move {
                let mut worst = 0f64;
                for _ in 0..16 {
                    let t = Instant::now();
                    app.engine.sql(sql, &Params::new(), 100, false).await.unwrap();
                    worst = worst.max(t.elapsed().as_secs_f64() * 1000.0);
                }
                worst
            })
        })
        .collect();
    let mut worst = 0f64;
    for u in users {
        worst = worst.max(u.await.unwrap());
    }
    eprintln!("  {what}: {alone:.0} a second for one, {:.0} for sixteen, the slowest {worst:.0} ms\n  {} MiB at the end", 256.0 / t.elapsed().as_secs_f64(), memory());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "prints numbers"]
async fn as_the_data_grows() {
    let sizes: Vec<usize> = std::env::var("SIZES").unwrap_or_else(|_| "1000 4000 16000".into()).split(' ').filter_map(|s| s.parse().ok()).collect();
    for n in sizes {
        measured(n).await;
    }
}
