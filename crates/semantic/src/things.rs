//! Which columns of a table name the same real thing.
//!
//! `customerID` and `companyName` of a customer table are two names of one customer: its code
//! and what people call it. They belong in one value dictionary with one entry per customer, not
//! in two dictionaries that know nothing of each other. The columns are found by their names; the
//! data has the last word ([`Pairs::rows`]): a code that stands for two names is no code.
//!
//! What only describes a thing, like the contact of a customer, is a plain column.

use crate::model::{ColumnMeta, ExtractionDecision, ExtractionPolicy, Sensitivity, TableMeta, classify_sensitivity, extraction_decision};
use crate::reference;
use crate::resolve::normalize;
use crate::semantics::{singular, title_case};
use crate::store::Changeset;
use invariant_core::graph::{Lookup, en, lit};
use invariant_core::vocab::{ColumnRef, Iris, Layer, dct, inv, nn, rdf, rdfs, skos};
use oxigraph::model::*;
use oxigraph::store::Store;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The code column and the name column of one kind of thing.
#[derive(Clone, Debug, PartialEq)]
pub struct Thing {
    pub key: String,
    pub name: String,
    /// What the thing is called, from the table or column names: "Customer".
    pub title: String,
    /// The table is about this thing. Otherwise it is part of a wider table, like the category
    /// in a product table.
    pub own: bool,
}

