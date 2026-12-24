//! Files uploaded into Invariant: CSV, Excel sheets and Parquet. A file becomes one table of a
//! source of kind `csv`: it is read once and its column types are worked out from all of its
//! values. The file is kept as it came, and beside it the table as Delta ([`crate::delta`]), both
//! in the same storage ([`crate::storage`]).
//!
//! A new file for a table is a new version under the same name, so what is built on the table
//! stays. Earlier versions can still be asked, `FROM orders VERSION AS OF 3`, until they are as
//! old as the source allows ([`Keep`]).

use crate::delta;
use crate::sheets::{Form, Workbook};
use crate::sources::SourceConfig;
use crate::sources::SourceStatus;
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use datafusion::arrow::array::{ArrayRef, BooleanArray, Date32Array, Float64Array, Int64Array, RecordBatch, StringArray, TimestampMicrosecondArray};
use datafusion::arrow::datatypes::{DataType, Field, Schema, TimeUnit};
use datafusion::parquet::arrow::ArrowWriter;
use datafusion::parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use datafusion::parquet::basic::Compression;
use datafusion::parquet::file::properties::WriterProperties;
use invariant_core::when::When;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The schema every uploaded table is in: `<source>.files.<table>`.
pub const SCHEMA: &str = "files";
const MANIFEST: &str = "files.json";
/// The files as they came, beside the tables. No table is called like this.
pub const ORIGINALS: &str = "_originals";
/// Rows and values that are written at once. A wide table has fewer rows in each part.
const BATCH: usize = 16_384;
const CELLS: usize = 1 << 20;
/// What a part of the Parquet file holds in memory before it goes to the disk.
const PART: usize = 128 << 20;

/// One change of the stored files at a time.
pub static CHANGES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Until this is dropped, no stored file changes.
pub async fn unchanged() -> tokio::sync::MutexGuard<'static, ()> {
    CHANGES.lock().await
}

/// What is known of an uploaded file, by table name in `files.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredFile {
    /// The Parquet file, below the folder of the source. A new version gets a new name, so that a
    /// query that is still reading never sees half of each.
    pub file: String,
    /// The file as it came, where it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
    /// The name of the file as it was uploaded.
    pub name: String,
    /// The sheet of a workbook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    pub bytes: u64,
    /// The size of the Parquet file.
    #[serde(default)]
    pub stored: u64,
    pub rows: u64,
    pub uploaded_at: String,
    pub uploaded_by: String,
    pub columns: Vec<CsvColumn>,
    /// The Delta table and which version of it this is, once it is stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<delta::Table>,
    /// When a newer version took its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_at: Option<String>,
    /// The versions before this one that are still there, the newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<StoredFile>,
}

impl StoredFile {
    pub fn files(&self) -> Vec<String> {
        [Some(&self.file), self.original.as_ref()].into_iter().flatten().cloned().collect()
    }

    pub fn version(&self) -> u64 {
        self.delta.as_ref().map_or(1, |d| d.version)
    }

    fn all(&self) -> impl Iterator<Item = &StoredFile> {
        std::iter::once(self).chain(&self.earlier)
    }

    /// What it takes, with the versions before it.
    pub fn size(&self) -> u64 {
        // Before the size was noted, nothing but the upload was known.
        self.all().map(|f| if f.original.is_some() { f.bytes + f.stored } else { f.stored.max(f.bytes) }).sum()
    }

    /// The version that is meant.
    pub fn at(&self, table: &str, when: Option<When>) -> Result<&StoredFile> {
        let oldest = self.all().last().unwrap_or(self);
        match when {
            None => Ok(self),
            Some(When::Version(v)) => self.all().find(|f| f.version() == v).ok_or_else(|| {
                if v > self.version() || v == 0 {
                    anyhow!("{table} has no version {v}: the newest is {}", self.version())
                } else {
                    anyhow!("version {v} of {table} is no longer kept: the oldest is {}", oldest.version())
                }
            }),
            Some(When::Time(t)) => self
                .all()
                .find(|f| DateTime::parse_from_rfc3339(&f.uploaded_at).is_ok_and(|u| u <= t))
                .ok_or_else(|| anyhow!("nothing is kept of {table} from {}: the oldest version is of {}", t.format("%Y-%m-%d %H:%M:%S UTC"), oldest.uploaded_at)),
        }
    }
}

/// How long the earlier versions of the tables of a source stay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keep {
    /// Days after a newer one took their place. Nothing: for as long as the table.
    pub days: Option<i64>,
    /// How many there may be of a table, with the one that is used.
    pub versions: Option<usize>,
}

impl Keep {
    pub const DAYS: &str = "keep_days";
    pub const VERSIONS: &str = "keep_versions";

