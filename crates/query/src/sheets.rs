//! Excel workbooks (.xlsx, .xlsm). A sheet is written out as the CSV that Excel itself would save,
//! except that days are written unmistakably and numbers with all of their digits. From there on
//! it is read like every other CSV, so that both give the same table.

use anyhow::{Context, Result, anyhow, bail};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::path::Path;

/// Excel has no more columns than this.
const COLUMNS: usize = 16_384;

type Part<'a> = Reader<BufReader<Box<dyn Read + 'a>>>;

pub struct Workbook {
    zip: zip::ZipArchive<File>,
    /// The name of each sheet that is not hidden, and where it is.
    sheets: Vec<(String, String)>,
    /// What each style makes of a number.
    styles: Vec<Shown>,
    /// Days are counted from 1904, as on an old Mac.
    from_1904: bool,
    shared: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Number,
    Day,
    Time,
}

fn attribute(e: &BytesStart, name: &str) -> Result<Option<String>> {
    Ok(match e.try_get_attribute(name)? {
        Some(a) => Some(a.normalized_value(XmlVersion::Implicit1_0)?.into_owned()),
        None => None,
    })
}

/// The text of an event, if it has any.
fn text(e: &Event) -> Result<Option<String>> {
    Ok(match e {
        Event::Text(t) => Some(t.to_string()),
        Event::CData(t) => Some(t.to_string()),
        Event::GeneralRef(r) => Some(match r.resolve_char_ref()? {
            Some(c) => c.to_string(),
            None => quick_xml::escape::resolve_predefined_entity(r).ok_or_else(|| anyhow!("the workbook uses an entity that Excel does not write"))?.to_string(),
        }),
        _ => None,
    })
}

/// What a number format shows. Built-in ones have a number, others are written out.
fn shown(id: usize, formats: &HashMap<usize, String>) -> Shown {
    match (id, formats.get(&id)) {
        (_, Some(f)) => {
            let (mut plain, mut quoted, mut bracket, mut skip) = (String::new(), false, false, false);
            // Only the first part, for numbers above 0, counts.
            for c in f.chars() {
                match c {
                    _ if skip => skip = false,
                    '"' => quoted = !quoted,
                    _ if quoted => {}
                    '\\' | '_' | '*' => skip = true,
                    '[' => bracket = true,
                    ']' => bracket = false,
                    _ if bracket => {}
                    ';' => break,
                    c => plain.push(c.to_ascii_lowercase()),
                }
            }
            if plain.contains("general") {
                return Shown::Number;
            }
            match (plain.contains(['y', 'd']) || plain.contains("mmm"), plain.contains(['h', 's'])) {
                (true, _) => Shown::Day,
                (false, true) => Shown::Time,
                _ => Shown::Number,
            }
        }
        (14..=17 | 22 | 27..=31 | 34..=36 | 50..=58, None) => Shown::Day,
        (18..=21 | 32 | 33 | 45..=47, None) => Shown::Time,
        _ => Shown::Number,
    }
}

/// Letters of a cell such as `BC12` as a number from 0.
fn column(cell: &str) -> Option<usize> {
    let letters: Vec<u8> = cell.bytes().take_while(u8::is_ascii_alphabetic).collect();
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    Some(letters.iter().fold(0, |n, b| n * 26 + (b.to_ascii_uppercase() - b'A') as usize + 1) - 1)
}

#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Text(String),
    /// Seconds since 1970, and whether it has a time of day.
    Day(i64, bool),
}

impl Workbook {
    pub fn is_one(file: &Path) -> bool {
        File::open(file).ok().and_then(|f| zip::ZipArchive::new(f).ok()).is_some_and(|z| z.index_for_name("xl/workbook.xml").is_some())
    }

