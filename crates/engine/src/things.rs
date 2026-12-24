//! One value dictionary per real thing: the code column and the name column of a table read
//! with the same entries, columns of other tables that point at it, and older lists of the same
//! things put together. What belongs together is found in [`invariant_semantic::things`].

use crate::app::App;
use crate::catalog::ValueSource;
use anyhow::{Result, anyhow, bail};
use invariant_core::graph::Lookup;
use invariant_core::vocab::{ColumnRef, Layer, TableRef, dct, inv, nn, skos};
use invariant_semantic::mapping;
use invariant_semantic::model::{ExtractionPolicy, Sensitivity, TableMeta, ValueSample, classify_sensitivity};
use invariant_semantic::oxigraph::model::{Literal, NamedOrBlankNode, Quad};
use invariant_semantic::pages;
use invariant_semantic::resolve::normalize;
use invariant_semantic::review::{Evidence, Proposal, ProposalKind, Status};
use invariant_semantic::rules::{label_of, slugify};
use invariant_semantic::semantics::{self, SchemeProfile};
use invariant_semantic::store::Changeset;
use invariant_semantic::things::{self, List, Thing};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Mark of a proposal that puts another list in the place of existing ones: a person looks at it
/// before it takes effect, whoever asked for it.
pub const REPLACES: &str = "replaces lists";

fn evidence(label: &str, detail: impl Into<String>) -> Evidence {
    Evidence { label: label.into(), detail: detail.into(), weight: 0.0 }
}

/// The columns a proposal is about.
pub(crate) fn columns_of(p: &Proposal) -> Vec<&str> {
    let more = p.payload["columns"].as_array().into_iter().flatten().filter_map(|c| c.as_str());
    let mut out: Vec<&str> = p.payload["column"].as_str().into_iter().chain(more).collect();
    out.dedup();
    out
}

/// The columns that identify a row of their table and have a dictionary.
#[derive(Default)]
pub(crate) struct Keys {
    pub(crate) lists: HashMap<String, (String, String)>,
    /// By source and by what other tables call the key; nothing where two tables claim a name.
    names: HashMap<(String, String), Option<(TableRef, (String, String))>>,
    /// Published relationships to one of them, by the column that points.
    pub(crate) points: HashMap<String, (String, String)>,
}

impl App {
    pub(crate) fn keys(&self) -> Keys {
        let v = self.ks.read();
        let mut out = Keys::default();
        for q in v.store.quads_for_pattern(None, Some(inv::IDENTIFIED_BY), None, None).flatten() {
            let invariant_semantic::oxigraph::model::Term::NamedNode(key) = q.object else { continue };
            let Some(list) = v.store.iri(key.as_str(), inv::USES_CODE_LIST) else { continue };
            let Some(col) = semantics::column_ref_from_iri(&self.ks.iris, key.as_str()) else { continue };
            let list = (list.clone(), label_of(v.store, &list));
            for name in things::reference_names(&col) {
                out.names.entry((col.table.source.clone(), name)).and_modify(|x| *x = None).or_insert_with(|| Some((col.table.clone(), list.clone())));
            }
            for from in mapping::referrers(v.store, key.as_str()) {
                out.points.insert(from, list.clone());
            }
            out.lists.insert(key.into_string(), list);
        }
        out
    }

    /// The dictionary of the thing a column of another table points at, by a declared foreign
    /// key, an approved relationship or the name of the key.
    pub(crate) fn points_at(&self, keys: &Keys, t: &TableMeta, column: &str) -> Option<(String, String)> {
        if keys.lists.is_empty() {
            return None;
        }
        let c = t.column(column)?;
        if c.is_measure() || !things::code_type(c) || classify_sensitivity(c) == Sensitivity::Secret {
            return None;
        }
        let declared = t.foreign_keys.iter().find(|fk| fk.columns == [column] && fk.referenced_columns.len() == 1);
        if let Some(list) = declared.and_then(|fk| keys.lists.get(self.ks.iris.column(&ColumnRef::new(fk.references.clone(), &fk.referenced_columns[0])).as_str())) {
            return Some(list.clone());
        }
        if let Some(list) = keys.points.get(self.ks.iris.column(&t.column_ref(column)).as_str()) {
            return Some(list.clone());
        }
        let (table, list) = keys.names.get(&(t.table.source.clone(), things::words(column).concat()))?.as_ref()?;
        (*table != t.table).then(|| list.clone())
    }

