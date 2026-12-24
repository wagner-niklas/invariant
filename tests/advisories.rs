//! No package we depend on has a known vulnerability. Every version in the three lock files is looked
//! up in <https://osv.dev>, which holds the advisories of RustSec and npm. Only names and versions
//! of public packages are sent. Without a network, set `INVARIANT_OFFLINE=1` to leave this out.
//!
//! "Unmaintained" alone does not fail: it is printed with `--nocapture`.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

/// Advisories we live with: package, locked version, advisory, why. An entry that no longer applies
/// fails the test, so the list cannot outlive its reasons. Do not add one while a fix can be had.
const ACCEPTED: &[(&str, &str, &str, &str)] = &[
    ("quick-xml", "0.39.4", "RUSTSEC-2026-0194", "object_store 0.13 needs it, and deltalake is not yet on a DataFusion with a newer one. Only answers of the configured object storage are parsed."),
    ("quick-xml", "0.39.4", "RUSTSEC-2026-0195", "As above."),
    ("rsa", "0.9.10", "RUSTSEC-2023-0071", "No fix that openidconnect can use. The attack times private key operations; we only check signatures with public keys."),
];

/// Ecosystem, name, version.
type Package = (&'static str, String, String);

fn locked() -> BTreeSet<Package> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
    let mut found = BTreeSet::new();

    for file in ["Cargo.lock", "apps/bench/Cargo.lock"] {
        for block in read(file).split("[[package]]").skip(1) {
            let field = |key: &str| block.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(" = \"")?.strip_suffix('"'));
            // Without a source it is one of our own crates.
            let Some(source) = field("source") else { continue };
            let (name, version) = (field("name").unwrap(), field("version").unwrap());
            assert!(source.starts_with("registry+"), "{file}: {name} comes from {source}, which no advisory database covers");
            found.insert(("crates.io", name.to_string(), version.to_string()));
        }
    }

    // A package is a line like `    "react": ["react@19.2.0", …`.
    for line in read("bun.lock").lines().filter(|l| l.starts_with("    \"")) {
        let Some((_, rest)) = line.split_once("\": [\"") else { continue };
        let (name, version) = rest.split('"').next().unwrap().rsplit_once('@').unwrap();
        if version.starts_with("workspace:") {
            continue;
        }
        assert!(version.starts_with(|c: char| c.is_ascii_digit()), "bun.lock: {name} comes from {version}, which no advisory database covers");
        found.insert(("npm", name.to_string(), version.to_string()));
    }

    // A changed format of a lock file must not pass as "nothing to check".
    for ecosystem in ["crates.io", "npm"] {
        assert!(found.iter().filter(|p| p.0 == ecosystem).count() > 100, "hardly any {ecosystem} packages were read from the lock files");
    }
    found
}

async fn reply(request: reqwest::RequestBuilder) -> Value {
    let sent = async { request.send().await?.error_for_status()?.json().await };
    sent.await.unwrap_or_else(|e: reqwest::Error| panic!("the advisory database did not answer, so nothing was checked (without a network: INVARIANT_OFFLINE=1): {e}"))
}

#[tokio::test]
async fn no_package_has_a_known_vulnerability() {
    if std::env::var_os("INVARIANT_OFFLINE").is_some() {
        eprintln!("INVARIANT_OFFLINE is set: packages were not checked for vulnerabilities");
        return;
    }
    let packages: Vec<Package> = locked().into_iter().collect();
    let http = reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)).user_agent("advisory-check").build().unwrap();

    let mut hits: BTreeMap<String, Vec<&Package>> = BTreeMap::new();
    // The service takes up to 1000 in one request.
    for part in packages.chunks(1000) {
        let queries: Vec<Value> = part.iter().map(|(ecosystem, name, version)| json!({"package": {"ecosystem": ecosystem, "name": name}, "version": version})).collect();
        let answer = reply(http.post("https://api.osv.dev/v1/querybatch").json(&json!({ "queries": queries }))).await;
        let results = answer["results"].as_array().expect("results");
        assert_eq!(results.len(), part.len(), "not every package was answered for");
        for (package, result) in part.iter().zip(results) {
            for found in result["vulns"].as_array().into_iter().flatten() {
                hits.entry(found["id"].as_str().expect("id").to_string()).or_default().push(package);
            }
        }
    }

    let mut bad = BTreeSet::new();
    let mut used = BTreeSet::new();
    for (id, affected) in &hits {
        let advisory = reply(http.get(format!("https://api.osv.dev/v1/vulns/{id}"))).await;
        if !advisory["withdrawn"].is_null() {
            continue;
        }
        let aliases: Vec<&str> = advisory["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str).chain([id.as_str()]).collect();
        let summary = advisory["summary"].as_str().unwrap_or("no summary");
        for &(_, name, version) in affected {
            let unmaintained = advisory["affected"].as_array().into_iter().flatten().any(|a| a["package"]["name"] == name.as_str() && a["database_specific"]["informational"] == "unmaintained");
            if unmaintained {
                println!("unmaintained: {name} {version} ({id})");
            } else if let Some(at) = ACCEPTED.iter().position(|(n, v, known, _)| n == name && v == version && aliases.contains(known)) {
                used.insert(at);
            } else {
                bad.insert(format!("{name} {version}: {summary} (https://osv.dev/{id})"));
            }
        }
    }

    assert!(bad.is_empty(), "packages with known vulnerabilities; update them:\n{}", bad.into_iter().collect::<Vec<_>>().join("\n"));
    let stale: Vec<_> = ACCEPTED.iter().enumerate().filter(|(at, _)| !used.contains(at)).map(|(_, (name, version, id, _))| format!("{name} {version} {id}")).collect();
    assert!(stale.is_empty(), "no longer true, remove from ACCEPTED: {stale:?}");
}
