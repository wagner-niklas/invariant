//! Deciding what names mean, and which facts are worth offering.

use super::*;

/// The kind most names of a sample can be, and few of the other things with these names are:
/// cities, rather than ships, football clubs and families called the same. For each name, the
/// kinds of each thing that has it, the best known first. The kind must be what half of the
/// names mean first: Berlin is a city before anything else, "open" is nothing in particular.
pub(super) fn common_kind(sample: &[Vec<HashSet<String>>], depth: &dyn Fn(&str) -> usize, hinted: &dyn Fn(&str) -> bool) -> Option<String> {
    let all = sample.iter().map(Vec::len).sum::<usize>().max(1) as f64;
    let mut seen: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for things in sample {
        let mut here = HashSet::new();
        for k in things.iter().flatten() {
            let n = seen.entry(k).or_default();
            n.1 += 1;
            n.0 += usize::from(here.insert(k));
        }
    }
    let first = |k: &str| sample.iter().filter(|things| things.iter().take(2).any(|t| t.contains(k))).count() * 2 >= sample.len();
    let rated: Vec<(f64, &str)> = seen
        .into_iter()
        .filter(|(k, _)| !TOO_BROAD.contains(k) && first(k))
        .map(|(k, (names, things))| (names as f64 / sample.len() as f64, things as f64 / all, k))
        .filter(|(names, ..)| *names >= if sample.len() < 5 { 0.75 } else { 0.5 })
        .map(|(names, share, k)| (names * (1.0 - 0.9 * share) + if hinted(k) { 0.1 } else { 0.0 }, k))
        .collect();
    let best = rated.iter().map(|r| r.0).fold(0.0, f64::max);
    // Of about equally good ones the most exact.
    rated.into_iter().filter(|r| r.0 >= best - 0.03).max_by(|a, b| depth(a.1).cmp(&depth(b.1)).then(a.0.total_cmp(&b.0)).then(b.1.cmp(a.1))).map(|r| r.1.to_string())
}

/// The broader kinds that set a list apart: not the ones that nearly everything belongs to.
pub(super) fn telling(sample: &[Vec<HashSet<String>>], kind: &str, broader: HashSet<String>) -> HashSet<String> {
    let things: Vec<&HashSet<String>> = sample.iter().flatten().collect();
    let share = |k: &str| things.iter().filter(|t| t.contains(k)).count() as f64 / things.len().max(1) as f64;
    let most = share(kind) + (1.0 - share(kind)) * 0.3;
    broader.into_iter().filter(|k| k == kind || share(k) <= most).collect()
}

/// Which of the things with this name is meant. Things elsewhere than the data says are out if
/// any is where it says, and other kinds of things if any is of the right kind. It is sure if then
/// one has this name, or if the best known of them is the only one exactly of the kind: Leipzig,
/// not Leipzig District. Otherwise a person chooses, the right kind first.
pub(super) fn decide(label: &str, mut options: Vec<Candidate>, kind: &str) -> (State, Vec<Candidate>) {
    let same = |c: &Candidate| c.names.values().chain([&c.label]).any(|n| normalize(n) == normalize(label));
    // Something of another kind only counts if the data points to it.
    options.retain(|c| c.alike || c.score >= 95.0 && c.agrees == Some(true));
    if options.iter().any(|c| c.score >= 95.0) {
        options.retain(|c| c.score >= 95.0);
    }
    for keep in [|c: &Candidate| c.agrees == Some(true), |c: &Candidate| c.alike] {
        if options.iter().any(keep) {
            options.retain(keep);
        }
    }
    // In a list of cities the city comes before the better known province.
    options.sort_by_key(|c| (c.score < 95.0, !same(c), !c.exact, c.rank));
    let known = options.iter().map(|c| c.rank).min().unwrap_or(usize::MAX);
    let strong = options.iter().filter(|c| c.score >= 95.0).count();
    let named = options.iter().filter(|c| c.score >= 95.0 && same(c)).count();
    let best = strong > 0 && options[0].exact && options[0].rank == known && known < usize::MAX && options.iter().filter(|c| c.exact && same(c)).count() == 1;
    let sure = (strong == 1 || named == 1 || best) && options[0].alike && options[0].agrees != Some(false);
    if strong > 1 && !sure && known < usize::MAX {
        options.iter_mut().filter(|c| c.rank == known).for_each(|c| c.why.push("First in the search of Wikidata".into()));
    }
    if let Some(c) = options.first_mut() {
        c.likely = c.score >= 95.0 && c.rank == known && known < usize::MAX && c.agrees == Some(true);
    }
    for c in &mut options {
        let how = if same(c) {
            "Same name".to_string()
        } else if c.score >= 95.0 {
            "Known by this name too".into()
        } else {
            format!("Similar name ({:.0} %)", c.score)
        };
        c.why.insert(0, how);
        if !c.alike {
            c.why.push(format!("Not listed as {kind}"));
        }
    }
    options.truncate(if sure { 1 } else { 5 });
    (
        if sure {
            State::Sure
        } else if options.is_empty() {
            State::None
        } else {
            State::Choose
        },
        options,
    )
}