/// The words of a technical name: `dim_customer`, `companyName` and `CustomerID` alike.
pub fn words(name: &str) -> Vec<String> {
    let c: Vec<char> = name.chars().collect();
    let (mut out, mut word) = (vec![], String::new());
    for (i, ch) in c.iter().enumerate() {
        let starts = ch.is_uppercase() && i > 0 && (c[i - 1].is_lowercase() || c[i - 1].is_uppercase() && c.get(i + 1).is_some_and(|n| n.is_lowercase()));
        if (starts || !ch.is_alphanumeric()) && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        if ch.is_alphanumeric() {
            word.extend(ch.to_lowercase());
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// The words of a table's name that say what is in it, without modelling prefixes.
pub fn table_words(name: &str) -> Vec<String> {
    let all = words(name);
    let skip = all.iter().take_while(|w| ["dim", "d", "tbl", "t", "stg", "raw", "ref", "lkp", "lookup", "vw", "v", "gold", "silver", "bronze"].contains(&w.as_str())).count();
    let mut out = if skip < all.len() { all[skip..].to_vec() } else { all };
    while out.len() > 1 && ["dim", "tbl", "lookup", "master", "table"].contains(&out[out.len() - 1].as_str()) {
        out.pop();
    }
    out
}

const KEYS: [&str; 7] = ["id", "key", "code", "no", "nr", "number", "num"];

/// Types a code can have. Its values are compared as text.
pub fn code_type(c: &ColumnMeta) -> bool {
    let t = c.data_type.to_ascii_lowercase();
    ["char", "text", "string", "utf8", "uuid", "int", "long", "serial", "decimal", "numeric", "number"].iter().any(|k| t.contains(k)) && !["interval", "point"].iter().any(|k| t.contains(k))
}

/// The things whose codes and names a table holds. At most one is what the table is about.
pub fn things(t: &TableMeta, policy: &ExtractionPolicy) -> Vec<Thing> {
    if t.is_metric_view() {
        return vec![];
    }
    let many = |c: &ColumnMeta| c.distinct_estimate.is_some_and(|d| d > policy.max_distinct);
    let plain: Vec<(String, &ColumnMeta)> = t.columns.iter().map(|c| (words(&c.name).concat(), c)).collect();
    let is_name = |c: &ColumnMeta| extraction_decision(t, c, policy) == ExtractionDecision::Extract;
    let is_key = |c: &ColumnMeta| !c.is_measure() && code_type(c) && !many(c) && classify_sensitivity(c) != Sensitivity::Secret;
    let find = |want: &str| plain.iter().find(|(p, _)| p == want).map(|(_, c)| *c);

    let mut out: Vec<Thing> = vec![];
    let mut about = table_words(&t.table.table);
    let events = about.first().is_some_and(|w| ["fact", "fct", "f"].contains(&w.as_str()));
    if let Some(last) = about.last_mut() {
        *last = singular(last);
    }
    let own: Vec<String> = [about.concat(), about.last().cloned().unwrap_or_default()].into_iter().filter(|w| !w.is_empty()).collect();
    if !events && !own.is_empty() {
        let declared = (t.primary_key.len() == 1).then(|| t.column(&t.primary_key[0])).flatten();
        let named = own.iter().flat_map(|w| KEYS.iter().map(move |k| format!("{w}{k}"))).chain(KEYS[..3].iter().map(|k| k.to_string()));
        let key = declared.or_else(|| named.filter_map(|n| find(&n)).next()).filter(|c| is_key(c));
        if let Some(key) = key {
            let named = own
                .iter()
                .map(|w| format!("{w}name"))
                .chain(["name", "fullname", "displayname", "companyname", "legalname", "longname", "shortname"].map(String::from))
                .chain(own.iter().map(|w| format!("{w}title")))
                .chain(["title", "label", "bezeichnung"].map(String::from))
                .chain(own.iter().cloned());
            let name = named.filter_map(|n| find(&n)).find(|c| is_name(c) && c.name != key.name);
            if let Some(name) = name {
                out.push(Thing { key: key.name.clone(), name: name.name.clone(), title: title_case(&about.join(" ")), own: true });
            }
        }
    }
    for c in &t.columns {
        let w = words(&c.name);
        let Some((last, stem)) = w.split_last() else { continue };
        if stem.is_empty() || !KEYS[..3].contains(&last.as_str()) || !is_key(c) {
            continue;
        }
        let used = |x: &ColumnMeta, out: &[Thing]| out.iter().any(|o| o.key == x.name || o.name == x.name);
        let name = [format!("{}name", stem.concat()), stem.concat()].iter().filter_map(|n| find(n)).find(|n| is_name(n) && n.name != c.name);
        if let Some(name) = name.filter(|n| !used(n, &out) && !used(c, &out)) {
            out.push(Thing { key: c.name.clone(), name: name.name.clone(), title: title_case(&stem.join(" ")), own: false });
        }
    }
    out
}

/// What other tables call the key of a table when they point at it: `customerID`, or
/// `customer_id` where the key itself is only called `id`. As [`words`] in one piece.
pub fn reference_names(key: &ColumnRef) -> Vec<String> {
    let own = words(&key.column).concat();
    let mut about = table_words(&key.table.table);
    if let Some(last) = about.last_mut() {
        *last = singular(last);
    }
    if KEYS.contains(&own.as_str()) { vec![format!("{}{own}", about.concat())] } else { vec![own] }
}

/// Distinct code and name pairs of two columns with the number of rows, never rows themselves.
#[derive(Clone, Debug)]
pub struct Pairs {
    pub values: Vec<(String, Option<String>, i64)>,
    pub truncated: bool,
}

impl Pairs {
    /// One row per thing, or nothing if the columns are not a code and its name: a code with two
    /// names, or names that many codes share, like the job title of an employee.
    pub fn rows(&self) -> Option<Vec<(String, Option<String>)>> {
        let mut out: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
        for (code, name, _) in &self.values {
            let key = normalize(code);
            let name = name.as_ref().filter(|n| !normalize(n).is_empty());
            if key.is_empty() {
                continue;
            }
            match out.get_mut(&key) {
                None => drop(out.insert(key, (code.clone(), name.cloned()))),
                Some((_, known)) => match (&known, name) {
                    (Some(a), Some(b)) if normalize(a) != normalize(b) => return None,
                    (None, Some(b)) => *known = Some(b.clone()),
                    _ => {}
                },
            }
        }
        let names: HashSet<String> = out.values().filter_map(|(_, n)| n.as_deref().map(normalize)).collect();
        (!out.is_empty() && names.len() * 10 >= out.len() * 9).then(|| out.into_values().collect())
    }

    /// No code occurs in two rows of the table: it identifies a row.
    pub fn one_row_each(&self) -> bool {
        self.values.iter().all(|(_, _, n)| *n == 1)
    }

    fn sum<'a>(items: impl Iterator<Item = (&'a String, i64)>) -> Vec<(String, i64)> {
        let mut by: BTreeMap<&String, i64> = BTreeMap::new();
        for (v, n) in items {
            *by.entry(v).or_default() += n;
        }
        by.into_iter().map(|(v, n)| (v.clone(), n)).collect()
    }
    pub fn codes(&self) -> Vec<(String, i64)> {
        Self::sum(self.values.iter().map(|(c, _, n)| (c, *n)))
    }
    pub fn names(&self) -> Vec<(String, i64)> {
        Self::sum(self.values.iter().filter_map(|(_, name, n)| Some((name.as_ref()?, *n))))
    }
}

/// The values of a column differ in nearly every row. In a table about one kind of thing they
/// describe it, like a phone number, and are not things of their own.
pub fn describes_each(values: &[(String, i64)]) -> bool {
    let rows: i64 = values.iter().map(|(_, n)| n).sum();
    values.len() >= 5 && values.len() as i64 * 10 >= rows * 9
}

/// Which row of a new list each entry of an older one is. Entries that match no row, or several,
/// have none.
pub fn same_entries(store: &Store, old: &str, rows: &[(String, Option<String>)]) -> Vec<(String, Option<usize>)> {
    let mut by: HashMap<String, HashSet<usize>> = HashMap::new();
    for (i, (code, name)) in rows.iter().enumerate() {
        for n in [Some(code), name.as_ref()].into_iter().flatten() {
            by.entry(normalize(n)).or_default().insert(i);
        }
    }
    let mut entries = store.subjects(skos::IN_SCHEME, old);
    entries.sort();
    entries.dedup();
    entries
        .into_iter()
        .map(|e| {
            let found: HashSet<usize> = [skos::NOTATION, skos::PREF_LABEL, skos::ALT_LABEL]
                .into_iter()
                .flat_map(|p| store.objects(&e, p))
                .filter_map(invariant_core::graph::text_of)
                .filter_map(|v| by.get(&normalize(&v)))
                .flatten()
                .copied()
                .collect();
            let only = (found.len() == 1).then(|| found.into_iter().next()).flatten();
            (e, only)
        })
        .collect()
}

/// A list with one entry per thing, and what becomes of older lists of the same things.
pub struct List<'a> {
    pub slug: &'a str,
    pub title: &'a str,
    pub domain: &'a str,
    pub rows: &'a [(String, Option<String>)],
    /// Lists this one takes the place of. Their entries, names, links and exceptions move over;
    /// the old addresses say where to.
    pub replaces: &'a [String],
}

