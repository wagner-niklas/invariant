//! Accepting links and reading what they brought.

use super::*;

impl App {
    /// One change with everything a person accepted from the last search.
    pub fn accept_links(&self, a: &Accept, by: &str) -> Result<Proposal> {
        let job = self.link_job(&a.list).ok_or_else(|| anyhow!("search first; the last result is no longer there"))?;
        let found = job.found.ok_or_else(|| anyhow!("the search is not finished"))?;
        let provider = self.provider(&job.provider)?;
        let about = provider.about(self);
        let (graph, wikidata) = (provider.graph(), about.id == crate::providers::WIKIDATA);
        let iris = &self.ks.iris;
        let entries: HashMap<String, crate::catalog::EntityInfo> = self.entity_set(&a.list).into_iter().map(|e| (e.iri.clone(), e)).collect();
        let title = self.entity_sets().into_iter().find(|s| s.iri == a.list).map(|s| s.title).ok_or_else(|| anyhow!("no such value dictionary"))?;
        let mut picked: Vec<(&Match, &Candidate)> = vec![];
        for l in &a.links {
            let m = found.matches.iter().find(|m| m.entry == l.entry).ok_or_else(|| anyhow!("{} was not searched for", l.entry))?;
            let c = m.options.iter().find(|c| c.id == l.item).ok_or_else(|| anyhow!("{} is no suggestion for \"{}\"", l.item, m.label))?;
            if !entries.contains_key(&l.entry) {
                bail!("\"{}\" is not in the dictionary any more. Search again", m.label);
            }
            if picked.iter().any(|(o, _)| o.entry == m.entry) {
                bail!("two links for \"{}\"", m.label);
            }
            picked.push((m, c));
        }
        let facts: Vec<&FactInfo> = found.facts.iter().filter(|f| a.facts.contains(&f.id)).collect();
        if !a.names && facts.is_empty() && picked.iter().all(|(m, _)| m.state == State::Linked) {
            bail!("nothing to add");
        }

        let nn = |s: String| NamedNode::new_unchecked(s);
        let text = |s: &str, l: &str| -> Term { Literal::new_language_tagged_literal_unchecked(s, l).into() };
        let g = iris.graph(Layer::Entities, &graph);
        let mut cs = if wikidata {
            reference::wikidata_graph(iris)
        } else if facts.is_empty() {
            Changeset::default()
        } else {
            reference::graph_description(iris, Layer::Entities, &graph, "shared", &format!("Facts from {}", about.title))
        };
        for f in &facts {
            cs.add(nn(property(&f.id)), rdfs::LABEL.into_owned(), text(&f.label, "en"), &g);
        }
        // A name that two entries would share says nothing about either.
        let mut owners: HashMap<String, HashSet<&str>> = HashMap::new();
        for e in entries.values() {
            for n in e.codes.iter().chain(e.labels.iter().map(|l| &l.0)) {
                owners.entry(normalize(n)).or_default().insert(&e.iri);
            }
        }
        for (m, c) in &picked {
            for n in c.names.values() {
                owners.entry(normalize(n)).or_default().insert(&m.entry);
            }
        }
        let (mut links, mut names, mut values) = (vec![], vec![], 0);
        for (m, c) in &picked {
            let item = nn(c.iri.clone());
            if m.state != State::Linked {
                cs.extend(reference::link_changeset(
                    iris,
                    &LinkCandidate {
                        entity: m.entry.clone(),
                        entity_label: m.label.clone(),
                        target: c.iri.clone(),
                        target_label: c.label.clone(),
                        dataset: graph.clone(),
                        link_type: "exact_match".into(),
                        evidence: c.why.clone(),
                        license: provider.licence().unwrap_or_default(),
                        confidence: if m.state == State::Sure { 0.95 } else { 1.0 },
                    },
                    by,
                ));
                links.push(format!("{} = {} ({})", m.label, c.label, c.id));
            }
            // A thing of a list in the graph is described there already.
            if !wikidata && !facts.is_empty() {
                cs.add(item.clone(), rdfs::LABEL.into_owned(), text(&c.label, "en"), &g);
            }
            for (lang, n) in &c.names {
                cs.add(item.clone(), rdfs::LABEL.into_owned(), text(n, lang), &g);
            }
            if let Some((kind, _)) = found.kind.as_ref().filter(|_| wikidata || !facts.is_empty()) {
                cs.add(item.clone(), rdf::TYPE.into_owned(), nn(self::item(kind)), &g);
            }
            let old =
                |p: &str| -> Vec<Quad> { self.ks.read().store.quads_for_pattern(Some(item.as_ref().into()), Some(nn(p.to_string()).as_ref()), None, Some(g.as_ref().into())).flatten().collect() };
            self.say_when(&mut cs, &c.iri, &facts.iter().filter(|f| c.facts.get(&f.id).is_some_and(|v| !v.is_empty())).map(|f| property(&f.id)).collect(), &found.at, &g);
            for f in &facts {
                let property = property(&f.id);
                let list = c.facts.get(&f.id).map(Vec::as_slice).unwrap_or_default();
                if !list.is_empty() {
                    cs.removed.extend(old(&property));
                }
                for v in list {
                    values += 1;
                    cs.add(item.clone(), nn(property.clone()), v.term(), &g);
                    if let Fact::Item { id, label } = v {
                        cs.add(nn(self::item(id)), rdfs::LABEL.into_owned(), text(label, "en"), &g);
                    }
                }
            }
            if a.names {
                let e = &entries[&m.entry];
                let has: HashSet<String> = e.labels.iter().map(|l| normalize(&l.0)).chain(e.codes.iter().map(|c| normalize(c))).collect();
                let mut new = HashSet::new();
                for (lang, n) in &c.names {
                    let key = normalize(n);
                    if !key.is_empty() && !has.contains(&key) && owners.get(&key).is_some_and(|o| o.len() == 1) && new.insert(key) {
                        cs.add(nn(m.entry.clone()), skos::ALT_LABEL.into_owned(), text(n, lang), &iris.graph(Layer::Entities, "aliases"));
                        names.push(format!("{} = {n}", m.label));
                    }
                }
            }
        }
        if !names.is_empty() {
            cs.extend(reference::graph_description(iris, Layer::Entities, "aliases", "shared", "Organisation-curated aliases"));
        }
        self.unused_readings(&mut cs);
        // Published as it was before is no change.
        let same: HashSet<Quad> = cs.removed.iter().filter(|q| cs.added.contains(q)).cloned().collect();
        cs.removed.retain(|q| !same.contains(q));

        let some = |v: &[String]| if v.len() > 6 { format!("{}: {}, …", v.len(), v[..6].join(", ")) } else { format!("{}: {}", v.len(), v.join(", ")) };
        let row = |label: &str, detail: String| Evidence { label: label.into(), detail, weight: 0.0 };
        let mut evidence = vec![];
        if !links.is_empty() {
            evidence.push(row("Links", some(&links)));
        }
        if !names.is_empty() {
            evidence.push(row("Other names", some(&names)));
        }
        if !facts.is_empty() {
            evidence.push(row("Facts", format!("{} ({values} values)", facts.iter().map(|f| f.label.as_str()).collect::<Vec<_>>().join(", "))));
        }
        evidence.push(row("Proposed by", by.to_string()));
        if let Some(l) = provider.licence() {
            evidence.push(row("Licence", l));
        }
        let what = if links.is_empty() {
            format!("Facts from {} for \"{title}\"", about.title)
        } else {
            format!("Link {} of \"{title}\" to {}", if links.len() == 1 { "1 entry".to_string() } else { format!("{} entries", links.len()) }, about.title)
        };
        let mut p = Proposal::new(
            ProposalKind::WorldLinks,
            format!("links:{}:{}:{}", about.id, a.list, uuid::Uuid::new_v4()),
            "shared",
            what,
            a.list.clone(),
            if wikidata { "https://www.wikidata.org/".into() } else { about.title.clone() },
            0.95,
            evidence,
            &cs,
        );
        p.proposed_by = by.to_string();
        p.payload = json!({"links": picked.iter().map(|(m, c)| json!([m.entry, c.iri])).collect::<Vec<_>>(), "by": by, "provider": job.provider});
        let ids = self.review.submit(vec![p])?;
        self.links.jobs.write().remove(&a.list);
        self.emit("review");
        ids.first().and_then(|id| self.review.get(id)).ok_or_else(|| anyhow!("the links could not be stored"))
    }

