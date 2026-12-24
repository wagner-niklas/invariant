//! Open Knowledge Format (0.3): the published knowledge as a folder of linked Markdown files.
//!
//! Each file says when its content last changed and who wrote it (`generated`), and who approved
//! that content (`verified`), as the revision log and the review queue recorded it. Keys of our
//! own start with `x-invariant-`.
//!
//! One resource is one file, in the directory of its kind. A value dictionary is one file that
//! holds its entries and nothing about who uses it; a table's file says which dictionary each
//! column is read with and lists only the column's exceptions.

use crate::export::ScopePlan;
use crate::mapping;
use crate::ontology::{Role, role_of_type};
use crate::resolve::normalize;
use anyhow::Result;
use chrono::{DateTime, SecondsFormat, Utc};
use invariant_core::graph::{Index, columns_of, sorted};
use invariant_core::graph::{Lookup, iri_of, text_of};
use invariant_core::vocab::{self, Iris, csvw, dct, inv, owl, rdf, rdfs, rr, sh, short_hash, skos};
use oxigraph::model::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Directories in the order the root index lists them, with what is in them.
const DIRECTORIES: [(&str, &str, &str); 10] = [
    ("domains", "Domains", "the parts of the business and what belongs to each"),
    ("concepts", "Concepts", "what the business terms mean and where they are held"),
    ("metric_views", "Metric views", "how the measures are calculated: one reviewed SQL each"),
    ("documented_rules", "Documented rules", "what must hold, and how it is checked"),
    ("tables", "Tables", "tables at the sources, their columns and how their values are read"),
    ("views", "Views", "governed SQL over the tables"),
    ("value_dictionaries", "Value dictionaries", "the things that codes and names in the data stand for"),
    ("documents", "Documents", "files the knowledge was written from"),
    ("ontology", "Ontology", "formal classes, properties and individuals"),
    ("other", "Other", "resources of no other kind"),
];
const COMPUTATION: &str = "Attested Computation";
/// How the SQL of a metric is run; only written when there is a metric.
const RUN_A_METRIC: &str = "references/run-a-metric.md";
/// Changes that `log.md` lists.
const LOGGED: usize = 200;
/// Observed values without a meaning that a table's file names before it only counts them.
const OPEN_VALUES: usize = 20;

pub const VERSION: &str = "0.3";

/// The last change of one resource, as recorded.
#[derive(Clone, Debug)]
pub struct Change {
    /// `human:<name>`, `process:<name>`, `llm:<provider>/<model>` ...
    pub by: String,
    pub at: DateTime<Utc>,
    /// Who approved exactly this change, and when.
    pub reviewed: Option<(String, DateTime<Utc>)>,
}
pub type Changes = HashMap<String, Change>;

/// The actor convention of OKF (§7). Only a name recorded as a person's becomes `human:`.
fn actor(who: &str) -> String {
    let named = |s: &str| ["human:", "team:", "process:", "agent:"].iter().any(|p| s.strip_prefix(p).is_some_and(|n| !n.is_empty()));
    match who.strip_prefix("llm:") {
        Some(model) if model.contains('/') => model.to_string(),
        Some(model) => format!("llm/{model}"),
        None if who == "invariant" => format!("invariant/{}", env!("CARGO_PKG_VERSION")),
        None if named(who) => who.to_string(),
        None => format!("process:{who}"),
    }
}

