//! What the values of a column look like: dates, words, web addresses, units of measure.
//!
//! A column called `F007` says nothing, its values do. Two ways lead there, and neither moves a
//! value out of its source:
//!
//! * Patterns are counted by the source itself. It answers with the marks ([`crate::marks`]) of
//!   the names below, such as `kind:email`, and in how many rows each was.
//! * Short lists that belong to the form of a value and not to a business, such as units, languages
//!   and "yes or no", are compared by the marks of their entries.
//!
//! Lists of things, such as countries or materials, are no kinds. They are dictionaries, and a
//! column is recognised by the dictionaries that are published (`Fact::list` of recovery).

use crate::marks::{Marks, mark};
use crate::sql_gen::Dialect;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

#[derive(Debug)]
pub struct Kind {
    pub id: &'static str,
    /// What a column of these is called.
    pub name: &'static str,
    /// Written so that all databases understand it: no backslashes, and all of the value in small
    /// letters. Without one, the kind is a list.
    pattern: &'static str,
    /// The share of the values from which on the column is one of these.
    share: f64,
    /// How surely the name fits a column of this kind. A date can be any date.
    pub says: f64,
}

const fn kind(id: &'static str, name: &'static str, pattern: &'static str, share: f64, says: f64) -> Kind {
    Kind { id, name, pattern, share, says }
}

/// The first that fits a value counts.
pub const KINDS: [Kind; 14] = [
    kind("kind:email", "Email address", "^[^@ ]+@[^@ ]+[.][a-z]{2,24}$", 0.7, 0.9),
    kind("kind:url", "Web address", "^(https?://|www[.])[^ ]+$", 0.8, 0.85),
    kind(
        "kind:iban",
        "Bank account (IBAN)",
        "^(ad|al|at|be|bg|ch|cy|cz|de|dk|ee|es|fi|fr|gb|gr|hr|hu|ie|is|it|li|lt|lu|lv|mc|mt|nl|no|pl|pt|ro|rs|se|si|sk|sm|tr)[0-9]{2} ?[0-9a-z]{4}( ?[0-9a-z]{4}){2,6}( ?[0-9a-z]{1,3})?$",
        0.7,
        0.9,
    ),
    kind("kind:blank", "", "^(0{8}|0000-00-00.*)$", 2.0, 0.0),
    kind("kind:time", "Date and time", "^[12][0-9]{3}-[01][0-9]-[0-3][0-9][t ][0-2][0-9]:.*$", 0.9, 0.6),
    kind(
        "kind:date",
        "Date",
        "^([12][0-9]{3}-[01][0-9]-[0-3][0-9]|(19|20|99)[0-9]{2}(0[1-9]|1[0-2])(0[1-9]|[12][0-9]|3[01])|[0-3]?[0-9][.][01]?[0-9][.][12][0-9]{3}|[0-3]?[0-9]/[0-3]?[0-9]/[12][0-9]{3})$",
        0.9,
        0.6,
    ),
    kind("kind:phone", "Phone number", "^([+][1-9][0-9 ()/.-]{6,18}|[(]?0[0-9]{2,5}[)]?[ /-][0-9 /-]{4,12})$", 0.7, 0.85),
    kind(
        "kind:street",
        "Street address",
        "^(.*[a-zß](str[.]?|straße|strasse|weg|platz|allee|gasse|ufer|damm| street| road| avenue| lane| drive) [0-9]{1,4} ?[a-z]?|[0-9]{1,5} .*(street|road|avenue|lane|drive| st[.]?| rd[.]?| ave[.]?)|([0-9]{1,4},? )?(rue|via|calle|avenue) .{3,40})$",
        0.5,
        0.75,
    ),
    // Words with a space between: a name or a description, and no code.
    kind("kind:words", "", "^.*[^0-9 .,;:/()+-]{3,}[^ ]* .+$", 0.6, 0.0),
    kind("kind:language", "Language", "", 0.95, 0.82),
    kind("kind:unit", "Unit of measure", "", 0.75, 0.82),
    kind("kind:yes", "Yes or no", "", 1.0, 0.5),
    kind("kind:year", "Year", "", 1.0, 0.7),
    kind("kind:month", "Month", "", 1.0, 0.4),
];
const OTHER: &str = "kind:other";
/// One word that is nothing of the above is known by its length, up to the longest here.
const LENGTHS: [&str; 40] = {
    [
        "length:1",
        "length:2",
        "length:3",
        "length:4",
        "length:5",
        "length:6",
        "length:7",
        "length:8",
        "length:9",
        "length:10",
        "length:11",
        "length:12",
        "length:13",
        "length:14",
        "length:15",
        "length:16",
        "length:17",
        "length:18",
        "length:19",
        "length:20",
        "length:21",
        "length:22",
        "length:23",
        "length:24",
        "length:25",
        "length:26",
        "length:27",
        "length:28",
        "length:29",
        "length:30",
        "length:31",
        "length:32",
        "length:33",
        "length:34",
        "length:35",
        "length:36",
        "length:37",
        "length:38",
        "length:39",
        "length:40",
    ]
};