    /// The accepted links as they are published: checked against the dictionary as it is now,
    /// and in the name of who approved them.
    pub(crate) fn finalize_links(&self, p: &Proposal, reviewer: &str) -> Result<Changeset> {
        let entries: HashMap<String, crate::catalog::EntityInfo> = self.entity_set(&p.subject).into_iter().map(|e| (e.iri.clone(), e)).collect();
        let provider = self.provider(p.payload["provider"].as_str().unwrap_or_default())?;
        for link in p.payload["links"].as_array().into_iter().flatten() {
            let (Some(entry), Some(item)) = (link[0].as_str(), link[1].as_str()) else { bail!("\"{}\": a link cannot be read", p.title) };
            let Some(e) = entries.get(entry) else { bail!("\"{}\": an entry was removed after this was written; reject it and search again", p.title) };
            if e.links.iter().any(|(t, _)| t != item && provider.id_of(self.ks.read().store, t).is_some()) {
                bail!("\"{}\": \"{}\" was linked to something else after this was written; reject it and search again", p.title, e.label);
            }
        }
        let mut cs = p.changeset()?;
        let iris = &self.ks.iris;
        let author = p.payload["by"].as_str().unwrap_or_default();
        if author != reviewer {
            let (from, to) = (iris.agent(author), iris.agent(reviewer));
            cs.added.retain(|q| q.subject != from.clone().into());
            let mut graphs = HashSet::new();
            for q in cs.added.iter_mut().filter(|q| q.object == Term::from(from.clone())) {
                q.object = to.clone().into();
                if let invariant_semantic::oxigraph::model::GraphName::NamedNode(g) = &q.graph_name {
                    graphs.insert(g.clone());
                }
            }
            for g in graphs {
                reference::describe_agent(&mut cs, iris, reviewer, &g);
            }
        }
        Ok(cs)
    }

