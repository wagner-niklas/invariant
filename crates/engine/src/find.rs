//! How well a name fits what somebody asked for: exactly, in another spelling, in part, or with
//! typos. Every answer says which, so that a near miss is never taken for the thing itself.

use invariant_semantic::resolve::normalize;
use serde::Serialize;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// The name itself, whatever the case.
    Exact,
    /// Another name of it: a synonym, a code, a metric or SQL name.
    Synonym,
    /// The same but for accents, umlauts, punctuation, word breaks or a plural.
    Spelling,
    /// Every word asked for is a word of the name.
    Words,
    /// Every word asked for begins a word of the name.
    Prefix,
    /// Every word asked for is in the name, give or take a typo.
    Fuzzy,
    /// At least half of the words are in the name.
    Partial,
    /// Every word is in the definition, columns or text, not in a name.
    Text,
}

/// A name, or what was asked, prepared for comparing.
#[derive(Debug, Default)]
pub struct Name {
    pub raw: String,
    exact: String,
    /// Its words without accents and plural endings; with umlauts also as `ae`, `oe`, `ue`.
    spellings: Vec<Vec<String>>,
}

impl Name {
    pub fn new(raw: &str) -> Name {
        let mut spellings = vec![words(raw, false)];
        let german = words(raw, true);
        if german != spellings[0] {
            spellings.push(german);
        }
        Name { raw: raw.trim().to_string(), exact: normalize(raw), spellings }
    }

    /// The words that are searched for in texts.
    pub fn text_words(&self) -> Vec<&str> {
        self.raw.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect()
    }
}

/// Lower case, without accents, cut at punctuation and at `camelCase`, without plural endings.
fn words(s: &str, german: bool) -> Vec<String> {
    let mut plain = String::with_capacity(s.len());
    let mut small = false;
    for c in s.nfc() {
        if c.is_uppercase() && small {
            plain.push(' ');
        }
        small = c.is_lowercase();
        for l in c.to_lowercase() {
            match l {
                'ß' => plain.push_str("ss"),
                'ä' if german => plain.push_str("ae"),
                'ö' if german => plain.push_str("oe"),
                'ü' if german => plain.push_str("ue"),
                'ø' => plain.push('o'),
                'æ' => plain.push_str("ae"),
                'œ' => plain.push_str("oe"),
                'ł' => plain.push('l'),
                _ => plain.extend(std::iter::once(l).nfkd().filter(|c| !is_combining_mark(*c))),
            }
        }
    }
    plain.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(singular).collect()
}

fn singular(w: &str) -> String {
    let n = w.chars().count();
    if n > 4 && w.ends_with("ies") {
        format!("{}y", &w[..w.len() - 3])
    } else if n > 4 && ["sses", "xes", "ches", "shes", "uses"].iter().any(|e| w.ends_with(e)) {
        w[..w.len() - 2].to_string()
    } else if n > 3 && w.ends_with('s') && !["ss", "us", "is"].iter().any(|e| w.ends_with(e)) {
        w[..w.len() - 1].to_string()
    } else {
        w.to_string()
    }
}

/// How many typos a word of this length may have. Numbers and codes have to be right.
fn typos(word: &str) -> usize {
    match word.chars().count() {
        _ if word.chars().any(|c| c.is_numeric()) => 0,
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    }
}

