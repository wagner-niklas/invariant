//! Reading the values of properties from the sources.

use super::*;

impl App {
    /// The different rows of some columns, as text.
    pub(super) async fn different_rows(&self, t: &TableRef, columns: &[&str]) -> Result<(Vec<Vec<String>>, bool)> {
        self.ready(&t.source).await?;
        let list = columns.iter().enumerate().map(|(i, c)| format!("CAST(\"{}\" AS VARCHAR) AS c{i}", c.replace('"', "\"\""))).collect::<Vec<_>>().join(", ");
        // The inner query is one that a warehouse can answer itself.
        let names = columns.iter().map(|c| format!("\"{}\"", c.replace('"', "\"\""))).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", ");
        self.engine.text_rows(&format!("SELECT DISTINCT {list} FROM (SELECT DISTINCT {names} FROM {}) AS x", table_sql(t))).await.with_context(|| format!("reading {}", t.sql_name()))
    }

    /// The identifiers of the published things of a type, from the tables that list them.
    pub(super) async fn ids(&self, t: &EntityType, all: &[Defined]) -> Result<Ids> {
        let mut ids = Ids::default();
        let numbers: Vec<&Defined> = all.iter().filter(|p| p.role == PropertyRole::Identifier).collect();
        numbers.iter().for_each(|p| {
            ids.of.insert(p.iri.clone(), Numbers { ignore: p.ignore.clone(), ..Default::default() });
        });
        let mapped: Vec<(&Defined, ColumnRef)> = numbers.iter().flat_map(|p| p.columns.iter().filter_map(|c| Some((*p, column_ref_from_iri(&self.ks.iris, c)?)))).collect();
        let keys: HashSet<(String, &str)> = t.on().map(|l| (l.table.clone(), l.roles.key.as_str())).collect();
        for l in t.on() {
            let Some(table) = table_ref_from_iri(&self.ks.iris, &l.table) else { continue };
            let key = ColumnRef::new(table.clone(), &l.roles.key);
            let means: HashMap<String, String> = {
                let v = self.ks.read();
                dictionary(v.store, self.ks.iris.column(&key).as_str()).into_iter().filter(|(_, e)| v.store.iris(e, skos::IN_SCHEME).contains(&t.list)).collect()
            };
            let mut each = !l.roles.identifies || self.table_of(&key).is_some_and(|m| self.one_each(&m, &key.column));
            // A table with a row for each thing has the numbers of that thing, also where nobody
            // declared a key. Other rows can name two things: from here to there.
            if !each && t.on().filter(|x| x.table == l.table).count() == 1 && mapped.iter().any(|(_, c)| c.table == table && c.column != key.column) {
                each = self.once_each(&key).await?;
            }
            for (p, c) in mapped.iter().filter(|(_, c)| c.table == table) {
                if c.column == key.column {
                    means.iter().for_each(|(v, e)| ids.add(&p.iri, v, e));
                    ids.columns.push(Listing { property: p.iri.clone(), column: c.clone(), key: true, means: means.clone() });
                } else if (each || p.about.iter().any(|(x, to)| *x == self.ks.iris.column(c).as_str() && *to == self.ks.iris.column(&key).as_str()))
                    && !keys.contains(&(l.table.clone(), c.column.as_str()))
                {
                    self.numbered(&mut ids, p, c, &key.column, &means).await?;
                }
            }
        }
        // No table lists them, and they are known by their names: a number next to a name is the
        // number of what has the name.
        if keys.is_empty() {
            for (p, c) in &mapped {
                let Some(meta) = self.table_of(c) else { continue };
                let iri = self.ks.iris.column(c).into_string();
                // Where its values are the things themselves, each says its own number.
                if self.ks.read().store.iri(&iri, inv::USES_CODE_LIST).as_deref() == Some(t.list.as_str()) {
                    let means = self.meanings(t, &iri);
                    means.iter().for_each(|(v, e)| ids.add(&p.iri, v, e));
                    ids.columns.push(Listing { property: p.iri.clone(), column: c.clone(), key: true, means });
                    continue;
                }
                let About::Named(names) = self.about(t, all, &meta, &c.column, false) else { continue };
                let said = p.about.iter().find(|(x, _)| *x == iri).and_then(|(_, to)| column_ref_from_iri(&self.ks.iris, to)).map(|c| c.column);
                let Some(name) = said.or_else(|| match &names[..] {
                    [one] => Some(one.clone()),
                    all => belongs_to(&c.column, all),
                }) else {
                    continue;
                };
                let means = self.meanings(t, &self.ks.iris.column(&meta.column_ref(&name)).into_string());
                if !means.is_empty() {
                    self.numbered(&mut ids, p, c, &name, &means).await?;
                }
            }
        }
        // A number that is one thing here and another there names neither.
        let mut columns = std::mem::take(&mut ids.columns);
        for l in columns.iter_mut().filter(|l| !l.key) {
            l.means.retain(|v, _| ids.get(Some(&l.property), v).is_some());
        }
        ids.columns = columns;
        Ok(ids)
    }

    /// Whether no value of a column is there twice, counted in the rows.
    pub(super) async fn once_each(&self, c: &ColumnRef) -> Result<bool> {
        let col = format!("\"{}\"", c.column.replace('"', "\"\""));
        let r = self
            .engine
            .sql(&format!("SELECT COUNT({col}) = COUNT(DISTINCT {col}) FROM {}", table_sql(&c.table)), &Default::default(), 1, false)
            .await
            .with_context(|| format!("reading {}", c.table.sql_name()))?;
        Ok(r.rows.first().is_some_and(|r| r[0] == serde_json::json!(true)))
    }

    /// Reads the identifiers that are next to a key or a name whose values are known.
    pub(super) async fn numbered(&self, ids: &mut Ids, p: &Defined, c: &ColumnRef, by: &str, means: &HashMap<String, String>) -> Result<()> {
        let (rows, cut) = self.different_rows(&c.table, &[by, &c.column]).await?;
        ids.part |= cut;
        let mut own: HashMap<String, Option<String>> = HashMap::new();
        for r in rows.iter().filter(|r| !r[1].is_empty()) {
            if let Some(e) = means.get(&r[0]) {
                ids.add(&p.iri, &r[1], e);
                own.entry(r[1].clone())
                    .and_modify(|o| {
                        if o.as_ref() != Some(e) {
                            *o = None
                        }
                    })
                    .or_insert_with(|| Some(e.clone()));
            }
        }
        ids.columns.push(Listing { property: p.iri.clone(), column: c.clone(), key: false, means: own.into_iter().filter_map(|(v, e)| Some((v, e?))).collect() });
        Ok(())
    }

    /// What the values of a column mean, as far as they are things of this type.
    pub(super) fn meanings(&self, t: &EntityType, column: &str) -> HashMap<String, String> {
        let v = self.ks.read();
        read_as(v.store, column).into_iter().filter(|(_, e)| v.store.iris(e, skos::IN_SCHEME).contains(&t.list)).collect()
    }

    /// The columns of a table that say which things of a type its rows are about. Identifiers
    /// come before names; `numbers` leaves the names out.
    pub(super) fn about(&self, t: &EntityType, all: &[Defined], meta: &TableMeta, not: &str, numbers: bool) -> About {
        let iri = |c: &str| self.ks.iris.column(&meta.column_ref(c)).into_string();
        let table = self.ks.iris.table(&meta.table).into_string();
        if let Some(l) = t.on().find(|l| l.table == table && (!l.roles.identifies || self.one_each(meta, &l.roles.key))) {
            return About::Each(l.roles.key.clone());
        }
        let keys: HashSet<&str> = t.on().filter(|l| l.table == table).map(|l| l.roles.key.as_str()).collect();
        let mapped: HashSet<&String> = all.iter().filter(|p| p.role == PropertyRole::Identifier).flat_map(|p| &p.columns).collect();
        let (mut said, mut named) = (vec![], vec![]);
        for c in meta.columns.iter().filter(|c| c.name != not && !c.is_measure()) {
            let i = iri(&c.name);
            if keys.contains(c.name.as_str()) || mapped.contains(&i) {
                said.push(c.name.clone());
            } else if self.says(t, &i) {
                if self.ks.read().store.iri(&i, inv::USES_CODE_LIST).is_none() { said.push(c.name.clone()) } else { named.push(c.name.clone()) }
            }
        }
        let mut named = if said.is_empty() && !numbers { named } else { said };
        // `city_code` and `city` of a row are one city, said twice.
        if named.len() > 1 {
            for x in things::things(meta, &self.policy) {
                if named.contains(&x.key) && named.contains(&x.name) {
                    named.retain(|c| *c != x.key);
                }
            }
        }
        About::Named(named)
    }

    /// The identifiers of its table that a column can belong to, if somebody has to say which.
    pub(super) fn ways(&self, t: &EntityType, all: &[Defined], column: &str, chosen: Option<&String>) -> Vec<Way> {
        let Some((c, meta)) = column_ref_from_iri(&self.ks.iris, column).and_then(|c| {
            let m = self.table_of(&c)?;
            Some((c, m))
        }) else {
            return vec![];
        };
        let About::Named(names) = self.about(t, all, &meta, &c.column, false) else { return vec![] };
        if names.len() < 2 {
            return vec![];
        }
        let like = belongs_to(&c.column, &names);
        names
            .into_iter()
            .map(|n| {
                let column = self.ks.iris.column(&meta.column_ref(&n)).into_string();
                Way { on: chosen.map_or_else(|| like.as_ref() == Some(&n), |c| *c == column), name: n, column }
            })
            .collect()
    }

    /// The same for the columns that somebody is about to assign.
    pub fn column_ways(&self, slug: &str, columns: &[String]) -> Result<BTreeMap<String, Vec<Way>>> {
        let t = self.entity_type(slug)?;
        let all = self.with_key(&t);
        Ok(columns.iter().map(|c| (c.clone(), self.ways(&t, &all, c, None))).filter(|w| !w.1.is_empty()).collect())
    }

    /// Whether the values of a column mean things of this type. A few of them tell.
    pub(super) fn says(&self, t: &EntityType, column: &str) -> bool {
        let v = self.ks.read();
        if v.store.iri(column, inv::USES_CODE_LIST).is_some_and(|l| l == t.list) {
            return true;
        }
        let some = |c: &str| v.store.subjects(inv::FIELD, c).into_iter().take(200).any(|f| v.store.iris(&f, inv::DENOTES).iter().any(|e| v.store.iris(e, skos::IN_SCHEME).contains(&t.list)));
        some(column) || mapping::targets(v.store, column).iter().any(|to| some(to))
    }

    /// The column that says which thing a row of a table is about, for what `of` says. Where
    /// there are several, nobody but a person knows.
    pub(super) fn rows_about(&self, t: &EntityType, all: &[Defined], ids: &Ids, meta: &TableMeta, of: &str, stated: &BTreeSet<(String, String)>) -> Result<Rows> {
        let iri = |c: &str| self.ks.iris.column(&meta.column_ref(c)).into_string();
        let property = |c: &str| {
            let i = iri(c);
            all.iter().find(|p| p.role == PropertyRole::Identifier && p.columns.contains(&i)).map(|p| p.iri.clone())
        };
        let make = |column: String, known: bool| Rows { means: if known { self.meanings(t, &iri(&column)) } else { HashMap::new() }, property: property(&column), column };
        let one = inside(&one_of(&t.title));
        let some = an(&one);
        let named = match self.about(t, all, meta, of, false) {
            About::Each(key) => return Ok(make(key, true)),
            About::Named(names) => names,
        };
        let key = |c: &str| ids.columns.iter().any(|l| l.key && l.column == meta.column_ref(c));
        let own = iri(of);
        if let Some(c) = named.iter().find(|n| stated.contains(&(own.clone(), iri(n)))) {
            return Ok(make(c.clone(), key(c) || property(c).is_none()));
        }
        match &named[..] {
            [] => {}
            [c] => return Ok(make(c.clone(), key(c) || property(c).is_none())),
            all => bail!("{} of {} name {some}. Say which of them {of} belongs to", all.join(" and "), meta.table.sql_name()),
        }
        // Nobody has agreed yet that a column points at them, but the values say so.
        let keys: HashSet<String> = ids.columns.iter().map(|c| self.ks.iris.column(&c.column).into_string()).chain(t.on().filter_map(|l| self.key_and_name(l)).map(|k| k.0)).collect();
        // Either of two columns with the same numbers may point at the other.
        let waiting = self.waiting_relations(Some(&meta.table));
        let mut pairs: Vec<(String, String)> =
            waiting.iter().filter(|p| p.payload["with"].as_array().is_none_or(Vec::is_empty)).filter_map(|p| Some((p.payload["from"].as_str()?.into(), p.payload["to"].as_str()?.into()))).collect();
        pairs.extend(keys.iter().flat_map(|k| mapping::targets(self.ks.read().store, k).into_iter().map(|to| (k.clone(), to)).collect::<Vec<_>>()));
        let mut names: Vec<String> = pairs
            .iter()
            .filter_map(|(a, b)| {
                if keys.contains(b) {
                    Some(a)
                } else if keys.contains(a) {
                    Some(b)
                } else {
                    None
                }
            })
            .filter_map(|c| column_ref_from_iri(&self.ks.iris, c))
            .filter(|c| c.table == meta.table && c.column != of)
            .map(|c| c.column)
            .collect();
        names.sort();
        names.dedup();
        match &names[..] {
            [c] => Ok(make(c.clone(), false)),
            [] => bail!("nothing in {} says which {one} a row is about. Assign the column that does to an identifier first", meta.table.sql_name()),
            all => bail!("{} of {} name {some}. Assign the right one to an identifier first", all.join(" and "), meta.table.sql_name()),
        }
    }

    /// Who agrees to values agrees to what they were found through.
    pub(super) fn names_rows(&self, cs: &mut Changeset, ids: &Ids, meta: &TableMeta, way: &Rows, rows: &[Vec<String>]) {
        if way.means.is_empty() && way.property.is_none() {
            let read: BTreeSet<String> = rows.iter().map(|r| r[0].clone()).filter(|v| !v.is_empty()).collect();
            self.names_them(cs, &meta.column_ref(&way.column), &read.into_iter().collect::<Vec<_>>(), ids, None);
        }
    }

    /// That a column names things by their identifiers: as a relationship to the column that
    /// lists them, or value by value where the two write them differently.
    pub(super) fn names_them(&self, cs: &mut Changeset, col: &ColumnRef, values: &[String], ids: &Ids, property: Option<&str>) -> usize {
        let iris = &self.ks.iris;
        let g = iris.graph(Layer::Mappings, &self.domain_of(&col.table));
        let hits: Vec<(&String, &String)> = values.iter().filter_map(|v| Some((v, ids.get(property, v)?))).collect();
        let zeros = ids.zeros(property);
        let best = ids
            .columns
            .iter()
            .filter(|l| l.column != *col && property.is_none_or(|p| p == l.property))
            .map(|l| {
                let short: HashSet<&str> = if zeros { l.means.keys().map(|k| k.trim_start_matches('0')).collect() } else { HashSet::new() };
                (&l.column, hits.iter().filter(|(v, _)| l.means.contains_key(*v)).count(), hits.iter().filter(|(v, _)| !l.means.contains_key(*v) && short.contains(v.as_str())).count())
            })
            .max_by_key(|(c, exact, padded)| (exact + padded, std::cmp::Reverse(c.display())));
        let column = iris.column(col);
        match best {
            Some((to, exact, padded)) if exact + padded == hits.len() && !hits.is_empty() => {
                cs.added.extend(mapping::reference_quads(column.as_str(), iris.column(to).as_str(), padded > 0, &g));
            }
            _ => hits.iter().for_each(|(v, e)| self.means(cs, col, v, e, &g)),
        }
        hits.len()
    }

    pub(super) fn means(&self, cs: &mut Changeset, col: &ColumnRef, value: &str, entity: &str, g: &NamedNode) {
        let fv = self.ks.iris.field_value(col, value);
        cs.add(fv.clone(), rdf::TYPE.into_owned(), inv::FIELD_VALUE.into_owned(), g);
        cs.add(fv.clone(), inv::FIELD.into_owned(), self.ks.iris.column(col), g);
        cs.add(fv.clone(), inv::VALUE.into_owned(), Literal::new_simple_literal(value), g);
        cs.add(fv, inv::DENOTES.into_owned(), nn(entity), g);
    }

    pub(super) fn values_graph(&self, t: &EntityType) -> NamedNode {
        self.ks.iris.graph(Layer::Entities, &format!("{}-properties", t.slug))
    }

    /// Reads the columns of these properties and says what that changes in the graph. `only` is
    /// the one that somebody changes just now. A column that cannot be read changes nothing.
    pub(super) async fn read_properties(&self, t: &EntityType, all: &[Defined], only: Option<&str>, with_paid: bool) -> Result<Said> {
        let iris = &self.ks.iris;
        let head = self.ks.head();
        let mut said = Said { cs: Changeset::default(), evidence: vec![], head };
        let one = inside(&one_of(&t.title));
        let some = an(&one);
        let chosen: Vec<&Defined> = all.iter().filter(|p| only.is_none_or(|o| o == p.iri)).collect();
        if t.entries == 0 {
            if chosen.iter().any(|p| !p.columns.is_empty()) {
                said.evidence.push(told("Values", format!("They are read once the {} are published", many(&t.title))));
            }
            return Ok(said);
        }
        let paid: HashSet<String> = self.source_configs().into_iter().filter(|c| invariant_query::meter::paid(&c.kind)).map(|c| c.id).collect();
        let ids = self.ids(t, all).await?;
        // While nobody can say what the numbers of a table that lists them mean, such as after its
        // column was switched off, this cannot tell what is no longer so.
        let blind = t.on().any(|l| table_ref_from_iri(iris, &l.table).is_some_and(|table| self.meanings(t, iris.column(&ColumnRef::new(table, &l.roles.key)).as_str()).is_empty()));
        let g = self.values_graph(t);
        let hidden = self.protected(&chosen.iter().flat_map(|p| p.columns.iter().cloned()).collect());
        let connects: HashSet<TableRef> =
            if chosen.iter().any(|p| p.role == PropertyRole::Relationship) { self.links(&self.entity_types()).into_iter().map(|l| l.table.table).collect() } else { HashSet::new() };
        let (mut wanted, mut done): (Changeset, Vec<&str>) = (Changeset::default(), vec![]);
        // The columns that name them by an identifier and were read just now.
        let mut read_now: HashSet<String> = HashSet::new();
        for p in &chosen {
            let mut own = Changeset::default();
            let (mut notes, mut failed, mut part) = (vec![], false, blind || ids.part);
            let rest = format!(". {}", invariant_query::limits::PART);
            // The column that lists the things comes first, and its value counts.
            let mut columns: Vec<ColumnRef> = p.columns.iter().filter(|c| !hidden.contains(*c)).filter_map(|c| column_ref_from_iri(iris, c)).filter(|c| self.table_of(c).is_some()).collect();
            let lists = |c: &ColumnRef| {
                let table = iris.table(&c.table).into_string();
                t.on().any(|l| l.table == table)
            };
            columns.sort_by_key(|c| (!lists(c), c.display()));
            if let Some(c) = columns.iter().find(|c| !with_paid && paid.contains(&c.table.source)) {
                notes.push(told("Not read", format!("{} is in a source that is paid by use", c.display())));
                failed = true;
            }
            if failed {
                said.evidence.extend(notes);
                continue;
            }
            let mut values: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            match p.role {
                PropertyRole::Identifier => {
                    notes.push(told("Compared", if p.ignore.is_empty() { "Exactly as they are written".to_string() } else { format!("Without {}. The values stay as they are", ignored(&p.ignore)) }));
                    let both = ids.contradicting(&p.iri);
                    if !both.is_empty() {
                        let some: Vec<&str> = both.iter().take(3).map(|v| v.as_str()).collect();
                        notes.push(told(
                            "Contradictions",
                            format!("{} name{} different {} in different places, and so none: {}", number(both.len()), if both.len() == 1 { "s" } else { "" }, many(&t.title), some.join(", ")),
                        ));
                    }
                    // Of what counts as one number the longest says the most.
                    let mut one_each: BTreeMap<&String, BTreeMap<String, &String>> = BTreeMap::new();
                    for (v, e) in ids.columns.iter().filter(|l| l.property == p.iri && columns.contains(&l.column)).flat_map(|l| &l.means) {
                        one_each
                            .entry(e)
                            .or_default()
                            .entry(compared(v, &p.ignore))
                            .and_modify(|o| {
                                if (v.len(), &**o) > (o.len(), v) {
                                    *o = v
                                }
                            })
                            .or_insert(v);
                    }
                    values.extend(one_each.into_iter().map(|(e, all)| (e.clone(), all.into_values().cloned().collect())));
                    for c in &columns {
                        if let Some(l) = ids.columns.iter().find(|x| x.column == *c) {
                            if !l.key {
                                let m = iris.graph(Layer::Mappings, &self.domain_of(&c.table));
                                l.means.iter().for_each(|(v, e)| self.means(&mut own, c, v, e, &m));
                            }
                            notes.push(told(&c.display(), format!("{} {}", if l.key || lists(c) { "Lists" } else { "Knows" }, things(l.means.len(), &t.title))));
                            continue;
                        }
                        let (rows, cut) = match self.different_rows(&c.table, &[&c.column]).await {
                            Ok(r) => r,
                            Err(e) => {
                                notes.push(told("Not read", format!("{e:#}")));
                                failed = true;
                                break;
                            }
                        };
                        part |= cut;
                        let read: Vec<String> = rows.into_iter().map(|mut r| r.remove(0)).filter(|v| !v.is_empty()).collect();
                        let n = self.names_them(&mut own, c, &read, &ids, Some(&p.iri));
                        let left: Vec<&String> = read.iter().filter(|v| ids.get(Some(&p.iri), v).is_none()).collect();
                        let nearly = ids.nearly(Some(&p.iri), &left);
                        let left: Vec<&str> = left.into_iter().map(String::as_str).take(3).collect();
                        read_now.insert(iris.column(c).into_string());
                        notes.push(told(
                            &c.display(),
                            format!(
                                "{} of {} different values name {some}{}{}",
                                number(n),
                                number(read.len()),
                                if left.is_empty() { String::new() } else { format!(". Unknown are, for example, {}", left.join(", ")) },
                                if cut { rest.as_str() } else { "" }
                            ),
                        ));
                        for (i, n) in nearly {
                            notes.push(told(
                                "Not the same",
                                format!(
                                    "{} more values of {} would name {some} if {} did not matter. If that is right, tick it under \"Does not matter when comparing\"",
                                    number(n),
                                    c.display(),
                                    i.word()
                                ),
                            ));
                        }
                    }
                }
                PropertyRole::Relationship => {
                    let Some(to) = p.range.as_ref().and_then(|r| self.all_types().into_iter().find(|t| self.class_iri(t) == *r)) else {
                        said.evidence.extend(notes);
                        continue;
                    };
                    let others = self.ids(&to, &self.with_key(&to)).await?;
                    part |= others.part;
                    for c in &columns {
                        let known: HashMap<String, String> = {
                            let v = self.ks.read();
                            read_as(v.store, iris.column(c).as_str()).into_iter().collect()
                        };
                        if known.is_empty() {
                            let (rows, cut) = match self.different_rows(&c.table, &[&c.column]).await {
                                Ok(r) => r,
                                Err(e) => {
                                    notes.push(told("Not read", format!("{e:#}")));
                                    failed = true;
                                    break;
                                }
                            };
                            part |= cut;
                            let read: Vec<String> = rows.into_iter().map(|mut r| r.remove(0)).filter(|v| !v.is_empty()).collect();
                            let n = self.names_them(&mut own, c, &read, &others, None);
                            notes.push(told(
                                &c.display(),
                                format!("{} of {} different values name {}{}", number(n), number(read.len()), an(&inside(&one_of(&to.title))), if cut { rest.as_str() } else { "" }),
                            ));
                        } else {
                            notes.push(told(&c.display(), format!("Names {}", inside(&to.title))));
                        }
                        // A table that lists the things, or only connects the two, is read with the
                        // other relationships between entities.
                        let Some(meta) = self.table_of(c) else { continue };
                        if lists(c) || connects.contains(&c.table) {
                            continue;
                        }
                        let way = match self.rows_about(t, all, &ids, &meta, &c.column, &p.about) {
                            Ok(w) => w,
                            Err(e) => {
                                notes.push(told("No links", format!("{e:#}")));
                                part = true;
                                continue;
                            }
                        };
                        let (from, until) = super::super::relationships::period(&meta, &way.column, &c.column);
                        let days: Vec<&str> = [&from, &until].into_iter().flatten().map(String::as_str).collect();
                        let (rows, cut) = match self.different_rows(&c.table, &[&[way.column.as_str(), c.column.as_str()][..], &days].concat()).await {
                            Ok(r) => r,
                            Err(e) => {
                                notes.push(told("Not read", format!("{e:#}")));
                                failed = true;
                                break;
                            }
                        };
                        part |= cut;
                        self.names_rows(&mut own, &ids, &meta, &way, &rows);
                        let mut here: BTreeMap<&String, BTreeSet<&String>> = BTreeMap::new();
                        for r in &rows {
                            let (since, to) = (if from.is_some() { r[2].as_str() } else { "" }, if until.is_some() { r[r.len() - 1].as_str() } else { "" });
                            if !super::super::relationships::now(since, to) {
                                continue;
                            }
                            let (Some(e), Some(o)) = (way.thing(&ids, &r[0]), known.get(&r[1]).or_else(|| others.get(None, &r[1]))) else { continue };
                            if e != o {
                                here.entry(e).or_default().insert(o);
                            }
                        }
                        notes.push(told(&c.display(), format!("Links {}. Its rows are about the one in {}{}", things(here.len(), &t.title), way.column, if cut { rest.as_str() } else { "" })));
                        if let Some((e, o)) = here.iter().next() {
                            let v = self.ks.read();
                            notes.push(told("For example", format!("{} → {}", label_of(v.store, e), o.iter().next().map(|o| label_of(v.store, o)).unwrap_or_default())));
                        }
                        for (e, all) in here {
                            for o in all {
                                own.add(nn(e), nn(&p.iri), nn(o), &g);
                            }
                        }
                    }
                }
                PropertyRole::Label | PropertyRole::Attribute => {
                    let datatype = p.datatype.clone().unwrap_or_else(|| format!("{XSD}string"));
                    let mut example = None;
                    let mut said: Vec<(&ColumnRef, BTreeMap<String, BTreeSet<String>>)> = vec![];
                    for c in &columns {
                        let Some(meta) = self.table_of(c) else { continue };
                        let read = match self.rows_about(t, all, &ids, &meta, &c.column, &p.about) {
                            Ok(way) => self.different_rows(&c.table, &[&way.column, &c.column]).await.map(|r| (way, r)),
                            Err(e) => Err(e),
                        };
                        let (way, (rows, cut)) = match read {
                            Ok(r) => r,
                            Err(e) => {
                                notes.push(told("Not read", format!("{e:#}")));
                                failed = true;
                                break;
                            }
                        };
                        part |= cut;
                        self.names_rows(&mut own, &ids, &meta, &way, &rows);
                        let (mut here, mut unfit, mut unknown): (BTreeMap<&String, BTreeSet<String>>, usize, HashSet<&String>) = (BTreeMap::new(), 0, HashSet::new());
                        for r in rows.iter().filter(|r| !r[0].is_empty() && !r[1].is_empty()) {
                            let Some(e) = way.thing(&ids, &r[0]) else {
                                unknown.insert(&r[0]);
                                continue;
                            };
                            match typed(&r[1], &datatype) {
                                Some(l) => {
                                    here.entry(e).or_default().insert(l.value().to_string());
                                }
                                None => unfit += 1,
                            }
                        }
                        let several = if single(&datatype) { here.values().filter(|v| v.len() > 1).count() } else { 0 };
                        if single(&datatype) {
                            here.retain(|_, v| v.len() == 1);
                        }
                        example = example.or_else(|| here.iter().next().map(|(e, v)| (e.to_string(), v.iter().next().cloned().unwrap_or_default())));
                        let mut line = format!("Gives {} a value. Its rows are about the one in {}", things(here.len(), &t.title), way.column);
                        if several > 0 {
                            line += &format!(". {} have different values in several rows and get none", number(several));
                        }
                        if unfit > 0 {
                            line += &format!(". {} values are no {}", number(unfit), last(&datatype));
                        }
                        if !unknown.is_empty() {
                            line += &format!(". {} values of {} name no {one}", number(unknown.len()), way.column);
                        }
                        // A person can say that a difference does not matter. Nothing else does.
                        let left: Vec<&String> = unknown.iter().copied().collect();
                        let nearly = ids.nearly(way.property.as_deref(), &left);
                        if cut {
                            line += &rest;
                        }
                        notes.push(told(&c.display(), line));
                        for (i, n) in nearly {
                            notes.push(told(
                                "Not the same",
                                format!(
                                    "{} of them would if {} did not matter. If that is right, assign {} to an identifier and tick it there under \"Does not matter when comparing\"",
                                    number(n),
                                    i.word(),
                                    way.column
                                ),
                            ));
                        }
                        said.push((c, here.into_iter().map(|(e, v)| (e.clone(), v)).collect()));
                    }
                    if p.role == PropertyRole::Label {
                        for (e, v) in said.into_iter().flat_map(|s| s.1) {
                            values.entry(e).or_default().extend(v);
                        }
                    } else if !failed {
                        // Sources that disagree are both kept, each with its column. Which one
                        // counts is for a person to say; until then none does.
                        let mut by: BTreeMap<String, Vec<(&ColumnRef, BTreeSet<String>)>> = BTreeMap::new();
                        for (c, here) in said {
                            for (e, v) in here {
                                by.entry(e).or_default().push((c, v));
                            }
                        }
                        let counts = |c: &ColumnRef| p.preferred.as_deref() == Some(iris.column(c).as_str());
                        let (mut open, mut settled, mut examples) = (0, 0, vec![]);
                        for (e, all) in by {
                            let same = |v: &BTreeSet<String>| v.iter().map(|v| canonical(v, &datatype)).collect::<BTreeSet<_>>();
                            if all.iter().all(|x| same(&x.1) == same(&all[0].1)) {
                                values.insert(e, all.into_iter().next().map(|x| x.1).unwrap_or_default());
                                continue;
                            }
                            for (c, v) in &all {
                                for l in v.iter().filter_map(|v| typed(v, &datatype)) {
                                    let s = iris.statement(&e, &p.iri, iris.column(c).as_str(), l.value());
                                    own.add(s.clone(), rdf::TYPE.into_owned(), rdf::STATEMENT.into_owned(), &g);
                                    own.add(s.clone(), rdf::SUBJECT.into_owned(), nn(&e), &g);
                                    own.add(s.clone(), rdf::PREDICATE.into_owned(), nn(&p.iri), &g);
                                    own.add(s.clone(), rdf::OBJECT.into_owned(), l, &g);
                                    own.add(s, prov::WAS_DERIVED_FROM.into_owned(), iris.column(c), &g);
                                }
                            }
                            if examples.len() < 3 {
                                examples.push(format!(
                                    "{}: {}",
                                    label_of(self.ks.read().store, &e),
                                    all.iter().map(|(c, v)| format!("{} in {}.{}", v.iter().take(3).cloned().collect::<Vec<_>>().join(", "), c.table.table, c.column)).collect::<Vec<_>>().join(", ")
                                ));
                            }
                            match all.into_iter().find(|x| counts(x.0)) {
                                Some((_, v)) => {
                                    settled += 1;
                                    values.insert(e, v);
                                }
                                None => open += 1,
                            }
                        }
                        let what = |n: usize| format!("{} {} different values", things(n, &t.title), if n == 1 { "has" } else { "have" });
                        if settled > 0 {
                            notes.push(told(
                                "Different",
                                format!(
                                    "{} in these columns. The one in {} counts, and the others are kept with their source",
                                    what(settled),
                                    columns.iter().find(|c| counts(c)).map(ColumnRef::display).unwrap_or_default()
                                ),
                            ));
                        }
                        if open > 0 {
                            notes.push(told("Not decided", format!("{} in these columns. All are kept with their source, and none counts until you say which column does", what(open))));
                        }
                        notes.extend(examples.into_iter().map(|e| told("Different", e)));
                    }
                    if let Some((e, v)) = example {
                        notes.push(told("For example", format!("{}: {v}", label_of(self.ks.read().store, &e))));
                    }
                }
            }
            said.evidence.extend(notes);
            if failed {
                continue;
            }
            let datatype = p.datatype.clone().unwrap_or_else(|| format!("{XSD}string"));
            for (e, all) in values {
                for l in all.iter().filter_map(|v| typed(v, &datatype)) {
                    own.add(nn(&e), nn(&p.iri), l, &g);
                }
            }
            wanted.extend(own);
            // What one column cannot say just now stays as it is.
            if !part {
                done.push(&p.iri);
            }
        }
        if wanted.added.iter().any(|q| q.graph_name == g.clone().into()) {
            wanted.extend(graph_description(iris, Layer::Entities, &format!("{}-properties", t.slug), "shared", &format!("{}: values of their properties", t.title)));
        }
        wanted.added = as_stored(std::mem::take(&mut wanted.added))?;
        // What these columns said before and do not say any more.
        let now: HashSet<&Quad> = wanted.added.iter().collect();
        let v = self.ks.read();
        let mut gone = vec![];
        for p in chosen.iter().filter(|p| done.contains(&p.iri.as_str())) {
            gone.extend(v.store.quads_for_pattern(None, Some(nn(&p.iri).as_ref()), None, Some(g.as_ref().into())).flatten().filter(|q| !now.contains(q)));
            for s in v.store.subjects(rdf::PREDICATE, &p.iri) {
                gone.extend(v.store.about(&s).into_iter().filter(|q| q.graph_name == g.clone().into() && !now.contains(q)));
            }
            if p.role == PropertyRole::Identifier {
                for c in p.columns.iter().filter(|c| !ids.columns.iter().any(|l| l.key && iris.column(&l.column).as_str() == c.as_str())) {
                    gone.extend(own_values(v.store, c).into_iter().filter(|q| !now.contains(q)));
                    // Zeros that did not matter before and do now: the two columns do not fit any more.
                    if read_now.contains(c) {
                        let pairs = relations_of(v.store, c, &p.columns);
                        if pairs.iter().any(|q| q.predicate == inv::COMPARED_WITHOUT && !now.contains(q)) {
                            gone.extend(pairs.into_iter().filter(|q| !now.contains(q)));
                        }
                    }
                }
            }
        }
        drop(now);
        wanted.removed = gone;
        wanted.added.retain(|q| !v.store.contains(q).unwrap_or(false));
        said.cs = wanted.normalized();
        Ok(said)
    }

    /// The values of all properties of a type as the columns say them now, for Review.
    pub(crate) async fn propose_values(self: &Arc<Self>, slug: &str, with_paid: bool, who: &str) -> Result<Option<Proposal>> {
        let t = self.property_type(slug)?;
        let all = self.defined_for(&t);
        if t.entries == 0 || all.iter().all(|p| p.columns.is_empty()) {
            return Ok(None);
        }
        let said = self.read_properties(&t, &all, None, with_paid).await?;
        let key = format!("values:{slug}");
        if said.cs.is_empty() {
            self.no_longer_waits(&key)?;
            return Ok(None);
        }
        let n = said.cs.added.iter().filter(|q| all.iter().any(|p| p.iri == q.predicate.as_str())).count();
        let mut evidence = said.evidence;
        if !said.cs.removed.is_empty() {
            evidence.push(told("Not so any more", format!("{} statements are taken back", number(said.cs.removed.len()))));
        }
        let title = if n > 0 { format!("{}: {} values of their properties", t.title, number(n)) } else { format!("{}: take back what is not so any more", t.title) };
        self.put_forward(
            Finding { key, domain: "shared".into(), title, subject: t.list.clone(), evidence, columns: vec![], asked: false, more: json!({"of": slug, "paid": with_paid}) },
            &said.cs,
            said.head,
            who,
        )
        .map(Some)
    }

    /// After these went live: the tables that list the things of a type may be others now, and
    /// the values follow. Suggested relationships that somebody just answered are done.
    pub(crate) async fn properties_follow(self: &Arc<Self>, slugs: &BTreeSet<String>, with_paid: bool, who: &str) -> Result<()> {
        let answered: Vec<String> = {
            let waiting = self.waiting_relations(None);
            let v = self.ks.read();
            waiting
                .into_iter()
                .filter(|p| {
                    p.payload["with"].as_array().is_none_or(Vec::is_empty)
                        && p.payload["from"].as_str().zip(p.payload["to"].as_str()).is_some_and(|(a, b)| mapping::targets(v.store, a).iter().any(|x| x == b))
                })
                .map(|p| p.id)
                .collect()
        };
        if !answered.is_empty() {
            self.review.supersede(&answered, "it was published with a property")?;
        }
        self.remember_types()?;
        for slug in slugs {
            let t = self.entity_type(slug)?;
            if t.off || t.refused.is_some() || t.paid && !with_paid {
                continue;
            }
            let unread = {
                let v = self.ks.read();
                t.on().filter_map(|l| self.key_and_name(l)).any(|(k, _)| v.store.pointing(inv::FIELD, &k).next().is_none())
            } || t.on().any(|l| l.roles.identifies);
            // Only what waits already is worked out again before somebody agreed to the entities.
            if t.entries > 0 && (unread || t.strategy.traits.keys().any(|k| k.starts_with(TRAIT))) || self.review.find_key(&format!("entities:{slug}")).is_some_and(|p| p.status == Status::Pending) {
                self.build_type(slug, Some(who), false).await?;
            }
            self.propose_values(slug, with_paid, who).await?;
        }
        self.emit("review");
        Ok(())
    }

    /// The types whose properties are concerned by what was just published.
    pub(crate) fn types_concerned(&self, published: &[Proposal]) -> BTreeSet<String> {
        published
            .iter()
            .filter(|p| p.kind == ProposalKind::Entities)
            .filter_map(|p| match p.key.split_once(':') {
                Some(("property", _)) => p.payload["of"].as_str().map(String::from),
                Some(("entities", slug)) => Some(slug.to_string()),
                _ => None,
            })
            .filter(|s| self.entity_type(s).is_ok())
            .collect()
    }
}