    pub fn open(file: &Path) -> Result<Workbook> {
        let zip = zip::ZipArchive::new(File::open(file)?).context("this workbook is damaged")?;
        let mut w = Workbook { zip, sheets: vec![], styles: vec![], from_1904: false, shared: vec![] };
        let mut places: HashMap<String, String> = HashMap::new();
        w.each("xl/_rels/workbook.xml.rels", |e, _| {
            if let Event::Start(e) | Event::Empty(e) = e
                && e.local_name().as_ref() == "Relationship"
                && let (Some(id), Some(to)) = (attribute(e, "Id")?, attribute(e, "Target")?)
            {
                places.insert(
                    id,
                    match to.strip_prefix('/') {
                        Some(whole) => whole.into(),
                        None => format!("xl/{to}"),
                    },
                );
            }
            Ok(())
        })?;
        let (mut sheets, mut from_1904) = (vec![], false);
        w.each("xl/workbook.xml", |e, _| {
            let (Event::Start(e) | Event::Empty(e)) = e else { return Ok(()) };
            match e.local_name().as_ref() {
                "workbookPr" => from_1904 = matches!(attribute(e, "date1904")?.as_deref(), Some("1" | "true")),
                "sheet" if attribute(e, "state")?.is_none_or(|s| s == "visible") => {
                    let id = match attribute(e, "r:id")? {
                        Some(id) => Some(id),
                        None => e.attributes().flatten().find(|a| a.key.local_name().as_ref() == "id").and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok().map(|v| v.into_owned())),
                    };
                    // A sheet with only a chart is none with rows.
                    if let (Some(name), Some(at)) = (attribute(e, "name")?, id.and_then(|id| places.get(&id)).filter(|p| p.contains("worksheets"))) {
                        sheets.push((name, at.clone()));
                    }
                }
                _ => {}
            }
            Ok(())
        })?;
        (w.sheets, w.from_1904) = (sheets, from_1904);
        if w.zip.index_for_name("xl/styles.xml").is_some() {
            let (mut formats, mut cells, mut styles) = (HashMap::new(), false, vec![]);
            w.each("xl/styles.xml", |e, _| {
                match e {
                    Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                        "numFmt" => {
                            if let (Some(id), Some(code)) = (attribute(e, "numFmtId")?, attribute(e, "formatCode")?) {
                                formats.insert(id.parse()?, code);
                            }
                        }
                        "cellXfs" => cells = true,
                        "xf" if cells => styles.push(attribute(e, "numFmtId")?.and_then(|n| n.parse().ok()).unwrap_or(0)),
                        _ => {}
                    },
                    Event::End(e) if e.local_name().as_ref() == "cellXfs" => cells = false,
                    _ => {}
                }
                Ok(())
            })?;
            w.styles = styles.into_iter().map(|id| shown(id, &formats)).collect();
        }
        Ok(w)
    }

    /// The sheets that hold something, in their order.
    pub fn sheets(&mut self) -> Result<Vec<String>> {
        let all = self.sheets.clone();
        let mut out = vec![];
        for (name, at) in all {
            let mut any = false;
            self.each(&at, |e, stop| {
                if let Event::Start(e) = e
                    && matches!(e.local_name().as_ref(), "v" | "is")
                {
                    any = true;
                    *stop = true;
                }
                Ok(())
            })?;
            if any {
                out.push(name)
            }
        }
        Ok(out)
    }

    fn part(&mut self, name: &str) -> Result<Part<'_>> {
        let part = self.zip.by_name(name).with_context(|| format!("the workbook has no {name}"))?;
        Ok(Reader::from_reader(BufReader::with_capacity(1 << 16, Box::new(part))))
    }

    fn each(&mut self, name: &str, mut see: impl FnMut(&Event, &mut bool) -> Result<()>) -> Result<()> {
        let mut part = self.part(name)?;
        let (mut buffer, mut stop) = (vec![], false);
        while !stop {
            buffer.clear();
            match part.read_event_into(&mut buffer).with_context(|| format!("{name} of the workbook is damaged"))? {
                Event::Eof => break,
                Event::DocType(_) => bail!("the workbook has a document type, which Excel does not write"),
                e => see(&e, &mut stop)?,
            }
        }
        Ok(())
    }

    /// Texts are kept once for the whole workbook.
    fn read_shared(&mut self) -> Result<()> {
        if !self.shared.is_empty() || self.zip.index_for_name("xl/sharedStrings.xml").is_none() {
            return Ok(());
        }
        let (mut all, mut now, mut within, mut spoken, mut bytes) = (vec![], String::new(), false, false, 0);
        let most = crate::limits::memory() / 4;
        self.each("xl/sharedStrings.xml", |e, _| {
            match e {
                Event::Start(e) => match e.local_name().as_ref() {
                    "si" => now.clear(),
                    "t" => within = !spoken,
                    "rPh" => spoken = true,
                    _ => {}
                },
                Event::Empty(e) if e.local_name().as_ref() == "si" => all.push(String::new()),
                Event::End(e) => match e.local_name().as_ref() {
                    "t" => within = false,
                    "rPh" => spoken = false,
                    "si" => {
                        bytes += now.len() + 24;
                        if bytes > most {
                            bail!("the texts of this workbook need more memory than this server may use (INVARIANT_MEMORY_MB). Save the sheet as CSV and upload that");
                        }
                        all.push(std::mem::take(&mut now));
                    }
                    _ => {}
                },
                e if within => now.extend(text(e)?),
                _ => {}
            }
            Ok(())
        })?;
        self.shared = all;
        Ok(())
    }

    /// Goes through the rows that hold something: the number of each and its cells by column.
    fn rows(&mut self, at: &str, mut see: impl FnMut(usize, &BTreeMap<usize, Cell>) -> Result<()>) -> Result<()> {
        self.read_shared()?;
        let (shared, styles, from_1904) = (std::mem::take(&mut self.shared), self.styles.clone(), self.from_1904);
        let (mut line, mut next, mut row) = (0, 0, BTreeMap::new());
        let (mut kind, mut style, mut value, mut within, mut spoken) = (String::new(), Shown::Number, String::new(), false, false);
        let done = self.each(at, |e, stop| {
            match e {
                Event::Start(s) | Event::Empty(s) => match s.local_name().as_ref() {
                    "row" => {
                        line = attribute(s, "r")?.and_then(|r| r.parse().ok()).unwrap_or(line + 1);
                        next = 0;
                        row.clear();
                    }
                    "c" => {
                        next = attribute(s, "r")?.as_deref().and_then(column).unwrap_or(next);
                        if next >= COLUMNS {
                            bail!("a cell in line {line} is beyond the last column of Excel");
                        }
                        kind = attribute(s, "t")?.unwrap_or_default();
                        style = attribute(s, "s")?.and_then(|s| s.parse::<usize>().ok()).and_then(|s| styles.get(s).copied()).unwrap_or(Shown::Number);
                        value.clear();
                        if matches!(e, Event::Empty(_)) {
                            next += 1
                        }
                    }
                    "v" | "t" if matches!(e, Event::Start(_)) => within = !spoken,
                    "rPh" => spoken = matches!(e, Event::Start(_)),
                    _ => {}
                },
                Event::End(e) => match e.local_name().as_ref() {
                    "v" | "t" => within = false,
                    "rPh" => spoken = false,
                    "c" => {
                        if let Some(c) = cell(&kind, style, &value, &shared, from_1904)? {
                            row.insert(next, c);
                        }
                        next += 1;
                    }
                    "row" if !row.is_empty() => see(line, &row)?,
                    "sheetData" => *stop = true,
                    _ => {}
                },
                e if within => value.extend(text(e)?),
                _ => {}
            }
            Ok(())
        });
        self.shared = shared;
        done
    }

    /// Writes a sheet as CSV. Its first line that holds something has the names of the columns.
    pub fn write(&mut self, sheet: &str, to: &mut impl Write) -> Result<()> {
        let at = self.sheets.iter().find(|s| s.0 == sheet).map(|s| s.1.clone()).ok_or_else(|| anyhow!("the workbook has no sheet called {sheet}"))?;
        // A column with one time of day has one everywhere.
        let (mut timed, mut width) = (HashSet::new(), 0);
        self.rows(&at, |_, row| {
            width = width.max(row.keys().next_back().map_or(0, |c| c + 1));
            timed.extend(row.iter().filter(|(_, c)| matches!(c, Cell::Day(_, true))).map(|(i, _)| *i));
            Ok(())
        })?;
        let mut out = csv::Writer::from_writer(to);
        self.rows(&at, |_, row| {
            let cells = (0..width).map(|i| match row.get(&i) {
                None => String::new(),
                Some(Cell::Text(t)) => t.clone(),
                Some(Cell::Day(s, _)) => chrono::DateTime::from_timestamp(*s, 0).map(|t| t.format(if timed.contains(&i) { "%Y-%m-%d %H:%M:%S" } else { "%Y-%m-%d" }).to_string()).unwrap_or_default(),
            });
            Ok(out.write_record(cells)?)
        })?;
        Ok(out.flush()?)
    }
}