/// Statements that say what an observed value denotes, computed from the dictionaries.
fn computed(store: &Store, q: &Quad) -> bool {
    let NamedOrBlankNode::NamedNode(s) = &q.subject else { return false };
    q.predicate == inv::MATCHED_IN || q.predicate == inv::DENOTES && store.iri(s.as_str(), inv::MATCHED_IN).is_some()
}

/// Everything said about older lists and their entries that a person could have written, and what
/// points at them. If this changed, a waiting proposal no longer knows what it replaces.
pub fn list_version(store: &Store, lists: &[String]) -> String {
    let mut quads = vec![];
    for list in lists {
        for s in store.subjects(skos::IN_SCHEME, list).into_iter().chain([list.clone()]) {
            quads.extend(store.about(&s));
            quads.extend(store.quads_for_pattern(None, None, Some(NamedNodeRef::new_unchecked(&s).into()), None).flatten().filter(|q| !computed(store, q)));
        }
    }
    crate::pages::fingerprint(&quads)
}

pub fn list_changeset(iris: &Iris, store: &Store, list: &List) -> Changeset {
    let g = iris.graph(Layer::Entities, list.domain);
    let scheme = iris.code_list(list.slug);
    let mut cs = reference::graph_description(iris, Layer::Entities, list.domain, list.domain, &format!("{} entities", title_case(list.domain)));
    cs.add(scheme.clone(), rdf::TYPE.into_owned(), skos::CONCEPT_SCHEME.into_owned(), &g);
    cs.add(scheme.clone(), dct::TITLE.into_owned(), en(list.title), &g);
    cs.add(scheme.clone(), rdfs::LABEL.into_owned(), en(list.title), &g);

    // Where every older entry goes. One that is no row any more keeps its own place in the list.
    let mut moves: HashMap<String, String> = HashMap::new();
    let mut from: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut extra: Vec<(String, String)> = vec![];
    for old in list.replaces {
        for (e, row) in same_entries(store, old, list.rows) {
            let new = match row {
                Some(i) => {
                    from.entry(i).or_default().push(e.clone());
                    iris.entity(list.slug, &normalize(&list.rows[i].0))
                }
                None => {
                    let key = store.text(&e, skos::NOTATION).or_else(|| store.text(&e, skos::PREF_LABEL)).unwrap_or_else(|| e.clone());
                    let new = iris.entity(list.slug, &normalize(&key));
                    extra.push((e.clone(), new.as_str().to_string()));
                    new
                }
            };
            moves.insert(e, new.into_string());
        }
        moves.insert(old.clone(), scheme.as_str().to_string());
    }
    let moved = |t: &Term| match t {
        Term::NamedNode(n) => moves.get(n.as_str()).map(|x| Term::from(nn(x))).unwrap_or_else(|| t.clone()),
        _ => t.clone(),
    };

    for (i, (code, name)) in list.rows.iter().enumerate() {
        let e = iris.entity(list.slug, &normalize(code));
        cs.add(e.clone(), rdf::TYPE.into_owned(), skos::CONCEPT.into_owned(), &g);
        cs.add(e.clone(), skos::IN_SCHEME.into_owned(), scheme.clone(), &g);
        cs.add(e.clone(), skos::NOTATION.into_owned(), lit(code), &g);
        let name = name.as_deref().unwrap_or(code).trim();
        let (code_is, name_is) = (normalize(code), normalize(name));
        let mut label = None;
        for old in from.get(&i).into_iter().flatten() {
            let codes: HashSet<String> = store.objects(old, skos::NOTATION).filter_map(invariant_core::graph::text_of).map(|v| normalize(&v)).collect();
            for q in store.about(old) {
                let says = |p: NamedNodeRef| q.predicate == p;
                if says(skos::IN_SCHEME) || says(rdf::TYPE) && q.object == skos::CONCEPT.into() {
                    continue;
                }
                if let Term::Literal(l) = &q.object {
                    let v = normalize(l.value());
                    let known = v == code_is || v == name_is;
                    if says(skos::PREF_LABEL) && matches!(l.language(), None | Some("en")) {
                        // A label that never was a value of the column is a name somebody chose.
                        if !known && !codes.contains(&v) {
                            label.get_or_insert_with(|| l.value().to_string());
                        }
                        continue;
                    }
                    if known && [skos::NOTATION, skos::PREF_LABEL, skos::ALT_LABEL, skos::HIDDEN_LABEL].iter().any(|p| says(*p)) {
                        continue;
                    }
                }
                cs.added.push(Quad::new(e.clone(), q.predicate.clone(), moved(&q.object), q.graph_name.clone()));
            }
        }
        if label.is_some() {
            cs.add(e.clone(), skos::ALT_LABEL.into_owned(), en(name), &g);
        }
        cs.add(e, skos::PREF_LABEL.into_owned(), en(label.as_deref().unwrap_or(name)), &g);
    }
    for (old, new) in &extra {
        for q in store.about(old) {
            cs.added.push(Quad::new(nn(new), q.predicate.clone(), moved(&q.object), q.graph_name.clone()));
        }
    }
    for old in list.replaces {
        for q in store.about(old) {
            if ![rdf::TYPE, dct::TITLE, rdfs::LABEL].contains(&q.predicate.as_ref()) && !cs.added.iter().any(|a| a.predicate == q.predicate && a.subject == NamedOrBlankNode::from(scheme.clone())) {
                cs.added.push(Quad::new(scheme.clone(), q.predicate.clone(), moved(&q.object), q.graph_name.clone()));
            }
        }
    }
    // What pointed at the old list or an entry points at the new one. What values denote is
    // computed again when this is published.
    for (old, new) in &moves {
        for q in store.quads_for_pattern(None, None, Some(NamedNodeRef::new_unchecked(old).into()), None).flatten() {
            let about = matches!(&q.subject, NamedOrBlankNode::NamedNode(s) if moves.contains_key(s.as_str()));
            if about || computed(store, &q) {
                continue;
            }
            cs.added.push(Quad::new(q.subject.clone(), q.predicate.clone(), nn(new), q.graph_name.clone()));
            cs.removed.push(q);
        }
        cs.removed.extend(store.about(old));
        if old != new {
            cs.add(nn(old), dct::IS_REPLACED_BY.into_owned(), nn(new), &g);
        }
    }
    cs.normalized()
}