pub(super) fn spread<T: Clone>(all: &[T], n: usize) -> Vec<T> {
    if all.len() <= n { all.to_vec() } else { (0..n).map(|i| all[i * all.len() / n].clone()).collect() }
}

/// The same identifier, compared as its property says.
pub(crate) fn same_number(ours: &str, theirs: &Fact, ignore: &[Ignore]) -> bool {
    let same = |t: &str| compared(t, ignore) == compared(ours, ignore);
    match theirs {
        Fact::Text(t) => same(t),
        Fact::Number(n) => same(&n.to_string()),
        Fact::Item { id, .. } => id == ours,
        _ => false,
    }
}

/// Adds what the properties of the entries were said to mean, however few have it, and says
/// what cannot be used.
pub(crate) fn wanted_too(facts: &mut Vec<FactInfo>, matches: &[Match], mapped: &[(String, String)], label: &dyn Fn(&str) -> String) -> Vec<String> {
    let mut notes = vec![];
    let firsts: Vec<&Candidate> = matches.iter().filter_map(|m| m.options.first()).collect();
    for (title, id) in mapped {
        if let Some(f) = facts.iter_mut().find(|f| f.id == *id) {
            f.suggested = true;
            continue;
        }
        let values: Vec<&Fact> = firsts.iter().filter_map(|c| c.facts.get(id)?.first()).collect();
        let name = label(id);
        let Some(first) = values.first() else {
            notes.push(format!("None of them has a value for {title}"));
            continue;
        };
        if first.kind() == "number" && name.to_lowercase().split(|c: char| !c.is_alphabetic()).any(|w| WITH_UNIT.contains(&w)) {
            notes.push(format!("{title} is left out: the service does not say in which unit \"{name}\" is"));
            continue;
        }
        facts.insert(0, FactInfo { id: id.clone(), label: name, kind: first.kind(), filled: values.len(), of: firsts.len(), suggested: true, changed: 0, gone: 0 });
    }
    notes
}

/// Facts that most entries have once, the useful ones first.
pub(crate) fn useful(matches: &[Match], label: &dyn Fn(&str) -> String) -> Vec<FactInfo> {
    let firsts: Vec<&Candidate> = matches.iter().filter_map(|m| m.options.first()).collect();
    let mut by: BTreeMap<&str, (usize, usize, BTreeSet<&'static str>)> = BTreeMap::new();
    for c in &firsts {
        for (p, v) in c.facts.iter().filter(|(_, v)| !v.is_empty()) {
            let n = by.entry(p).or_default();
            n.0 += 1;
            n.1 += v.len();
            n.2.extend(v.iter().map(Fact::kind));
        }
    }
    let of = firsts.len();
    let mut out: Vec<FactInfo> = by
        .into_iter()
        .filter(|(_, (filled, values, kinds))| filled * 2 >= of && *values * 2 <= *filled * 3 && kinds.len() == 1)
        .map(|(id, (filled, _, kinds))| FactInfo { id: id.into(), label: label(id), kind: kinds.into_iter().next().unwrap(), filled, of, suggested: false, changed: 0, gone: 0 })
        .filter(|f| f.kind != "number" || !f.label.to_lowercase().split(|c: char| !c.is_alphabetic()).any(|w| WITH_UNIT.contains(&w)))
        // Text is mostly a number in some register. A code or a symbol is what tables use.
        .filter(|f| f.kind != "code" || ["code", "symbol", "sign"].iter().any(|w| f.label.to_lowercase().split(' ').any(|x| x == *w)))
        .collect();
    let rank = |f: &FactInfo| match f.kind {
        "number" => 0,
        "code" => 1,
        "place" => 2,
        "item" => 3,
        _ => 4,
    };
    out.sort_by(|a, b| rank(a).cmp(&rank(b)).then(b.filled.cmp(&a.filled)).then(a.label.cmp(&b.label)));
    out.truncate(12);
    for f in out.iter_mut().filter(|f| f.filled * 5 >= f.of * 4 && f.kind != "date").take(5) {
        f.suggested = true;
    }
    out
}

/// Names in these languages, and the English one or the one for all, to call things by.
pub(crate) fn named_in(languages: &[String]) -> Vec<String> {
    languages.iter().map(String::as_str).chain(["en", "mul"]).collect::<BTreeSet<_>>().into_iter().map(|l| format!("L{l}")).collect()
}

pub(crate) fn name(c: &mut Candidate, row: &Row, languages: &[String]) {
    let said = |l: &str| match row.get(&format!("L{l}")).and_then(|v| v.first()) {
        Some(Fact::Text(n)) => Some(n.clone()),
        _ => None,
    };
    c.names.extend(languages.iter().map(String::as_str).chain(["mul"]).filter_map(|l| Some((l.to_string(), said(l)?))));
    if let Some(n) = said("en").or_else(|| said("mul")) {
        c.label = n;
    }
}

pub(super) fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}