fn cell(kind: &str, style: Shown, value: &str, shared: &[String], from_1904: bool) -> Result<Option<Cell>> {
    let text = |t: &str| (!t.trim().is_empty()).then(|| Cell::Text(t.to_string()));
    Ok(match kind {
        "s" => text(shared.get(value.trim().parse::<usize>().unwrap_or(usize::MAX)).ok_or_else(|| anyhow!("the workbook is damaged: a text is missing"))?),
        // What Excel could not work out, such as #N/A.
        "e" => None,
        "b" => Some(Cell::Text(if value.trim() == "1" { "true" } else { "false" }.into())),
        "str" | "inlineStr" | "d" => text(value),
        _ if value.trim().is_empty() => None,
        _ => {
            let n: f64 = value.trim().parse().map_err(|_| anyhow!("the workbook has a number that cannot be read: {value}"))?;
            let seconds = (n * 86_400.0).round() as i64;
            match style {
                Shown::Time if (0.0..1.0).contains(&n) => Some(Cell::Text(format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60))),
                Shown::Day if (0.0..2_958_466.0).contains(&n) => {
                    // Excel believes that 1900 had a 29 February, its day 60.
                    let days = if from_1904 {
                        24_107
                    } else if n < 60.0 {
                        25_568
                    } else {
                        25_569
                    };
                    Some(Cell::Day(seconds - days * 86_400, seconds % 86_400 != 0))
                }
                _ => Some(Cell::Text(n.to_string())),
            }
        }
    })
}