pub fn by_id(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

fn patterns() -> impl Iterator<Item = &'static Kind> {
    KINDS.iter().filter(|k| !k.pattern.is_empty())
}

/// What a value looks like, or nothing if it is empty.
pub fn of(value: &str) -> Option<&'static str> {
    static MADE: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    let value = value.trim_matches(' ').to_lowercase();
    if value.is_empty() {
        return None;
    }
    let made = MADE.get_or_init(|| patterns().map(|k| (k.id, Regex::new(k.pattern).expect("a pattern of this file"))).collect());
    let length = || if value.contains(' ') { None } else { LENGTHS.get(value.chars().count() - 1).copied() };
    Some(made.iter().find(|(_, r)| r.is_match(&value)).map(|(id, _)| *id).or_else(length).unwrap_or(OTHER))
}

/// The same made by a database. `text` is SQL for the value in small letters without blanks around.
pub(crate) fn sql(dialect: Dialect, text: &str) -> String {
    // SQL Server has no regular expressions before 2025: only lengths are told apart there.
    let when: String = patterns()
        .filter(|_| dialect != Dialect::SqlServer)
        .map(|k| {
            let fits = match dialect {
                Dialect::Postgres => format!("{text} ~ '{}'", k.pattern),
                Dialect::MySql => format!("{text} REGEXP '{}'", k.pattern),
                Dialect::Databricks => format!("{text} RLIKE '{}'", k.pattern),
                Dialect::Snowflake | Dialect::Sqlite | Dialect::SqlServer => format!("REGEXP_LIKE({text}, '{}')", k.pattern),
            };
            format!(" WHEN {fits} THEN '{}'", k.id)
        })
        .collect();
    let length = match dialect {
        Dialect::MySql => format!("CHAR_LENGTH({text})"),
        Dialect::SqlServer => format!("LEN({text})"),
        _ => format!("LENGTH({text})"),
    };
    let word = format!("{text} NOT LIKE '% %' AND {length} <= {}", LENGTHS.len());
    format!("CASE WHEN {text} = '' THEN NULL{when} WHEN {text} IS NULL THEN NULL WHEN {word} THEN CONCAT('length:', {length}) ELSE '{OTHER}' END")
}

/// Whether the values are written to one form, as codes are: nearly all are one word of one or two
/// lengths. Names of whatever things, in any language, have many.
pub fn uniform(seen: &[(u64, i64)]) -> bool {
    /// Fewer values are alike by accident.
    const LEAST: i64 = 10;
    const SHARE: f64 = 0.8;
    static MARKS: OnceLock<HashSet<u64>> = OnceLock::new();
    let marks = MARKS.get_or_init(|| LENGTHS.iter().map(|l| mark(l)).collect());
    let all: i64 = seen.iter().map(|(_, n)| n.abs()).sum();
    let mut lengths: Vec<i64> = seen.iter().filter(|(m, _)| marks.contains(m)).map(|(_, n)| n.abs()).collect();
    lengths.sort_unstable_by(|a, b| b.cmp(a));
    all >= LEAST && lengths.iter().take(2).sum::<i64>() as f64 >= all as f64 * SHARE
}

/// The kind of a column from the marks of [`of`] with their rows, and the share of it.
pub fn counted(seen: &[(u64, i64)]) -> Option<(&'static Kind, f64)> {
    static MARKS: OnceLock<HashMap<u64, &'static Kind>> = OnceLock::new();
    let marks = MARKS.get_or_init(|| patterns().map(|k| (mark(k.id), k)).collect());
    let rows = || seen.iter().filter_map(|(m, n)| Some((*marks.get(m)?, n.abs())));
    let blank: i64 = rows().filter(|(k, _)| k.id == "kind:blank").map(|(_, n)| n).sum();
    let all = seen.iter().map(|(_, n)| n.abs()).sum::<i64>() - blank;
    if all < 3 {
        return None;
    }
    let (k, n) = rows().filter(|(k, _)| k.id != "kind:blank").max_by_key(|(_, n)| *n)?;
    let share = n as f64 / all as f64;
    (share >= k.share).then_some((k, share))
}

