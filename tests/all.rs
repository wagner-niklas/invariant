//! Every integration test of the engine, as one program. A new file in this folder needs a line
//! here. To run one file: `bun run test uploads`.

mod advisories;
mod any_field;
mod approvals;
mod around;
mod beyond;
mod by_identifier;
mod costs;
mod demo;
mod dictionaries;
mod discovery;
mod domains;
mod engine;
mod exports;
mod grouped;
mod knowledge;
mod leaving;
mod linking;
mod live_sources;
mod llm_providers;
mod messy_world;
mod metric_views;
mod metrics;
mod owners;
mod pages;
mod paths;
mod permissions;
mod postgres_tls;
mod properties;
mod pushdown;
mod query_help;
mod r2rml;
mod rdf12;
mod receipts;
mod reference;
mod relate;
mod results;
mod review;
mod sales;
mod same_answers;
mod secrets;
mod semantic_publication;
mod semantic_resources;
mod shipping_proof;
mod snowflake;
mod source_selection;
mod speed;
mod things;
mod uploads;
mod validation_gate;
mod world;
mod writing;

/// A file without a line above would be skipped without a word.
#[test]
fn every_file_is_listed() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let missing: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.unwrap().file_name().to_str()?.strip_suffix(".rs").map(str::to_string))
        .filter(|name| name != "all" && !include_str!("all.rs").contains(&format!("\nmod {name};\n")))
        .collect();
    assert!(missing.is_empty(), "add these to tests/all.rs: {missing:?}");
}
mod repository;
mod unfamiliar;