/// What a file is, by its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Text,
    Workbook,
    Parquet,
}

impl Form {
    pub fn of(file: &Path) -> Result<Form> {
        let mut f = File::open(file)?;
        let mut first = [0; 4];
        let n = BufReader::new(&mut f).fill_buf().map(|b| {
            let n = b.len().min(4);
            first[..n].copy_from_slice(&b[..n]);
            n
        })?;
        f.rewind()?;
        Ok(match &first[..n] {
            b"PAR1" => Form::Parquet,
            b"PK\x03\x04" if Workbook::is_one(file) => Form::Workbook,
            b"PK\x03\x04" => bail!("this is a ZIP file or a workbook of another program. Save it as .xlsx or CSV and upload that"),
            [0xD0, 0xCF, 0x11, 0xE0] => bail!("this is an old Excel file (.xls), or one with a password. Save it as .xlsx without a password and upload that"),
            _ => Form::Text,
        })
    }

    pub fn ending(self) -> &'static str {
        match self {
            Form::Text => "csv",
            Form::Workbook => "xlsx",
            Form::Parquet => "parquet",
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A workbook as Excel writes it, with these sheets: name, state and rows as XML.
    pub(crate) fn workbook(sheets: &[(&str, &str, &str)], shared: &str, styles: &str) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        let mut put = |name: &str, body: String| {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n{body}").as_bytes()).unwrap();
        };
        let of = |f: &dyn Fn(usize, &(&str, &str, &str)) -> String| sheets.iter().enumerate().map(|(i, s)| f(i + 1, s)).collect::<String>();
        put(
            "xl/workbook.xml",
            format!(
                "<workbook xmlns=\"m\" xmlns:r=\"r\"><workbookPr/><sheets>{}</sheets></workbook>",
                of(&|i, s| format!("<sheet name=\"{}\" sheetId=\"{i}\" state=\"{}\" r:id=\"rId{i}\"/>", s.0, s.1))
            ),
        );
        put("xl/_rels/workbook.xml.rels", format!("<Relationships>{}</Relationships>", of(&|i, _| format!("<Relationship Id=\"rId{i}\" Target=\"worksheets/sheet{i}.xml\"/>"))));
        put("xl/styles.xml", format!("<styleSheet>{styles}</styleSheet>"));
        put("xl/sharedStrings.xml", format!("<sst>{shared}</sst>"));
        for (i, s) in sheets.iter().enumerate() {
            put(&format!("xl/worksheets/sheet{}.xml", i + 1), format!("<worksheet><sheetData>{}</sheetData></worksheet>", s.2))
        }
        z.finish().unwrap().into_inner()
    }