/// The share from which on a column is one of a kind.
pub fn enough(k: &Kind, share: f64) -> bool {
    share >= k.share
}

const LANGUAGES: &str = "aa af ar az be bg bn bs ca cs cy da de el en es et eu fa fi fr ga gl gu he hi hr hu hy id is it ja ka kk km kn ko ky lo lt lv mk ml mn mr ms mt my nb ne nl nn no pa pl ps pt ro ru si sk sl sq sr sv sw ta te th tr uk ur uz vi zh zu";
const UNITS: &str = "kg g mg t to l ml cl hl m cm mm km m2 m3 m² m³ qm cbm st stk pc pcs pce pce. ea each h hr std min s sec d % ppm ppb mol mmol °c degc k degf bar barg mbar pa kpa mpa m3/h l/h l/min kg/h t/h kg/m3 g/l mg/l g/cm3 kw kwh mw mwh w v a hz rpm n nm j kj ph kgm grm tne ltr lbr mlt mtr mmt cmt mtk mtq h87 c62 hur day lb oz ft in gal pal box ctn set µm µg";
/// Single letters are units only next to one of these.
const PLAIN_UNITS: &str = "kg mg ml cl hl cm mm km m2 m3 m² m³ st stk pc pcs pce % ppm °c degc barg mbar kpa m3/h kg/h mg/l g/l kwh kgm ltr mtr lbr lb oz";
const YES: [&[&str]; 9] = [&["j", "n"], &["y", "n"], &["0", "1"], &["true", "false"], &["yes", "no"], &["ja", "nein"], &["x"], &["t", "f"], &["x", "-"]];

fn marks_of(words: &str) -> HashSet<u64> {
    words.split(' ').map(mark).collect()
}

struct Lists {
    languages: HashSet<u64>,
    english: u64,
    units: HashSet<u64>,
    plain_units: HashSet<u64>,
    yes: Vec<Vec<u64>>,
    years: HashSet<u64>,
    months: HashSet<u64>,
}

