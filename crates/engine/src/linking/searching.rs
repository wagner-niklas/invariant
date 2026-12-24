//! Planning and running a search for the things of a list.

use super::*;

impl App {
    /// What a search for the entries of a list would send, and what it can compare them with.
    pub fn link_plan(&self, list: &str, with: &str) -> Result<Plan> {
        let provider = self.provider(with)?;
        let about = provider.about(self);
        let outside = about.host.is_some() || about.id == crate::providers::WIKIDATA;
        let known_id = |target: &str| {
            let v = self.ks.read();
            provider.id_of(v.store, target)
        };
        let index = self.resolver.get();
        let within = |list: &str| index.entities().iter().filter(|e| e.schemes.iter().any(|s| s == list)).collect::<Vec<_>>();
        let types = self.entity_types();
        let of = types.iter().find(|t| t.list == list);
        let columns: Vec<String> = of.iter().flat_map(|t| t.on()).filter_map(|l| self.key_and_name(l)).flat_map(|(k, n)| [k, n]).collect();
        let entries = self.entity_set(list);
        let sets = self.entity_sets();
        let set = sets.iter().find(|s| s.iri == list).ok_or_else(|| anyhow!("no such value dictionary"))?;
        let used = entries.iter().any(|e| !e.mapped.is_empty());
        let mut plan = Plan {
            list: list.into(),
            title: self
                .named_lists(&types)
                .into_iter()
                .map(|l| (l.list, l.title))
                .chain(types.iter().map(|t| (t.list.clone(), t.title.clone())))
                .find(|l| l.0 == list)
                .map_or_else(|| set.title.clone(), |l| l.1),
            provider: about.id.clone(),
            provider_title: about.title.clone(),
            host: about.host.clone(),
            names: vec![],
            numbered: vec![],
            identifiers: vec![],
            mapped: vec![],
            known: vec![],
            without_name: 0,
            not_in_data: 0,
            beside: vec![],
            compared: vec![],
            own: vec![],
            class: None,
            languages: self.languages(),
            again: vec![],
            own_things: of.filter(|t| t.on().next().is_some()).map(|t| t.title.to_lowercase()),
            refused: None,
            revision: self.ks.head(),
        };
        let mut nameless: Vec<(String, String)> = vec![];
        for e in &entries {
            if used && e.mapped.is_empty() {
                plan.not_in_data += 1;
            } else if let Some(id) = e.links.iter().find_map(|(target, _)| known_id(target)) {
                plan.known.push((e.iri.clone(), e.label.clone(), id));
            } else if e.label.chars().filter(|c| c.is_alphabetic()).count() < 2 {
                nameless.push((e.iri.clone(), e.label.clone()));
            } else {
                plan.names.push((e.iri.clone(), e.label.clone()));
            }
        }
        if outside && !self.protected(&columns.iter().cloned().collect()).is_empty() {
            plan.refused = Some("their names are secret. Say under Tables & columns that everybody may read them, if that is so".into());
            plan.names.clear();
            nameless.clear();
        }
        self.plan_properties(&mut plan, nameless);
        let linked: HashSet<String> = sets.iter().filter(|s| s.iri != list && within(&s.iri).iter().any(|e| e.links.iter().any(|l| wikidata_id(&l.target).is_some()))).map(|s| s.iri.clone()).collect();
        for (iri, _) in &set.columns {
            let Some(col) = semantics::column_ref_from_iri(&self.ks.iris, iri) else { continue };
            let Some(t) = self.table_of(&col) else { continue };
            if t.columns.iter().find(|c| c.name == col.column).is_some_and(|c| invariant_semantic::model::classify_sensitivity(c) == invariant_semantic::model::Sensitivity::Secret) {
                plan.refused = Some(format!("{} is sensitive, so nothing of this list is sent", col.display()));
            }
            if self.ks.read().store.iri(&self.ks.iris.table(&t.table).into_string(), inv::IDENTIFIED_BY).as_deref() == Some(iri) {
                plan.own_things.get_or_insert_with(|| t.table.sql_name());
            }
            if t.is_metric_view() {
                continue;
            }
            for c in t.columns.iter().filter(|c| c.name != col.column) {
                let beside = t.column_ref(&c.name);
                if let Some((other, _)) = self.scheme_of_column(self.ks.iris.column(&beside).as_str()).filter(|s| linked.contains(&s.0)) {
                    plan.beside.push(Beside { column: col.display(), beside: c.name.clone(), refs: (col.clone(), beside), list: other });
                }
            }
        }
        if !outside {
            // Nothing leaves the server, so nothing has to be kept back.
            (plan.refused, plan.own_things, plan.beside) = (None, None, vec![]);
        }
        if list == with.strip_prefix("list:").unwrap_or_default() {
            plan.refused = Some("it is the same list".into());
        }
        if let Some(why) = about.refused {
            plan.refused.get_or_insert(why);
        }
        Ok(plan)
    }