    /// What a list of this thing is called: like the concept the table describes.
    pub(crate) fn thing_title(&self, t: &TableMeta, thing: &Thing) -> String {
        let v = self.ks.read();
        match v.store.iris(self.ks.iris.table(&t.table).as_str(), dct::SUBJECT).as_slice() {
            [page] if thing.own => label_of(v.store, page),
            _ => thing.title.clone(),
        }
    }

    pub(crate) fn table_of(&self, col: &ColumnRef) -> Option<TableMeta> {
        self.source_meta(&col.table.source)?.tables.into_iter().find(|t| t.table == col.table)
    }

    /// The thing a column is the code or the name of.
    pub(crate) fn thing_of(&self, col: &ColumnRef) -> Option<(TableMeta, Thing)> {
        let t = self.table_of(col)?;
        // Somebody asks for this column, so how many values it has does not matter.
        let thing = things::things(&t, &ExtractionPolicy { max_distinct: i64::MAX }).into_iter().find(|x| x.key == col.column || x.name == col.column)?;
        Some((t, thing))
    }

    /// Puts what was just read from the source into a proposal, so that publishing it needs no
    /// second read.
    pub(crate) fn collected(&self, samples: &[ValueSample], domain: &str) -> Changeset {
        let mut cs = Changeset::default();
        for s in samples {
            cs.extend(semantics::extraction_changeset(&self.ks.iris, s, domain));
            cs.add(
                self.ks.iris.column(&s.column),
                inv::FINGERPRINT.into_owned(),
                Literal::new_simple_literal(semantics::value_fingerprint(s)),
                &self.ks.iris.graph(Layer::Sources, &s.column.table.source),
            );
        }
        cs
    }

