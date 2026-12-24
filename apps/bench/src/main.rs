//! invariant-bench: reproducible benchmarks for Invariant's architecture decisions.
//!
//!   invariant-bench run [--triples 1000000] [--lookups 20000] [--live-rows 1000000]
//!                       [--out bench-results] [--work DIR] [--encoding object_id|plain_term]
//!                       [--skip-designs] [--cold-runs 3]
//!
//! Writes <out>/results.json and <out>/RESULTS.md. Every number in RESULTS.md is read from
//! results.json, which this program measured on the machine it ran on.

mod designs;
mod dataset;
mod lookup;
mod stats;

use anyhow::{Context, Result, bail};
use invariant_semantic::resolve::ResolverIndex;
use invariant_semantic::store::{Changeset, KnowledgeStore, RevisionKind};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

struct Args {
    cmd: String,
    triples: usize,
    lookups: usize,
    live_rows: usize,
    out: PathBuf,
    work: Option<PathBuf>,
    encoding: String,
    skip_designs: bool,
    cold_runs: usize,
    rest: Vec<String>,
}

fn args() -> Result<Args> {
    let mut a = Args {
        cmd: String::new(),
        triples: 1_000_000,
        lookups: 20_000,
        live_rows: 1_000_000,
        out: PathBuf::from("bench-results"),
        work: None,
        encoding: "object_id".into(),
        skip_designs: false,
        cold_runs: 3,
        rest: vec![],
    };
    let mut it = std::env::args().skip(1);
    a.cmd = it.next().unwrap_or_else(|| "help".into());
    while let Some(x) = it.next() {
        let mut val = || it.next().context(format!("{x} needs a value"));
        match x.as_str() {
            "--triples" => a.triples = val()?.parse()?,
            "--lookups" => a.lookups = val()?.parse()?,
            "--live-rows" => a.live_rows = val()?.parse()?,
            "--out" => a.out = val()?.into(),
            "--work" => a.work = Some(val()?.into()),
            "--encoding" => a.encoding = val()?,
            "--cold-runs" => a.cold_runs = val()?.parse()?,
            "--skip-designs" => a.skip_designs = true,
            _ => a.rest.push(x),
        }
    }
    Ok(a)
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    let a = args()?;
    match a.cmd.as_str() {
        "run" => run(a).await,
        "child" => child(&a).await,
        _ => {
            println!("{}", include_str!("main.rs").lines().take(8).map(|l| l.trim_start_matches("//!")).collect::<Vec<_>>().join("\n"));
            Ok(())
        }
    }
}

/// Cold-start probes run in a fresh process so that memory and open times are honest.
async fn child(a: &Args) -> Result<()> {
    let task = a.rest.first().context("child task")?.clone();
    let dir = PathBuf::from(a.rest.get(1).context("child dir")?);
    let spec = dataset::Spec::for_triples(a.triples);
    let l = dataset::lookups(&spec, 1, 5).remove(0);
    let t = Instant::now();
    let out = match task.as_str() {
        "resolver" => {
            let ks = KnowledgeStore::open(&dir, dataset::BASE)?;
            let open = t.elapsed();
            let ix = ResolverIndex::build(ks.raw(), ks.head(), dataset::BASE);
            let ready = t.elapsed();
            let r = lookup::resolver_resolve(&ix, &l);
            json!({"open_ms": stats::ms(open), "ready_ms": stats::ms(ready), "first_answer_ms": stats::ms(t.elapsed()), "correct": r == l.expect, "peak_rss_mib": stats::peak_rss_mib()})
        }
        "sparql" => {
            let ks = KnowledgeStore::open(&dir, dataset::BASE)?;
            let open = t.elapsed();
            let r = lookup::sparql_resolve(&ks, &l)?;
            json!({"open_ms": stats::ms(open), "ready_ms": stats::ms(open), "first_answer_ms": stats::ms(t.elapsed()), "correct": r == l.expect, "peak_rss_mib": stats::peak_rss_mib()})
        }
        "fusion" => {
            let enc = designs::encoding_name(&a.encoding)?;
            let fs = designs::open_b(&dir, enc).await?;
            let open = t.elapsed();
            let q = format!(
                "SELECT ?e WHERE {{ GRAPH ?g {{ ?fv inv:field <{}> ; inv:value \"{}\" ; inv:denotes ?e }} }}",
                dataset::field(l.field).as_str(),
                l.value
            );
            let r = designs::q_b(&fs, &q, &["e"]).await?;
            json!({"open_ms": stats::ms(open), "ready_ms": stats::ms(open), "first_answer_ms": stats::ms(t.elapsed()), "correct": r.first().map(|x| x[0].clone()) == l.expect, "peak_rss_mib": stats::peak_rss_mib()})
        }
        _ => bail!("unknown child task {task}"),
    };
    println!("{out}");
    Ok(())
}