    pub fn of(cfg: &SourceConfig) -> Result<Keep> {
        let set = |name: &str| cfg.settings.get(name).map(|s| s.trim()).filter(|s| !s.is_empty());
        let days = match set(Keep::DAYS) {
            None => None,
            Some(s) => Some(s.parse().ok().filter(|n| (0..=36_500).contains(n)).ok_or_else(|| anyhow!("the days that earlier versions are kept must be a whole number from 0 to 36500, not {s}"))?),
        };
        let versions = match set(Keep::VERSIONS) {
            None => None,
            Some(s) => Some(s.parse().ok().filter(|n| *n > 0).ok_or_else(|| anyhow!("the number of versions that are kept must be a whole number above 0, not {s}"))?),
        };
        Ok(Keep { days, versions })
    }

    /// Takes away what the source was told not to keep, and returns it. A version that is
    /// `pinned` stays in any case.
    pub fn prune(self, file: &mut StoredFile, pinned: impl Fn(u64) -> bool) -> Vec<StoredFile> {
        let oldest = self.days.map(|d| chrono::Utc::now() - chrono::Duration::days(d));
        let mut n = 1;
        let (keep, gone) = std::mem::take(&mut file.earlier).into_iter().partition(|f| {
            n += 1;
            pinned(f.version())
                || self.versions.is_none_or(|most| n <= most) && oldest.is_none_or(|oldest| f.replaced_at.as_deref().and_then(|t| DateTime::parse_from_rfc3339(t).ok()).is_some_and(|t| t > oldest))
        });
        file.earlier = keep;
        gone
    }
}

/// Everything the uploads of this server take.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Used {
    pub bytes: u64,
    /// The most they may, if somebody set it.
    pub limit: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CsvColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Integer,
    Number,
    Boolean,
    Date,
    Timestamp,
    /// A moment with its time zone, kept in UTC.
    Moment,
}

impl Kind {
    fn arrow(self) -> DataType {
        match self {
            Kind::Text => DataType::Utf8,
            Kind::Integer => DataType::Int64,
            Kind::Number => DataType::Float64,
            Kind::Boolean => DataType::Boolean,
            Kind::Date => DataType::Date32,
            Kind::Timestamp => DataType::Timestamp(TimeUnit::Microsecond, None),
            Kind::Moment => DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
        }
    }
}

/// What a new version of a file would take away from the table.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Changes {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Column, type before, type after.
    pub retyped: Vec<(String, Kind, Kind)>,
    pub rows_before: u64,
    pub rows_after: u64,
}

impl Changes {
    pub fn between(old: &StoredFile, new: &Parsed) -> Changes {
        let before: BTreeMap<&str, Kind> = old.columns.iter().map(|c| (c.name.as_str(), c.kind)).collect();
        let after: BTreeMap<&str, Kind> = new.columns.iter().map(|c| (c.name.as_str(), c.kind)).collect();
        Changes {
            added: new.columns.iter().filter(|c| !before.contains_key(c.name.as_str())).map(|c| c.name.clone()).collect(),
            removed: old.columns.iter().filter(|c| !after.contains_key(c.name.as_str())).map(|c| c.name.clone()).collect(),
            retyped: old.columns.iter().filter_map(|c| after.get(c.name.as_str()).filter(|k| **k != c.kind).map(|k| (c.name.clone(), c.kind, *k))).collect(),
            rows_before: old.rows,
            rows_after: new.rows,
        }
    }

    /// Whether something that worked with the old version may stop working.
    pub fn breaks(&self) -> bool {
        !self.removed.is_empty() || self.retyped.iter().any(|(_, a, b)| (*a, *b) != (Kind::Integer, Kind::Number)) || (self.rows_after == 0 && self.rows_before > 0)
    }
}

#[derive(Serialize)]
pub struct UploadResult {
    /// False when the new version would break something and that was not accepted. Nothing was changed.
    pub applied: bool,
    pub table: String,
    pub file: Option<StoredFile>,
    pub changes: Option<Changes>,
    pub status: Option<SourceStatus>,
    /// The workbook has several sheets and nobody said which one. Nothing was changed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sheets: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UploadRequest<'a> {
    /// File name, for the record and for the name of a new table.
    pub name: &'a str,
    /// The table to give a new version to; none adds a table.
    pub replace: Option<&'a str>,
    /// Which sheet of a workbook. Without it, the one there is or the one it was before.
    pub sheet: Option<&'a str>,
    /// Replace although columns or types go away.
    pub accept: bool,
    pub who: &'a str,
}

pub struct Parsed {
    pub columns: Vec<CsvColumn>,
    pub rows: u64,
}

