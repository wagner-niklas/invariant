//! Finding the columns that may hold a property, and the properties a type may have.

use super::*;

impl App {
    /// What the tables already say, as properties somebody can confirm: the number and the name.
    pub(super) fn found_properties(&self, t: &EntityType) -> Vec<Defined> {
        let documentation = self.documentation();
        let titled = |c: &str| documentation.rows.iter().find(|r| r.iri == c).map(|r| r.title.as_str()).filter(|t| !t.trim().is_empty());
        let on: Vec<(ColumnRef, String, Option<String>, bool)> = t
            .on()
            .filter_map(|l| {
                let table = table_ref_from_iri(&self.ks.iris, &l.table)?;
                let (key, name) = self.key_and_name(l)?;
                Some((ColumnRef::new(table, &l.roles.key), key, (l.roles.names_in.is_none() && !l.roles.name.is_empty()).then_some(name), l.roles.identifies))
            })
            .collect();
        if on.is_empty() {
            return vec![];
        }
        let one = one_of(&t.title);
        let string = Some(format!("{XSD}string"));
        // Each system has numbers of its own, unless its key points at that of another one.
        let mut shared = self.shared_keys(&on.iter().map(|k| k.0.clone()).collect::<Vec<_>>());
        // Those that somebody named come first.
        shared.iter_mut().zip(&on).filter(|(_, k)| k.3).for_each(|(g, _)| *g = usize::MAX);
        let mut groups: BTreeMap<usize, usize> = BTreeMap::new();
        shared.iter().filter(|g| **g > 0).for_each(|g| *groups.entry(*g).or_default() += 1);
        let group = groups.into_iter().max_by_key(|g| (g.0 == usize::MAX, g.1, std::cmp::Reverse(g.0))).map(|g| g.0);
        let keys: Vec<String> = match group {
            Some(g) => on.iter().zip(&shared).filter(|(_, s)| **s == g).map(|(k, _)| k.1.clone()).collect(),
            None => on.iter().take(1).map(|k| k.1.clone()).collect(),
        };
        let title = match keys.iter().map(|k| titled(k)).collect::<Vec<_>>()[..] {
            [Some(title)] => capital(title),
            _ => format!("{} key", capital(&one)),
        };
        let make = |title: String, role, mut columns: Vec<String>| {
            columns.sort();
            Defined {
                iri: self.property_iri(t, &title),
                title,
                description: String::new(),
                role,
                datatype: string.clone(),
                range: None,
                external: None,
                columns,
                ignore: vec![],
                preferred: None,
                about: BTreeSet::new(),
            }
        };
        let mut out = vec![make(title, PropertyRole::Identifier, keys)];
        let names: Vec<String> = on.into_iter().filter_map(|k| k.2).collect();
        if !names.is_empty() {
            out.push(make("Name".into(), PropertyRole::Label, names));
        }
        out
    }

