//! Invariant engine: source adapters, federated SQL (DataFusion) over live sources, the
//! SQL/SPARQL bridge, and the application service that ties store, review and sources.

pub mod app;
mod approval;
pub mod archive;
pub mod ask;
pub mod assist;
pub mod catalog;
mod classes;
pub mod discovery;
pub mod domains;
pub mod effect;
pub mod exports;
pub mod find;
pub mod joint;
pub mod linking;
pub mod llm;
pub mod names;
pub mod outline;
pub mod owners;
pub mod providers;
pub mod query_help;
pub mod recover;
mod refresh;
pub mod relate;
pub mod results;
pub mod search;
pub mod things;
pub(crate) mod waiting;

mod uploading;
