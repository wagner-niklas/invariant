//! How the values of two columns are compared.

/// Whether a column of this type holds text.
pub fn is_text(data_type: &str) -> bool {
    ["char", "text", "string", "utf8", "uuid"].iter().any(|k| data_type.to_ascii_lowercase().contains(k))
}

/// How two columns are compared that refer to each other, each with whether it is text. Two
/// systems may write the same code differently, one of them with zeros at the start; that is how
/// it was compared. A number in one system is often text in the other. `alike`: written the same.
pub fn same((a, x): (&str, bool), (b, y): (&str, bool), alike: bool) -> (String, String) {
    if x == y && (!x || alike) {
        return (a.into(), b.into());
    }
    let read = |c: &str, text: bool| if text { format!("LTRIM(LOWER(TRIM({c})), '0')") } else { format!("CAST({c} AS VARCHAR)") };
    (read(a, x), read(b, y))
}