/// The list that the values of a column are from, and how many of them are.
pub fn listed(m: &Marks) -> Option<(&'static Kind, f64)> {
    static LISTS: OnceLock<Lists> = OnceLock::new();
    let l = LISTS.get_or_init(|| Lists {
        languages: marks_of(LANGUAGES),
        english: mark("en"),
        units: marks_of(UNITS),
        plain_units: marks_of(PLAIN_UNITS),
        yes: YES.iter().map(|y| y.iter().map(|v| mark(v)).collect()).collect(),
        years: (1950..=2060).map(|y| mark(&y.to_string())).collect(),
        months: (1..=12).map(|y| mark(&y.to_string())).collect(),
    });
    let n = m.kept.len();
    let of = |list: &HashSet<u64>| m.kept.iter().filter(|x| list.contains(x)).count();
    let share = |list: &HashSet<u64>| of(list) as f64 / n as f64;
    if n == 0 || !m.complete() || n > 400 {
        return None;
    }
    let language = share(&l.languages) * f64::from(u8::from(n >= 2 && m.kept.contains(&l.english)));
    let found = [
        ("kind:language", language),
        ("kind:unit", if n >= 3 && of(&l.plain_units) >= 1 || n == 2 && of(&l.plain_units) == 2 { share(&l.units) } else { 0.0 }),
        ("kind:yes", if l.yes.iter().any(|y| y.len() == n && y.iter().all(|v| m.kept.contains(v))) { 1.0 } else { 0.0 }),
        ("kind:year", if n >= 2 { share(&l.years) } else { 0.0 }),
        ("kind:month", if n == 12 { share(&l.months) } else { 0.0 }),
    ];
    found.into_iter().filter_map(|(id, share)| Some((by_id(id)?, share))).find(|(k, share)| share >= &k.share)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marks::{Keeper, Look, Pick};

    const LOOKS: &[(&str, &str)] = &[
        ("A.Beispiel@firma.example ", "kind:email"),
        ("DE89 3704 0044 0532 0130 00", "kind:iban"),
        ("nl91abna0417164300", "kind:iban"),
        ("DE811223344", "length:11"),
        ("20240131", "kind:date"),
        ("99991231", "kind:date"),
        ("2024-01-31", "kind:date"),
        ("31.1.2024", "kind:date"),
        ("00000000", "kind:blank"),
        ("2024-01-31T08:15:00", "kind:time"),
        ("2024-01-31 08:15:00+01", "kind:time"),
        ("+49 621 123456", "kind:phone"),
        ("0621/60-123456", "kind:phone"),
        ("Industriestr. 12", "kind:street"),
        ("Am Hafenweg 3a", "kind:street"),
        ("221 Baker Street", "kind:street"),
        ("https://example.test/a", "kind:url"),
        ("Falkner Pumpen GmbH", "kind:words"),
        ("BRENNER CHEMIE GMBH & CO. KG", "kind:words"),
        ("Rossi Valvole S.p.A.", "kind:words"),
        ("Lindberg Polymers, Inc.", "kind:words"),
        ("Falkner Pumpen GmbH, Köln", "kind:words"),
        // The number of a customer is neither a phone nor a date, and a code is a code.
        ("0000100234", "length:10"),
        ("20241331", "length:8"),
        ("210004", "length:6"),
        ("LU01", "length:4"),
        ("Kolonne 12", "kind:words"),
        ("Konto 7", "kind:words"),
        ("AG", "length:2"),
    ];

    #[test]
    fn values_are_known_by_their_look() {
        for (value, id) in LOOKS {
            assert_eq!(of(value), Some(*id), "{value}");
        }
        assert_eq!(of("  "), None);
    }

    /// Runs when INVARIANT_TEST_PG has the URL of any PostgreSQL. Nothing is written there.
    #[tokio::test]
    async fn a_database_sees_the_same() {
        let Some(url) = std::env::var("INVARIANT_TEST_PG").ok().filter(|u| !u.is_empty()) else { return };
        let (client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(connection);
        let sql = format!("SELECT {}", sql(Dialect::Postgres, "LOWER(TRIM($1::text))"));
        for value in LOOKS.iter().map(|l| l.0).chain(["", "  ", "Müllerstraße 7", "a@b", "x\ny"]) {
            let there: Option<String> = client.query_one(&sql, &[&value]).await.unwrap().get(0);
            assert_eq!(there.as_deref(), of(value), "{value}");
        }
    }

    #[test]
    fn a_column_is_what_most_of_its_values_are() {
        let look = |values: &[&str]| {
            let mut k = Keeper::new(&[Pick::kind("c")], &Look::default());
            values.iter().for_each(|v| k.row(|_| Some(*v)));
            counted(&k.done().marks[0]).map(|(k, _)| k.name)
        };
        assert_eq!(look(&["20240131", "00000000", "20240201", "20240202", ""]), Some("Date"));
        assert_eq!(look(&["a@b.example", "c@d.example", "e@f.example", "admin"]), Some("Email address"));
        assert_eq!(look(&["x1", "x2", "x3", "20240131"]), None);
    }

    #[test]
    fn codes_are_written_to_one_form() {
        let look = |values: &str| {
            let mut k = Keeper::new(&[Pick::kind("c")], &Look::default());
            values.split(' ').for_each(|v| k.row(|_| Some(v)));
            uniform(&k.done().marks[0])
        };
        assert!(look("EDDF KJFK LFPG 00AA EGLL LIRF US-0001 US-0002 LEMD EHAM LOWW"));
        assert!(look("P-1001 P-1002 P-1003 P-1004 P-1005 P-1006 P-1007 P-1008 P-1009 P-1010"));
        assert!(!look("Germany France Italy Austria Denmark Netherlands Switzerland Spain Poland Myanmar Luxembourg Oman"));
        assert!(!look("A1 B2 C3"), "too few to say");
    }

    #[test]
    fn lists_that_everybody_knows() {
        let column = |values: &str| {
            let mut k = Keeper::new(&[Pick::one("c", 512)], &Look::default());
            values.split(' ').for_each(|v| k.row(|_| Some(v)));
            let look = Look::default();
            listed(&Marks::new(&k.done().marks[0], 512, &look, false, false)).map(|(k, _)| k.name)
        };
        assert_eq!(column("DE EN FR"), Some("Language"));
        assert_eq!(column("KG L ST"), Some("Unit of measure"));
        assert_eq!(column("J N"), Some("Yes or no"));
        assert_eq!(column("2021 2022 2023"), Some("Year"));
        // Codes of things are for the dictionaries.
        assert_eq!((column("DE FR US NL GB IT"), column("AA BB CC"), column("A L P"), column("D K S")), (None, None, None, None));
    }
}
