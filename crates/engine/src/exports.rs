//! Exports of any published revision.

use crate::app::App;
use anyhow::{Result, bail};
use invariant_semantic::export::{self, ExportRequest, ExportResult, ScopePlan};
use invariant_semantic::history::last_changes;
use invariant_semantic::okf::Changes;
use invariant_semantic::oxigraph::store::Store;
use std::collections::BTreeSet;

impl App {
    /// Reads the revision an export asks for, the head if it names none.
    fn at_revision<T>(&self, req: &ExportRequest, read: impl FnOnce(&Store, u64) -> Result<T>) -> Result<T> {
        let v = self.ks.read();
        match req.revision {
            Some(n) if n > v.head => bail!("revision {n} is not published yet"),
            Some(n) if n < v.head => {
                drop(v);
                read(&self.ks.dataset_at(n)?, n)
            }
            _ => read(v.store, v.head),
        }
    }

    /// What an export would contain. Nothing is written.
    pub fn export_plan(&self, req: &ExportRequest) -> Result<ScopePlan> {
        self.at_revision(req, |store, n| export::plan(store, &self.ks.iris, req, n))
    }

    pub fn export(&self, req: &ExportRequest) -> Result<ExportResult> {
        self.at_revision(req, |store, n| {
            let history = |plan: &ScopePlan, wanted: &BTreeSet<String>| -> Result<Changes> { last_changes(&self.ks, &self.review, n, &plan.parts.iter().map(|p| p.graph.as_str()).collect(), wanted) };
            export::export(store, &self.ks.iris, req, n, &history)
        })
    }
}