    /// What is published about the items of a list, and a query that brings it to a table.
    pub fn linked_facts(&self, list: &str) -> Known {
        let index = self.resolver.get();
        let v = self.ks.read();
        let items: Vec<(&str, String)> = index
            .entities()
            .iter()
            .filter(|e| e.schemes.iter().any(|s| s == list))
            .flat_map(|e| {
                e.links.iter().filter(|l| l.relation.ends_with("exactMatch") || l.relation.ends_with("sameAs") || wikidata_id(&l.target).is_some()).map(|l| (e.iri.as_str(), l.target.clone()))
            })
            .collect();
        let mut values: BTreeMap<String, BTreeMap<String, Fact>> = BTreeMap::new();
        const ITEM: u8 = 3;
        let mut seen: BTreeMap<String, (usize, u8)> = BTreeMap::new();
        let mut read: HashMap<String, (Option<String>, usize, String)> = HashMap::new();
        for (entry, item) in &items {
            let n = NamedNode::new_unchecked(item.clone());
            let mut here = HashSet::new();
            for q in v.store.quads_for_pattern(Some(n.as_ref().into()), None, None, None).flatten().filter(|q| {
                q.predicate.as_str().starts_with(DIRECT)
                    || q.graph_name.to_string().contains("/graph/entities/external-") && ![rdf::TYPE, rdfs::LABEL, pav::RETRIEVED_ON, inv::RETRIEVED_IN].contains(&q.predicate.as_ref())
            }) {
                if here.insert(q.predicate.clone()) {
                    if let Some(f) = Fact::published(&q.object, v.store) {
                        values.entry(entry.to_string()).or_default().insert(q.predicate.as_str().to_string(), f);
                    }
                    let day = crate::refresh::read_on(v.store, item, q.predicate.as_str());
                    let r = read.entry(q.predicate.as_str().to_string()).or_insert_with(|| (None, 0, crate::refresh::provider_of(&q.graph_name.to_string())));
                    r.1 += usize::from(day.as_deref().is_some_and(crate::refresh::is_old));
                    if day.is_some() && (r.0.is_none() || day < r.0) {
                        r.0 = day;
                    }
                    let e = seen.entry(q.predicate.as_str().to_string()).or_default();
                    e.0 += 1;
                    // Numbers first, then codes and dates, and the names of other things last.
                    e.1 = match &q.object {
                        Term::NamedNode(_) => ITEM,
                        Term::Literal(l) if l.datatype().as_str().ends_with("decimal") => 0,
                        _ => 2,
                    };
                }
            }
        }
        let mut facts: Vec<(String, String, usize, u8)> = seen.into_iter().filter_map(|(p, (n, kind))| Some((p.clone(), v.store.text(&p, rdfs::LABEL)?, n, kind))).collect();
        facts.sort_by_key(|f| (f.3, std::cmp::Reverse(f.2)));
        let column = v
            .store
            .subjects(inv::USES_CODE_LIST, list)
            .into_iter()
            .filter_map(|c| Some((semantics::column_ref_from_iri(&self.ks.iris, &c)?, c)))
            .min_by_key(|(c, _)| (c.table.table.starts_with("vw_"), c.display()));
        let query = column.filter(|_| !facts.is_empty()).map(|(col, iri)| {
            let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
            // One row for each value, or a join would repeat the rows of the table.
            let (mut names, mut patterns, mut columns, mut picked) = (vec![], String::new(), vec![], vec![]);
            let taken: Vec<String> = self.table_of(&col).into_iter().flat_map(|t| t.columns).map(|c| c.name.to_lowercase()).collect();
            for (p, label, _, kind) in facts.iter().take(6) {
                let mut name: String = normalize(label).chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                while names.contains(&name) || taken.contains(&name) || name == "value" || name.starts_with(|c: char| c.is_ascii_digit()) { name.insert_str(0, "wd_"); }
                patterns += &if *kind == ITEM {
                    format!("\n    OPTIONAL {{ GRAPH ?g{0} {{ ?item <{p}> ?i{0} . ?i{0} rdfs:label ?{name} FILTER(lang(?{name}) = \"en\") }} }}", names.len())
                } else {
                    format!("\n    OPTIONAL {{ GRAPH ?g{0} {{ ?item <{p}> ?{name} }} }}", names.len())
                };
                if *kind == ITEM {
                    picked.push(format!("(GROUP_CONCAT(DISTINCT ?{name}; separator=\", \") AS ?{name}_)"));
                    columns.push(format!("NULLIF(w.{name}_, '') AS {name}"));
                } else {
                    picked.push(format!("(MAX(?{name}) AS ?{name}_)"));
                    columns.push(format!("w.{name}_ AS {name}"));
                }
                names.push(name);
            }
            format!(
                "SELECT t.*, {}\nFROM {}.{}.{} t\nLEFT JOIN SPARQL_TABLE('\n  SELECT ?value {} WHERE {{\n    GRAPH ?m {{ ?v inv:field <{iri}> ; inv:value ?value ; inv:denotes ?entry }}\n    GRAPH ?l {{ ?entry skos:exactMatch ?item }}{patterns}\n  }} GROUP BY ?value') w ON w.value = t.{}\nLIMIT 100",
                columns.join(", "), q(&col.table.source), q(&col.table.schema), q(&col.table.table),
                picked.join(" "), q(&col.column))
        });
        Known {
            linked: items.iter().map(|i| i.0).collect::<HashSet<_>>().len(),
            facts: facts
                .into_iter()
                .map(|(property, label, entries, _)| {
                    let (day, old, provider) = read.remove(&property).unwrap_or_default();
                    KnownFact { property, label, entries, provider, read: day, old }
                })
                .collect(),
            values,
            query,
        }
    }
}
