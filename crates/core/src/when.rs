//! An earlier state of a table, written behind its name as Databricks does: `orders@v3` is the
//! third version and `orders@2026-12-01T08:00:00Z` what was there at that time.

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Version(u64),
    Time(DateTime<Utc>),
}

impl When {
    /// A time as people write it. Without a time zone it is UTC, and a day is its beginning.
    pub fn time(text: &str) -> Option<When> {
        let text = text.trim();
        let t = DateTime::parse_from_rfc3339(text)
            .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%#z"))
            .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%d %H:%M%#z"))
            .map(|t| t.with_timezone(&Utc))
            .ok();
        t.or_else(|| ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M"].iter().find_map(|f| NaiveDateTime::parse_from_str(text, f).ok()).map(|t| t.and_utc()))
            .or_else(|| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0).map(|t| t.and_utc()))
            .map(When::Time)
    }
    /// The table's name with this behind it.
    pub fn of(&self, table: &str) -> String {
        format!("{table}@{self}")
    }
}

impl std::fmt::Display for When {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            When::Version(v) => write!(f, "v{v}"),
            When::Time(t) => f.write_str(&t.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
        }
    }
}

/// The name of a table and the state of it that is meant. Another name with an @ in it is a name.
pub fn split(name: &str) -> (&str, Option<When>) {
    let Some((table, at)) = name.rsplit_once('@').filter(|(t, _)| !t.is_empty()) else { return (name, None) };
    let version = at.strip_prefix(['v', 'V']).filter(|v| v.bytes().all(|b| b.is_ascii_digit())).and_then(|v| v.parse().ok()).map(When::Version);
    match version.or_else(|| When::time(at)) {
        Some(w) => (table, Some(w)),
        None => (name, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_times_are_told_apart() {
        assert_eq!(split("orders@v3"), ("orders", Some(When::Version(3))));
        for name in ["orders", "a@b", "me@v3x", "@v3", "x@2026"] {
            assert_eq!(split(name), (name, None));
        }
        for text in ["2026-12-01", "2026-12-01 00:00", "2026-12-01T00:00:00Z", "2026-12-01 01:00:00+01:00", "2026-12-01 01:00+01:00"] {
            let w = When::time(text).unwrap();
            assert_eq!(w.of("orders"), "orders@2026-12-01T00:00:00Z", "{text}");
            assert_eq!(split(&w.of("orders")), ("orders", Some(w)));
        }
    }
}