    /// What the other columns of the tables that list the things say about each: suggestions with
    /// the reason. Left out are columns in `taken`, those that name other things, those about
    /// people, and those that say something about the row and not about the thing.
    pub(crate) fn found_attributes(&self, ground: &Ground, t: &EntityType, taken: &HashSet<String>) -> Vec<(Defined, String)> {
        if t.off || t.refused.is_some() {
            return vec![];
        }
        const RECORD: [&str; 14] = ["created", "updated", "modified", "changed", "loaded", "inserted", "deleted", "imported", "synced", "extracted", "etl", "row", "hash", "version"];
        let facts = self.facts();
        let (one, defined) = (inside(&one_of(&t.title)), self.defined_for(t));
        let own = plainly(&one);
        let had: HashSet<String> = defined.iter().map(|p| normalize(&p.title)).collect();
        let mut out: Vec<(Defined, String)> = vec![];
        for l in t.on() {
            let Some(meta) = ground.tables.get(&l.table) else { continue };
            if l.roles.identifies && !self.one_each(meta, &l.roles.key) {
                continue;
            }
            let points: HashSet<String> = self.pointing_among(&ground.pointing, meta, &l.roles.key).into_iter().collect();
            let known = facts.get(&meta.table.source);
            for c in meta.columns.iter().filter(|c| !c.is_measure() && c.name != l.roles.key && (l.roles.names_in.is_some() || c.name != l.roles.name) && !points.contains(&c.name)) {
                let iri = self.ks.iris.column(&meta.column_ref(&c.name)).into_string();
                let Some(row) = ground.rows.get(&iri).map(|i| &ground.documentation.rows[*i]).filter(|r| !r.sensitivity.protected()) else { continue };
                let fact = known.and_then(|k| k.get(&iri));
                // The same in every row says nothing, and what is in a dictionary of things is a thing itself.
                if taken.contains(&iri) || defined.iter().any(|p| p.columns.contains(&iri)) || fact.is_some_and(|f| f.values == 1 || f.list.as_ref().is_some_and(|l| self.one_in(&l.0).is_some())) {
                    continue;
                }
                let mut said = words(&c.name);
                if said.iter().any(|w| RECORD.contains(&w.as_str())) || !row.decided && invariant_semantic::glossary::names_somebody(&c.name) {
                    continue;
                }
                let title = match (row.title.trim(), row.suggestion.as_ref().map(|m| m.name.trim()).filter(|n| !n.is_empty())) {
                    ("", Some(name)) => name.to_string(),
                    ("", None) => {
                        // `volume_m3` says enough, `KTOKD` does not.
                        if said.first().is_none_or(|w| invariant_semantic::glossary::cryptic(w)) {
                            continue;
                        }
                        // `equipment_status` of equipment is its status.
                        if said.len() > own.len() && plainly(&said[..own.len()].join(" ")) == own && !general(&said[own.len()..]) {
                            said.drain(..own.len());
                        }
                        capital(&said.join(" "))
                    }
                    (title, _) => title.to_string(),
                };
                let property = self.property_iri(t, &title);
                if title.chars().count() > 80 || had.contains(&normalize(&title)) || ground.declined.contains(&decline_key(&property, &iri)) {
                    continue;
                }
                match out.iter_mut().find(|p| p.0.iri == property) {
                    Some((p, why)) => {
                        *why = format!("{} tables that list {} have it", p.columns.len() + 1, inside(&t.title));
                        p.columns.push(iri);
                    }
                    None => out.push((
                        Defined {
                            iri: property,
                            title,
                            description: String::new(),
                            role: PropertyRole::Attribute,
                            datatype: Some(format!("{XSD}{}", datatype_for(c))),
                            range: None,
                            external: None,
                            columns: vec![iri],
                            ignore: vec![],
                            preferred: None,
                            about: BTreeSet::new(),
                        },
                        format!("Each row of {} is {}, and this column says something about it", meta.table.table, an(&one)),
                    )),
                }
            }
        }
        out.iter_mut().for_each(|p| p.0.columns.sort());
        out
    }

