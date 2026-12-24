//! What is shown about the properties of a type and the values of a thing.

use super::*;

impl App {
    pub(super) fn assigned(&self, t: &EntityType, all: &[Defined], p: &Defined, sources: &HashMap<String, String>) -> Vec<Assigned> {
        let mut out: Vec<Assigned> = p
            .columns
            .iter()
            .filter_map(|c| {
                let paid = !self.costly_columns(std::slice::from_ref(c)).is_empty();
                let col = column_ref_from_iri(&self.ks.iris, c)?;
                let table = self.ks.iris.table(&col.table).into_string();
                Some(Assigned {
                    column: c.clone(),
                    name: format!("{}.{}", col.table.table, col.column),
                    source_title: sources.get(&col.table.source).cloned().unwrap_or_else(|| col.table.source.clone()),
                    lists: t.on().any(|l| l.table == table && (!l.roles.identifies || l.roles.key == col.column)),
                    ways: if p.role == PropertyRole::Identifier { vec![] } else { self.ways(t, all, c, p.about.iter().find(|a| a.0 == *c).map(|a| &a.1)) },
                    paid,
                })
            })
            .collect();
        // The tables that list the things come first.
        out.sort_by_cached_key(|a| (!a.lists, column_ref_from_iri(&self.ks.iris, &a.column).map(|c| c.display())));
        out
    }

    /// The proposals about properties of a type that wait, by the property.
    pub(super) fn waiting_properties(&self, slug: &str) -> HashMap<String, Proposal> {
        self.review
            .list()
            .into_iter()
            .filter(|p| p.kind == ProposalKind::Entities && matches!(p.status, Status::Pending | Status::Approved) && p.key.starts_with("property:") && p.payload["of"] == slug)
            .map(|p| (p.subject.clone(), p))
            .collect()
    }