/// Statements as the graph gives them back: it writes `-20.0` as `-20`. Without this they would
/// look like others the next time.
pub(super) fn as_stored(quads: Vec<Quad>) -> Result<Vec<Quad>> {
    let (typed, mut out): (Vec<Quad>, Vec<Quad>) = quads.into_iter().partition(|q| matches!(&q.object, Term::Literal(l) if l.language().is_none() && l.datatype().as_str() != format!("{XSD}string")));
    if !typed.is_empty() {
        let store = Store::new()?;
        store.extend(typed)?;
        for q in store.iter() {
            out.push(q?);
        }
    }
    Ok(out)
}

/// That a column points at others of these, as it was published here.
pub(super) fn relations_of(store: &Store, column: &str, to: &[String]) -> Vec<Quad> {
    to.iter().flat_map(|c| mapping::reference_statements(store, column, c)).collect()
}

/// A value as two sources mean the same: `3685000.0` is `3685000`, and capitals do not matter.
pub(super) fn canonical(v: &str, datatype: &str) -> String {
    let number = ["integer", "decimal", "double", "float"].iter().any(|t| datatype.strip_prefix(XSD) == Some(t));
    match v.parse::<f64>().ok().filter(|_| number && v.len() < 16) {
        Some(n) => n.to_string(),
        None => normalize(v),
    }
}

/// The meanings of a column's values that were published with a property.
pub(super) fn own_values(store: &Store, column: &str) -> Vec<Quad> {
    store.subjects(inv::FIELD, column).into_iter().filter(|f| store.iri(f, inv::MATCHED_IN).is_none() && store.iri(f, inv::DENOTES).is_some()).flat_map(|f| store.about(&f)).collect()
}
