//! The classes and properties the published graph is written with.

use serde::Serialize;

/// A class or property and how often it is used.
#[derive(Clone, Debug, Serialize)]
pub struct UsedTerm {
    /// As a query writes it, such as `skos:prefLabel`.
    pub term: String,
    pub iri: String,
    pub uses: usize,
}

/// What the published graph is written with.
#[derive(Debug, Default, Serialize)]
pub struct Terms {
    pub classes: Vec<UsedTerm>,
    pub properties: Vec<UsedTerm>,
}