fn instant(at: &DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub struct Bundle {
    pub files: Vec<(String, Vec<u8>)>,
    pub documents: usize,
    pub checks: Vec<String>,
    pub errors: Vec<String>,
    /// Observed values the files report as not explained.
    pub open_values: usize,
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in normalize(s).chars().take(80) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// A double-quoted YAML scalar. JSON strings are valid YAML.
fn quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// A frontmatter line with a key of our own.
fn own(key: &str, value: &str) -> String {
    format!("x-invariant-{key}: {}\n", quoted(value))
}

fn own_list(key: &str, values: &[String]) -> String {
    if values.is_empty() { String::new() } else { format!("x-invariant-{key}: {}\n", serde_json::to_string(values).unwrap_or_default()) }
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Text inside a link or a table cell, where brackets, bars and markup would end it early.
fn inline(s: &str) -> String {
    let mut out = String::new();
    for c in one_line(s).chars() {
        if matches!(c, '\\' | '|' | '[' | ']' | '<' | '>' | '*' | '_' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A raw value in a table cell, exactly as written.
fn code(s: &str) -> String {
    if s.contains('`') || s.contains(['\n', '\r']) || s.trim().is_empty() {
        return inline(&quoted(s));
    }
    format!("`{}`", s.replace('|', "\\|"))
}

struct Writer<'a> {
    g: Index<'a>,
    iris: &'a Iris,
    /// Resource -> directory and file name.
    paths: BTreeMap<String, (&'static str, String)>,
    domains: HashMap<String, Vec<String>>,
    changes: Changes,
}

impl Writer<'_> {
    fn label(&self, s: &str) -> String {
        let mut best: Option<(u8, String)> = None;
        for (i, p) in [skos::PREF_LABEL, rdfs::LABEL, dct::TITLE].into_iter().enumerate() {
            for t in self.g.objects(s, p) {
                let Term::Literal(l) = t else { continue };
                let rank = i as u8 * 3
                    + match l.language() {
                        Some("en") => 0,
                        None => 1,
                        _ => 2,
                    };
                if best.as_ref().is_none_or(|(r, _)| rank < *r) {
                    best = Some((rank, l.value().to_string()));
                }
            }
        }
        best.map(|b| b.1).unwrap_or_else(|| vocab::dec(s.rsplit(['/', '#']).next().unwrap_or(s)))
    }

    fn title(&self, s: &str) -> String {
        if let Some(c) = self.g.iri(s, inv::CALCULATES) {
            return self.label(&c);
        }
        if self.g.is_a(s, csvw::TABLE) {
            crate::semantics::table_ref_from_iri(self.iris, s).map(|t| format!("{}.{}.{}", t.catalog, t.schema, t.table)).unwrap_or_else(|| self.label(s))
        } else {
            self.label(s)
        }
    }

    fn path(&self, s: &str) -> Option<String> {
        self.paths.get(s).map(|(dir, name)| format!("/{dir}/{}.md", vocab::enc(name)))
    }

    /// The resources whose statements make up a file.
    fn parts(&self, s: &str) -> Vec<String> {
        let mut parts = vec![s.to_string()];
        for p in [dct::IS_PART_OF, dct::IS_PART_OF, skos::IN_SCHEME] {
            parts.extend(self.g.subjects(p, s));
        }
        parts.extend(self.g.iri(s, inv::CALCULATES));
        parts.extend(self.g.iri(s, NamedNodeRef::new_unchecked("http://www.w3.org/ns/shacl#sparql")));
        sorted(parts)
    }

    /// The last change of a file's content.
    fn changed(&self, s: &str) -> Option<&Change> {
        self.parts(s).iter().filter_map(|p| self.changes.get(p)).max_by_key(|c| c.at)
    }

    /// `generated` and `verified`. A file counts as approved when every part of it is: a person
    /// who approved a table's description has not approved the columns read from the source.
    fn trust(&self, s: &str) -> String {
        let Some(last) = self.changed(s) else { return String::new() };
        let mut out = format!("generated:\n  by: {}\n  at: {}\n", quoted(&actor(&last.by)), quoted(&instant(&last.at)));
        let reviews: Option<Vec<&(String, DateTime<Utc>)>> = self.parts(s).iter().map(|p| self.changes.get(p)?.reviewed.as_ref()).collect();
        let mut latest: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();
        for (by, at) in reviews.into_iter().flatten() {
            let e = latest.entry(actor(by)).or_insert(*at);
            *e = (*e).max(*at);
        }
        if !latest.is_empty() {
            out.push_str("verified:\n");
            for (by, at) in latest {
                out.push_str(&format!("  - by: {}\n    at: {}\n", quoted(&by), quoted(&instant(&at))));
            }
        }
        out
    }

    fn link(&self, s: &str) -> String {
        match self.path(s) {
            Some(p) => format!("[{}]({p})", inline(&self.title(s))),
            None => format!("<{s}>"),
        }
    }

    /// Columns and dictionary entries have no file of their own: they are named by it.
    fn name(&self, s: &str) -> String {
        let within = |p, what: &str| self.g.iri(s, p).filter(|o| self.paths.contains_key(o)).map(|o| format!("{}, {what} {}", self.link(&o), code(&self.label(s))));
        if self.paths.contains_key(s) {
            return self.link(s);
        }
        within(dct::IS_PART_OF, "column").or_else(|| within(dct::IS_PART_OF, "column")).or_else(|| within(skos::IN_SCHEME, "entry")).unwrap_or_else(|| format!("<{s}>"))
    }

    fn section(&self, body: &mut String, title: &str, targets: &[String]) {
        if targets.is_empty() {
            return;
        }
        body.push_str(&format!("\n# {title}\n\n"));
        for t in targets {
            body.push_str(&format!("* {}\n", self.name(t)));
        }
    }

    /// Frontmatter shared by every file; `extra` holds complete lines. `resource` names a table,
    /// view or document that exists outside this folder; ideas have only their identifier.
    fn front(&self, s: &str, kind: &str, description: &str, tags: &[&str], extra: &str) -> String {
        let mut out = format!("---\ntype: {}\ntitle: {}\ndescription: {}\n", quoted(kind), quoted(&self.title(s)), quoted(&one_line(description)));
        if [csvw::TABLE, rr::R2RML_VIEW, inv::DOCUMENT].iter().any(|c| self.g.is_a(s, *c)) {
            out.push_str(&format!("resource: {}\n", quoted(s)));
        }
        out.push_str(&format!("tags: {}\n", serde_json::to_string(tags).unwrap_or_default()));
        let page_status = self.g.text(s, inv::STATUS);
        let retired = page_status.as_deref() == Some("deprecated") || self.g.text(s, owl::DEPRECATED).as_deref() == Some("true");
        out.push_str(&format!("status: {}\n", if retired { "deprecated" } else { "stable" }));
        if let Some(next) = self.g.iri(s, dct::IS_REPLACED_BY).filter(|_| retired).and_then(|n| self.path(&n)) {
            out.push_str(&format!("superseded_by: {}\n", quoted(&next)));
        }
        out.push_str(&self.trust(s));
        out.push_str(extra);
        out.push_str(&own("iri", s));
        for (key, value) in [("status", page_status), ("domain", self.domains.get(s).map(|d| d[0].clone())), ("owner", self.g.text(s, inv::OWNER))] {
            out.extend(value.map(|v| own(key, &v)));
        }
        if let Some(also) = self.domains.get(s).filter(|d| d.len() > 1) {
            out.push_str(&format!("x-invariant-also-in: {}\n", serde_json::to_string(&also[1..]).unwrap_or_default()));
        }
        out + "---\n"
    }

    fn sources(&self, s: &str) -> String {
        let all = sorted(self.g.iris(s, dct::SOURCE));
        if all.is_empty() {
            return String::new();
        }
        let mut out = String::from("sources:\n");
        for r in all {
            let known = self.path(&r);
            out.push_str(&format!("  - resource: {}\n", quoted(known.as_deref().unwrap_or(&r))));
            if known.is_some() {
                out.push_str(&format!("    title: {}\n", quoted(&self.title(&r))));
            }
        }
        out
    }

    fn markdown(&self, s: &str) -> String {
        self.g.text(s, inv::MARKDOWN).map(|m| format!("\n{}\n", m.trim())).unwrap_or_default()
    }

    fn pointing_at(&self, o: &str, p: NamedNodeRef) -> Vec<String> {
        sorted(self.g.subjects(p, o))
    }

    fn concept(&self, c: &str) -> (String, String) {
        let definition = self.g.text(c, skos::DEFINITION).unwrap_or_default();
        let synonyms = sorted(self.g.objects(c, skos::ALT_LABEL).filter_map(text_of));
        let extra = self.sources(c) + &own_list("synonyms", &synonyms);
        let mut body = self.front(c, "Business Concept", &definition, &["glossary"], &extra);
        body.push_str(&format!("\n# Definition\n\n{definition}\n{}", self.markdown(c)));
        self.section(&mut body, "Calculation", &self.pointing_at(c, inv::CALCULATES));
        let held = self.pointing_at(c, dct::SUBJECT);
        self.section(&mut body, "Held in", &held);
        self.section(&mut body, "Value dictionary", &sorted(self.g.iris(c, inv::VALUES_FROM)));
        self.section(&mut body, "Broader", &sorted(self.g.iris(c, skos::BROADER)));
        self.section(&mut body, "Narrower", &self.pointing_at(c, skos::BROADER));
        self.section(&mut body, "Related", &sorted(self.g.iris(c, skos::RELATED)));
        self.section(&mut body, "Formal definition", &sorted(self.g.iris(c, inv::FORMALIZED_BY)));
        self.section(&mut body, "Assets", &sorted(self.g.iris(c, dct::RELATION)));
        self.section(&mut body, "Rules", &sorted(std::iter::once(c.to_string()).chain(held).flat_map(|h| self.g.subjects(inv::APPLIES_TO, &h))));
        (definition, body)
    }

    fn metric(&self, m: &str) -> (String, String) {
        let concept = self.g.iri(m, inv::CALCULATES).unwrap_or_default();
        let description = self.g.text(&concept, skos::DEFINITION).unwrap_or_else(|| format!("How {} is calculated.", self.title(m)));
        let name = self.g.text(m, dct::IDENTIFIER).unwrap_or_default();
        let base = self.g.iri(m, dct::SOURCE).unwrap_or_default();
        let base_name = crate::semantics::table_ref_from_iri(self.iris, &base)
            .map(|t| t.sql_name())
            .or_else(|| self.g.text(&base, dct::IDENTIFIER).map(|v| format!("views.{v}")))
            .unwrap_or_else(|| self.label(&base));
        // The reviewed SQL is what OKF calls a sanctioned computation: other tools find it by the
        // type, the runtime and the heading `Computation`.
        let mut extra = format!("runtime: \"invariant\"\nexecutor:\n  resource: \"/{RUN_A_METRIC}\"\n  receipt: [\"revision\", \"source_calls\", \"rows\"]\n");
        extra.push_str(&(own("kind", "Metric view") + &own("sql-name", &name) + &own("based-on", &base_name)));
        extra.extend(self.g.text(m, inv::UNIT).map(|u| own("unit", &u)));
        let synonyms = sorted(self.g.objects(&concept, skos::ALT_LABEL).filter_map(text_of));
        extra.push_str(&own_list("synonyms", &synonyms));
        let mut body = self.front(m, COMPUTATION, &description, &["metric"], &extra);
        body.push_str(&format!("\n{description}\n"));
        self.section(&mut body, "Calculates", std::slice::from_ref(&concept));
        body.push_str(&format!("\n# Computation\n\n```sql\n{}\n```\n\nCalculate it again from the rows for every group and filter. Do not add up or average its results. In Invariant, write `METRIC({name})` in a query that reads `{base_name}`.\n", self.g.text(m, rr::SQL_QUERY).unwrap_or_default().trim()));
        let mut reads = vec![base];
        reads.extend(sorted(self.g.iris(m, inv::READS_COLUMN)));
        self.section(&mut body, "Reads", &reads);
        (description, body)
    }

    fn rule(&self, r: &str) -> (String, String) {
        let definition = self.g.text(r, skos::DEFINITION).unwrap_or_default();
        let severity = crate::rules::severity_name(self.g.iri(r, sh::SEVERITY).as_deref()).to_string();
        let mut body = self.front(r, "Business Rule", &definition, &["rule"], &own("severity", &severity));
        body.push_str(&format!("\n{definition}\n"));
        self.section(&mut body, "Applies to", &sorted(self.g.iris(r, inv::APPLIES_TO)));
        let sh = |l: &str| format!("http://www.w3.org/ns/shacl#{l}");
        let check = self.g.iri(r, NamedNodeRef::new_unchecked(&sh("sparql"))).and_then(|c| self.g.text(&c, NamedNodeRef::new_unchecked(&sh("select"))));
        if let Some(select) = check {
            body.push_str(&format!("\n# Check (SHACL-SPARQL)\n\n```sparql\n{}\n```\n", select.trim()));
        }
        (definition, body)
    }

    fn table(&self, t: &str) -> (String, String, usize) {
        let native = self.title(t);
        let kind = self.g.text(t, dct::TYPE).unwrap_or_else(|| "table".into()).to_lowercase();
        let description = self.g.description(t).unwrap_or_else(|| format!("Table {native}."));
        let table = crate::semantics::table_ref_from_iri(self.iris, t);
        let extra = table.as_ref().map(|r| own("source-system", &r.source) + &own("sql-name", &r.sql_name())).unwrap_or_default();
        let kind = if kind == "metric_view" {
            "Metric view at the source"
        } else if kind.contains("view") {
            "View at the source"
        } else {
            "Table"
        };
        let mut body = self.front(t, kind, &description, &["table"], &extra);
        body.push_str(&format!("\n{description}\n{}", self.markdown(t)));
        self.section(&mut body, "Describes", &sorted(self.g.iris(t, dct::SUBJECT)));
        body.push_str("\n# Schema\n\n| Column | Type | Value dictionary | Notes |\n|---|---|---|---|\n");
        let columns = columns_of(&self.g, t);
        let (mut exceptions, mut open, mut open_total) = (String::new(), String::new(), 0);
        for c in &columns {
            let dictionary = self.g.iri(c, inv::USES_CODE_LIST);
            let mut notes = vec![];
            if self.g.text(c, inv::PRIMARY_KEY).as_deref() == Some("true") {
                notes.push("primary key".to_string());
            }
            for r in mapping::targets(&self.g, c) {
                notes.push(format!("refers to {}", self.name(&r)));
            }
            for p in sorted(self.g.iris(c, dct::SUBJECT)) {
                notes.push(format!("holds {}", self.link(&p)));
            }
            if let Some(s) = self.g.text(c, inv::SENSITIVITY) {
                notes.push(format!("sensitivity {}", inline(&s)));
            }
            if let Some(name) = self.g.text(c, dct::TITLE) {
                notes.push(inline(&name));
            }
            if let Some(d) = self.g.description(c) {
                notes.push(inline(&d));
            }
            body.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                code(&self.label(c)),
                inline(&self.g.text(c, inv::DATA_TYPE).unwrap_or_default()),
                dictionary.as_ref().map(|s| self.link(s)).unwrap_or_default(),
                notes.join("; ")
            ));

            let mut unexplained = vec![];
            for v in self.pointing_at(c, inv::FIELD) {
                let Some(raw) = self.g.text(&v, inv::VALUE) else { continue };
                let entry = self.g.iri(&v, inv::DENOTES);
                let decided = match (&entry, self.g.iri(&v, inv::EXCLUDED_FROM)) {
                    (_, Some(_)) => "nothing in this column".to_string(),
                    (Some(e), None) if self.g.iri(&v, inv::MATCHED_IN).is_none() => self.name(e),
                    (Some(_), None) => continue,
                    (None, None) => {
                        unexplained.push(raw);
                        continue;
                    }
                };
                exceptions.push_str(&format!("| {} | {} | {decided} |\n", code(&self.label(c)), code(&raw)));
            }
            if !unexplained.is_empty() {
                open_total += unexplained.len();
                unexplained.sort();
                let more = unexplained.len().saturating_sub(OPEN_VALUES);
                let shown = unexplained.iter().take(OPEN_VALUES).map(|v| code(v)).collect::<Vec<_>>().join(", ");
                open.push_str(&format!("* {}: {shown}{}\n", code(&self.label(c)), if more > 0 { format!(" and {more} more") } else { String::new() }));
            }
        }
        if columns.iter().any(|c| self.g.iri(c, inv::USES_CODE_LIST).is_some()) {
            body.push_str("\nA value in a column with a value dictionary means the one entry of that dictionary that has it as a code or name. Upper and lower case do not matter.\n");
        }
        let mut joins = String::new();
        for key in mapping::joins_of(&self.g, t) {
            let pairs: Vec<String> = key.pairs.iter().map(|(a, b)| format!("{} = {}", code(a), code(b))).collect();
            joins.push_str(&format!("* {} where {}\n", self.name(&key.to_table), pairs.join(" and ")));
        }
        if !joins.is_empty() {
            body.push_str(&format!("\n# Joins with several columns\n\nAll columns have to be the same, or rows are counted several times.\n\n{joins}"));
        }
        if !exceptions.is_empty() {
            body.push_str(&format!("\n# Exceptions\n\nHere the column decides, not its dictionary.\n\n| Column | Value | Means |\n|---|---|---|\n{exceptions}"));
        }
        if !open.is_empty() {
            body.push_str(&format!("\n# Values without a meaning\n\nFound in the data and not explained. Report them; do not guess or count them as empty.\n\n{open}"));
        }
        self.section(&mut body, "Metrics", &self.pointing_at(t, dct::SOURCE).into_iter().filter(|m| self.g.is_a(m, inv::METRIC)).collect::<Vec<_>>());
        self.section(&mut body, "Rules", &sorted(std::iter::once(t.to_string()).chain(columns).flat_map(|x| self.g.subjects(inv::APPLIES_TO, &x))));
        (description, body, open_total)
    }

    fn view(&self, v: &str) -> (String, String) {
        let description = self.g.text(v, dct::DESCRIPTION).unwrap_or_else(|| format!("View {}.", self.label(v)));
        let extra = self.g.text(v, dct::IDENTIFIER).map(|n| own("sql-name", &format!("views.{n}"))).unwrap_or_default();
        let mut body = self.front(v, "View", &description, &["view"], &extra);
        body.push_str(&format!("\n{description}\n{}", self.markdown(v)));
        self.section(&mut body, "Describes", &sorted(self.g.iris(v, dct::SUBJECT)));
        let mut columns: Vec<(i64, String)> = self.g.subjects(dct::IS_PART_OF, v).into_iter().map(|c| (self.g.text(&c, inv::ORDINAL).and_then(|o| o.parse().ok()).unwrap_or(0), c)).collect();
        columns.sort();
        columns.dedup();
        if !columns.is_empty() {
            body.push_str("\n# Schema\n\n| Column | Type | Notes |\n|---|---|---|\n");
            for (_, c) in &columns {
                let notes = sorted(self.g.iris(c, dct::SUBJECT)).iter().map(|p| format!("holds {}", self.link(p))).collect::<Vec<_>>().join("; ");
                body.push_str(&format!("| {} | {} | {notes} |\n", code(&self.label(c)), inline(&self.g.text(c, inv::DATA_TYPE).unwrap_or_default())));
            }
        }
        if let Some(sql) = self.g.text(v, rr::SQL_QUERY) {
            body.push_str(&format!("\n# SQL\n\n```sql\n{}\n```\n", sql.trim()));
        }
        self.section(&mut body, "Built from", &sorted(self.g.iris(v, dct::SOURCE)));
        self.section(&mut body, "Metrics", &self.pointing_at(v, dct::SOURCE).into_iter().filter(|m| self.g.is_a(m, inv::METRIC)).collect::<Vec<_>>());
        (description, body)
    }

    fn document(&self, d: &str) -> (String, String) {
        let description = self.g.text(d, dct::DESCRIPTION).unwrap_or_else(|| format!("Document {}.", self.label(d)));
        let mut body = self.front(d, "Document", &description, &["document"], "");
        body.push_str(&format!("\n{description}\n{}", self.markdown(d)));
        self.section(&mut body, "Cited by", &self.pointing_at(d, dct::SOURCE));
        (description, body)
    }

    fn dictionary(&self, s: &str) -> (String, String) {
        let entries = self.pointing_at(s, skos::IN_SCHEME);
        let description = self.g.text(s, dct::DESCRIPTION).unwrap_or_else(|| format!("{} entries with their codes and names.", entries.len()));
        let mut body = self.front(s, "Value Dictionary", &description, &["value-dictionary"], &format!("x-invariant-entries: {}\n", entries.len()));
        body.push_str(&format!("\n{description}\n\n# Entries\n\n| Entry | Codes | Names | Same thing elsewhere | Identifier |\n|---|---|---|---|---|\n"));
        let mut rows: Vec<(String, String)> = entries.into_iter().map(|e| (self.label(&e), e)).collect();
        rows.sort();
        let mut related = String::new();
        for (label, e) in rows {
            let codes = sorted(self.g.objects(&e, skos::NOTATION).filter_map(text_of)).iter().map(|c| code(c)).collect::<Vec<_>>().join(", ");
            let mut names = BTreeSet::new();
            for p in [skos::PREF_LABEL, skos::ALT_LABEL] {
                for t in self.g.objects(&e, p) {
                    let Term::Literal(l) = t else { continue };
                    if l.value() != label || l.language().is_some_and(|g| g != "en") {
                        names.insert(match l.language() {
                            Some(g) => format!("{} ({g})", inline(l.value())),
                            None => inline(l.value()),
                        });
                    }
                }
            }
            let links: Vec<String> = [skos::EXACT_MATCH, owl::SAME_AS, skos::CLOSE_MATCH]
                .into_iter()
                .flat_map(|p| sorted(self.g.iris(&e, p)).into_iter().map(move |l| if p == skos::CLOSE_MATCH { format!("<{l}> (similar)") } else { format!("<{l}>") }))
                .collect();
            for q in self.g.about(&e) {
                let Term::NamedNode(o) = &q.object else { continue };
                if o.as_str() != e && q.predicate != skos::BROADER && !self.g.iris(o.as_str(), skos::IN_SCHEME).is_empty() {
                    related.push_str(&format!("* {}, {}: {}\n", inline(&label), inline(&self.label(q.predicate.as_str())), inline(&self.label(o.as_str()))));
                }
            }
            body.push_str(&format!("| {} | {codes} | {} | {} | <{e}> |\n", inline(&label), names.into_iter().collect::<Vec<_>>().join(", "), links.join(" ")));
        }
        if !related.is_empty() {
            body.push_str(&format!("\n# Relationships\n\n{related}"));
        }
        (description, body)
    }

    /// Classes, properties and individuals: every statement about them, in words.
    fn formal(&self, s: &str) -> (String, String) {
        let role = sorted_roles(&self.g, s).first().copied();
        let kind = match role {
            Some(Role::Class) => "Class",
            Some(Role::Entity) => "Individual",
            Some(Role::ObjectProperty) => "Object Property",
            Some(Role::DatatypeProperty) => "Datatype Property",
            Some(Role::AnnotationProperty | Role::Property) => "Property",
            _ => "Resource",
        };
        let description = [skos::DEFINITION, rdfs::COMMENT, dct::DESCRIPTION].into_iter().find_map(|p| self.g.text(s, p)).unwrap_or_else(|| format!("{kind} {}.", self.label(s)));
        let mut body = self.front(s, kind, &description, &["ontology"], "");
        body.push_str(&format!("\n{description}\n\n# Statements\n\n| Property | Value |\n|---|---|\n"));
        let mut rows = BTreeSet::new();
        for q in self.g.about(s) {
            let value = match &q.object {
                Term::NamedNode(o) => self.name(o.as_str()),
                Term::Literal(l) => match l.language() {
                    Some(g) => format!("{} ({g})", inline(l.value())),
                    None => inline(l.value()),
                },
                _ => continue,
            };
            rows.insert(format!("| <{}> | {value} |\n", q.predicate.as_str()));
        }
        body.extend(rows);
        self.section(&mut body, "Formal definition of", &self.pointing_at(s, inv::FORMALIZED_BY));
        (description, body)
    }

    fn domain(&self, d: &str) -> (String, String) {
        let slug = self.domain_slug(d).unwrap_or_default();
        let description = self.g.text(d, dct::DESCRIPTION).unwrap_or_else(|| format!("Everything that belongs to {}.", self.label(d)));
        let mut body = self.front(d, "Domain", &description, &["domain"], "");
        body.push_str(&format!("\n{description}\n"));
        self.section(&mut body, "Part of", &sorted(self.g.iris(d, dct::IS_PART_OF)));
        self.section(&mut body, "Subdomains", &self.pointing_at(d, dct::IS_PART_OF));
        for (dir, heading, _) in DIRECTORIES.iter().filter(|d| d.0 != "domains") {
            let mut members: Vec<(String, String)> =
                self.paths.iter().filter(|(s, (at, _))| at == dir && self.domains.get(*s).is_some_and(|d| d.contains(&slug))).map(|(s, _)| (self.title(s), s.clone())).collect();
            members.sort();
            self.section(&mut body, heading, &members.into_iter().map(|m| m.1).collect::<Vec<_>>());
        }
        (description, body)
    }

    fn domain_slug(&self, d: &str) -> Option<String> {
        d.strip_prefix(&format!("{}domain/", self.iris.base)).map(vocab::dec)
    }
}

fn sorted_roles(g: &Index, s: &str) -> Vec<Role> {
    g.iris(s, rdf::TYPE).iter().filter_map(|t| role_of_type(NamedNodeRef::new_unchecked(t))).filter(|r| *r != Role::Concept).collect::<BTreeSet<_>>().into_iter().collect()
}

/// The business domains each resource belongs to, its home first, as far as the exported graphs
/// say it.
fn domains(g: &Index, iris: &Iris, plan: &ScopePlan) -> HashMap<String, Vec<String>> {
    let graphs: HashMap<&str, &str> = plan.parts.iter().filter_map(|p| Some((p.graph.as_str(), p.domain.as_deref()?))).filter(|(_, d)| *d != "shared" && !d.starts_with("source:")).collect();
    let prefix = format!("{}domain/", iris.base);
    let mut out: HashMap<String, String> = HashMap::new();
    let mut assigned: HashSet<String> = HashSet::new();
    let mut also: BTreeSet<(String, String)> = BTreeSet::new();
    for q in &plan.quads {
        let NamedOrBlankNode::NamedNode(s) = &q.subject else { continue };
        if q.predicate == dct::HAS_PART {
            also.extend(s.as_str().strip_prefix(&prefix).map(vocab::dec).and_then(|d| Some((iri_of(q.object.clone())?, d))));
            continue;
        }
        // What is said about a column places its table.
        let of = g.iri(s.as_str(), dct::IS_PART_OF).unwrap_or_else(|| s.as_str().to_string());
        if q.predicate == inv::IN_DOMAIN {
            if let Some(d) = iri_of(q.object.clone()).and_then(|d| d.strip_prefix(&prefix).map(vocab::dec)) {
                assigned.insert(of.clone());
                out.insert(of, d);
            }
        } else if let (GraphName::NamedNode(graph), false) = (&q.graph_name, assigned.contains(&of))
            && let Some(d) = graphs.get(graph.as_str())
        {
            let slot = out.entry(of).or_insert_with(|| d.to_string());
            if *d < slot.as_str() {
                *slot = d.to_string();
            }
        }
    }
    let mut out: HashMap<String, Vec<String>> = out.into_iter().map(|(s, d)| (s, vec![d])).collect();
    for (item, d) in also {
        let list = out.entry(item).or_default();
        if !list.contains(&d) {
            list.push(d);
        }
    }
    out
}

/// One file name per resource. Resources of one directory whose titles would give the same name
/// all get their domain or source added, and then their identifier's hash.
fn name_files(kinds: &BTreeMap<String, &'static str>, title: impl Fn(&str) -> String, qualifier: impl Fn(&str) -> Option<String>) -> BTreeMap<String, (&'static str, String)> {
    let base = |s: &str| Some(slug(&title(s))).filter(|n| !n.is_empty());
    let named = |s: &str, step: usize| -> String {
        let plain = base(s).unwrap_or_else(|| "untitled".into());
        let qualified = qualifier(s).map(|q| format!("{plain}-{}", slug(&q))).unwrap_or_else(|| plain.clone());
        match step {
            0 if base(s).is_some() => plain,
            0 | 1 => qualified,
            _ => format!("{plain}-{}", short_hash(s)),
        }
    };
    let mut step: BTreeMap<&String, usize> = kinds.keys().map(|k| (k, 0)).collect();
    loop {
        let mut by_name: HashMap<(&str, String), Vec<&String>> = HashMap::new();
        for (s, dir) in kinds {
            by_name.entry((*dir, named(s, step[s]))).or_default().push(s);
        }
        let mut changed = false;
        for ((_, name), same) in by_name {
            if same.len() > 1 || name == "index" || name == "log" {
                for s in same {
                    let at = step.entry(s).or_default();
                    if *at < 2 {
                        *at += 1;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    kinds.iter().map(|(s, dir)| (s.clone(), (*dir, named(s, step[s])))).collect()
}

/// Every resource that is a thing of its own, with the directory of its kind.
fn kinds(g: &Index, iris: &Iris, plan: &ScopePlan) -> BTreeMap<String, &'static str> {
    let mut kinds: BTreeMap<String, &'static str> = BTreeMap::new();
    let glossary = iris.concept_scheme();
    for (class, dir) in [
        (inv::DOMAIN_CLASS, "domains"),
        (csvw::TABLE, "tables"),
        (rr::R2RML_VIEW, "views"),
        (inv::DOCUMENT, "documents"),
        (inv::METRIC, "metric_views"),
        (inv::RULE, "documented_rules"),
        (skos::CONCEPT_SCHEME, "value_dictionaries"),
    ] {
        for s in g.subjects(rdf::TYPE, class.as_str()) {
            if s != glossary.as_str() {
                kinds.entry(s).or_insert(dir);
            }
        }
    }
    // Entries of a dictionary are in its file; every other concept is a page of the glossary.
    for c in g.subjects(rdf::TYPE, skos::CONCEPT.as_str()) {
        let entry = g.iris(&c, skos::IN_SCHEME).iter().any(|s| kinds.get(s) == Some(&"value_dictionaries"));
        if !entry {
            kinds.entry(c).or_insert("concepts");
        }
    }
    let shapes = format!("{}ontology/shapes#", iris.base);
    let subjects: BTreeSet<String> =
        plan.quads.iter().filter(|q| q.predicate == rdf::TYPE).filter_map(|q| if let NamedOrBlankNode::NamedNode(s) = &q.subject { Some(s.as_str().to_string()) } else { None }).collect();
    for s in subjects {
        if iris.is_local(&s) && !s.starts_with(&shapes) && !kinds.contains_key(&s) && !g.is_a(&s, skos::CONCEPT) && !sorted_roles(g, &s).is_empty() {
            kinds.insert(s, "ontology");
        }
    }
    // Domains that are only named by what is in them still get their file.
    for d in domains(g, iris, plan).values().flatten() {
        kinds.entry(iris.domain(d).into_string()).or_insert("domains");
    }
    kinds
}

/// How many resources of each kind a plan holds, by the headings of the root index.
pub fn contents(iris: &Iris, plan: &ScopePlan) -> Vec<(&'static str, usize)> {
    let kinds = kinds(&Index::new(&plan.quads), iris, plan);
    DIRECTORIES.iter().map(|(dir, heading, _)| (*heading, kinds.values().filter(|d| *d == dir).count())).filter(|(_, n)| *n > 0).collect()
}

/// `scope` is the exported domain. `history` gives the last change of each of the resources it is
/// asked for; what it leaves out was never recorded.
pub fn write(iris: &Iris, plan: &ScopePlan, at: DateTime<Utc>, scope: Option<&str>, history: &dyn Fn(&BTreeSet<String>) -> Result<Changes>) -> Result<Bundle> {
    let g = Index::new(&plan.quads);
    let kinds = kinds(&g, iris, plan);
    let domains = domains(&g, iris, plan);
    let mut w = Writer { g, iris, paths: BTreeMap::new(), domains, changes: Changes::new() };
    w.paths =
        name_files(&kinds, |s| w.title(s), |s| crate::semantics::table_ref_from_iri(iris, s).filter(|_| kinds[s] == "tables").map(|t| t.source).or_else(|| w.domains.get(s).map(|d| d[0].clone())));
    w.changes = history(&w.paths.keys().flat_map(|s| w.parts(s)).collect())?;

    let mut files: Vec<(String, Vec<u8>)> = vec![];
    let mut listing: BTreeMap<&str, Vec<(String, String, String)>> = BTreeMap::new();
    let mut log: BTreeSet<(std::cmp::Reverse<String>, String)> = BTreeSet::new();
    let mut open_values = 0;
    for (s, (dir, name)) in &w.paths {
        let (description, body) = match *dir {
            "domains" => w.domain(s),
            "concepts" => w.concept(s),
            "metric_views" => w.metric(s),
            "documented_rules" => w.rule(s),
            "tables" => {
                let (description, body, open) = w.table(s);
                open_values += open;
                (description, body)
            }
            "views" => w.view(s),
            "documents" => w.document(s),
            "value_dictionaries" => w.dictionary(s),
            _ => w.formal(s),
        };
        let group = w.domains.get(s).filter(|_| *dir != "domains").map(|d| w.label(iris.domain(&d[0]).as_str())).unwrap_or_default();
        listing.entry(dir).or_default().push((group, inline(&w.title(s)), format!("({}.md) - {}", vocab::enc(name), one_line(&description))));
        if let Some(c) = w.changed(s) {
            log.insert((std::cmp::Reverse(instant(&c.at)), format!("* **Update**: {}", w.link(s))));
        }
        files.push((format!("{dir}/{name}.md"), body.into_bytes()));
    }
    let documents = files.len();

    let about = scope.map(|d| w.label(iris.domain(d).as_str()));
    let title = about.as_ref().map_or_else(|| "Published knowledge".to_string(), |d| format!("{d} knowledge"));
    let what = "terms, metrics, rules, tables and value dictionaries";
    let description = about.map_or_else(
        || format!("What an organisation's data means: {what}. Use it to understand and query that data."),
        |d| format!("What the data of {d} means: {what}. Use it to understand and query that data."),
    );
    let mut root = format!("---\nokf_version: \"{VERSION}\"\ntitle: {}\ndescription: {}\nx-invariant-revision: {}\n---\n\n# Contents\n\n", quoted(&title), quoted(&description), plan.revision);
    for (dir, heading, about) in DIRECTORIES {
        let Some(entries) = listing.get_mut(dir) else { continue };
        entries.sort();
        root.push_str(&format!("* [{heading}]({dir}/) - {}: {about}\n", entries.len()));
        let mut index = String::new();
        let mut current: Option<&str> = None;
        for (group, title, rest) in entries.iter() {
            if current != Some(group) {
                let title = if group.is_empty() { heading } else { group };
                index.push_str(&format!("{}# {}\n\n", if current.is_some() { "\n" } else { "" }, inline(title)));
                current = Some(group);
            }
            index.push_str(&format!("* [{title}]{rest}\n"));
        }
        files.push((format!("{dir}/index.md"), index.into_bytes()));
    }
    if listing.contains_key("metric_views") {
        let about = "How to run the SQL of a metric and what to keep as proof.";
        root.push_str("* [References](references/) - 1: how to use the files above\n");
        files.push(("references/index.md".into(), format!("# References\n\n* [Run a metric](run-a-metric.md) - {about}\n").into_bytes()));
        files.push((RUN_A_METRIC.into(), format!("---\ntype: \"Reference\"\ntitle: \"Run a metric\"\ndescription: {}\nstatus: stable\n---\n\nSend the SQL under `Computation` unchanged to Invariant, either with the MCP tool `query` (`\"language\": \"sql\"`) or with `POST /api/query/sql`. To group or filter, write `METRIC(name)` in a query of your own that reads the same table or view; the name is in `x-invariant-sql-name`.\n\nKeep these parts of the answer:\n\n* `revision`: the published definitions that were used\n* `source_calls`: the SQL each source ran\n* `rows`: the result\n", quoted(about)).into_bytes()));
    }
    files.push(("index.md".into(), root.into_bytes()));
    let mut text = String::from("# Update log\n");
    let older = log.len().saturating_sub(LOGGED);
    let mut day = String::new();
    let export = (std::cmp::Reverse(instant(&at)), format!("* **Export**: Published revision {}, {documents} files.", plan.revision));
    for (std::cmp::Reverse(when), line) in std::iter::once(export).chain(log.into_iter().take(LOGGED)) {
        if when[..10] != day {
            day = when[..10].to_string();
            text.push_str(&format!("\n## {day}\n\n"));
        }
        text.push_str(&format!("{line}\n"));
    }
    if older > 0 {
        text.push_str(&format!("\n{older} older changes are in the revisions of the knowledge base.\n"));
    }
    files.push(("log.md".into(), text.into_bytes()));
    let (checks, errors) = check(&files);
    Ok(Bundle { files, documents, checks, errors, open_values })
}

/// Where a link or a path field leads (§6): a path from the bundle root. `None` is outside.
fn resolve(from: &str, target: &str) -> Option<String> {
    let target = target.split(['#', '?']).next().unwrap_or_default();
    if target.split(['/', '.']).next().is_some_and(|s| s.contains(':')) {
        return None;
    }
    let mut at: Vec<String> = if target.starts_with('/') { vec![] } else { from.split('/').map(str::to_string).collect() };
    at.pop();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(at.pop()?),
            p => at.push(vocab::dec(p)),
        }
    }
    Some(at.join("/"))
}

/// A timestamp in one of the two forms of §5. A date is the start of that day in UTC.
fn time(v: &serde_yaml::Value) -> Option<DateTime<Utc>> {
    let v = v.as_str()?;
    let day = || chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d").ok().filter(|_| v.len() == 10)?.and_hms_opt(0, 0, 0).map(|d| d.and_utc());
    DateTime::parse_from_rfc3339(v).ok().map(|d| d.to_utc()).or_else(day)
}

fn is_actor(v: &serde_yaml::Value) -> bool {
    v.as_str().is_some_and(|a| a.split_once([':', '/']).is_some_and(|(x, y)| !x.is_empty() && !y.is_empty()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trust {
    Unverified,
    MachineConfirmed,
    HumanReviewed,
}

/// The trust tier of §5.3: only an approval that is not older than the content counts.
pub fn trust(front: &serde_yaml::Value) -> Trust {
    let events = match front.get("verified") {
        Some(serde_yaml::Value::Sequence(all)) => all.iter().collect(),
        Some(one) => vec![one],
        None => vec![],
    };
    let written = front.get("generated").map(|g| g.get("at").and_then(time));
    let current = events.into_iter().filter_map(|e| Some((e.get("by")?.as_str()?, e.get("at").and_then(time)?))).filter(|(_, at)| match written {
        None => true,
        Some(written) => written.is_some_and(|w| *at >= w),
    });
    current.map(|(by, _)| if by.starts_with("human:") { Trust::HumanReviewed } else { Trust::MachineConfirmed }).max().unwrap_or(Trust::Unverified)
}

/// The keys OKF 0.3 defines for a concept. Every other key must say whose it is.
const KEYS: [&str; 17] = [
    "type",
    "title",
    "description",
    "resource",
    "tags",
    "sources",
    "usage_window",
    "generated",
    "verified",
    "status",
    "superseded_by",
    "stale_after",
    "runtime",
    "parameters",
    "computation",
    "executor",
    "attester",
];

/// The first fenced block under a heading `Computation` (§10.3), and how many blocks are there.
fn computation(body: &str) -> (Option<String>, usize) {
    let (mut inside, mut fence, mut blocks) = (false, false, 0);
    let mut first = None;
    let mut text = String::new();
    for line in body.lines() {
        if line.starts_with("```") {
            fence = !fence;
            if inside && fence {
                blocks += 1;
                text.clear();
            } else if inside && blocks == 1 {
                first = Some(text.trim().to_string()).filter(|t| !t.is_empty());
            }
        } else if fence {
            text.push_str(line);
            text.push('\n');
        } else if let Some(title) = line.strip_prefix("# ") {
            inside = title.trim() == "Computation";
        }
    }
    (first, blocks)
}

/// What is wrong with one concept's frontmatter, by the rules a producer has to follow.
fn faults(name: &str, front: &serde_yaml::Value, body: &str, names: &HashSet<&str>) -> Vec<String> {
    let mut out = vec![];
    let leads = |v: &serde_yaml::Value| match v.as_str() {
        Some(t) if !t.starts_with('/') => !t.is_empty(),
        Some(t) => resolve(name, t).is_some_and(|p| names.contains(p.as_str())),
        None => false,
    };
    if front.get("type").and_then(|t| t.as_str()).is_none_or(str::is_empty) {
        out.push("has no type".to_string());
    }
    for key in front.as_mapping().into_iter().flat_map(|m| m.keys()).filter_map(|k| k.as_str()) {
        if !KEYS.contains(&key) && !key.starts_with("x-") {
            out.push(format!("uses the key {key}, which OKF does not define"));
        }
    }
    if front.get("status").is_some_and(|s| !matches!(s.as_str(), Some("draft" | "stable" | "deprecated"))) {
        out.push("has an unknown status".into());
    }
    let events = front.get("verified").and_then(|v| v.as_sequence()).cloned().unwrap_or_default();
    for e in front.get("generated").into_iter().chain(&events) {
        if !e.get("by").is_some_and(is_actor) || e.get("at").and_then(time).is_none() {
            out.push("says who or when in a form OKF does not know".into());
        }
    }
    let sources = front.get("sources").and_then(|s| s.as_sequence()).cloned().unwrap_or_default();
    let run = front.get("executor").and_then(|e| e.get("resource"));
    if !sources.iter().map(|s| s.get("resource")).chain([front.get("superseded_by"), run].into_iter().filter(Option::is_some)).all(|v| v.is_some_and(leads)) {
        out.push("has a path that leads nowhere".into());
    }
    if front.get("type").and_then(|t| t.as_str()) == Some(COMPUTATION) && (front.get("runtime").and_then(|r| r.as_str()).is_none_or(str::is_empty) || !matches!(computation(body), (Some(_), 1))) {
        out.push("is a computation without a runtime or without exactly one block of code".into());
    }
    out
}

/// Conformance with OKF 0.3 (§11.1), what the specification asks of a producer (§4 to §10), and
/// that every link in an index and in the log leads to a file of the bundle. Links in text that
/// people wrote may be broken, which OKF allows; they are counted.
pub fn check(files: &[(String, Vec<u8>)]) -> (Vec<String>, Vec<String>) {
    let mut errors = vec![];
    let names: HashSet<&str> = files.iter().map(|f| f.0.as_str()).collect();
    let folders: HashSet<&str> = files.iter().filter_map(|f| f.0.rsplit_once('/').map(|x| x.0)).collect();
    let mut seen = HashSet::new();
    let mut tiers: BTreeMap<Trust, usize> = BTreeMap::new();
    let mut broken = 0;
    for (name, bytes) in files {
        if !seen.insert(name.to_lowercase()) {
            errors.push(format!("{name}: two files have this name"));
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            errors.push(format!("{name}: not UTF-8"));
            continue;
        };
        let (front, body) = match text.strip_prefix("---\n").map(|r| r.split_once("\n---\n")) {
            None => (None, text),
            Some(None) => {
                errors.push(format!("{name}: the frontmatter does not end"));
                continue;
            }
            // A key that is there twice is an error for the parser too.
            Some(Some((yaml, body))) => match serde_yaml::from_str::<serde_yaml::Value>(yaml) {
                Ok(v) if v.is_mapping() => (Some(v), body),
                _ => {
                    errors.push(format!("{name}: the frontmatter is not a YAML mapping"));
                    continue;
                }
            },
        };
        let dead: Vec<&str> =
            body.split("](").skip(1).filter_map(|r| r.split(')').next()).filter(|t| resolve(name, t).is_some_and(|p| !names.contains(p.as_str()) && !folders.contains(p.as_str()))).collect();
        let reserved = matches!(name.rsplit('/').next(), Some("index.md" | "log.md"));
        if !reserved {
            broken += dead.len();
            match &front {
                Some(v) => {
                    errors.extend(faults(name, v, body, &names).into_iter().map(|f| format!("{name}: {f}")));
                    *tiers.entry(trust(v)).or_default() += 1;
                }
                None => errors.push(format!("{name}: no frontmatter")),
            }
            continue;
        }
        errors.extend(dead.iter().map(|t| format!("{name}: {t} leads nowhere")));
        match &front {
            Some(v) if name == "index.md" => {
                if v.get("okf_version").and_then(|v| v.as_str()) != Some(VERSION) {
                    errors.push(format!("{name}: does not say it is OKF {VERSION}"));
                }
            }
            Some(_) => errors.push(format!("{name}: must not have frontmatter")),
            None => {}
        }
        if name.ends_with("log.md") {
            let days: Vec<&str> = body.lines().filter_map(|l| l.strip_prefix("## ")).collect();
            if !days.iter().all(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok()) || !days.is_sorted_by(|a, b| a > b) {
                errors.push(format!("{name}: the days are not dates with the newest first"));
            }
        }
    }
    let n = |t| tiers.get(&t).copied().unwrap_or(0);
    let mut checks = vec![
        format!("OKF {VERSION}: {} concept documents in {} files checked, {} errors", tiers.values().sum::<usize>(), files.len(), errors.len()),
        format!("Trust: {} human-reviewed, {} machine-confirmed, {} unverified", n(Trust::HumanReviewed), n(Trust::MachineConfirmed), n(Trust::Unverified)),
    ];
    if broken > 0 {
        checks.push(format!("{broken} links in written text lead to no file, which OKF allows"));
    }
    (checks, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaml(s: &str) -> serde_yaml::Value {
        serde_yaml::from_str(s).unwrap()
    }

    /// The rules and the worked example of the specification (§5.3, appendix A).
    #[test]
    fn trust_counts_only_current_approvals() {
        let tier = |s: &str| trust(&yaml(s));
        assert_eq!(tier("type: Metric"), Trust::Unverified);
        assert_eq!(tier("generated: {by: a/1, at: '2026-06-20T14:00:00Z'}\nverified: {by: 'human:ahormati', at: '2026-06-25T09:00:00Z'}"), Trust::HumanReviewed);
        assert_eq!(tier("generated: {by: a/1, at: '2026-06-10T14:00:00Z'}\nverified: {by: 'process:nightly', at: '2026-06-12T08:00:00Z'}"), Trust::MachineConfirmed);
        // Written again after the approval.
        assert_eq!(tier("generated: {by: a/1, at: '2026-07-01T00:00:00Z'}\nverified: {by: 'human:ahormati', at: '2026-06-25T09:00:00Z'}"), Trust::Unverified);
        assert_eq!(tier("generated: {by: a/1, at: '2026-06-25'}\nverified: [{by: 'human:a', at: '2026-06-24'}, {by: 'team:finance', at: '2026-06-25'}]"), Trust::MachineConfirmed);
        // An event without a time is ignored.
        assert_eq!(tier("verified: [{by: 'human:a'}]"), Trust::Unverified);
        assert_eq!(tier("verified: {by: 'human:a', at: '2026-06-24T09:00:00'}"), Trust::Unverified, "no time zone");
    }

    #[test]
    fn links_resolve_from_their_file_or_the_root() {
        let at = |t| resolve("metrics/income.md", t);
        assert_eq!(at("../computations/revenue.md").as_deref(), Some("computations/revenue.md"));
        assert_eq!(at("/tables/a%20b.md#schema").as_deref(), Some("tables/a b.md"));
        assert_eq!(at("other.md").as_deref(), Some("metrics/other.md"));
        assert_eq!(at("../../etc/passwd"), None, "outside the bundle");
        assert_eq!(at("https://example.com/x"), None);
    }

    #[test]
    fn faults_are_found() {
        let bundle = |front: &str, body: &str| {
            vec![("index.md".to_string(), b"---\nokf_version: \"0.3\"\n---\n\n# Contents\n\n* [A](a.md) - a\n".to_vec()), ("a.md".to_string(), format!("---\n{front}\n---\n{body}").into_bytes())]
        };
        let errors = |front: &str, body: &str| check(&bundle(front, body)).1;
        assert_eq!(errors("type: Reference\nx-acme-owner: me", "[gone](/gone.md)"), Vec::<String>::new());
        assert_eq!(errors("type: Attested Computation\nruntime: postgres", "# Computation\n\n```sql\nSELECT 1\n```\n"), Vec::<String>::new());
        for (front, body) in [
            ("title: no type", ""),
            ("type: A\ntype: B", ""),
            ("type: A\nowner: me", ""),
            ("type: A\nstatus: certified", ""),
            ("type: A\ngenerated: {by: someone, at: '2026-06-20T14:00:00Z'}", ""),
            ("type: A\ngenerated: {by: 'human:a', at: yesterday}", ""),
            ("type: A\nstatus: deprecated\nsuperseded_by: /b.md", ""),
            ("type: Attested Computation", "# Computation\n\n```sql\nSELECT 1\n```\n"),
            ("type: Attested Computation\nruntime: postgres", "# SQL\n\n```sql\nSELECT 1\n```\n"),
        ] {
            assert_eq!(errors(front, body).len(), 1, "{front}: {:?}", errors(front, body));
        }
    }

    #[test]
    fn only_people_are_called_human() {
        assert_eq!(actor("human:ana"), "human:ana");
        assert_eq!(actor("llm:openai/gpt"), "openai/gpt");
        assert_eq!(actor("rules"), "process:rules");
        assert_eq!(actor("ana"), "process:ana");
        assert_eq!(actor("process:discovery:erp"), "process:discovery:erp");
        assert!(actor("invariant").starts_with("invariant/"));
    }
}