    /// What is the same for every type, gathered once however many types are looked at.
    pub(crate) fn ground(&self) -> Ground {
        let mut g = Ground { documentation: self.documentation(), declined: self.choices().declined, ..Default::default() };
        g.paid = self.source_configs().into_iter().filter(|c| invariant_query::meter::paid(&c.kind)).map(|c| c.id).collect();
        // Both ways, live and waiting: also between two columns that are connected by a third one.
        let mut same_but_zeros = |a: String, b: String| {
            g.zeros.insert((b.clone(), a.clone()));
            g.zeros.insert((a, b));
        };
        let waiting = self.waiting_relations(None);
        g.pointing = self.may_point(&waiting);
        for p in waiting {
            let (Some(from), Some(to)) = (p.payload["from"].as_str(), p.payload["to"].as_str()) else { continue };
            if p.payload["zeros"] == true {
                same_but_zeros(from.into(), to.into());
            }
            if p.payload["with"].as_array().is_some_and(|w| !w.is_empty()) {
                continue;
            }
            for c in [from, to] {
                g.touching.entry(c.into()).or_default().push(g.waiting.len());
            }
            let why = p.evidence.first().map(|e| e.detail.clone()).unwrap_or_else(|| p.title.clone());
            g.waiting.push(Points { from: from.into(), to: to.into(), score: p.confidence, why });
        }
        for e in mapping::edges(self.ks.read().store).into_iter().filter(|e| e.padded) {
            same_but_zeros(e.from, e.to);
        }
        let facts = self.facts();
        let bare =
            |c: &str| column_ref_from_iri(&self.ks.iris, c).is_some_and(|c| words(&c.column).iter().all(|w| ["id", "key", "code", "no", "nr", "number", "num", "sk", "pk"].contains(&w.as_str())));
        // The number of another list, such as `employee_id` beside `customer_id`: each table counts its
        // own rows. Only a name in common says more.
        let words_of = |c: &str| column_ref_from_iri(&self.ks.iris, c).map(|c| words(&c.column)).unwrap_or_default();
        let counts = |c: &str| column_ref_from_iri(&self.ks.iris, c).and_then(|c| self.table_of(&c)?.column(&c.column).map(datatype_for)).is_some_and(|t| t == "integer");
        let strangers = |a: &str, b: &str| {
            counts(a) && counts(b) && {
                let there = words_of(b);
                !words_of(a).iter().any(|w| !general(std::slice::from_ref(w)) && there.contains(w))
            }
        };
        for known in facts.values() {
            for (c, f) in known.iter().filter(|(_, f)| f.values > 0) {
                g.read.insert(c.clone());
                if f.key {
                    g.keys.insert(c.clone());
                }
            }
        }
        // What somebody saw when they agreed that one column points at another.
        for p in self.review.list().into_iter().filter(|p| p.kind == ProposalKind::Relationship && p.status == Status::Published) {
            if let (Some(from), Some(to), Some(e)) = (p.payload["from"].as_str(), p.payload["to"].as_str(), p.evidence.first()) {
                g.agreed.insert((from.into(), to.into()), e.detail.clone());
            }
        }
        // In a fixed order, so that the same data always gives the same reasons.
        for known in facts.iter().collect::<BTreeMap<_, _>>().into_values() {
            for (c, f) in known.iter().collect::<BTreeMap<_, _>>() {
                for (twin, share) in f.twins.iter().chain(&f.shared).filter(|x| x.1 >= 0.9) {
                    // Two lists that count from one have the same numbers and nothing in common.
                    if strangers(twin, c) {
                        continue;
                    }
                    for (a, other) in [(twin, c), (c, twin)] {
                        if !bare(other) {
                            g.same.entry(a.clone()).or_default().push((other.clone(), *share));
                        }
                    }
                }
            }
        }
        g.rows = g.documentation.rows.iter().enumerate().filter(|(_, r)| r.column.is_some()).map(|(i, r)| (r.iri.clone(), i)).collect();
        for t in self.metas().into_iter().flat_map(|m| m.tables).filter(|t| !t.is_metric_view()) {
            let table = self.ks.iris.table(&t.table).into_string();
            for c in t.columns.iter().filter(|c| !c.is_measure()) {
                let iri = self.ks.iris.column(&t.column_ref(&c.name)).into_string();
                let Some(r) = g.rows.get(&iri).map(|i| &g.documentation.rows[*i]).filter(|r| !r.sensitivity.protected()) else { continue };
                let said = if r.title.trim().is_empty() { r.suggestion.as_ref().map(|m| m.name.clone()).unwrap_or_default() } else { r.title.clone() };
                let (i, seen) = (g.columns.len(), Seen { iri: iri.clone(), column: t.column_ref(&c.name), words: plainly(&c.name), said: plainly(&said), datatype: datatype_for(c) });
                if code_type(c) {
                    g.called.entry(seen.words.join(" ")).or_default().push(i);
                    if seen.said != seen.words {
                        g.called.entry(seen.said.join(" ")).or_default().push(i);
                    }
                }
                g.in_table.entry(table.clone()).or_default().push(i);
                g.at.insert(iri, i);
                g.columns.push(seen);
            }
            g.tables.insert(table, t);
        }
        g
    }

