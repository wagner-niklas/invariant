//! Everything a server knows in one file, to leave with it or to go on somewhere else.
//!
//! It is the data folder without what can be built again and without what is secret: the revision
//! log as N-Quads, the reviews and the sources. `dataset.nq` is the published knowledge once more
//! as plain RDF, for other tools; restoring compares what it built from the log with it.
//! `ledger.nq` is every version and approval.

use crate::store::{KnowledgeStore, RevisionMeta};
use anyhow::{Context, Result, anyhow, bail};
use invariant_core::vocab::Iris;
use invariant_ledger::Ledger;
use invariant_state::State;
use oxigraph::io::{RdfFormat, RdfParser, RdfSerializer};
use oxigraph::model::*;
use oxigraph::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};

pub const MANIFEST: &str = "manifest.json";
const DATASET: &str = "dataset.nq";
/// The record of versions and approvals: RDF, one named graph each.
const LEDGER: &str = "ledger.nq";
const FORMAT: &str = "invariant-archive";
const VERSION: u32 = 1;
/// The namespace a restored folder belongs to.
const BASE: &str = "base-iri";
const RESTORING: &str = ".restoring";
/// What people decided and what was found out, beside the graph.
pub const STATE: [&str; 10] =
    ["sources.json", "owners.json", "review.json", "source-metadata.json", "source-sync-history.json", "rule-status.json", "entities.json", "recovered.json", "linking.json", "disclosures.json"];
/// The same with a name for each, which begins like this.
pub const STATES: [&str; 2] = ["waiting-changes/", "results/"];
const FOLDERS: [&str; 2] = ["revisions", "uploads"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub base_iri: String,
    pub revision: u64,
    pub statements: usize,
    pub created_at: String,
    /// The names of the credentials each source had. Their values are never written.
    pub credentials: BTreeMap<String, Vec<String>>,
    pub left_out: Vec<String>,
}

pub struct Writer<W: Write + Seek> {
    zip: zip::ZipWriter<W>,
}

impl<W: Write + Seek> Writer<W> {
    pub fn new(to: W) -> Self {
        Writer { zip: zip::ZipWriter::new(to) }
    }

    fn start(&mut self, name: &str) -> Result<()> {
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(true);
        Ok(self.zip.start_file(name, options)?)
    }

    pub fn bytes(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        self.start(name)?;
        Ok(self.zip.write_all(bytes)?)
    }

    pub fn file(&mut self, name: &str, from: &Path) -> Result<()> {
        let mut f = File::open(from).with_context(|| format!("reading {}", from.display()))?;
        self.start(name)?;
        io::copy(&mut f, &mut self.zip)?;
        Ok(())
    }

    /// The published knowledge, and how many statements it has.
    pub fn dataset(&mut self, ks: &KnowledgeStore, store: &Store) -> Result<usize> {
        self.start(DATASET)?;
        let mut out = RdfSerializer::from_format(RdfFormat::NQuads).for_writer(BufWriter::new(&mut self.zip));
        let mut n = 0;
        for q in knowledge(ks, store) {
            out.serialize_quad(&q?)?;
            n += 1;
        }
        out.finish()?.flush()?;
        Ok(n)
    }

    /// The log up to a revision. It has to give the published knowledge again: whoever finds out
    /// after leaving that it does not has nothing left to go back to.
    pub fn log(&mut self, ks: &KnowledgeStore, revisions: &[RevisionMeta], statements: usize) -> Result<()> {
        let built = Store::new()?;
        for m in revisions {
            let cs = ks.read_changeset(m.number)?;
            let mut t = built.start_transaction()?;
            cs.removed.iter().for_each(|q| t.remove(q));
            cs.added.iter().for_each(|q| t.insert(q));
            t.commit()?;
            let (added, removed) = cs.to_nquads();
            self.bytes(&format!("revisions/{:08}.add.nq", m.number), added.as_bytes())?;
            self.bytes(&format!("revisions/{:08}.del.nq", m.number), removed.as_bytes())?;
            self.bytes(&format!("revisions/{:08}.json", m.number), &serde_json::to_vec_pretty(m)?)?;
        }
        let n = knowledge(ks, &built).count();
        if n != statements {
            bail!("the revision log gives {n} statements, but {statements} are published. The archive would not be complete");
        }
        Ok(())
    }

    /// Every version of every definition and mapping, and who approved what.
    pub fn ledger(&mut self, ks: &KnowledgeStore) -> Result<()> {
        self.start(LEDGER)?;
        ks.ledger.write_to(BufWriter::new(&mut self.zip))
    }

    pub fn finish(mut self, ks: &KnowledgeStore, revision: u64, statements: usize, credentials: BTreeMap<String, Vec<String>>, left_out: &[&str]) -> Result<W> {
        let manifest = Manifest {
            format: FORMAT.into(),
            version: VERSION,
            base_iri: ks.iris.base.clone(),
            revision,
            statements,
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            credentials,
            left_out: left_out.iter().map(|s| s.to_string()).collect(),
        };
        self.bytes(MANIFEST, &serde_json::to_vec_pretty(&manifest)?)?;
        Ok(self.zip.finish()?)
    }
}