/// The text of a file. Files that are not UTF-8 come from Excel on Windows nearly always.
pub fn decode(bytes: &[u8]) -> Result<Cow<'_, str>> {
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        bail!("this is an Excel or ZIP file and not a text file");
    }
    let text = match encoding_rs::Encoding::for_bom(bytes) {
        Some((enc, skip)) => {
            let (text, broken) = enc.decode_without_bom_handling(&bytes[skip..]);
            if broken {
                bail!("the file is not valid {}", enc.name());
            }
            text
        }
        None => match std::str::from_utf8(bytes) {
            Ok(t) => Cow::Borrowed(t),
            Err(_) => encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0,
        },
    };
    if text.contains('\0') {
        bail!("this is not a text file");
    }
    if text.trim().is_empty() {
        bail!("the file is empty");
    }
    Ok(text)
}

/// A CSV file that is read from its start as often as it is needed, and never as a whole.
pub enum Input {
    Bytes(Vec<u8>),
    File(PathBuf),
}

impl Input {
    fn raw(&self, skip: u64) -> Result<Box<dyn Read + '_>> {
        Ok(match self {
            Input::Bytes(b) => Box::new(&b[(skip as usize).min(b.len())..]),
            Input::File(p) => {
                let mut f = std::fs::File::open(p)?;
                f.seek(std::io::SeekFrom::Start(skip))?;
                Box::new(f)
            }
        })
    }

    /// How it is written. The same as [`decode`], a piece at a time.
    fn text(&self) -> Result<Text<'_>> {
        let mut from = self.raw(0)?;
        let mut piece = vec![0; 1 << 16];
        let (mut first, mut utf8, mut nul, mut blank) = (true, true, false, true);
        let mut left: Vec<u8> = vec![];
        loop {
            let n = from.read(&mut piece)?;
            let now = &piece[..n];
            if first {
                if now.starts_with(b"PK\x03\x04") || now.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
                    bail!("this is an Excel or ZIP file and not a text file");
                }
                if let Some((encoding, skip)) = encoding_rs::Encoding::for_bom(now) {
                    return Ok(Text { of: self, encoding, skip: skip as u64, line: 0 });
                }
                first = false;
            }
            nul |= now.contains(&0);
            blank &= now.iter().all(u8::is_ascii_whitespace);
            if utf8 {
                // A letter can begin in one piece and end in the next.
                left.extend_from_slice(now);
                match std::str::from_utf8(&left) {
                    Ok(_) => left.clear(),
                    Err(e) if e.error_len().is_none() && n > 0 => {
                        left.drain(..e.valid_up_to());
                    }
                    Err(_) => utf8 = false,
                }
            }
            if n == 0 {
                break;
            }
        }
        if nul {
            bail!("this is not a text file");
        }
        if blank {
            bail!("the file is empty");
        }
        // Files that are not UTF-8 come from Excel on Windows nearly always.
        Ok(Text { of: self, encoding: if utf8 { encoding_rs::UTF_8 } else { encoding_rs::WINDOWS_1252 }, skip: 0, line: 0 })
    }
}

struct Text<'a> {
    of: &'a Input,
    encoding: &'static encoding_rs::Encoding,
    /// The mark at its start that says how it is written.
    skip: u64,
    /// The length of a first line that is no part of the table.
    line: u64,
}

impl<'a> Text<'a> {
    fn open(&self) -> Result<Box<dyn Read + 'a>> {
        let raw = self.of.raw(self.skip)?;
        let mut text: Box<dyn Read + 'a> = if self.encoding == encoding_rs::UTF_8 {
            raw
        } else {
            Box::new(Decoding { from: raw, decoder: self.encoding.new_decoder_without_bom_handling(), name: self.encoding.name(), raw: vec![0; 1 << 16], text: vec![], at: 0, done: false })
        };
        std::io::copy(&mut text.by_ref().take(self.line), &mut std::io::sink())?;
        Ok(text)
    }
    fn records(&self, delimiter: u8) -> Result<csv::StringRecordsIntoIter<Box<dyn Read + 'a>>> {
        Ok(csv::ReaderBuilder::new().delimiter(delimiter).has_headers(false).flexible(true).buffer_capacity(1 << 16).from_reader(self.open()?).into_records())
    }
}

/// Text in another encoding, read as UTF-8.
struct Decoding<'a> {
    from: Box<dyn Read + 'a>,
    decoder: encoding_rs::Decoder,
    name: &'static str,
    raw: Vec<u8>,
    text: Vec<u8>,
    at: usize,
    done: bool,
}