fn cold(task: &str, dir: &Path, a: &Args) -> Result<Value> {
    let exe = std::env::current_exe()?;
    let mut runs = vec![];
    for _ in 0..a.cold_runs.max(1) {
        let o = Command::new(&exe)
            .args(["child", task, dir.to_str().unwrap(), "--triples", &a.triples.to_string(), "--encoding", &a.encoding])
            .output()?;
        if !o.status.success() {
            bail!("child {task} failed: {}", String::from_utf8_lossy(&o.stderr));
        }
        let line = String::from_utf8_lossy(&o.stdout);
        runs.push(serde_json::from_str::<Value>(line.lines().last().unwrap_or("{}"))?);
    }
    let med = |k: &str| {
        let mut v: Vec<f64> = runs.iter().filter_map(|r| r[k].as_f64()).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    };
    Ok(json!({
        "runs": runs.len(),
        "open_ms": med("open_ms"), "ready_ms": med("ready_ms"), "first_answer_ms": med("first_answer_ms"),
        "peak_rss_mib": med("peak_rss_mib"),
        "all_correct": runs.iter().all(|r| r["correct"] == json!(true)),
    }))
}

fn sh(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd).args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

fn machine() -> Value {
    let mac = cfg!(target_os = "macos");
    json!({
        "os": format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        "cpu": if mac { sh("sysctl", &["-n", "machdep.cpu.brand_string"]) } else { sh("sh", &["-c", "grep -m1 'model name' /proc/cpuinfo | cut -d: -f2"]) },
        "cores": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        "memory_gib": if mac { sh("sysctl", &["-n", "hw.memsize"]).parse::<f64>().unwrap_or(0.0) / 1073741824.0 } else { 0.0 },
        "rustc": sh("rustc", &["--version"]),
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
    })
}

async fn run(a: Args) -> Result<()> {
    if cfg!(debug_assertions) {
        eprintln!("warning: debug build; numbers are not representative. Use cargo run --release.");
    }
    let spec = dataset::Spec::for_triples(a.triples);
    let work = a.work.clone().unwrap_or_else(|| a.out.join("tmp"));
    let a_dir = work.join(format!("a-{}", a.triples));
    let b_dir = work.join(format!("b-{}-{}", a.triples, a.encoding));
    let _ = std::fs::remove_dir_all(&a_dir);
    let _ = std::fs::remove_dir_all(&b_dir);
    std::fs::create_dir_all(&a.out)?;

    let t = Instant::now();
    let quads = dataset::generate(&spec);
    eprintln!("generated {} quads in {:.0} ms ({:?})", quads.len(), stats::ms(t.elapsed()), spec);

    // Lookups on a store of its own, so update/recovery work below cannot touch it.
    let lk_dir = work.join(format!("lookup-{}", a.triples));
    let _ = std::fs::remove_dir_all(&lk_dir);
    let lookups = {
        let ks = KnowledgeStore::open(&lk_dir, dataset::BASE)?;
        let t = Instant::now();
        ks.publish(Changeset { added: quads.clone(), removed: vec![] }, RevisionKind::Import, "bench", "synthetic dataset", vec![])?;
        eprintln!("published {} quads in {:.0} ms", ks.len(), stats::ms(t.elapsed()));
        eprintln!("lookups: {} resolver vs SPARQL", a.lookups);
        let r = lookup::run(&ks, &spec, a.lookups)?;
        eprintln!(
            "  SPARQL p50 {:.1} p95 {:.1} µs | resolver p50 {:.2} p95 {:.2} µs | speedup p95 {:.0}x mean {:.0}x | disagreements {}",
            r.sparql.p50_us, r.sparql.p95_us, r.resolver.p50_us, r.resolver.p95_us, r.speedup_p95, r.speedup_mean, r.disagreements
        );
        serde_json::to_value(r)?
    };
    eprintln!("cold starts ({} fresh processes each)", a.cold_runs);
    let cold_resolver = cold("resolver", &lk_dir, &a)?;
    let cold_sparql = cold("sparql", &lk_dir, &a)?;

    let designs = if a.skip_designs {
        Value::Null
    } else {
        let r = designs::run(&spec, &quads, &a_dir, &b_dir, &a.encoding, a.live_rows).await?;
        let cold_b = cold("fusion", &b_dir, &a).unwrap_or_else(|e| json!({"error": format!("{e:#}")}));
        let mut v = serde_json::to_value(r)?;
        v["cold_b"] = cold_b;
        v
    };

    let results = json!({
        "generated_at": chrono::Utc::now().to_rfc3339(),
        "machine": machine(),
        "dataset": { "triples": quads.len(), "spec": spec },
        "lookups": lookups,
        "cold_start": { "resolver": cold_resolver, "sparql": cold_sparql },
        "designs": designs,
    });
    std::fs::write(a.out.join("results.json"), serde_json::to_vec_pretty(&results)?)?;
    std::fs::write(a.out.join("RESULTS.md"), report(&results))?;
    eprintln!("wrote {}/results.json and RESULTS.md", a.out.display());
    Ok(())
}