    /// Reads the codes and names of one thing with one dictionary: one that has them already,
    /// or a new one with an entry per thing, which takes over what older lists of the same
    /// things hold. `None` if the data says the two columns are no code and name after all, or
    /// that lists which exist say more than the table does.
    pub(crate) async fn thing_proposal(&self, t: &TableMeta, thing: &Thing, asked: &str, named: Option<&str>, by: &str, skip: Option<&str>) -> Result<Option<Proposal>> {
        let iris = self.ks.iris.clone();
        let cols = [t.column_ref(&thing.key), t.column_ref(&thing.name)];
        let ids = [0, 1].map(|i| iris.column(&cols[i]).into_string());
        let max = if by == "rules" { self.policy.max_distinct } else { invariant_query::limits::values() };
        let src = self.engine.source(&t.table.source).ok_or_else(|| anyhow!("source not connected"))?;
        let Some(pairs) = src.pairs(&cols[0], &cols[1], max).await? else { return Ok(None) };
        if pairs.truncated {
            if asked == thing.key {
                bail!("{} has more than {max} different codes; a value dictionary holds at most that many", cols[0].display());
            }
            return Ok(None);
        }
        let Some(rows) = pairs.rows() else { return Ok(None) };
        let domain = self.domain_of(&t.table);
        let values = [pairs.codes(), pairs.names()];
        let samples: Vec<ValueSample> = [0, 1].map(|i| ValueSample { column: cols[i].clone(), distinct_total: Some(values[i].len() as i64), values: values[i].clone(), truncated: false }).into();
        let bound = [0, 1].map(|i| self.scheme_of_column(&ids[i]).map(|s| s.0));
        let new: Vec<ValueSample> = samples.iter().zip(&bound).filter(|(_, b)| b.is_none()).map(|(s, _)| s.clone()).collect();

        let glossary = self.ks.iris.concept_scheme();
        let known: Vec<std::sync::Arc<SchemeProfile>> = self.schemes().into_iter().filter(|s| s.scheme != glossary.as_str()).collect();
        let share = |s: &SchemeProfile, v: &[(String, i64)]| v.iter().filter(|(x, _)| s.terms.contains(&normalize(x))).count() as f64 / v.len().max(1) as f64;
        // A list that knows the codes and the names: nothing has to be made.
        let both = known
            .iter()
            .filter(|s| bound.iter().flatten().all(|b| *b == s.scheme))
            .map(|s| (share(s, &values[0]).min(share(s, &values[1])), s))
            .filter(|(n, _)| *n >= 0.8)
            .max_by(|a, b| a.0.total_cmp(&b.0));
        if let (Some((_, s)), None) = (both, named) {
            return Ok(Some(self.shared_list_proposal(t, thing, &pairs, &new, &s.scheme, &s.title, by)));
        }

        // Lists of the same things: what the columns use now, and one made from the other names
        // before, for example in another table.
        let rest: HashSet<String> = self.keys().lists.into_values().map(|(list, _)| list).filter(|l| !bound.iter().flatten().any(|b| b == l)).collect();
        let (mut replaces, mut entries) = (vec![], 0);
        for i in [0, 1] {
            let list = match &bound[i] {
                Some(b) => b.clone(),
                None => match known.iter().filter(|s| !rest.contains(&s.scheme)).map(|s| (share(s, &values[i]), s)).filter(|(n, _)| *n >= 0.8).max_by(|a, b| a.0.total_cmp(&b.0)) {
                    Some((_, s)) => s.scheme.clone(),
                    None => continue,
                },
            };
            if replaces.contains(&list) {
                continue;
            }
            let same = {
                let v = self.ks.read();
                things::same_entries(v.store, &list, &rows)
            };
            // A list of more than this table has, like all countries of the world, stays what it is.
            if same.is_empty() || same.iter().filter(|(_, row)| row.is_some()).count() * 10 < same.len() * 9 {
                return Ok(None);
            }
            entries += same.len();
            replaces.push(list);
        }

        let title = self.free_name(named.map(str::to_string).unwrap_or_else(|| self.thing_title(t, thing)), &t.table.source, skip, &replaces);
        let slug = slugify(&title);
        let scheme = iris.code_list(&slug);
        // Columns with a list of their own that only describe the thing.
        let mut attributes: Vec<(String, String, Vec<Quad>)> = vec![];
        if thing.own {
            for c in t.columns.iter().filter(|c| c.name != thing.key && c.name != thing.name) {
                let column = iris.column(&t.column_ref(&c.name)).into_string();
                let Some((list, _)) = self.scheme_of_column(&column).filter(|(l, _)| !replaces.contains(l)) else { continue };
                let values = self.column_values(&column);
                let seen: Vec<(String, i64)> = values.iter().map(|v| (v.value.clone(), v.rows)).collect();
                if !things::describes_each(&seen) || values.iter().any(|v| matches!(v.how, ValueSource::Exception | ValueSource::NoMeaning)) {
                    continue;
                }
                let quads = {
                    let v = self.ks.read();
                    things::untouched_list(v.store, &list, &column)
                };
                if let Some(quads) = quads {
                    attributes.push((c.name.clone(), column, quads));
                }
            }
        }

        let (cs, names, also, version) = {
            let v = self.ks.read();
            let mut cs = things::list_changeset(&iris, v.store, &List { slug: &slug, title: &title, domain: &domain, rows: &rows, replaces: &replaces });
            for s in &new {
                cs.extend(semantics::binding_changeset(&iris, &s.column, scheme.as_str(), &domain));
            }
            self.about_table(v.store, &mut cs, t, thing, &pairs, scheme.as_str(), &domain);
            let names: Vec<String> = replaces.iter().map(|l| label_of(v.store, l)).collect();
            let also: BTreeSet<String> = replaces.iter().flat_map(|l| v.store.subjects(inv::USES_CODE_LIST, l)).filter(|c| !ids.contains(c)).map(|c| pages::asset_label(v.store, &iris, &c)).collect();
            (cs, names, also, things::list_version(v.store, &replaces))
        };
        let mut cs = cs;
        cs.extend(self.collected(&new, &domain));
        for (_, column, quads) in &attributes {
            cs.removed.extend(quads.iter().cloned());
            cs.removed.extend(self.entity_matching_quads(column));
        }

        let one = title.to_lowercase();
        let preview = rows.iter().take(8).map(|(code, name)| format!("{code} = {}", name.as_deref().unwrap_or("(no name)"))).collect::<Vec<_>>().join(", ");
        let mut why = vec![
            evidence("Entries", format!("{}: {preview}{}", rows.len(), if rows.len() > 8 { ", …" } else { "" })),
            evidence("Read with it", format!("{} as the code and {} as the name of the same {one}", thing.key, thing.name)),
        ];
        if !also.is_empty() {
            why.push(evidence("Also read with it", also.into_iter().collect::<Vec<_>>().join(", ")));
        }
        if !replaces.is_empty() {
            why.push(evidence(
                "Takes the place of",
                format!("{} ({entries} entries). Names, links and exceptions people added move over, and the old addresses point to the new ones.", names.join(", ")),
            ));
        }
        if !attributes.is_empty() {
            let columns = attributes.iter().map(|a| a.0.as_str()).collect::<Vec<_>>().join(", ");
            why.push(evidence("No list any more", format!("{columns}: different in nearly every row, so it describes a {one}. The column stays as it is.")));
        }
        why.push(evidence("Proposed by", by));
        let mut p = Proposal::new(
            ProposalKind::EntitySet,
            format!("thing:{}", cols[0].display()),
            &domain,
            if replaces.is_empty() {
                format!("New value dictionary \"{title}\" from {}", t.table.sql_name())
            } else {
                format!("One value dictionary \"{title}\" for {} and {}", thing.key, thing.name)
            },
            t.table.sql_name(),
            scheme.as_str().to_string(),
            0.9,
            why,
            &cs,
        );
        if !(replaces.is_empty() && attributes.is_empty()) {
            p.flags.push(REPLACES.into());
        }
        p.payload = serde_json::json!({
            "column": ids[0], "columns": ids, "scheme": scheme.as_str(), "set_title": title, "thing": true, "collected": chrono::Utc::now(),
            "replaces": replaces, "lists_version": version, "attributes": attributes.iter().map(|a| &a.1).collect::<Vec<_>>(),
        });
        p.proposed_by = by.to_string();
        Ok(Some(p))
    }