/// A list nobody added anything to: its entries say no more than the column they came from, and
/// only that column uses it. Everything it consists of, or nothing if there is more to it.
pub fn untouched_list(store: &Store, list: &str, column: &str) -> Option<Vec<Quad>> {
    let points = |s: &str| store.quads_for_pattern(None, None, Some(NamedNodeRef::new_unchecked(s).into()), None).flatten().filter(|q| !computed(store, q)).collect::<Vec<_>>();
    if points(list).iter().any(|q| q.predicate != skos::IN_SCHEME && !(q.predicate == inv::USES_CODE_LIST && q.subject.to_string() == format!("<{column}>"))) {
        return None;
    }
    let mut out = store.about(list);
    if out.iter().any(|q| ![rdf::TYPE, dct::TITLE, rdfs::LABEL].contains(&q.predicate.as_ref())) {
        return None;
    }
    for e in store.subjects(skos::IN_SCHEME, list) {
        let about = store.about(&e);
        if about.iter().any(|q| ![rdf::TYPE, skos::IN_SCHEME, skos::PREF_LABEL, skos::NOTATION].contains(&q.predicate.as_ref())) || !points(&e).is_empty() {
            return None;
        }
        let codes: HashSet<String> = store.objects(&e, skos::NOTATION).filter_map(invariant_core::graph::text_of).map(|v| normalize(&v)).collect();
        if store.text(&e, skos::PREF_LABEL).is_none_or(|l| !codes.contains(&normalize(&l))) {
            return None;
        }
        out.extend(about);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ValueSample;
    use crate::pages::entity_set_changeset;
    use crate::semantics::{ValueMeaning, binding_changeset, exception_changeset, extraction_changeset};
    use crate::store::{KnowledgeStore, RevisionKind};
    use invariant_core::vocab::TableRef;

    fn table(name: &str, columns: &[&str]) -> TableMeta {
        TableMeta {
            table: TableRef::new("dbx", "main", "gold", name),
            native_id: name.into(),
            kind: "TABLE".into(),
            comment: None,
            row_estimate: None,
            columns: columns
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let (name, ty) = c.split_once(':').unwrap_or((c, "string"));
                    ColumnMeta { name: name.into(), data_type: ty.into(), nullable: true, ordinal: i as i32, comment: None, distinct_estimate: None, tags: vec![] }
                })
                .collect(),
            primary_key: vec![],
            foreign_keys: vec![],
            constraints: vec![],
            tags: vec![],
        }
    }
    fn found(name: &str, columns: &[&str]) -> Vec<(String, String, String, bool)> {
        things(&table(name, columns), &ExtractionPolicy::default()).into_iter().map(|t| (t.title, t.key, t.name, t.own)).collect()
    }
    fn thing(title: &str, key: &str, name: &str, own: bool) -> (String, String, String, bool) {
        (title.into(), key.into(), name.into(), own)
    }

    #[test]
    fn names_say_what_a_table_is_about() {
        assert_eq!(words("dim_customer"), ["dim", "customer"]);
        assert_eq!(words("CustomerIDNumber"), ["customer", "id", "number"]);
        assert_eq!(words("companyName"), ["company", "name"]);
        assert_eq!(words("CUSTOMER_ID"), ["customer", "id"]);

        assert_eq!(found("dim_customer", &["customerID", "companyName", "contactName", "contactTitle", "city", "country"]), [thing("Customer", "customerID", "companyName", true)]);
        assert_eq!(found("dim_employee", &["employeeID:int", "employeeName", "title", "reportsTo:int"]), [thing("Employee", "employeeID", "employeeName", true)]);
        assert_eq!(
            found("dim_product", &["productID:int", "productName", "categoryID:int", "categoryName", "unitPrice:decimal(10,2)"]),
            [thing("Product", "productID", "productName", true), thing("Category", "categoryID", "categoryName", false)]
        );
        assert_eq!(found("dim_shipper", &["shipperID:int", "companyName"]), [thing("Shipper", "shipperID", "companyName", true)]);
        assert_eq!(found("Countries", &["code", "label"]), [thing("Country", "code", "label", true)]);
        // Events, calendars and tables without a name are about nothing that belongs in a list.
        assert_eq!(found("fact_sales", &["orderID:int", "customerID", "productID:int", "revenue:decimal(28,6)"]), []);
        assert_eq!(found("dim_date", &["dateKey:int", "fullDate:date", "dayName", "monthName"]), []);
        assert_eq!(found("orders", &["id:int", "name", "status"]), [thing("Order", "id", "name", true)]);
        assert_eq!(found("clients", &["id:int", "country"]), []);
        // A table that carries the names of what it points at.
        assert_eq!(found("sales_orders", &["id:int", "segment_id:int", "segment_name"]), [thing("Segment", "segment_id", "segment_name", false)]);
        assert_eq!(found("orders", &["id:int", "customer_name"]), [], "the name of something else");
        assert_eq!(found("fact_orders", &["customer_id", "customer_name", "amount:double"]), [thing("Customer", "customer_id", "customer_name", false)]);
        let key = |t: &str, c: &str| reference_names(&ColumnRef::new(TableRef::new("dbx", "main", "gold", t), c));
        assert_eq!(key("dim_customer", "customerID"), ["customerid"]);
        assert_eq!(key("customers", "id"), ["customerid"]);
    }

    #[test]
    fn the_data_has_the_last_word() {
        let pairs = |v: &[(&str, &str)]| Pairs { values: v.iter().map(|(c, n)| (c.to_string(), (!n.is_empty()).then(|| n.to_string()), 1)).collect(), truncated: false };
        assert_eq!(pairs(&[("A", "Alfreds"), ("B", "")]).rows(), None, "half of them have no name");
        assert_eq!(pairs(&[("A", "Alfreds"), ("B", "Berglunds")]).rows().unwrap().len(), 2);
        assert_eq!(pairs(&[("A", "Alfreds"), ("a", "Berglunds")]).rows(), None, "one code, two names");
        assert_eq!(pairs(&[("1", "Sales"), ("2", "Sales"), ("3", "Sales")]).rows(), None, "a job title is not a name");
        assert!(describes_each(&(0..9).map(|i| (i.to_string(), 1)).collect::<Vec<_>>()));
        assert!(!describes_each(&[("London".into(), 6), ("Berlin".into(), 1), ("Paris".into(), 2), ("Rome".into(), 1), ("Bern".into(), 1)]));
    }

    #[test]
    fn several_lists_become_one_without_losing_anything() {
        let ks = KnowledgeStore::in_memory("https://example.test/").unwrap();
        let i = ks.iris.clone();
        let col = |t: &str, c: &str| ColumnRef::new(TableRef::new("dbx", "main", "gold", t), c);
        let values = |v: &[&str]| v.iter().map(|x| (x.to_string(), 1)).collect::<Vec<_>>();
        let publish = |cs: Changeset| ks.publish(cs, RevisionKind::Publish, "test", "test", vec![]).unwrap();
        let mut cs = Changeset::default();
        let mut add = |slug: &str, columns: &[ColumnRef], v: &[&str]| {
            cs.extend(entity_set_changeset(&i, slug, slug, &values(v), "sales"));
            for c in columns {
                cs.extend(binding_changeset(&i, c, i.code_list(slug).as_str(), "sales"));
                cs.extend(extraction_changeset(&i, &ValueSample { column: c.clone(), values: values(v), truncated: false, distinct_total: None }, "sales"));
            }
        };
        let (id, name, seller, contact) = (col("customer", "id"), col("customer", "company"), col("sales", "client"), col("customer", "contact"));
        add("ids", std::slice::from_ref(&id), &["ALF", "BER"]);
        add("names", &[name.clone(), seller.clone()], &["Alfreds", "Berglunds", "Cactus"]);
        add("contacts", std::slice::from_ref(&contact), &["Maria", "Christina"]);
        publish(cs);
        // What people added: another name, a link, a chosen label and an exception in one column.
        let g = i.graph(Layer::Entities, "sales");
        let old = |s: &str, k: &str| i.entity(s, k);
        let mut cs = Changeset::default();
        cs.add(old("names", "alfreds"), skos::ALT_LABEL.into_owned(), Literal::new_language_tagged_literal_unchecked("Alfreds Küche", "de"), &g);
        cs.add(old("ids", "alf"), skos::EXACT_MATCH.into_owned(), nn("https://www.wikidata.org/entity/Q1"), &g);
        cs.removed.extend(ks.raw().about(old("names", "berglunds").as_str()).into_iter().filter(|q| q.predicate == skos::PREF_LABEL));
        cs.add(old("names", "berglunds"), skos::PREF_LABEL.into_owned(), en("Berglund & Co"), &g);
        publish(cs);
        publish(exception_changeset(&i, ks.raw(), &seller, "Cactus", i.code_list("names").as_str(), &ValueMeaning::Entry(old("names", "alfreds").into_string()), "sales"));

        assert!(untouched_list(ks.raw(), i.code_list("contacts").as_str(), i.column(&contact).as_str()).is_some());
        assert!(untouched_list(ks.raw(), i.code_list("ids").as_str(), i.column(&id).as_str()).is_none(), "it has a link");
        let rows = [("ALF".to_string(), Some("Alfreds".to_string())), ("BER".to_string(), Some("Berglunds".to_string()))];
        let replaces = [i.code_list("ids").into_string(), i.code_list("names").into_string()];
        let before = list_version(ks.raw(), &replaces);
        publish(list_changeset(&i, ks.raw(), &List { slug: "customer", title: "Customer", domain: "sales", rows: &rows, replaces: &replaces }));
        assert_ne!(before, list_version(ks.raw(), &replaces));

        let s = ks.raw();
        let list = i.code_list("customer");
        let mut entries = s.subjects(skos::IN_SCHEME, list.as_str());
        entries.sort();
        assert_eq!(entries, ["alf", "ber", "cactus"].map(|k| i.entity("customer", k).into_string()), "an entry without a row stays");
        for (c, value, entry) in [(&id, "ALF", "alf"), (&name, "Alfreds", "alf"), (&seller, "Berglunds", "ber"), (&seller, "Cactus", "alf"), (&name, "Cactus", "cactus")] {
            assert_eq!(s.iris(i.column(c).as_str(), inv::USES_CODE_LIST), [list.as_str()]);
            assert_eq!(s.iris(i.field_value(c, value).as_str(), inv::DENOTES), [i.entity("customer", entry).as_str()], "{value} in {}", c.display());
        }
        let alf = i.entity("customer", "alf");
        assert!(s.objects(alf.as_str(), skos::ALT_LABEL).any(|t| t.to_string() == "\"Alfreds Küche\"@de"));
        assert_eq!(s.iris(alf.as_str(), skos::EXACT_MATCH), ["https://www.wikidata.org/entity/Q1"]);
        let ber = i.entity("customer", "ber");
        assert_eq!(s.text(ber.as_str(), skos::PREF_LABEL).as_deref(), Some("Berglund & Co"));
        assert_eq!(s.text(ber.as_str(), skos::ALT_LABEL).as_deref(), Some("Berglunds"));
        // The old addresses say where to look, and nothing else is left of them.
        for (o, n) in [(old("ids", "alf"), &alf), (old("names", "alfreds"), &alf), (i.code_list("names"), &list)] {
            let about = s.about(o.as_str());
            assert_eq!(about.len(), 1, "{about:?}");
            assert_eq!(s.iri(o.as_str(), dct::IS_REPLACED_BY).as_deref(), Some(n.as_str()));
        }
        assert!(crate::matching::derive(s, &Changeset::default()).unwrap().is_empty());
        ks.rollback(3, "test").unwrap();
        assert_eq!(before, list_version(ks.raw(), &replaces), "one step back restores everything");
    }
}