    const STYLES: &str = "<numFmts><numFmt numFmtId=\"164\" formatCode=\"[$-407]dd/mm/yyyy;@\"/><numFmt numFmtId=\"165\" formatCode=\"#,##0.00\\ &quot;days&quot;\"/></numFmts><cellStyleXfs><xf numFmtId=\"14\"/></cellStyleXfs><cellXfs><xf numFmtId=\"0\"/><xf numFmtId=\"14\"/><xf numFmtId=\"22\"/><xf numFmtId=\"164\"/><xf numFmtId=\"165\"/><xf numFmtId=\"20\"/></cellXfs>";

    #[test]
    fn a_sheet_says_what_excel_shows() {
        let shared = "<si><t>id</t></si><si><r><t>Stra</t></r><r><t>ße &amp; Ort</t></r><rPh><t>x</t></rPh></si><si><t>01067</t></si>";
        let rows = r#"<row r="2"><c r="B2" t="s"><v>0</v></c><c r="C2" t="s"><v>1</v></c><c r="D2" t="inlineStr"><is><t>on</t></is></c><c r="E2" t="str"><v>at</v></c><c r="F2" t="str"><v>n</v></c><c r="H2" t="str"><v>t</v></c></row>
            <row r="3"><c r="B3"><v>1</v></c><c r="C3" t="s"><v>2</v></c><c r="D3" s="1"><v>46082</v></c><c r="E3" s="2"><v>46082.5</v></c><c r="F3" s="4"><v>1.5E-3</v></c><c r="H3" s="5"><v>0.75</v></c></row>
            <row r="4"/><row r="5"><c r="B5"><v>9007199254740991</v></c><c r="C5" t="e"><v>#N/A</v></c><c r="D5" s="3"><v>59</v></c><c r="E5" s="2"><v>46083</v></c><c r="G5" s="1"/></row>"#;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("w.xlsx");
        std::fs::write(&file, workbook(&[("Umsatz", "visible", rows), ("Secret", "hidden", rows), ("Leer", "visible", "")], shared, STYLES)).unwrap();
        assert_eq!(Form::of(&file).unwrap(), Form::Workbook);
        let mut w = Workbook::open(&file).unwrap();
        assert_eq!(w.sheets().unwrap(), ["Umsatz"]);
        let mut out = vec![];
        w.write("Umsatz", &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), ",id,Straße & Ort,on,at,n,,t\n,1,01067,2026-03-01,2026-03-01 12:00:00,0.0015,,18:00:00\n,9007199254740991,,1900-02-28,2026-03-02 00:00:00,,,\n");
        assert!(w.write("Secret", &mut vec![]).is_err());
        std::fs::write(&file, b"PK\x03\x04 nothing").unwrap();
        assert!(Form::of(&file).unwrap_err().to_string().contains("ZIP"));
        assert_eq!((column("A1"), column("Z9"), column("AA1"), column("XFD1")), (Some(0), Some(25), Some(26), Some(16_383)));
    }
}