    /// What the entries' own properties mean for this provider. One without a name is looked for
    /// if an identifier of it is known there.
    pub(super) fn plan_properties(&self, plan: &mut Plan, nameless: Vec<(String, String)>) {
        plan.without_name = nameless.len();
        let v = self.ks.read();
        let Some(class) = v.store.iri(&plan.list, inv::ENTITY_CLASS) else { return };
        let all: Vec<String> = plan.names.iter().chain(&nameless).map(|n| n.0.clone()).collect();
        let wikidata = plan.provider == crate::providers::WIKIDATA;
        plan.class = crate::discovery::alignment::outside_class(v.store, &self.ks.iris, &class).and_then(|c| {
            let id = match c.strip_prefix(vocab::WD) {
                Some(id) if wikidata => id.to_string(),
                None if !wikidata => c.clone(),
                _ => return None,
            };
            Some((id, Some(invariant_semantic::rules::label_of(v.store, &c)).filter(|l| *l != c).unwrap_or_else(|| crate::providers::last(&c))))
        });
        for p in crate::discovery::properties::defined(v.store, &self.ks.iris, &class) {
            let Some(external) = &p.external else { continue };
            let id = match external.strip_prefix(DIRECT) {
                Some(id) if wikidata => id.to_string(),
                None if !wikidata => external.clone(),
                _ => continue,
            };
            plan.mapped.push((p.title.clone(), id.clone()));
            let numbers = p.role == crate::discovery::properties::PropertyRole::Identifier;
            let values = |e: &str| {
                v.store
                    .objects(e, NamedNode::new_unchecked(&p.iri).as_ref())
                    .filter_map(|t| match t {
                        Term::Literal(l) => Some(l.value().to_string()),
                        Term::NamedNode(n) if !numbers => Some(invariant_semantic::rules::label_of(v.store, n.as_str())),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let own = Own {
                title: p.title.clone(),
                id: id.clone(),
                identifies: numbers,
                ignore: p.ignore.clone(),
                values: all.iter().map(|e| (e.clone(), values(e))).filter(|(_, v)| !v.is_empty()).collect(),
            };
            if !own.values.is_empty() {
                plan.compared.push(p.title.clone());
                plan.own.push(own);
            }
            if !numbers {
                continue;
            }
            let of: BTreeMap<String, Vec<String>> = all.iter().map(|e| (e.clone(), values(e))).filter(|(_, v)| !v.is_empty()).collect();
            if !of.is_empty() {
                plan.identifiers.push(Identifier { title: p.title, id, values: of, ignore: p.ignore });
            }
        }
        // What is only called like its identifier has no name either.
        let known = |e: &str, l: &str| plan.identifiers.iter().filter_map(|i| i.values.get(e)).flatten().any(|v| v == l);
        let (codes, names): (Vec<_>, Vec<_>) = std::mem::take(&mut plan.names).into_iter().partition(|(e, l)| known(e, l));
        let found: Vec<(String, String)> = nameless.into_iter().filter(|(e, _)| plan.identifiers.iter().any(|i| i.values.contains_key(e))).collect();
        plan.without_name -= found.len();
        plan.numbered = codes.into_iter().chain(found).collect();
        plan.names = names;
    }

    pub fn link_job(&self, list: &str) -> Option<Job> {
        self.links.jobs.read().get(list).cloned()
    }

    /// Starts the search in the background. The caller has shown what is sent and got a yes;
    /// `what` is what they agreed to.
    pub fn find_links(self: &Arc<Self>, list: &str, with: &str, what: &Search, by: &str) -> Result<Job> {
        let provider = self.provider(with)?;
        let mut plan = self.link_plan(list, with)?;
        if let Some(why) = &plan.refused {
            bail!("{why}");
        }
        if !what.languages.is_empty() {
            plan.languages = self.use_languages(&what.languages)?;
        }
        let agreed: HashSet<&String> = if what.facts.is_empty() { what.names.iter().collect() } else { HashSet::new() };
        let numbers: HashSet<&String> = if !what.identifiers || !what.facts.is_empty() {
            HashSet::new()
        } else if what.numbers.is_empty() {
            agreed.clone()
        } else {
            what.numbers.iter().collect()
        };
        let (named, unnamed): (Vec<_>, Vec<_>) = std::mem::take(&mut plan.names).into_iter().partition(|(iri, _)| agreed.contains(iri));
        plan.names = named;
        plan.numbered.extend(unnamed);
        if !what.entries.is_empty() {
            plan.known.retain(|(iri, ..)| what.entries.contains(iri));
        }
        if !what.facts.is_empty() {
            plan.again = self.to_read_again(&plan, &what.facts)?;
        }
        plan.identifiers.iter_mut().for_each(|i| i.values.retain(|e, _| numbers.contains(e)));
        plan.identifiers.retain(|i| !i.values.is_empty());
        plan.numbered.retain(|(e, _)| plan.identifiers.iter().any(|i| i.values.contains_key(e)));
        if plan.names.is_empty() && plan.numbered.is_empty() && plan.known.is_empty() {
            bail!("nothing to look for");
        }
        let job = Job { provider: plan.provider.clone(), state: "running", step: "Starting".into(), done: 0, total: 0, by: by.into(), error: None, found: None };
        {
            let mut jobs = self.links.jobs.write();
            if jobs.get(list).is_some_and(|j| j.state == "running") {
                bail!("a search for this dictionary is running");
            }
            jobs.insert(list.into(), job.clone());
        }
        if let Some(host) = &plan.host {
            self.log(
                "disclosure",
                format!(
                    "{by} allowed sending {} name(s){} and {} public identifier(s) of \"{}\" to {host}",
                    plan.names.len(),
                    plan.identifiers.iter().map(|i| format!(", {} value(s) of \"{}\"", i.values.values().map(Vec::len).sum::<usize>(), i.title)).collect::<String>(),
                    plan.known.len(),
                    plan.title
                ),
            );
        }
        let app = self.clone();
        tokio::spawn(async move {
            let list = plan.list.clone();
            let found = if plan.again.is_empty() { provider.reconcile(&app, plan).await } else { app.read_again(&*provider, &plan).await };
            app.links.update(&list, |j| match found {
                Ok(f) => {
                    j.state = "done";
                    j.found = Some(f)
                }
                Err(e) => {
                    j.state = "failed";
                    j.error = Some(format!("{e:#}"))
                }
            });
            app.emit("links");
        });
        Ok(job)
    }

    pub(crate) async fn search_links(&self, plan: Plan) -> Result<Found> {
        let numbered = plan.numbered.clone();
        let mut found = self.search_named(plan).await?;
        // An identifier that nobody knows there is said to be so.
        let there: HashSet<String> = found.matches.iter().map(|m| m.entry.clone()).collect();
        found.matches.extend(numbered.into_iter().filter(|n| !there.contains(&n.0)).map(|(entry, label)| Match { entry, label, state: State::None, options: vec![] }));
        Ok(found)
    }

    pub(super) async fn search_named(&self, mut plan: Plan) -> Result<Found> {
        let (wd, list) = (&self.links, plan.list.clone());
        let step = |text: String, total: usize| {
            wd.update(&list, |j| {
                j.step = text;
                j.done = 0;
                j.total = total
            })
        };
        let tick = &|n: usize| wd.update(&list, |j| j.done += n);

        step("Reading what your tables say".into(), plan.beside.len());
        let expected = self.expected(&plan).await;

        // A number that both sides know says which thing it is.
        let by_number = self.by_number(&plan).await?;
        plan.names.retain(|n| !by_number.iter().any(|m| m.entry == n.0));

        // What kind of things these are, from a few of them.
        // What is linked already says it best; other meanings of new names are the contrast.
        let sure = spread(&plan.known, SAMPLE / 2);
        let sample = spread(&plan.names, SAMPLE - sure.len());
        step("Recognising what the list is about".into(), sample.len() + 2);
        let mut hits: Vec<Vec<Candidate>> = together(sample.iter().map(|(_, name)| async move {
            let r = wd.search(name).await;
            tick(1);
            r
        }))
        .await?;
        hits.extend(spread(&by_number, SAMPLE / 2).into_iter().map(|m| m.options.into_iter().take(1).collect()));
        hits.extend(sure.into_iter().map(|(_, _, id)| vec![Candidate { id, ..Default::default() }]));
        let ids: Vec<String> = hits.iter().flatten().map(|c| c.id.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        let direct = |rows: &HashMap<String, Row>, id: &str| -> HashSet<String> {
            rows.get(id)
                .and_then(|r| r.get(KIND))
                .into_iter()
                .flatten()
                .filter_map(|f| match f {
                    Fact::Item { id, .. } => Some(id.clone()),
                    _ => None,
                })
                .collect()
        };
        let rows = wd.extend(&ids, &[KIND.to_string()]).await?;
        tick(1);
        for f in rows.values().flat_map(|r| r.get(KIND)).flatten() {
            if let Fact::Item { id, label } = f {
                wd.labels.lock().insert(id.clone(), label.clone());
            }
        }
        wd.kinds(&rows.keys().flat_map(|id| direct(&rows, id)).collect()).await?;
        let sets: Vec<Vec<HashSet<String>>> = hits.iter().map(|h| h.iter().map(|c| wd.all_kinds(direct(&rows, &c.id).iter())).collect()).collect();
        let hints: HashSet<String> = invariant_semantic::things::words(&plan.title).into_iter().collect();
        // Somebody may have said it. Then it is not guessed.
        let kind = match &plan.class {
            Some((id, label)) => {
                wd.labels.lock().entry(id.clone()).or_insert_with(|| label.clone());
                wd.kinds(&HashSet::from([id.clone()])).await?;
                Some(id.clone())
            }
            None => common_kind(&sets, &|k| wd.all_kinds([k.to_string()].iter()).len(), &|k| hints.contains(&wd.label(k).to_lowercase())),
        };

        let mut matches: Vec<Match> = plan
            .known
            .iter()
            .map(|(entry, label, id)| Match {
                entry: entry.clone(),
                label: label.clone(),
                state: State::Linked,
                options: vec![Candidate { iri: format!("{}{id}", vocab::WD), id: id.clone(), label: label.clone(), ..Default::default() }],
            })
            .collect();
        let Some(kind) = kind else {
            matches.extend(plan.names.iter().map(|(e, l)| Match { entry: e.clone(), label: l.clone(), state: State::None, options: vec![] }));
            matches.extend(by_number);
            let (facts, notes) = self.facts_there(&plan, &mut matches, None).await?;
            return Ok(Found::new(None, matches, facts, notes));
        };
        matches.extend(by_number);
        let kind_label = wd.label(&kind);

        step(format!("Looking for each {kind_label}"), plan.names.len() * 2);
        let texts: Vec<&str> = plan.names.iter().map(|n| n.1.as_str()).collect();
        let found: Vec<Vec<Vec<Candidate>>> = together(texts.chunks(8).map(|names| {
            let kind = &kind;
            async move {
                let r = wd.query(names, kind).await;
                tick(names.len());
                r
            }
        }))
        .await?;
        let mut options: Vec<Vec<Candidate>> = found.into_iter().flatten().map(|v| v.into_iter().filter(|c| c.score >= 75.0).map(|c| Candidate { exact: true, alike: true, ..c }).collect()).collect();
        // The best known things of each name, whatever they are: a town is filed as something
        // else than a city, and a well-known thing must not be missed.
        let known: Vec<Vec<Candidate>> = together(texts.iter().map(|n| async move {
            let r = wd.search(n).await;
            tick(1);
            r
        }))
        .await?;
        for (options, known) in options.iter_mut().zip(known) {
            for (rank, c) in known.into_iter().enumerate() {
                match options.iter_mut().find(|o| o.id == c.id) {
                    Some(o) => o.rank = rank,
                    None => options.push(Candidate { rank, ..c }),
                }
            }
        }

        step("Comparing with your data".into(), 2);
        let ids: Vec<String> = options.iter().flatten().map(|c| c.id.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        let mut wanted: Vec<String> = named_in(&plan.languages).into_iter().chain([KIND.to_string()]).collect();
        // The properties that say the same as the columns beside them, found with a few.
        let near = if expected.is_empty() { vec![] } else { self.saying(&kind, &options, &plan.names, &expected).await? };
        wanted.extend(near.iter().cloned());
        wanted.extend(plan.own.iter().map(|o| o.id.clone()).filter(|p| is_id(p)));
        wanted.sort();
        wanted.dedup();
        let rows = if ids.is_empty() { HashMap::new() } else { wd.extend(&ids, &wanted).await? };
        tick(1);
        for (options, (_, label)) in options.iter_mut().zip(&plan.names) {
            for c in options.iter_mut() {
                if let Some(row) = rows.get(&c.id) {
                    name(c, row, &plan.languages);
                }
                if !c.alike && c.names.values().chain([&c.label]).any(|n| normalize(n) == normalize(label)) {
                    c.score = 100.0;
                }
            }
            options.retain(|c| c.score > 0.0);
        }
        wd.kinds(&options.iter().flatten().filter(|c| !c.alike).flat_map(|c| direct(&rows, &c.id)).collect()).await?;
        let telling = telling(&sets, &kind, wd.all_kinds([kind.clone()].iter()));
        for (i, (entry, label)) in plan.names.iter().enumerate() {
            let beside = expected.get(entry);
            for c in &mut options[i] {
                let Some(row) = rows.get(&c.id) else { continue };
                if !c.alike {
                    let kinds = wd.all_kinds(direct(&rows, &c.id).iter());
                    let share = telling.iter().filter(|k| kinds.contains(*k)).count() as f64 / telling.len().max(1) as f64;
                    c.exact = kinds.contains(&kind) || share >= 0.6;
                    c.alike = c.exact || share >= 0.35;
                }
                // Another number of the same kind is another thing.
                for i in &plan.identifiers {
                    let (Some(ours), Some(theirs)) = (i.values.get(entry), row.get(&i.id).filter(|v| !v.is_empty())) else { continue };
                    if theirs.iter().any(|t| ours.iter().any(|o| same_number(o, t, &i.ignore))) {
                        continue;
                    }
                    c.agrees = Some(false);
                    c.why.push(format!("{} is {}, your data says {}", i.title, theirs[0].show(), ours[0]));
                }
                if c.agrees == Some(false) {
                    continue;
                }
                let Some(said) = beside else {
                    weigh(&plan.own, entry, c, &|p| row.get(p).map(Vec::as_slice).unwrap_or_default());
                    continue;
                };
                let at: Vec<(&str, &Fact)> = near.iter().flat_map(|p| row.get(p).into_iter().flatten().map(move |f| (p.as_str(), f))).collect();
                let hit = at.iter().find_map(|(p, f)| match f {
                    Fact::Item { id, label } => said.get(id).map(|from| (p, label, from)),
                    _ => None,
                });
                if let Some((p, value, from)) = hit {
                    c.agrees = Some(true);
                    c.why.push(format!("{} is {value}, as in {from}", capital(&wd.label(p))));
                } else if !at.is_empty() {
                    c.agrees = Some(false);
                    if let Some((p, f)) = at.first() {
                        c.why.push(format!("{} is {}, your data says otherwise", capital(&wd.label(p)), f.show()));
                    }
                }
                weigh(&plan.own, entry, c, &|p| row.get(p).map(Vec::as_slice).unwrap_or_default());
            }
            let (state, options) = decide(label, std::mem::take(&mut options[i]), &kind_label);
            matches.push(Match { entry: entry.clone(), label: label.clone(), state, options });
        }
        // Words that happen to be the name of something here and there are no list of things.
        let named = matches.iter().filter(|m| m.options.first().is_some_and(|c| m.state == State::Linked || c.alike && c.score >= 95.0)).count();
        if plan.class.is_none() && named * 5 < matches.len() * 2 {
            for m in &mut matches {
                if m.state != State::Linked && !m.options.first().is_some_and(|c| c.agrees == Some(true)) {
                    m.state = State::None;
                    m.options.clear();
                }
            }
            let (facts, notes) = self.facts_there(&plan, &mut matches, None).await?;
            return Ok(Found::new(None, matches, facts, notes));
        }
        // Two entries for one thing are worth knowing about.
        let mut by_item: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, m) in matches.iter().enumerate().filter(|(_, m)| matches!(m.state, State::Sure | State::Linked)) {
            by_item.entry(m.options[0].id.clone()).or_default().push(i);
        }
        for same in by_item.into_values().filter(|v| v.len() > 1) {
            for i in &same {
                let others: Vec<String> = same.iter().filter(|j| *j != i).map(|j| format!("\"{}\"", matches[*j].label)).collect();
                matches[*i].options[0].why.push(format!("{} means this too", others.join(", ")));
            }
        }

        let (facts, notes) = self.facts_there(&plan, &mut matches, Some(&kind)).await?;
        matches.sort_by_key(|m| {
            (
                match m.state {
                    State::Choose => 0,
                    State::Sure => 1,
                    State::Linked => 2,
                    State::None => 3,
                },
                m.label.to_lowercase(),
            )
        });
        Ok(Found::new(Some((kind, kind_label)), matches, facts, notes))
    }

    /// The entries whose identifier the other side has as well. What it answers is compared
    /// with the number here, so a wrong answer is no match.
    pub(super) async fn by_number(&self, plan: &Plan) -> Result<Vec<Match>> {
        let wd = &self.links;
        let mut found: BTreeMap<&str, Vec<Candidate>> = BTreeMap::new();
        for i in &plan.identifiers {
            wd.update(&plan.list, |j| {
                j.step = format!("Looking for each {}", i.title);
                j.done = 0;
                j.total = i.values.len()
            });
            // The service wants a text in any case. Where no name may leave, it is the identifier again.
            let asked: Vec<(&str, &str, &str)> = plan
                .names
                .iter()
                .map(|n| (n, true))
                .chain(plan.numbered.iter().map(|n| (n, false)))
                .filter(|((e, _), _)| !found.contains_key(e.as_str()))
                .flat_map(|((e, name), named)| i.values.get(e).into_iter().flatten().map(move |v| (e.as_str(), if named { name.as_str() } else { v.as_str() }, v.as_str())))
                .collect();
            let longest = i.longest();
            let answers = together(asked.chunks(8).map(|some| async move {
                let q: serde_json::Map<String, Value> = some
                    .iter()
                    .enumerate()
                    .map(|(n, (_, name, v))| {
                        (format!("q{n}"), json!({"query": name, "limit": 3, "properties": [{"pid": i.id, "v": match &i.written(v, longest)[..] { [one] => json!(one), all => json!(all) }}]}))
                    })
                    .collect();
                let v = wd.post("queries", Value::Object(q)).await?;
                wd.update(&plan.list, |j| j.done += some.len());
                Ok((0..some.len()).map(|n| v[format!("q{n}")]["result"].as_array().into_iter().flatten().filter_map(candidate).collect::<Vec<_>>()).collect::<Vec<_>>())
            }))
            .await?;
            let all: Vec<Vec<Candidate>> = answers.into_iter().flatten().collect();
            let ids: Vec<String> = all.iter().flatten().map(|c| c.id.clone()).collect::<BTreeSet<_>>().into_iter().collect();
            if ids.is_empty() {
                continue;
            }
            let rows = wd.extend(&ids, &named_in(&plan.languages).into_iter().chain([i.id.clone()]).collect::<Vec<_>>()).await?;
            for ((entry, _, value), options) in asked.into_iter().zip(all) {
                for mut c in options {
                    let Some(row) = rows.get(&c.id).filter(|r| r.get(&i.id).into_iter().flatten().any(|f| same_number(value, f, &i.ignore))) else { continue };
                    let known = found.entry(entry).or_default();
                    if known.iter().any(|k| k.id == c.id) {
                        continue;
                    }
                    name(&mut c, row, &plan.languages);
                    known.push(Candidate { score: 100.0, exact: true, alike: true, agrees: Some(true), why: vec![format!("{} is {value} there too", i.title)], ..c });
                }
            }
        }
        Ok(plan
            .names
            .iter()
            .chain(&plan.numbered)
            .filter_map(|(entry, label)| {
                let options = found.remove(entry.as_str())?;
                Some(Match { entry: entry.clone(), label: label.clone(), state: if options.len() == 1 { State::Sure } else { State::Choose }, options })
            })
            .collect())
    }

    /// The properties of this kind of thing whose values are those that the columns beside the
    /// names have, for some of them: the district, where a column names districts.
    pub(super) async fn saying(&self, kind: &str, options: &[Vec<Candidate>], names: &[(String, String)], expected: &HashMap<String, HashMap<String, String>>) -> Result<Vec<String>> {
        const FEW: usize = 12;
        let wd = &self.links;
        let some: Vec<(&HashMap<String, String>, &str)> =
            names.iter().zip(options).filter_map(|((e, _), o)| Some((expected.get(e)?, o))).flat_map(|(said, o)| o.iter().take(3).map(move |c| (said, c.id.as_str()))).take(FEW).collect();
        let properties = wd.properties_of(kind).await;
        if some.is_empty() || properties.is_empty() {
            return Ok(vec![]);
        }
        let ids: Vec<String> = some.iter().map(|s| s.1.to_string()).collect::<BTreeSet<_>>().into_iter().collect();
        let tried: Vec<Option<String>> = together(properties.iter().map(|p| {
            let (ids, some) = (&ids, &some);
            async move {
                let Ok(Ok(rows)) = tokio::time::timeout(PATIENCE, wd.extend(ids, std::slice::from_ref(p))).await else { return Ok(None) };
                let says = some.iter().any(|(said, id)| rows.get(*id).and_then(|r| r.get(p)).into_iter().flatten().any(|f| matches!(f, Fact::Item { id, .. } if said.contains_key(id))));
                Ok(says.then(|| p.clone()))
            }
        }))
        .await?;
        Ok(tried.into_iter().flatten().collect())
    }

    /// What is known there about the best options, and which of it most of them have.
    pub(super) async fn facts_there(&self, plan: &Plan, matches: &mut [Match], kind: Option<&str>) -> Result<(Vec<FactInfo>, Vec<String>)> {
        let wd = &self.links;
        let step = |text: String, total: usize| {
            wd.update(&plan.list, |j| {
                j.step = text;
                j.done = 0;
                j.total = total
            })
        };
        let tick = &|n: usize| wd.update(&plan.list, |j| j.done += n);
        let mapped: Vec<String> = plan.mapped.iter().map(|m| m.1.clone()).filter(|p| is_id(p)).collect();
        if kind.is_none() && mapped.is_empty() {
            return Ok((vec![], vec![]));
        }
        step("Finding facts most of them have".into(), 1);
        let mut properties = match kind {
            Some(k) => wd.properties_of(k).await,
            None => vec![],
        };
        properties.retain(|p| !mapped.contains(p));
        let ids: Vec<String> = matches.iter().flat_map(|m| m.options.iter().take(3)).map(|c| c.id.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        // Asked for a few things first, so that only facts are collected for all.
        let few = spread(&ids, 6);
        step("Finding facts most of them have".into(), properties.len());
        let tried: Vec<Option<String>> = together(properties.iter().map(|p| {
            let few = &few;
            async move {
                let rows = tokio::time::timeout(PATIENCE, wd.extend(few, std::slice::from_ref(p))).await;
                tick(1);
                let Ok(Ok(rows)) = rows else { return Ok(None) };
                let counts: Vec<usize> = rows.values().map(|r| r.get(p).map_or(0, |v| single(v).len())).collect();
                let (filled, values) = (counts.iter().filter(|n| **n > 0).count(), counts.iter().sum::<usize>());
                Ok((filled * 3 >= few.len() && values <= filled * 2).then(|| p.clone()))
            }
        }))
        .await?;
        // What somebody asked for by its number needs no trial.
        let properties: Vec<String> = mapped.iter().cloned().chain(tried.into_iter().flatten()).collect();
        step("Collecting facts".into(), 1);
        if !ids.is_empty() && !(properties.is_empty() && plan.known.is_empty()) {
            let mut wanted = properties.clone();
            if !plan.known.is_empty() {
                wanted.extend(named_in(&plan.languages));
            }
            let rows = wd.extend(&ids, &wanted).await?;
            for c in matches.iter_mut().flat_map(|m| m.options.iter_mut()) {
                if let Some(row) = rows.get(&c.id) {
                    name(c, row, &plan.languages);
                    c.facts = properties.iter().filter_map(|p| Some((p.clone(), single(row.get(p)?).to_vec()))).collect();
                }
            }
        }
        wd.name_things(matches.iter_mut().flat_map(|m| m.options.iter_mut()).flat_map(|c| c.facts.values_mut().flatten()).collect()).await?;
        let mut facts = useful(matches, &|p| wd.label(p));
        let notes = wanted_too(&mut facts, matches, &plan.mapped, &|p| wd.label(p));
        let keep: HashSet<&str> = facts.iter().map(|f| f.id.as_str()).collect();
        for c in matches.iter_mut().flat_map(|m| m.options.iter_mut()) {
            c.facts.retain(|p, v| keep.contains(p.as_str()) && !v.is_empty());
        }
        Ok((facts, notes))
    }

    /// For each entry, the items its neighbours in the tables are linked to, with the column
    /// that says so. Read from the source and compared here; none of it is sent.
    pub(super) async fn expected(&self, plan: &Plan) -> HashMap<String, HashMap<String, String>> {
        let mut out: HashMap<String, HashMap<String, String>> = HashMap::new();
        let named = |list: &str| -> HashMap<String, (String, Option<String>)> {
            self.entity_set(list)
                .into_iter()
                .flat_map(|e| {
                    let item = e.links.iter().find_map(|(t, _)| wikidata_id(t));
                    let keys: HashSet<String> = e.codes.iter().chain(e.labels.iter().map(|l| &l.0)).map(|n| normalize(n)).collect();
                    keys.into_iter().map(move |k| (k, (e.iri.clone(), item.clone())))
                })
                .collect()
        };
        let own = named(&plan.list);
        for b in &plan.beside {
            let Some(src) = self.engine.source(&b.refs.0.table.source) else { continue };
            // Helpful, not needed: a source that cannot be asked now only means less to compare.
            if let Ok(Some(pairs)) = src.pairs(&b.refs.0, &b.refs.1, 5_000).await {
                let other = named(&b.list);
                for (value, beside, _) in pairs.values {
                    let item = beside.and_then(|v| other.get(&normalize(&v)).and_then(|e| e.1.clone()));
                    if let (Some((entry, _)), Some(item)) = (own.get(&normalize(&value)), item) {
                        out.entry(entry.clone()).or_default().entry(item).or_insert_with(|| format!("{}.{}", b.refs.1.table.table, b.beside));
                    }
                }
            }
            self.links.update(&plan.list, |j| j.done += 1);
        }
        out
    }
}