    /// What is needed to find columns for the properties of a type, worked out once.
    pub(super) fn look<'g>(&self, ground: &'g Ground, t: &EntityType, all: &[Defined]) -> Look<'g> {
        let mut near: BTreeMap<String, Vec<(String, f64, String)>> = BTreeMap::new();
        let anchors: BTreeSet<&str> = all.iter().filter(|p| p.role == PropertyRole::Identifier).flat_map(|p| p.columns.iter().map(String::as_str)).collect();
        let mut add = |anchor: &str, other: &str, score: f64, why: String| near.entry(anchor.to_string()).or_default().push((other.to_string(), score, why));
        // Two columns with the same numbers may both point at a third one, and not at each other.
        let mut between: BTreeMap<String, Vec<(&str, f64)>> = BTreeMap::new();
        let mut live: Vec<(&str, String)> = vec![];
        for a in &anchors {
            let v = self.ks.read();
            // A column can also belong to a whole table, such as a customer to the sales. That says
            // nothing about its values: the others in that table are the numbers of something else.
            // And next to the number of a thing, the number of another one is its parent.
            let other = |c: &String| column_ref_from_iri(&self.ks.iris, c).is_some() && c.rsplit_once('/').map(|x| x.0) != a.rsplit_once('/').map(|x| x.0);
            let agreed = |from: &str, to: &str| ground.agreed.get(&(from.to_string(), to.to_string())).cloned();
            for c in mapping::referrers(v.store, a).into_iter().filter(other) {
                add(a, &c, 1.0, agreed(&c, a).unwrap_or_else(|| format!("It points at {}", self.named_column(a))));
                live.push((a, c));
            }
            for c in mapping::targets(v.store, a).into_iter().filter(other) {
                add(a, &c, 1.0, agreed(a, &c).unwrap_or_else(|| format!("{} points at it", self.named_column(a))));
                live.push((a, c));
            }
        }
        // Those that wait and concern one of these columns, the surest first.
        let touching = |columns: &mut dyn Iterator<Item = &str>| -> Vec<&'g Points> {
            columns.flat_map(|c| ground.touching.get(c).into_iter().flatten().copied()).collect::<BTreeSet<usize>>().into_iter().map(|i| &ground.waiting[i]).collect()
        };
        for p in touching(&mut anchors.iter().copied()) {
            for (a, c) in [(&p.to, &p.from), (&p.from, &p.to)] {
                if let Some(a) = anchors.get(a.as_str()).filter(|a| a.rsplit_once('/').map(|x| x.0) != c.rsplit_once('/').map(|x| x.0)) {
                    add(a, c, p.score, p.why.clone());
                    between.entry(c.clone()).or_default().push((a, p.score));
                }
            }
        }
        for (a, c) in live {
            between.entry(c).or_default().push((a, 1.0));
        }
        let mut chained: HashSet<(String, String)> = HashSet::new();
        let mut through = |from: &str, to: &str, score: f64| {
            for (a, first) in between.get(to).into_iter().flatten().filter(|_| !anchors.contains(from)) {
                if [from, a].iter().any(|x| ground.zeros.contains(&(x.to_string(), to.to_string()))) {
                    chained.insert((a.to_string(), from.to_string()));
                }
                add(a, from, score * first, format!("It points at {}, which has the numbers of {}", self.named_column(to), self.named_column(a)));
            }
        };
        for hub in between.keys() {
            let mut from: Vec<String> = mapping::referrers(self.ks.read().store, hub);
            from.sort();
            from.iter().for_each(|c| through(c, hub, 1.0));
        }
        for p in touching(&mut between.keys().map(String::as_str)) {
            through(&p.from, &p.to, p.score);
        }
        for a in &anchors {
            for (other, share) in ground.same.get(*a).into_iter().flatten() {
                add(a, other, 0.75, format!("{:.0} % of the values are the same as in {}", share * 100.0, self.named_column(a)));
            }
        }
        let taken: HashSet<String> = all.iter().flat_map(|p| p.columns.iter().cloned()).collect();
        // Tables that name the things, or seem to.
        let mut about: HashMap<String, (String, String)> =
            t.on().map(|l| l.table.clone()).chain(anchors.iter().filter_map(|c| c.rsplit_once('/').map(|x| x.0.to_string()))).map(|t| (t, Default::default())).collect();
        for (c, _, _) in near.values().flatten().filter(|x| x.1 >= MAYBE) {
            if let Some((table, _)) = c.rsplit_once('/') {
                about.entry(table.into()).or_insert_with(|| (self.named_column(c), c.clone()));
            }
        }
        Look { ground, near, chained, taken, about, one: plainly(&one_of(&t.title)) }
    }

    pub(super) fn fits(&self, t: &EntityType, all: &[Defined], look: &Look, p: &Defined, sources: &HashMap<String, String>) -> Vec<Fit> {
        let mut best: BTreeMap<&str, (f64, String)> = BTreeMap::new();
        let known = |c: &str| look.ground.at.get(c).map(|i| &look.ground.columns[*i]);
        let mut add = |c: &str, score: f64, why: String| {
            if let Some(c) = known(c)
                && best.get(c.iri.as_str()).is_none_or(|b| b.0 < score)
            {
                best.insert(&c.iri, (score, why));
            }
        };
        // What the property and its columns are called, without the word for the thing itself.
        let own = |w: Vec<String>| -> Vec<String> {
            let short: Vec<String> = w.iter().filter(|x| !look.one.contains(x)).cloned().collect();
            if short.is_empty() { w } else { short }
        };
        let titled = plainly(&p.title);
        let like: Vec<(Vec<String>, String)> = p
            .columns
            .iter()
            .filter_map(|c| known(c))
            .map(|c| (c.words.clone(), format!("It is called like {}", self.named_column(&c.iri))))
            .chain([(titled.clone(), format!("It is called \"{}\"", p.title))])
            .filter(|l| !l.0.is_empty())
            .collect();
        match p.role {
            PropertyRole::Identifier => {
                for a in &p.columns {
                    for (c, score, why) in look.near.get(a).into_iter().flatten() {
                        // The same values under the same name are no coincidence.
                        let same = known(c).and_then(|c| like.iter().find(|(w, _)| c.words == *w || c.said == *w));
                        match same {
                            Some((_, called)) => add(c, (score + 0.15).min(0.99).max(*score), format!("{why}. {called}")),
                            None => add(c, *score, why.clone()),
                        }
                    }
                }
                for (w, why) in like.iter().filter(|(w, _)| w.len() + w.concat().len() > 4 && !general(w)) {
                    for c in look.ground.called.get(&w.join(" ")).into_iter().flatten().map(|i| &look.ground.columns[*i].iri) {
                        // Where both were read and have little in common, the name is all they share.
                        let compared = |a: &String| look.ground.read.contains(a) && look.ground.read.contains(c);
                        if !p.columns.iter().any(compared) {
                            add(c, 0.7, format!("{why}. Its values were not compared yet"));
                        }
                    }
                }
            }
            PropertyRole::Attribute | PropertyRole::Label => {
                let wants = p.datatype.as_deref().and_then(|d| d.strip_prefix(XSD)).unwrap_or("string");
                let number = |t: &str| ["integer", "decimal", "double", "float"].contains(&t);
                for (c, through) in look.about.iter().flat_map(|(table, through)| look.ground.in_table.get(table).into_iter().flatten().map(move |i| (&look.ground.columns[*i], through))) {
                    // Text can hold anything, but a number is no name.
                    if number(wants) && !(number(c.datatype) || c.datatype == "string")
                        || p.role == PropertyRole::Label && c.datatype != "string"
                        || ["date", "dateTime"].contains(&wants) && number(c.datatype)
                    {
                        continue;
                    }
                    let same = like.iter().find(|(w, _)| c.words == *w || c.said == *w || own(c.words.clone()) == own(w.clone()));
                    let part = || {
                        let w = own(titled.clone());
                        !w.is_empty() && !general(&w) && [&c.words, &c.said].iter().any(|x| !x.is_empty() && w.iter().all(|y| x.contains(y)))
                    };
                    let (score, why) = match same {
                        Some((_, why)) => (0.9, why.clone()),
                        None if part() => (0.7, format!("Its name contains \"{}\"", p.title)),
                        None => continue,
                    };
                    let (which, by) = through;
                    if by.is_empty() {
                        add(&c.iri, score, why);
                        continue;
                    }
                    // Many rows about one thing say what was so each time, such as the price in a sale.
                    let many = look.ground.read.contains(by) && !look.ground.keys.contains(by);
                    add(&c.iri, if many { score.min(0.7) } else { score }, format!("{why}, and {which} says which one it is about{}", if many { ". There can be several rows about one" } else { "" }));
                }
            }
            PropertyRole::Relationship => {}
        }
        let mut out: Vec<Fit> = best
            .into_iter()
            .filter(|(c, (score, _))| *score >= MAYBE && !look.taken.contains(*c) && !look.ground.declined.contains(&decline_key(&p.iri, c)))
            .filter_map(|(c, (score, because))| {
                let s = known(c)?;
                Some(Fit {
                    column: c.into(),
                    name: format!("{}.{}", s.column.table.table, s.column.column),
                    source_title: sources.get(&s.column.table.source).cloned().unwrap_or_else(|| s.column.table.source.clone()),
                    because,
                    score,
                    likely: score >= LIKELY,
                    paid: look.ground.paid.contains(&s.column.table.source),
                    zeros: !p.ignore.contains(&Ignore::LeadingZeros)
                        && p.columns.iter().any(|a| {
                            let k = (a.clone(), c.to_string());
                            look.ground.zeros.contains(&k) || look.chained.contains(&k)
                        }),
                    ways: vec![],
                })
            })
            .collect();
        out.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
        for f in out.iter_mut().filter(|_| p.role != PropertyRole::Identifier) {
            f.ways = self.ways(t, all, &f.column, None);
        }
        out
    }

    /// Somebody said that a column does not say this, or that it is something else elsewhere. It
    /// is not suggested again.
    pub fn decline_property(&self, property: &str, column: &str) -> Result<()> {
        let meaning = column.starts_with("http") && !self.ks.iris.is_local(column) && NamedNode::new(column).is_ok();
        if !meaning && column_ref_from_iri(&self.ks.iris, column).is_none() || !self.ks.iris.is_local(property) {
            bail!("name a property and a column");
        }
        self.choose(|c| {
            c.declined.insert(decline_key(property, column));
        })
    }

    pub(in super::super) fn was_declined(&self, property: &str, other: &str) -> bool {
        self.choices().declined.contains(&decline_key(property, other))
    }

    /// Every property that a column could be assigned to, and for each of these columns those that
    /// it says or seems to say.
    pub fn column_properties(&self, columns: &[String]) -> (Vec<Choice>, BTreeMap<String, Vec<Choice>>) {
        let (mut all, mut of): (Vec<Choice>, BTreeMap<String, Vec<Choice>>) = Default::default();
        let ground = self.ground();
        for t in self.all_types().into_iter().filter(|t| !t.off && (t.on().next().is_some() || t.only_named())) {
            let waiting = self.waiting_properties(&t.slug);
            let live = self.defined_for(&t);
            let mut defined: Vec<Defined> = live.iter().filter(|p| !waiting.contains_key(&p.iri)).cloned().collect();
            defined.extend(waiting.values().filter(|w| w.payload["leaves"] != true).filter_map(as_wanted));
            // What the tables say by themselves is offered too, and is no news on their own page.
            let found = self.found_properties(&t).into_iter().filter(|p| !defined.iter().any(|x| x.role == p.role || x.iri == p.iri)).collect::<Vec<_>>();
            let both = [&defined[..], &found[..]].concat();
            let look = self.look(&ground, &t, &both);
            for (p, known) in defined.iter().map(|p| (p, true)).chain(found.iter().map(|p| (p, false))) {
                let choice = Choice {
                    slug: t.slug.clone(),
                    type_title: t.title.clone(),
                    iri: p.iri.clone(),
                    title: p.title.clone(),
                    role: p.role,
                    assigned: false,
                    waiting: false,
                    because: None,
                    likely: false,
                    ways: vec![],
                    paid: t.paid || !self.costly_columns(&p.columns).is_empty(),
                };
                let fits = self.fits(&t, &both, &look, p, &HashMap::new());
                for c in columns {
                    let assigned = p.columns.contains(c);
                    let fit = fits.iter().find(|f| f.column == *c);
                    if assigned && !known || !assigned && fit.is_none() {
                        continue;
                    }
                    of.entry(c.clone()).or_default().push(Choice {
                        assigned,
                        waiting: assigned && waiting.contains_key(&p.iri),
                        because: fit.map(|f| f.because.clone()),
                        ways: fit.map(|f| f.ways.clone()).unwrap_or_default(),
                        likely: fit.is_some_and(|f| f.likely),
                        ..choice.clone()
                    });
                }
                all.push(choice);
            }
        }
        (all, of)
    }

    /// The kinds of things that these columns say nothing about, because they are
    /// secret. Such a column is refused, so nobody is asked to choose it.
    pub fn closed_columns(&self, columns: &[String]) -> BTreeMap<String, Vec<String>> {
        let all: HashSet<String> = columns.iter().cloned().collect();
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for t in self.all_types() {
            for c in self.protected(&all) {
                out.entry(c).or_default().push(t.slug.clone());
            }
        }
        out
    }

    /// The columns that very likely say a property somebody defined, or the number of the things,
    /// for each type. Those whose values lead to the things already are left out.
    pub(crate) fn open_fits(&self, ground: &Ground, types: &[EntityType]) -> Vec<(String, String, Vec<(String, Fit)>)> {
        types
            .iter()
            .filter(|t| !t.off)
            .filter_map(|t| {
                let defined: HashSet<String> = self.defined_for(t).into_iter().map(|p| p.iri).collect();
                let all = if t.entries > 0 && t.refused.is_none() { self.with_key(t) } else { self.defined_for(t) };
                if all.is_empty() {
                    return None;
                }
                let look = self.look(ground, t, &all);
                let fits: Vec<(String, Fit)> = all
                    .iter()
                    .flat_map(|p| {
                        self.fits(t, &all, &look, p, &HashMap::new())
                            .into_iter()
                            .filter(|f| f.likely && (defined.contains(&p.iri) || !self.says(t, &f.column)))
                            .map(|f| (p.title.clone(), f))
                            .collect::<Vec<_>>()
                    })
                    .collect();
                (!fits.is_empty()).then(|| (t.slug.clone(), t.title.clone(), fits))
            })
            .collect()
    }
}

pub(super) fn decline_key(property: &str, column: &str) -> String {
    format!("{property}\n{column}")
}

/// A name in small words, each in the singular.
pub(super) fn plainly(name: &str) -> Vec<String> {
    words(name).iter().map(|w| singular(w)).collect()
}

/// `id` or `code number` says nothing about what it is the number of.
pub(super) fn general(w: &[String]) -> bool {
    w.iter().all(|w| ["id", "key", "code", "no", "nr", "number", "num", "name", "value", "type", "text", "description"].contains(&w.as_str()))
}

/// Two numbers that differ by less than one in a hundred, or the same text.
pub(super) fn alike(a: &str, b: &str) -> bool {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => (x - y).abs() <= 0.01 * x.abs().max(y.abs()),
        _ => normalize(a) == normalize(b),
    }
}