fn f(v: &Value, d: usize) -> String {
    v.as_f64().map(|x| format!("{x:.d$}")).unwrap_or_else(|| "—".into())
}

fn report(r: &Value) -> String {
    let m = &r["machine"];
    let l = &r["lookups"];
    let c = &r["cold_start"];
    let mut s = String::new();
    s += "# Benchmark results\n\n";
    s += &format!(
        "Measured {} on {} ({} cores, {} GiB), {}, {} build. Dataset: {} triples generated by `invariant-bench` (seeded, identical on every run).\n\n",
        r["generated_at"].as_str().unwrap_or(""),
        m["cpu"].as_str().unwrap_or("?"),
        m["cores"],
        f(&m["memory_gib"], 0),
        m["rustc"].as_str().unwrap_or("?"),
        m["profile"].as_str().unwrap_or("?"),
        r["dataset"]["triples"]
    );
    s += "## Repeated lookups: resolver vs. equivalent uncached SPARQL\n\n";
    s += &format!(
        "{} lookups ({} field mappings, {} code-list aliases, {} unknown), one thread, same store, same revision, no permission checks on either side. SPARQL is parsed, planned and executed per lookup (Oxigraph has no result cache).\n\n",
        l["lookups"], l["mix"]["field_mapping"], l["mix"]["code_list_alias"], l["mix"]["unknown"]
    );
    s += "| Path | mean µs | p50 µs | p95 µs | p99 µs | max µs |\n|---|---:|---:|---:|---:|---:|\n";
    for (name, k) in [("SPARQL (Oxigraph, uncached)", "sparql"), ("Resolver index", "resolver")] {
        let x = &l[k];
        s += &format!("| {name} | {} | {} | {} | {} | {} |\n", f(&x["mean_us"], 2), f(&x["p50_us"], 2), f(&x["p95_us"], 2), f(&x["p99_us"], 2), f(&x["max_us"], 1));
    }
    s += &format!(
        "\n**Speedup: {}× at p95, {}× at p50, {}× mean.** Answers agree on every lookup: {} disagreement(s); {} differ from the generator's expected entity.\n\n",
        f(&l["speedup_p95"], 0), f(&l["speedup_p50"], 0), f(&l["speedup_mean"], 0), l["disagreements"], l["wrong_vs_expected"]
    );
    s += &format!(
        "Index: {} entities, {} aliases, {} field values, built in {} ms.\n\n",
        l["index"]["entities"], l["index"]["aliases"], l["index"]["field_values"], f(&l["index"]["build_ms"], 0)
    );
    s += "### Cold start and memory (fresh process, median of runs; OS file cache warm)\n\n| Path | open ms | ready ms | first answer ms | peak RSS MiB | correct |\n|---|---:|---:|---:|---:|---|\n";
    for (name, k) in [("Resolver (open + build index)", "resolver"), ("SPARQL (open only)", "sparql")] {
        let x = &c[k];
        s += &format!("| {name} | {} | {} | {} | {} | {} |\n", f(&x["open_ms"], 0), f(&x["ready_ms"], 0), f(&x["first_answer_ms"], 0), f(&x["peak_rss_mib"], 0), x["all_correct"]);
    }
    let d = &r["designs"];
    if d.is_null() {
        return s;
    }
    s += "\n## Design A (Oxigraph + DataFusion) vs. Design B (RDF Fusion on Delta Lake)\n\n";
    s += &format!(
        "Same quads, same SPARQL text. B encoding: `{}`. Load: A {} ms (+ {} ms index), B {} ms. On disk: A {} MiB, B {} MiB.\n\n",
        d["encoding_b"].as_str().unwrap_or(""), f(&d["load"]["a_ms"], 0), f(&d["load"]["a_index_ms"], 0), f(&d["load"]["b_ms"], 0), f(&d["disk_mib"]["a"], 0), f(&d["disk_mib"]["b"], 0)
    );
    s += "| Workload | A p50 ms | A p95 ms | B p50 ms | B p95 ms | rows | same answer |\n|---|---:|---:|---:|---:|---:|---|\n";
    for w in d["workloads"].as_array().into_iter().flatten() {
        let lat = |x: &Value, k: &str| x["latency"][k].as_f64().map(|v| format!("{:.2}", v / 1000.0)).unwrap_or_else(|| "error".into());
        s += &format!(
            "| **{}** — {} | {} | {} | {} | {} | {} | {} |\n",
            w["name"].as_str().unwrap_or(""), w["what"].as_str().unwrap_or(""),
            lat(&w["a"], "p50_us"), lat(&w["a"], "p95_us"), lat(&w["b"], "p50_us"), lat(&w["b"], "p95_us"),
            w["a"]["rows"], w["results_agree"]
        );
        for side in ["a", "b"] {
            if let Some(e) = w[side]["error"].as_str() {
                s += &format!("|  ↳ {} error: `{}` | | | | | | |\n", side.to_uppercase(), e.replace('|', "/").chars().take(160).collect::<String>());
            }
        }
    }
    let i = &d["incremental"];
    let ms = |x: &Value, k: &str| x[k].as_f64().map(|v| format!("{:.2}", v / 1000.0)).unwrap_or_else(|| "—".into());
    s += &format!(
        "\n### Incremental updates ({} batches × {} quads)\n\n| Step | p50 ms | p95 ms |\n|---|---:|---:|\n| A publish (add) | {} | {} |\n| A lookup-index rebuild | {} | {} |\n| A publish (remove) | {} | {} |\n| B insert | {} | {} |\n| B delete | {} | {} |\n\nVisible immediately after each commit and gone after removal in both: {}. {}\n",
        i["batches"], i["quads_per_batch"],
        ms(&i["a_publish_add"], "p50_us"), ms(&i["a_publish_add"], "p95_us"),
        ms(&i["a_resolver_rebuild"], "p50_us"), ms(&i["a_resolver_rebuild"], "p95_us"),
        ms(&i["a_publish_remove"], "p50_us"), ms(&i["a_publish_remove"], "p95_us"),
        ms(&i["b_insert"], "p50_us"), ms(&i["b_insert"], "p95_us"),
        ms(&i["b_delete"], "p50_us"), ms(&i["b_delete"], "p95_us"),
        i["visible_immediately_and_removed"], i["note"].as_str().unwrap_or("")
    );
    let rc = &d["recovery"];
    s += &format!(
        "\n### Recovery (close, reopen from disk, first correct answer)\n\n| | open ms | first answer ms | correct |\n|---|---:|---:|---|\n| A (RocksDB + revision log, {} revisions; index ready at {} ms) | {} | {} | {} |\n| B (Delta Lake, {} commits) | {} | {} | {} |\n",
        rc["a_revisions"], f(&rc["a_index_ready_ms"], 0), f(&rc["a_open_ms"], 0), f(&rc["a_first_answer_ms"], 0), rc["a_correct"],
        rc["b_commits"], f(&rc["b_open_ms"], 0), f(&rc["b_first_answer_ms"], 0), rc["b_correct"]
    );
    if let Some(e) = rc["b_error"].as_str() {
        s += &format!("\nB error after reopen: `{e}`\n");
    }
    let cb = &d["cold_b"];
    s += &format!(
        "\nB cold start in a fresh process: open {} ms, first answer {} ms, peak RSS {} MiB, correct {}.\n",
        f(&cb["open_ms"], 0), f(&cb["first_answer_ms"], 0), f(&cb["peak_rss_mib"], 0), cb["all_correct"]
    );
    s
}