    /// That a column identifies the rows of its table, and that the concept the table describes
    /// has its members in this list.
    #[allow(clippy::too_many_arguments)]
    fn about_table(&self, store: &invariant_semantic::oxigraph::store::Store, cs: &mut Changeset, t: &TableMeta, thing: &Thing, pairs: &things::Pairs, scheme: &str, domain: &str) {
        let iris = &self.ks.iris;
        if !thing.own || !pairs.one_row_each() {
            return;
        }
        cs.add(iris.table(&t.table), inv::IDENTIFIED_BY.into_owned(), iris.column(&t.column_ref(&thing.key)), &iris.graph(Layer::Mappings, domain));
        if let [page] = store.iris(iris.table(&t.table).as_str(), dct::SUBJECT).as_slice() {
            let home = store.quads_for_pattern(Some(nn(page).as_ref().into()), Some(skos::PREF_LABEL), None, None).flatten().next().map(|q| q.graph_name);
            if let (Some(graph), None) = (home, store.iri(page, inv::VALUES_FROM)) {
                cs.added.push(Quad::new(nn(page), inv::VALUES_FROM.into_owned(), nn(scheme), graph));
            }
        }
    }

    /// Both columns read with a list that exists.
    #[allow(clippy::too_many_arguments)]
    fn shared_list_proposal(&self, t: &TableMeta, thing: &Thing, pairs: &things::Pairs, new: &[ValueSample], scheme: &str, title: &str, by: &str) -> Proposal {
        let iris = &self.ks.iris;
        let domain = self.domain_of(&t.table);
        let mut cs = Changeset::default();
        for s in new {
            cs.extend(semantics::binding_changeset(iris, &s.column, scheme, &domain));
        }
        {
            let v = self.ks.read();
            self.about_table(v.store, &mut cs, t, thing, pairs, scheme, &domain);
        }
        cs.extend(self.collected(new, &domain));
        let names = new.iter().map(|s| s.column.column.as_str()).collect::<Vec<_>>().join(" and ");
        let mut p = Proposal::new(
            ProposalKind::CodeListBinding,
            format!("thing:{}", t.column_ref(&thing.key).display()),
            &domain,
            format!("{names} of {} use {title}", t.table.sql_name()),
            t.table.sql_name(),
            scheme.to_string(),
            0.95,
            vec![evidence("Read with it", format!("{} as the code and {} as the name", thing.key, thing.name)), evidence("Switched on by", by)],
            &cs,
        );
        let columns: Vec<String> = new.iter().map(|s| iris.column(&s.column).into_string()).collect();
        p.payload = serde_json::json!({"column": columns.first(), "columns": columns, "scheme": scheme, "set_title": title, "thing": true, "collected": chrono::Utc::now()});
        p.proposed_by = by.to_string();
        p
    }