impl Read for Decoding<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.text.len() && !self.done {
            let n = self.from.read(&mut self.raw)?;
            self.done = n == 0;
            self.text.resize(self.decoder.max_utf8_buffer_length(n).unwrap_or(n * 3 + 16), 0);
            let (_, _, written, broken) = self.decoder.decode_to_utf8(&self.raw[..n], &mut self.text, self.done);
            self.text.truncate(written);
            self.at = 0;
            let odd = |what: String| std::io::Error::new(std::io::ErrorKind::InvalidData, what);
            if broken {
                return Err(odd(format!("the file is not valid {}", self.name)));
            }
            if self.text.contains(&0) {
                return Err(odd("this is not a text file".into()));
            }
        }
        let n = out.len().min(self.text.len() - self.at);
        out[..n].copy_from_slice(&self.text[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// The separator that splits most of the first lines into the same number of values.
fn delimiter(text: &Text) -> Result<u8> {
    // The first of equals wins.
    let mut best = (b',', (0, 0));
    for d in *b",;\t|" {
        let widths: Vec<usize> = text.records(d)?.take(200).map_while(|r| r.ok()).map(|r| r.len()).collect();
        let first = widths.first().copied().unwrap_or(0);
        let s = if first < 2 { (0, 0) } else { (widths.iter().filter(|w| **w == first).count() * 1000 / widths.len(), first) };
        if s > best.1 {
            best = (d, s);
        }
    }
    Ok(best.0)
}

fn whole(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    // A leading zero is part of a code, such as a postcode.
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'))
}

/// Digits in groups of three: 1.234.567.
fn grouped(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    let mut parts = s.split('.');
    parts.next().is_some_and(|p| (1..=3).contains(&p.len()) && whole(p)) && s.contains('.') && parts.all(|p| p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()))
}

fn number(s: &str) -> Option<f64> {
    match s.split_once('.') {
        // Above 2^53 a number would lose digits.
        None => whole(s).then(|| s.parse::<i64>().ok()).flatten().filter(|n| n.unsigned_abs() <= 1 << 53).map(|n| n as f64),
        Some((a, b)) => {
            let (digits, exponent) = b.split_once(['e', 'E']).map_or((b, None), |(d, e)| (d, Some(e)));
            let ok = whole(a)
                && !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
                && exponent.is_none_or(|e| {
                    let e = e.strip_prefix(['+', '-']).unwrap_or(e);
                    !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit())
                });
            ok.then(|| s.parse().ok()).flatten().filter(|n: &f64| n.is_finite())
        }
    }
}

/// 1234,56 and 1.234,56, as much of Europe writes them.
fn comma_number(s: &str) -> Option<f64> {
    let (a, b) = s.split_once(',').map_or((s, None), |(a, b)| (a, Some(b)));
    let plain = if grouped(a) { a.replace('.', "") } else { a.to_string() };
    if !whole(&plain) || b.is_some_and(|b| b.is_empty() || !b.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    number(&b.map_or(plain.clone(), |b| format!("{plain}.{b}")))
}

/// 2026-03-01 or 1.3.2026. With slashes the order of day and month is a guess, so those stay text.
fn date(s: &str) -> Option<NaiveDate> {
    let digits = |p: &str, n: std::ops::RangeInclusive<usize>| (n.contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit())).then(|| p.parse::<u32>().ok()).flatten();
    let split = |c| {
        let mut p = s.split(c);
        let r = (p.next()?, p.next()?, p.next()?);
        p.next().is_none().then_some(r)
    };
    if let Some((y, m, d)) = split('-') {
        return NaiveDate::from_ymd_opt(digits(y, 4..=4)? as i32, digits(m, 2..=2)?, digits(d, 2..=2)?);
    }
    let (d, m, y) = split('.')?;
    NaiveDate::from_ymd_opt(digits(y, 4..=4)? as i32, digits(m, 1..=2)?, digits(d, 1..=2)?)
}

fn timestamp(s: &str) -> Option<i64> {
    let (d, t) = s.split_once(['T', ' '])?;
    let day = date(d)?;
    let t = ["%H:%M:%S%.f", "%H:%M"].iter().find_map(|f| chrono::NaiveTime::parse_from_str(t, f).ok())?;
    Some(NaiveDateTime::new(day, t).and_utc().timestamp_micros())
}

fn moment(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s).ok().or_else(|| DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f%#z").ok()).map(|t| t.timestamp_micros())
}

