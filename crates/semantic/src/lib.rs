//! Invariant core: the RDF logical model, the revisioned store, the resolver, the semantic
//! pipeline (discover, extract, resolve, maintain), SHACL validation and exports.
//!
//! Storage (Oxigraph) and execution (DataFusion, in `invariant-engine`) are behind these
//! interfaces; the logical model — RDF named graphs under customer-owned IRIs — is fixed.

pub mod archive;
pub mod documentation;
pub mod edits;
#[cfg(feature = "validation")]
pub mod export;
pub mod glossary;
#[cfg(feature = "validation")]
pub mod history;
pub mod joins;
#[cfg(feature = "validation")]
pub mod json_schema;
pub mod mapping;
pub mod matching;
pub mod metrics;
pub mod model;
#[cfg(feature = "validation")]
pub mod okf;
pub mod ontology;
pub mod pages;
pub mod physical;
pub mod r2rml;
pub mod reference;
pub mod resolve;
pub mod review;
pub mod rules;
pub mod semantics;
pub mod shacl;
pub mod skos;
pub mod store;
pub mod things;
pub mod views;

pub use oxigraph;
#[cfg(test)]
mod ledger_tests;