/// What is published, without the bookkeeping that each store makes for itself.
fn knowledge<'a>(ks: &KnowledgeStore, store: &'a Store) -> impl Iterator<Item = Result<Quad>> + 'a {
    let system = format!("{}graph/system/", ks.iris.base);
    store.iter().map(|q| Ok(q?)).filter(move |q: &Result<Quad>| !matches!(q, Ok(q) if matches!(&q.graph_name, GraphName::NamedNode(g) if g.as_str().starts_with(&system))))
}

/// Whether a manifest belongs to an archive of everything.
pub fn is_archive(manifest: &serde_json::Value) -> bool {
    manifest["format"] == FORMAT
}

/// The namespace that a restored folder says it belongs to.
pub fn base_of(dir: &Path) -> Option<String> {
    fs::read_to_string(dir.join(BASE)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Makes a data folder from an archive. The folder has to be empty, so nothing is ever replaced,
/// and it stays empty if something is wrong with the archive.
pub fn restore(archive: &Path, dir: &Path) -> Result<Manifest> {
    let file = File::open(archive).with_context(|| format!("opening {}", archive.display()))?;
    fs::create_dir_all(dir)?;
    if fs::read_dir(dir)?.next().is_some() {
        bail!("{} is not empty. An archive is only restored into an empty folder", dir.display());
    }
    let staged = dir.join(RESTORING);
    let done = unpack(file, &staged).and_then(|m| {
        for e in fs::read_dir(&staged)? {
            let e = e?;
            fs::rename(e.path(), dir.join(e.file_name()))?;
        }
        Ok(m)
    });
    fs::remove_dir_all(&staged).ok();
    done
}

fn unpack(file: File, to: &Path) -> Result<Manifest> {
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).context("this is no zip file")?;
    let manifest: Manifest = {
        let mut text = String::new();
        zip.by_name(MANIFEST).map_err(|_| anyhow!("this is no archive of everything: it has no {MANIFEST}"))?.read_to_string(&mut text)?;
        let m: serde_json::Value = serde_json::from_str(&text)?;
        if !is_archive(&m) {
            bail!("this is an export of statements, not an archive of everything. Import it on the Export page");
        }
        if m["version"].as_u64().is_none_or(|v| v > VERSION.into()) {
            bail!("this archive was made by a newer version of Invariant");
        }
        serde_json::from_value(m)?
    };
    fs::create_dir_all(to)?;
    let state = State::open(to)?;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let name = f.name().map(|n| n.to_string()).map_err(|e| anyhow!("{e}"))?;
        let path = PathBuf::from(&name);
        if name.contains('\\') || path.components().any(|c| !matches!(c, Component::Normal(_))) {
            bail!("the archive has a file outside of its folder: {name}");
        }
        // Nothing else has a place in an archive, least of all accounts or tokens.
        let first = name.split('/').next().unwrap_or_default();
        let stated = STATE.contains(&name.as_str()) || STATES.iter().any(|s| name.starts_with(s));
        if !(stated || FOLDERS.contains(&first) || [MANIFEST, DATASET, LEDGER].contains(&name.as_str())) {
            bail!("the archive has a file that does not belong into it: {name}");
        }
        if f.is_dir() {
            continue;
        }
        if stated {
            let mut body = vec![];
            f.read_to_end(&mut body).with_context(|| format!("unpacking {name}"))?;
            state.put(&name, &body)?;
            continue;
        }
        let path = to.join(path);
        fs::create_dir_all(path.parent().unwrap_or(to))?;
        io::copy(&mut f, &mut File::create(&path)?).with_context(|| format!("unpacking {name}"))?;
    }
    drop(state);
    fs::write(to.join(BASE), &manifest.base_iri)?;
    // Before the knowledge is opened: what it has versions of already is not made up again.
    {
        let versions = File::open(to.join(LEDGER)).context("the archive is damaged: it has no record of versions")?;
        let ledger = Ledger::open(&to.join("ledger"))?;
        ledger.read_from(&Iris::new(&manifest.base_iri), BufReader::new(versions)).context("the archive is damaged: its record of versions cannot be read")?;
    }
    {
        let ks = KnowledgeStore::open(to, &manifest.base_iri)?;
        let n = knowledge(&ks, ks.raw()).count();
        if ks.head() != manifest.revision || n != manifest.statements {
            bail!("the archive is damaged: it gives revision {} with {n} statements instead of revision {} with {}", ks.head(), manifest.revision, manifest.statements);
        }
        for q in RdfParser::from_format(RdfFormat::NQuads).lenient().for_reader(BufReader::new(File::open(to.join(DATASET))?)) {
            let q = q?;
            if !ks.raw().contains(&q)? {
                bail!("the archive is damaged: its log does not give this published statement: {q}");
            }
        }
    }
    // They belong to the archive, not to the folder.
    fs::remove_file(to.join(LEDGER))?;
    fs::remove_file(to.join(DATASET))?;
    fs::remove_file(to.join(MANIFEST))?;
    Ok(manifest)
}