fn boolean(s: &str) -> Option<bool> {
    if s.eq_ignore_ascii_case("true") {
        Some(true)
    } else if s.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// The types all values of a column still fit.
struct Fit {
    seen: bool,
    integer: bool,
    number: bool,
    comma: bool,
    /// A value was written with a decimal comma.
    has_comma: bool,
    grouped: bool,
    boolean: bool,
    date: bool,
    timestamp: bool,
    moment: bool,
}

impl Fit {
    fn new(comma: bool) -> Fit {
        Fit { seen: false, integer: true, number: true, comma, has_comma: false, grouped: true, boolean: true, date: true, timestamp: true, moment: true }
    }

    fn see(&mut self, v: &str) {
        self.seen = true;
        self.integer &= whole(v) && v.parse::<i64>().is_ok();
        self.number = self.number && number(v).is_some();
        if self.comma {
            self.comma = comma_number(v).is_some();
            self.has_comma |= v.contains(',');
        }
        self.grouped = self.grouped && (grouped(v) || whole(v));
        self.boolean = self.boolean && boolean(v).is_some();
        self.date = self.date && date(v).is_some();
        self.timestamp = self.timestamp && timestamp(v).is_some();
        self.moment = self.moment && moment(v).is_some();
    }

    /// The type, and whether its numbers use a decimal comma. In a file that does so elsewhere,
    /// 1.234 is a thousand and more.
    fn kind(&self, comma_file: bool) -> (Kind, bool) {
        match self {
            f if !f.seen => (Kind::Text, false),
            f if f.integer => (Kind::Integer, false),
            f if f.comma && (f.has_comma || (comma_file && f.grouped)) => (Kind::Number, true),
            f if f.number => (Kind::Number, false),
            f if f.boolean => (Kind::Boolean, false),
            f if f.date => (Kind::Date, false),
            f if f.timestamp => (Kind::Timestamp, false),
            f if f.moment => (Kind::Moment, false),
            _ => (Kind::Text, false),
        }
    }
}

fn column(kind: Kind, comma: bool, cells: &[Option<String>]) -> ArrayRef {
    let v = || cells.iter().map(|c| c.as_deref().map(str::trim));
    let epoch = NaiveDate::default();
    match kind {
        Kind::Text => Arc::new(cells.iter().map(|c| c.as_deref()).collect::<StringArray>()),
        Kind::Integer => Arc::new(v().map(|c| c?.parse().ok()).collect::<Int64Array>()),
        Kind::Number => Arc::new(v().map(|c| if comma { comma_number(c?) } else { number(c?) }).collect::<Float64Array>()),
        Kind::Boolean => Arc::new(v().map(|c| boolean(c?)).collect::<BooleanArray>()),
        Kind::Date => Arc::new(v().map(|c| Some(date(c?)?.signed_duration_since(epoch).num_days() as i32)).collect::<Date32Array>()),
        Kind::Timestamp => Arc::new(v().map(|c| timestamp(c?)).collect::<TimestampMicrosecondArray>()),
        Kind::Moment => Arc::new(v().map(|c| moment(c?)).collect::<TimestampMicrosecondArray>().with_timezone("UTC")),
    }
}

/// Reads a CSV and writes it as Parquet to `to`. The file is gone through a few times instead of
/// being kept, so its size does not matter.
pub fn convert(from: &Input, to: &Path) -> Result<Parsed> {
    let mut text = from.text()?;
    // Excel names the separator in a line of its own.
    let mut first = vec![];
    BufReader::new(text.open()?.take(64)).read_until(b'\n', &mut first)?;
    let named = std::str::from_utf8(&first).ok().and_then(|l| l.trim().trim_matches('"').strip_prefix("sep=")).filter(|s| s.len() == 1).map(|s| s.as_bytes()[0]);
    if named.is_some() {
        text.line = first.len() as u64;
    }
    let skipped = u64::from(named.is_some());
    let delimiter = match named {
        Some(d) => d,
        None => delimiter(&text)?,
    };

    let mut records = text.records(delimiter)?;
    let header = records.next().ok_or_else(|| anyhow!("the file has no line with column names"))??;
    let mut fits: Vec<Fit> = header.iter().map(|_| Fit::new(delimiter != b',')).collect();
    let mut rows = 0u64;
    for r in records {
        let r = r?;
        if r.len() < header.len() || r.iter().skip(header.len()).any(|v| !v.trim().is_empty()) {
            bail!("line {} has {} values, but the first line names {} columns", r.position().map_or(0, |p| p.line()) + skipped, r.len(), header.len());
        }
        rows += 1;
        for (f, v) in fits.iter_mut().zip(r.iter()) {
            let v = v.trim();
            if !v.is_empty() {
                f.see(v);
            }
        }
    }

    let comma_file = fits.iter().any(|f| f.comma && f.has_comma);
    let mut taken = HashSet::new();
    let mut columns = vec![];
    // Position in the file, type and decimal comma of each column that is kept.
    let mut read = vec![];
    for (i, (name, fit)) in header.iter().zip(&fits).enumerate() {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() && !fit.seen {
            continue; // an empty column at the edge of a sheet
        }
        let name = unique(&mut taken, &if name.is_empty() { format!("column_{}", i + 1) } else { name });
        let (kind, comma) = fit.kind(comma_file);
        columns.push(CsvColumn { name, kind });
        read.push((i, kind, comma));
    }
    if columns.is_empty() {
        bail!("the first line has no column names");
    }

    let schema = Arc::new(Schema::new(columns.iter().map(|c| Field::new(&c.name, c.kind.arrow(), true)).collect::<Vec<_>>()));
    let mut writer = writer(to, &schema)?;
    let batch = (CELLS / read.len()).clamp(1, BATCH);
    let mut cells: Vec<Vec<Option<String>>> = vec![vec![]; read.len()];
    let mut flush = |cells: &mut Vec<Vec<Option<String>>>| -> Result<()> {
        let arrays = read.iter().zip(cells.iter()).map(|((_, kind, comma), c)| column(*kind, *comma, c)).collect();
        writer.write(&RecordBatch::try_new(schema.clone(), arrays)?)?;
        if writer.in_progress_size() > PART {
            writer.flush()?;
        }
        cells.iter_mut().for_each(Vec::clear);
        Ok(())
    };
    for r in text.records(delimiter)?.skip(1) {
        let r = r?;
        for (c, (i, ..)) in cells.iter_mut().zip(&read) {
            c.push(r.get(*i).filter(|v| !v.trim().is_empty()).map(str::to_string));
        }
        if cells[0].len() >= batch {
            flush(&mut cells)?;
        }
    }
    if !cells[0].is_empty() {
        flush(&mut cells)?;
    }
    writer.close()?;
    Ok(Parsed { columns, rows })
}

fn writer(to: &Path, schema: &Arc<Schema>) -> Result<ArrowWriter<std::fs::File>> {
    let small = WriterProperties::builder().set_compression(Compression::SNAPPY).build();
    Ok(ArrowWriter::try_new(std::fs::File::create(to)?, schema.clone(), Some(small))?)
}

/// The kind of values that hold these without loss, or as every source is read: decimals as
/// numbers, and what has no kind of its own as text.
fn kind_of(t: &DataType) -> Kind {
    match t {
        DataType::Int8 | DataType::Int16 | DataType::Int32 | DataType::Int64 | DataType::UInt8 | DataType::UInt16 | DataType::UInt32 => Kind::Integer,
        DataType::Float16 | DataType::Float32 | DataType::Float64 | DataType::Decimal32(..) | DataType::Decimal64(..) | DataType::Decimal128(..) | DataType::Decimal256(..) => Kind::Number,
        DataType::Boolean => Kind::Boolean,
        DataType::Date32 | DataType::Date64 => Kind::Date,
        DataType::Timestamp(_, None) => Kind::Timestamp,
        DataType::Timestamp(_, Some(_)) => Kind::Moment,
        DataType::Dictionary(_, of) => kind_of(of),
        _ => Kind::Text,
    }
}

/// Names that no other column has, also where case does not count.
fn unique(taken: &mut HashSet<String>, name: &str) -> String {
    let (mut out, mut n) = (name.to_string(), 2);
    while !taken.insert(out.to_lowercase()) {
        out = format!("{name}_{n}");
        n += 1;
    }
    out
}

/// Reads a Parquet file and writes it with the types that uploaded tables have.
fn convert_parquet(from: &Path, to: &Path) -> Result<Parsed> {
    use datafusion::arrow::array::Array;
    use datafusion::arrow::compute::cast;
    use datafusion::arrow::util::display::{ArrayFormatter, FormatOptions};
    let damaged = "this Parquet file cannot be read";
    let read = ParquetRecordBatchReaderBuilder::try_new(std::fs::File::open(from)?).context(damaged)?;
    let mut taken = HashSet::new();
    let columns: Vec<CsvColumn> = read
        .schema()
        .fields()
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let name = f.name().split_whitespace().collect::<Vec<_>>().join(" ");
            CsvColumn { name: unique(&mut taken, if name.is_empty() { format!("column_{}", i + 1) } else { name }.as_str()), kind: kind_of(f.data_type()) }
        })
        .collect();
    if columns.is_empty() {
        bail!("the file has no columns");
    }
    let schema = Arc::new(Schema::new(columns.iter().map(|c| Field::new(&c.name, c.kind.arrow(), true)).collect::<Vec<_>>()));
    let mut writer = writer(to, &schema)?;
    let mut rows = 0;
    for b in read.with_batch_size((CELLS / columns.len()).clamp(1, BATCH)).build().context(damaged)? {
        let b = b.context(damaged)?;
        rows += b.num_rows() as u64;
        let arrays = b
            .columns()
            .iter()
            .zip(&columns)
            .map(|(a, c)| -> Result<ArrayRef> {
                let is = a.data_type();
                let plain = matches!(is, DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View | DataType::Dictionary(..));
                if c.kind != Kind::Text || plain {
                    return Ok(cast(a, &c.kind.arrow())?);
                }
                // A list, a structure or bytes: as they are written.
                let show = ArrayFormatter::try_new(a, &FormatOptions::default())?;
                Ok(Arc::new((0..a.len()).map(|i| (!a.is_null(i)).then(|| show.value(i).to_string())).collect::<StringArray>()))
            })
            .collect::<Result<Vec<_>>>()?;
        writer.write(&RecordBatch::try_new(schema.clone(), arrays)?)?;
        if writer.in_progress_size() > PART {
            writer.flush()?;
        }
    }
    writer.close()?;
    Ok(Parsed { columns, rows })
}