    /// Where the code and the name of one thing are read with different lists, proposes one list
    /// for both. Asked once: a rejected proposal does not come back. Suggestions for single
    /// columns that belong together are taken back; the columns page suggests them as one.
    pub async fn suggest_lists(&self, source: &str) -> Result<usize> {
        let Some(meta) = self.source_meta(source) else { return Ok(0) };
        let (declined, waiting) = (self.declined_columns(), self.waiting_columns());
        let (mut answered, mut found) = (vec![], vec![]);
        for t in &meta.tables {
            for thing in things::things(t, &self.policy) {
                let [key, name] = [&thing.key, &thing.name].map(|c| self.ks.iris.column(&t.column_ref(c)).into_string());
                for p in [&key, &name].into_iter().filter_map(|c| waiting.get(c)).flatten() {
                    if p.kind == ProposalKind::EntitySet && p.status == Status::Pending && p.found() && p.payload["thing"] != true {
                        answered.push(p.id.clone());
                    }
                }
                let lists = [&key, &name].map(|c| self.scheme_of_column(c).map(|s| s.0));
                let gone = lists.iter().zip([&key, &name]).any(|(l, c)| l.is_none() && declined.contains(c));
                if lists[0] == lists[1] || gone {
                    continue;
                }
                let asked = self.review.find_key(&format!("thing:{}", t.column_ref(&thing.key).display()));
                if asked.is_some_and(|p| matches!(p.status, Status::Pending | Status::Approved | Status::Rejected)) {
                    continue;
                }
                match self.thing_proposal(t, &thing, &thing.name, None, "rules", None).await {
                    Ok(Some(p)) if p.flags.iter().any(|f| f == REPLACES) => found.push(p),
                    Ok(_) => {}
                    Err(e) => self.log("error", format!("Could not compare the lists of {}: {e:#}", t.table.sql_name())),
                }
            }
        }
        if !answered.is_empty() {
            self.review.supersede(&answered, "part of one list")?;
        }
        let n = self.review.submit(found)?.len();
        if n + answered.len() > 0 {
            self.emit("review");
        }
        Ok(n)
    }

    /// Proposals that still wait and are about something that moved to another address would write
    /// to the old one.
    pub(crate) fn retire_moved(&self, added: &[Quad]) -> Result<()> {
        let old: HashSet<String> = added
            .iter()
            .filter(|q| q.predicate == invariant_core::vocab::dct::IS_REPLACED_BY)
            .filter_map(|q| match &q.subject {
                NamedOrBlankNode::NamedNode(n) => Some(n.as_str().to_string()),
                _ => None,
            })
            .collect();
        if old.is_empty() {
            return Ok(());
        }
        let names = |s: &str| s.split(['<', '>']).any(|x| old.contains(x));
        let waiting: Vec<Proposal> = self.review.list().iter().filter(|p| matches!(p.status, Status::Pending | Status::Approved)).map(|p| self.review.whole(p)).collect::<Result<_>>()?;
        let stale: Vec<String> = waiting.into_iter().filter(|p| old.contains(&p.subject) || old.contains(&p.object) || names(&p.added) || names(&p.removed)).map(|p| p.id).collect();
        self.review.supersede(&stale, "its dictionary was replaced")
    }
}