    /// Everything that is known about the things of a type: live, waiting, and found in the
    /// tables, each with the columns that say it and those that seem to.
    pub fn properties(&self, slug: &str) -> Result<Vec<Property>> {
        let t = self.entity_type(slug)?;
        let live = self.defined_for(&t);
        let waiting = self.waiting_properties(slug);
        let mut all: Vec<(Defined, Standing, Option<&Proposal>)> = vec![];
        for p in live {
            match waiting.get(&p.iri) {
                Some(w) if w.payload["leaves"] == true => all.push((p, Standing::Waiting, Some(w))),
                Some(w) => all.push((as_wanted(w).unwrap_or(p), Standing::Waiting, Some(w))),
                None => all.push((p, Standing::Live, None)),
            }
        }
        for (iri, w) in &waiting {
            if !all.iter().any(|p| p.0.iri == *iri)
                && let Some(p) = as_wanted(w)
            {
                all.push((p, Standing::Waiting, Some(w)));
            }
        }
        for p in self.found_properties(&t) {
            if !all.iter().any(|x| x.0.role == p.role || x.0.iri == p.iri) {
                all.push((p, Standing::Found, None));
            }
        }
        // What columns say about other things was found before, or worded under Relationships.
        let known: HashSet<String> = all.iter().flat_map(|p| p.0.columns.iter().cloned().chain([p.0.iri.clone()])).collect();
        let mut found: Vec<(Defined, usize, Option<String>)> = vec![];
        for r in self.relationship_types().into_iter().filter(|r| r.from == t.slug && r.on && !known.contains(&r.iri)) {
            let columns: Vec<String> = r.columns.iter().map(|c| c.column.clone()).filter(|c| column_ref_from_iri(&self.ks.iris, c).is_some()).collect();
            if columns.is_empty() || columns.iter().any(|c| known.contains(c)) {
                continue;
            }
            found.push((
                Defined {
                    iri: r.iri,
                    title: r.title,
                    description: String::new(),
                    role: PropertyRole::Relationship,
                    datatype: None,
                    range: None,
                    external: None,
                    columns,
                    ignore: vec![],
                    preferred: None,
                    about: BTreeSet::new(),
                },
                r.published,
                r.to,
            ));
        }
        let kinds = self.kinds_by_list();
        let by_class: HashMap<String, super::super::entity::Kind> = {
            let v = self.ks.read();
            kinds.values().filter_map(|k| Some((v.store.iri(&k.list, inv::ENTITY_CLASS)?, k.clone()))).collect()
        };
        let kind_of = |class: &String| {
            by_class
                .get(class)
                .cloned()
                .or_else(|| self.all_types().into_iter().find(|t| self.class_iri(t) == *class).map(|t| super::super::entity::Kind { title: t.title, list: t.list, slug: Some(t.slug) }))
        };
        let sources: HashMap<String, String> = self.source_configs().into_iter().map(|c| (c.id, c.title)).collect();
        let defined: Vec<Defined> = all.iter().map(|p| p.0.clone()).collect();
        let ground = self.ground();
        let look = self.look(&ground, &t, &defined);
        let taken: HashSet<String> = known.into_iter().chain(found.iter().flat_map(|p| p.0.columns.iter().cloned())).collect();
        let suggested: Vec<(Defined, String)> =
            self.found_attributes(&ground, &t, &taken).into_iter().filter(|p| !defined.iter().any(|d| d.iri == p.0.iri || normalize(&d.title) == normalize(&p.0.title))).collect();
        let mut out: Vec<Property> = all
            .into_iter()
            .map(|(p, standing, w)| Property {
                to: p.range.as_ref().and_then(kind_of),
                external: p.external.as_deref().map(shown),
                columns: self.assigned(&t, &defined, &p, &sources),
                standing,
                proposal: w.map(|w| w.id.clone()),
                leaves: w.is_some_and(|w| w.payload["leaves"] == true),
                values: self.how_many(&p.iri),
                fits: self.fits(&t, &defined, &look, &p, &sources),
                compared: p.external.as_ref().and_then(|e| self.compared(&t, &p, e)),
                differing: self.differing(&p.iri, usize::MAX, &sources).len(),
                differ: self.differing(&p.iri, 5, &sources),
                ignore: p.ignore,
                preferred: p.preferred,
                iri: p.iri,
                title: p.title,
                description: p.description,
                role: p.role,
                datatype: p.datatype,
                because: String::new(),
            })
            .collect();
        out.extend(suggested.into_iter().map(|(p, because)| Property {
            to: None,
            external: None,
            columns: self.assigned(&t, &defined, &p, &sources),
            standing: Standing::Found,
            proposal: None,
            leaves: false,
            values: 0,
            fits: self.fits(&t, &defined, &look, &p, &sources).into_iter().filter(|f| !p.columns.contains(&f.column)).collect(),
            compared: None,
            differing: 0,
            differ: vec![],
            ignore: vec![],
            preferred: None,
            iri: p.iri,
            title: p.title,
            description: p.description,
            role: p.role,
            datatype: p.datatype,
            because,
        }));
        out.extend(found.into_iter().map(|(p, n, to)| Property {
            to: to.and_then(|l| kinds.get(&l).cloned()),
            external: None,
            columns: self.assigned(&t, &defined, &p, &sources),
            standing: if n > 0 { Standing::Live } else { Standing::Found },
            proposal: None,
            leaves: false,
            values: n,
            fits: vec![],
            compared: None,
            ignore: vec![],
            preferred: None,
            differing: 0,
            differ: vec![],
            iri: p.iri,
            title: p.title,
            description: p.description,
            role: p.role,
            datatype: None,
            because: String::new(),
        }));
        out.sort_by(|a, b| a.role.cmp(&b.role).then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())));
        Ok(out)
    }

    pub(super) fn how_many(&self, p: &str) -> usize {
        let v = self.ks.read();
        v.store.quads_for_pattern(None, Some(nn(p).as_ref()), None, None).flatten().map(|q| q.subject).collect::<HashSet<_>>().len()
    }

    /// The values here next to those of the linked things there. Nothing is asked: only what
    /// somebody accepted from there is in the graph.
    pub(in super::super) fn compared(&self, t: &EntityType, p: &Defined, external: &str) -> Option<Compared> {
        let own = p.iri.as_str();
        let v = self.ks.read();
        let text = |t: &Term| match t {
            Term::Literal(l) => Some(l.value().to_string()),
            Term::NamedNode(n) => Some(label_of(v.store, n.as_str())),
            _ => None,
        };
        let mut there: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for q in v.store.quads_for_pattern(None, Some(nn(external).as_ref()), None, None).flatten() {
            let (NamedOrBlankNode::NamedNode(item), Some(value)) = (&q.subject, text(&q.object)) else { continue };
            for e in v.store.subjects(skos::EXACT_MATCH, item.as_str()) {
                if v.store.iris(&e, skos::IN_SCHEME).contains(&t.list) {
                    there.entry(e).or_default().insert(value.clone());
                }
            }
        }
        if there.is_empty() {
            return None;
        }
        let mut out = Compared::default();
        for (e, theirs) in there {
            let ours: BTreeSet<String> = v.store.objects(&e, nn(own).as_ref()).filter_map(|t| text(&t)).collect();
            if ours.is_empty() {
                out.only_there += 1;
            } else if ours.iter().any(|a| theirs.iter().any(|b| says_same(p, a, b))) {
                out.same += 1;
            } else {
                out.different += 1;
                if out.examples.len() < 5 {
                    let list = |s: &BTreeSet<String>| s.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
                    out.examples.push((label_of(v.store, &e), list(&ours), list(&theirs)));
                }
            }
        }
        Some(out)
    }

    /// For how many things the sources say something different, by property.
    pub(crate) fn contradictions(&self, t: &EntityType) -> Vec<(String, usize)> {
        let v = self.ks.read();
        self.defined_for(t)
            .into_iter()
            .filter(|p| p.columns.len() > 1)
            .filter_map(|p| {
                let things: HashSet<String> = v.store.subjects(rdf::PREDICATE, &p.iri).iter().filter_map(|s| v.store.iri(s, rdf::SUBJECT)).collect();
                (!things.is_empty() && p.preferred.is_none()).then_some((p.title, things.len()))
            })
            .collect()
    }

    /// The things for which several columns say something different, with all they say.
    pub(crate) fn differing(&self, property: &str, limit: usize, sources: &HashMap<String, String>) -> Vec<Differing> {
        let v = self.ks.read();
        let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for s in v.store.subjects(rdf::PREDICATE, property) {
            if let Some(e) = v.store.iri(&s, rdf::SUBJECT) {
                by.entry(e).or_default().push(s);
            }
        }
        by.into_iter()
            .take(limit)
            .map(|(iri, all)| Differing { name: label_of(v.store, &iri), said: all.iter().filter_map(|s| self.observed(v.store, s, sources)).collect::<BTreeMap<_, _>>().into_values().collect(), iri })
            .collect()
    }

    pub(super) fn observed(&self, store: &Store, statement: &str, sources: &HashMap<String, String>) -> Option<((String, String), Observed)> {
        let (e, p, c) = (store.iri(statement, rdf::SUBJECT)?, store.iri(statement, rdf::PREDICATE)?, store.iri(statement, prov::WAS_DERIVED_FROM)?);
        let object = store.objects(statement, rdf::OBJECT).next()?;
        let Term::Literal(l) = &object else { return None };
        let col = column_ref_from_iri(&self.ks.iris, &c)?;
        let counts = store.iri(&p, inv::PREFERRED_COLUMN).as_ref() == Some(&c) && store.objects(&e, nn(&p).as_ref()).any(|o| o == object);
        Some((
            (c.clone(), l.value().to_string()),
            Observed {
                value: l.value().into(),
                name: format!("{}.{}", col.table.table, col.column),
                source_title: sources.get(&col.table.source).cloned().unwrap_or(col.table.source),
                column: c,
                counts,
            },
        ))
    }

    /// The same for one thing: each property with all that is said, as far as this reader may
    /// see the columns.
    pub(crate) fn said_differently(&self, entity: &str, sees: Sees) -> Vec<Differs> {
        let sources: HashMap<String, String> = self.source_configs().into_iter().map(|c| (c.id, c.title)).collect();
        let mut by: BTreeMap<String, BTreeMap<(String, String), Observed>> = BTreeMap::new();
        {
            let v = self.ks.read();
            for q in v.store.pointing(rdf::SUBJECT, entity) {
                let NamedOrBlankNode::NamedNode(s) = &q.subject else { continue };
                if let (Some(p), Some((k, o))) = (v.store.iri(s.as_str(), rdf::PREDICATE), self.observed(v.store, s.as_str(), &sources)) {
                    by.entry(p).or_default().insert(k, o);
                }
            }
        }
        if by.is_empty() {
            return vec![];
        }
        let hidden = if sees == Sees::Open { self.protected(&by.values().flat_map(|a| a.values().map(|o| o.column.clone())).collect()) } else { HashSet::new() };
        let v = self.ks.read();
        by.into_iter()
            .map(|(p, all)| Differs { title: label_of(v.store, &p), property: p, said: all.into_values().filter(|o| !hidden.contains(&o.column)).collect() })
            .filter(|d| !d.said.is_empty())
            .collect()
    }

    /// The published properties that have a column of values, with the type they are of.
    pub(crate) fn valued(&self, entity: &str) -> Vec<super::super::entity::Said> {
        let v = self.ks.read();
        let mut out: Vec<super::super::entity::Said> = v
            .store
            .about(entity)
            .into_iter()
            .filter_map(|q| {
                let Term::Literal(l) = &q.object else { return None };
                let p = q.predicate.as_str();
                if !v.store.is_a(p, owl::DATATYPE_PROPERTY) {
                    return None;
                }
                Some(super::super::entity::Said {
                    property: p.into(),
                    title: label_of(v.store, p),
                    value: l.value().into(),
                    iri: None,
                    from: vec![],
                    own: None,
                    agrees: None,
                    number: super::super::entity::is_number(l),
                })
            })
            .collect();
        out.sort_by(|a, b| (&a.title, &a.value).cmp(&(&b.title, &b.value)));
        out.dedup_by(|a, b| a.property == b.property && a.value == b.value);
        out
    }
}