/// What became of a file that was read.
pub enum Taken {
    Table {
        parsed: Parsed,
        form: Form,
        sheet: Option<String>,
    },
    /// One of these sheets has to be chosen.
    Which(Vec<String>),
}

/// Reads a file of any form that can be uploaded. `before`: the sheet the table was made from.
pub fn take(from: &Path, to: &Path, sheet: Option<&str>, before: Option<&str>) -> Result<Taken> {
    let form = Form::of(from)?;
    if sheet.is_some() && form != Form::Workbook {
        bail!("only an Excel file has sheets");
    }
    let (parsed, sheet) = match form {
        Form::Text => (convert(&Input::File(from.into()), to)?, None),
        Form::Parquet => (convert_parquet(from, to)?, None),
        Form::Workbook => {
            let mut book = Workbook::open(from)?;
            let all = book.sheets()?;
            let has = |name: &&str| all.iter().any(|s| s == name);
            let chosen = match (sheet, before.filter(has), all.as_slice()) {
                (Some(s), ..) if has(&s) => s.to_string(),
                (Some(s), ..) => bail!("the workbook has no sheet called {s} with something in it"),
                (None, Some(b), _) => b.to_string(),
                (None, None, []) => bail!("the workbook has no sheet with something in it"),
                (None, None, [one]) => one.clone(),
                (None, None, _) => return Ok(Taken::Which(all)),
            };
            let mut text = tempfile::NamedTempFile::new_in(to.parent().unwrap_or(Path::new(".")))?;
            book.write(&chosen, &mut std::io::BufWriter::new(text.as_file_mut()))?;
            (convert(&Input::File(text.path().into()), to)?, Some(chosen))
        }
    };
    Ok(Taken::Table { parsed, form, sheet })
}