/// Edits between two words, a swap of neighbours counting as one; `None` above `most`.
fn distance(a: &str, b: &str, most: usize) -> Option<usize> {
    if a == b {
        return Some(0);
    }
    if most == 0 || a.chars().count().abs_diff(b.chars().count()) > most {
        return None;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut before: Vec<usize> = vec![0; b.len() + 1];
    let mut last: Vec<usize> = (0..=b.len()).collect();
    let mut row = before.clone();
    for i in 1..=a.len() {
        row[0] = i;
        for j in 1..=b.len() {
            let mut d = (last[j] + 1).min(row[j - 1] + 1).min(last[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(before[j - 2] + 1);
            }
            row[j] = d;
        }
        if row.iter().min().is_some_and(|&m| m > most) {
            return None;
        }
        std::mem::swap(&mut before, &mut last);
        std::mem::swap(&mut last, &mut row);
    }
    Some(last[b.len()]).filter(|&d| d <= most)
}

/// How one name of a thing fits: the tier and how far off it is (typos, or words left over).
/// `primary` is false for synonyms, codes and technical names.
pub fn fit(asked: &Name, name: &Name, primary: bool) -> Option<(Tier, usize)> {
    if !asked.exact.is_empty() && asked.exact == name.exact {
        return Some((if primary { Tier::Exact } else { Tier::Synonym }, 0));
    }
    let mut best: Option<(Tier, usize)> = None;
    for a in &asked.spellings {
        for b in &name.spellings {
            if let Some(found) = fit_words(a, b) {
                best = Some(best.map_or(found, |x| x.min(found)));
            }
        }
    }
    best
}

fn fit_words(asked: &[String], name: &[String]) -> Option<(Tier, usize)> {
    if asked.is_empty() || name.is_empty() {
        return None;
    }
    let (whole, joined) = (asked.concat(), name.concat());
    if whole == joined {
        return Some((Tier::Spelling, 0));
    }
    let extra = name.len().saturating_sub(asked.len());
    if asked.iter().all(|w| name.contains(w)) {
        return Some((Tier::Words, extra));
    }
    let begins = |w: &String| name.iter().any(|n| n == w || (w.chars().count() >= 3 && n.starts_with(w.as_str())));
    if asked.iter().all(begins) || (whole.chars().count() >= 3 && joined.starts_with(&whole)) {
        return Some((Tier::Prefix, extra));
    }
    // Typos: word by word, or in the whole name when a word break is wrong too.
    let off = |w: &String| {
        name.iter()
            .filter_map(|n| {
                if n == w {
                    Some(0)
                } else if n.chars().count() < 4 {
                    // Short words are codes and abbreviations: one letter makes them another one.
                    None
                } else {
                    distance(w, n, typos(w))
                }
            })
            .min()
    };
    let each: Vec<Option<usize>> = asked.iter().map(off).collect();
    if let Some(sum) = each.iter().copied().sum::<Option<usize>>() {
        return Some((Tier::Fuzzy, sum * 10 + extra));
    }
    if joined.chars().count() >= 4
        && let Some(d) = distance(&whole, &joined, typos(&whole))
    {
        return Some((Tier::Fuzzy, d * 10));
    }
    let found = each.iter().zip(asked).filter(|(d, w)| d.is_some() && w.chars().count() >= 3).count();
    (found > 0 && found * 2 >= asked.len()).then_some((Tier::Partial, (asked.len() - found) * 10 + extra))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tier(asked: &str, name: &str) -> Option<Tier> {
        fit(&Name::new(asked), &Name::new(name), true).map(|f| f.0)
    }

    #[test]
    fn spellings_typos_and_parts_are_told_apart() {
        for (asked, name, expected) in [
            ("active CUSTOMER ", "Active customer", Some(Tier::Exact)),
            ("active_customers", "Active customer", Some(Tier::Spelling)),
            ("ActiveCustomer", "active customer", Some(Tier::Spelling)),
            ("Umsaetze", "Umsätze", Some(Tier::Spelling)),
            ("Umsatze", "Umsätze", Some(Tier::Spelling)),
            ("strasse", "Straße", Some(Tier::Spelling)),
            ("companies", "Company", Some(Tier::Spelling)),
            ("customer active", "Active customer", Some(Tier::Words)),
            ("customer", "Active customer", Some(Tier::Words)),
            ("act cust", "Active customer", Some(Tier::Prefix)),
            ("actve custmer", "Active customer", Some(Tier::Fuzzy)),
            ("reveune", "Revenue", Some(Tier::Fuzzy)),
            ("active customer churn", "Active customer", Some(Tier::Partial)),
            ("sales 2024", "sales 2025", Some(Tier::Partial)),
            ("cat", "car", None),
            ("sales", "SLE", None),
            ("invoice", "Active customer", None),
            ("", "Active customer", None),
        ] {
            assert_eq!(tier(asked, name), expected, "{asked:?} for {name:?}");
        }
        assert_eq!(fit(&Name::new("purchase"), &Name::new("Purchase"), false), Some((Tier::Synonym, 0)));
        assert_eq!(distance("abcd", "abdc", 1), Some(1));
        assert_eq!(distance("abcd", "xbcy", 1), None);
    }
}