pub fn table_name(file: &str) -> String {
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let mut out = String::new();
    for c in stem.chars().flat_map(char::to_lowercase) {
        match c {
            'ä' => out.push_str("ae"),
            'ö' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'ß' => out.push_str("ss"),
            c if c.is_ascii_alphanumeric() => out.push(c),
            _ if !out.ends_with('_') => out.push('_'),
            _ => {}
        }
    }
    let name: String = out.trim_matches('_').chars().take(60).collect();
    match name.chars().next() {
        None => "table".into(),
        Some(c) if c.is_ascii_digit() => format!("t_{name}"),
        _ => name,
    }
}

pub fn manifest(root: &Path) -> Result<BTreeMap<String, StoredFile>> {
    match std::fs::read(root.join(MANIFEST)) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| format!("{MANIFEST} of the uploaded files cannot be read")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.into()),
    }
}

pub fn save_manifest(root: &Path, files: &BTreeMap<String, StoredFile>) -> Result<()> {
    let new = root.join(format!("{MANIFEST}.new"));
    std::fs::write(&new, serde_json::to_vec_pretty(files)?)?;
    Ok(std::fs::rename(new, root.join(MANIFEST))?)
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &[u8]) -> Result<(Vec<(String, Kind)>, u64)> {
        let dir = tempfile::tempdir()?;
        let p = convert(&Input::Bytes(text.to_vec()), &dir.path().join("t.parquet"))?;
        // The same from a file.
        std::fs::write(dir.path().join("t.csv"), text)?;
        let again = convert(&Input::File(dir.path().join("t.csv")), &dir.path().join("u.parquet"))?;
        assert_eq!((&p.columns, p.rows), (&again.columns, again.rows));
        Ok((p.columns.into_iter().map(|c| (c.name, c.kind)).collect(), p.rows))
    }
    fn of(text: &str) -> Vec<Kind> {
        kinds(text.as_bytes()).unwrap().0.into_iter().map(|(_, k)| k).collect()
    }

    #[test]
    fn types_come_from_every_value() {
        use Kind::*;
        assert_eq!(
            of(
                "id,zip,price,on,day,at,z,mixed,none\n1,01067,1.5,true,2026-03-01,2026-03-01 10:00,2026-03-01T10:00:00Z,1,\n-2,99999,2,FALSE,2026-12-31,2026-03-01T10:00:01.5,2026-03-01T10:00:00+02:00,x,\n"
            ),
            [Integer, Text, Number, Boolean, Date, Timestamp, Moment, Text, Text]
        );
        // Codes that look like numbers with an exponent, ids too long for a number, and dates that could be read two ways.
        assert_eq!(of("a,b,c,d\n1E5,12345678901234567890,01/02/2026,2026-02-30\n"), [Text; 4]);
        assert_eq!(of("a,b\n9007199254740993,1.5e3\n1.5,2\n"), [Text, Number]);
    }

    #[test]
    fn european_files_are_understood() {
        use Kind::*;
        assert_eq!(of("n;betrag;menge;tag\n1;1.234,50;1.000;1.3.2026\n2;-3,5;12;31.12.2026\n"), [Integer, Number, Number, Date]);
        assert_eq!((comma_number("1.234,50"), comma_number("1.000"), comma_number("-3,5"), comma_number("1.23,5")), (Some(1234.5), Some(1000.0), Some(-3.5), None));
        // Without a decimal comma anywhere, a dot is a decimal point.
        assert_eq!((of("a;b\n1.234;x\n"), number("1.234")), (vec![Number, Text], Some(1.234)));
        // Windows-1252, UTF-16 and the separator line of Excel.
        let (c, _) = kinds(b"stra\xdfe;ort\na;b\n").unwrap();
        assert_eq!(c[0].0, "straße");
        let wide: Vec<u8> = [0xFF, 0xFE].into_iter().chain("a\tb\n1\t2\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(kinds(&wide).unwrap().0.len(), 2);
        assert_eq!(kinds(b"sep=|\r\na|b\r\n1|2\r\n").unwrap(), (vec![("a".into(), Integer), ("b".into(), Integer)], 1));
    }

    #[test]
    fn letters_may_be_cut_anywhere() {
        // Longer than one piece that is read, with letters of two and three bytes on its edge.
        for shift in 0..3 {
            let text = format!("a{};b\n", "x".repeat(shift)) + &"äöü€;ß\n".repeat(20_000);
            assert_eq!(kinds(text.as_bytes()).unwrap().1, 20_000);
            let wide: Vec<u8> = [0xFE, 0xFF].into_iter().chain(text.encode_utf16().flat_map(u16::to_be_bytes)).collect();
            assert_eq!(kinds(&wide).unwrap().1, 20_000);
        }
        let (old, ..) = encoding_rs::WINDOWS_1252.encode("ort;straße\n");
        let old = [&old[..], &"x;y\n".repeat(20_000).into_bytes(), b"K\xf6ln;z\n"].concat();
        assert_eq!(kinds(&old).unwrap(), (vec![("ort".into(), Kind::Text), ("straße".into(), Kind::Text)], 20_001));
        assert!(kinds(&[0xFF, 0xFE, b'a', 0, 0, 0, b'\n', 0]).unwrap_err().to_string().contains("not a text file"));
    }

    #[test]
    fn a_file_has_as_many_columns_as_it_has() {
        let line = |f: &dyn Fn(usize) -> String| (0..5000).map(f).collect::<Vec<_>>().join(",");
        let text = format!("{}\n{}\n{}\n", line(&|i| format!("c{i}")), line(&|i| i.to_string()), line(&|i| format!("x{i}")));
        let (columns, rows) = kinds(text.as_bytes()).unwrap();
        assert_eq!((columns.len(), rows, columns[4999].clone()), (5000, 2, ("c4999".into(), Kind::Text)));
    }

    #[test]
    fn names_and_shapes() {
        let (c, rows) = kinds(b"\xEF\xBB\xBFName,name,,\"two\nlines\",\nx,y,3,\"a,\"\"b\"\"\",\n").unwrap();
        assert_eq!((c.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), rows), (vec!["Name", "name_2", "column_3", "two lines"], 1));
        assert_eq!(kinds(b"only\n1\n2\n").unwrap().1, 2);
        assert_eq!(kinds(b"a,b\n").unwrap().1, 0);
        let error = |b: &[u8]| kinds(b).unwrap_err().to_string();
        assert_eq!(error(b"a,b\n1,2\n3\n"), "line 3 has 1 values, but the first line names 2 columns");
        assert!(error(b"PK\x03\x04rest").contains("not a text file"));
        assert!(error(b" \n").contains("empty"));
        assert_eq!(["Bestellungen März 2026.csv", "2026.csv", "é.csv", "a/b"].map(table_name), ["bestellungen_maerz_2026".to_string(), "t_2026".into(), "table".into(), "a_b".into()]);
    }
}
