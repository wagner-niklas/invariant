//! Declaring, approving and withdrawing properties, and saying which columns hold them.

use super::*;

impl App {
    /// The properties of a type, with its keys as an identifier where nobody has defined one.
    pub(super) fn with_key(&self, t: &EntityType) -> Vec<Defined> {
        let mut all = self.defined_for(t);
        if !all.iter().any(|p| p.role == PropertyRole::Identifier) {
            all.extend(self.found_properties(t).into_iter().filter(|p| p.role == PropertyRole::Identifier));
        }
        all
    }

    pub(super) fn property_iri(&self, t: &EntityType, title: &str) -> String {
        let one = local_name(&words(&one_of(&t.title)).join(" "));
        // `municipalityKey` for "Municipality key", and `municipalityPopulation` for "Population".
        let own = local_name(title);
        let own = own.strip_prefix(&one).filter(|r| r.starts_with(char::is_uppercase)).map(String::from).unwrap_or(own);
        let first = one.chars().next().map(|c| c.to_lowercase().to_string()).unwrap_or_default();
        self.ks.iris.ontology_term("entities", &format!("{first}{}{own}", one.chars().skip(1).collect::<String>())).into_string()
    }

    pub(super) fn check(&self, t: &EntityType, spec: &Spec, all: &[Defined]) -> Result<Defined> {
        let title = spec.title.trim();
        if words(title).is_empty() || title.chars().count() > 80 {
            bail!("give it a short name, such as \"Population\"");
        }
        if spec.description.chars().count() > 4000 {
            bail!("the description is longer than 4,000 characters");
        }
        let new = self.property_iri(t, title);
        let iri = match &spec.iri {
            Some(i) if all.iter().any(|p| p.iri == *i) || *i == new => i.clone(),
            Some(i) => {
                let ours = self.found_properties(t).iter().any(|p| p.iri == *i)
                    || self.relationship_types().iter().any(|r| r.iri == *i && r.from == t.slug)
                    || self.found_attributes(&self.ground(), t, &HashSet::new()).iter().any(|p| p.0.iri == *i)
                    || self.review.find_key(&format!("property:{i}")).is_some();
                if !ours {
                    bail!("{} has no such property", t.title)
                }
                i.clone()
            }
            None => new,
        };
        if all.iter().any(|p| (spec.iri.is_none() || p.iri != iri) && normalize(&p.title) == normalize(title)) {
            bail!("{} have a property \"{title}\" already", t.title);
        }
        let mut columns: Vec<String> = vec![];
        for c in &spec.columns {
            if columns.contains(c) {
                continue;
            }
            let col = column_ref_from_iri(&self.ks.iris, c).filter(|c| self.table_of(c).is_some_and(|t| t.column(&c.column).is_some_and(|c| !c.is_measure())));
            let was = all.iter().any(|p| p.iri == iri && p.columns.contains(c));
            let Some(col) = col else {
                // A source that is away for a moment keeps its columns.
                if was {
                    columns.push(c.clone());
                    continue;
                }
                bail!("{c} is not a column of a selected table");
            };
            if let Some(p) = all.iter().find(|p| p.iri != iri && p.columns.contains(c)) {
                bail!("{} says \"{}\" already. Take it away there first", col.display(), p.title);
            }
            columns.push(c.clone());
        }
        if let Some(c) = self.protected(&columns.iter().cloned().collect()).iter().next() {
            bail!("{} is marked as secret, and its values would be readable for everybody. Change that under Tables & columns first", self.named_column(c));
        }
        columns.sort();
        let external = spec.external.as_deref().map(external_iri).transpose()?.flatten();
        let first = columns.iter().find_map(|c| {
            let c = column_ref_from_iri(&self.ks.iris, c)?;
            self.table_of(&c)?.column(&c.column).cloned()
        });
        let (datatype, range) = match spec.role {
            PropertyRole::Relationship => {
                let to = spec.to.as_deref().filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("choose what \"{title}\" names"))?;
                let known = self.type_of_list(to).map(|t| self.class_iri(&t));
                let class = known.or_else(|| {
                    let v = self.ks.read();
                    v.store.iri(to, inv::ENTITY_CLASS).or_else(|| v.store.is_a(to, owl::CLASS).then(|| to.to_string()))
                });
                (None, Some(class.ok_or_else(|| anyhow!("{to} is no list of things"))?))
            }
            PropertyRole::Identifier | PropertyRole::Label => (Some(format!("{XSD}string")), None),
            PropertyRole::Attribute => {
                let v = self.ks.read();
                (Some(datatype_iri(v.store, spec.datatype.as_deref().filter(|d| !d.trim().is_empty()).unwrap_or_else(|| first.as_ref().map_or("string", datatype_for)))?), None)
            }
        };
        let was = all.iter().find(|p| p.iri == iri);
        let ignore = if spec.role == PropertyRole::Identifier {
            let mut i = spec.ignore.clone().unwrap_or_else(|| was.map(|w| w.ignore.clone()).unwrap_or_default());
            i.sort();
            i.dedup();
            i
        } else {
            vec![]
        };
        let preferred = spec.preferred.clone().filter(|p| !p.is_empty() && spec.role == PropertyRole::Attribute && columns.contains(p));
        let mut about = BTreeSet::new();
        for c in columns.iter().filter(|_| spec.role != PropertyRole::Identifier) {
            let stated = spec.about.get(c).cloned().or_else(|| was.and_then(|w| w.about.iter().find(|(x, _)| x == c)).map(|a| a.1.clone()));
            let ways = self.ways(t, all, c, stated.as_ref());
            if ways.is_empty() {
                continue;
            }
            let Some(way) = ways.iter().find(|w| w.on) else {
                bail!("{} name {}. Say which of them {} belongs to", ways.iter().map(|w| w.name.as_str()).collect::<Vec<_>>().join(" and "), an(&inside(&one_of(&t.title))), self.named_column(c));
            };
            about.insert((c.clone(), way.column.clone()));
        }
        Ok(Defined { iri, title: title.into(), description: spec.description.trim().into(), role: spec.role, datatype, range, external, columns, ignore, preferred, about })
    }

    /// The statements that define a property and name its columns, against what is published.
    pub(in super::super) fn definition(&self, t: &EntityType, p: &Defined) -> Changeset {
        let iris = &self.ks.iris;
        let (class, keys) = (self.class_iri(t), self.listed_keys());
        let v = self.ks.read();
        let g = iris.graph(Layer::Concepts, "shared");
        let node = nn(&p.iri);
        let before: Vec<Quad> = v.store.about(&p.iri).into_iter().filter(authored).collect();
        let old = read_defined(v.store, iris, &p.iri);
        // Text that stays keeps its language.
        let text = |of: NamedNodeRef, s: &str| {
            before
                .iter()
                .find(|q| q.predicate == of && matches!(&q.object, Term::Literal(l) if l.value() == s))
                .map(|q| q.object.clone())
                .unwrap_or_else(|| Literal::new_language_tagged_literal_unchecked(s, "en").into())
        };
        let mut cs = Changeset::default();
        let mut say = |of: NamedNodeRef, o: Term| {
            cs.add(node.clone(), of.into_owned(), o, &g);
        };
        say(rdf::TYPE, if p.role == PropertyRole::Relationship { owl::OBJECT_PROPERTY } else { owl::DATATYPE_PROPERTY }.into_owned().into());
        say(rdfs::LABEL, text(rdfs::LABEL, &p.title));
        if !p.description.is_empty() {
            say(rdfs::COMMENT, text(rdfs::COMMENT, &p.description));
        }
        say(rdfs::DOMAIN, nn(&class).into());
        if let Some(r) = p.datatype.as_ref().or(p.range.as_ref()) {
            say(rdfs::RANGE, nn(r).into());
        }
        match p.role {
            PropertyRole::Identifier => say(rdfs::SUBPROPERTYOF, dct::IDENTIFIER.into_owned().into()),
            PropertyRole::Label => say(rdfs::SUBPROPERTYOF, rdfs::LABEL.into_owned().into()),
            _ => {}
        }
        if let Some(e) = &p.external {
            say(rdfs::SUBPROPERTYOF, nn(e).into());
        }
        for i in &p.ignore {
            say(inv::COMPARED_WITHOUT, Literal::new_simple_literal(i.word()).into());
        }
        if let Some(c) = &p.preferred {
            say(inv::PREFERRED_COLUMN, nn(c).into());
        }
        cs.extend(graph_description(iris, Layer::Concepts, "shared", "shared", "Shared concepts"));
        if class.starts_with(iris.ontology("entities").as_str()) && !v.store.known(&class) {
            let c = iris.graph(Layer::Entities, &t.slug);
            cs.add(nn(&class), rdf::TYPE.into_owned(), owl::CLASS.into_owned(), &c);
            cs.add(nn(&class), rdfs::LABEL.into_owned(), Literal::new_language_tagged_literal_unchecked(capital(&one_of(&t.title)), "en"), &c);
        }
        for c in &p.columns {
            if let Some(col) = column_ref_from_iri(iris, c) {
                let g = iris.graph(Layer::Mappings, &self.domain_of(&col.table));
                cs.added.push(mapping::property_quad(c, node.clone(), &g));
                if let Some((_, to)) = p.about.iter().find(|a| a.0 == *c) {
                    cs.add(nn(c), inv::ABOUT_COLUMN.into_owned(), nn(to), &g);
                }
            }
        }
        // Said in another graph already, it is not said twice.
        let there: Vec<Quad> = before.iter().filter(|q| cs.added.iter().any(|a| a.subject == q.subject && a.predicate == q.predicate && a.object == q.object)).cloned().collect();
        cs.added.retain(|a| !there.iter().any(|q| a.subject == q.subject && a.predicate == q.predicate && a.object == q.object));
        let ours: Vec<Term> = NAMES.iter().chain(&NUMBERS).map(|n| Term::from(n.into_owned())).chain(old.iter().filter_map(|o| o.external.as_deref()).map(|e| nn(e).into())).collect();
        cs.removed.extend(before.into_iter().filter(|q| !there.contains(q)).filter(|q| match q.predicate.as_ref() {
            rdf::TYPE => [owl::OBJECT_PROPERTY, owl::DATATYPE_PROPERTY].iter().any(|k| q.object == Term::from(k.into_owned())),
            rdfs::LABEL | rdfs::COMMENT | rdfs::RANGE | inv::COMPARED_WITHOUT | inv::PREFERRED_COLUMN => true,
            rdfs::SUBPROPERTYOF | owl::EQUIVALENT_PROPERTY => ours.contains(&q.object),
            _ => false,
        }));
        // What a column belonged to. For things of another type it can belong to something else.
        for (c, to) in old.iter().flat_map(|o| &o.about).filter(|a| !p.about.contains(a)) {
            let shared = mapping::properties(v.store, c).iter().any(|x| *x != p.iri && read_defined(v.store, iris, x).is_some_and(|x| x.about.contains(&(c.clone(), to.clone()))));
            let left = p.columns.contains(c) && !p.about.iter().any(|a| a.0 == *c);
            if !shared && !left {
                cs.removed.extend(v.store.quads_for_pattern(Some(nn(c).as_ref().into()), Some(inv::ABOUT_COLUMN), Some(nn(to).as_ref().into()), None).flatten());
            }
        }
        for q in mapping::saying(v.store, &p.iri) {
            let NamedOrBlankNode::NamedNode(map) = &q.subject else { continue };
            let Some(c) = mapping::column_of(map.as_str()).map(nn) else { continue };
            if !p.columns.iter().any(|x| x == c.as_str()) {
                if let Some(o) = &old {
                    cs.removed.extend(Self::no_longer_names(v.store, &keys, o, c.as_str()));
                }
                cs.removed.push(q);
            }
        }
        cs.added.retain(|q| !v.store.contains(q).unwrap_or(false));
        cs.normalized()
    }

    /// The columns that number the rows of the tables that list things.
    pub(super) fn listed_keys(&self) -> HashSet<String> {
        self.entity_types().iter().flat_map(|t| t.on().filter_map(|l| self.key_and_name(l)).map(|k| k.0).collect::<Vec<_>>()).collect()
    }

    /// What goes when a column does not name the things any more.
    pub(super) fn no_longer_names(store: &Store, keys: &HashSet<String>, p: &Defined, column: &str) -> Vec<Quad> {
        if p.role != PropertyRole::Identifier {
            return vec![];
        }
        let mut out = relations_of(store, column, &p.columns);
        // The key of a table that lists them keeps its meanings: these come from the table.
        if !keys.contains(column) {
            out.extend(own_values(store, column));
        }
        out
    }

    pub(super) fn property_type(&self, slug: &str) -> Result<EntityType> {
        let t = self.entity_type(slug)?;
        if t.off {
            bail!("{} are left out", t.title)
        }
        Ok(t)
    }

    /// A property as a person wants it. The columns are read, and all of it waits in Review.
    pub async fn propose_property(self: &Arc<Self>, slug: &str, spec: Spec, who: &str) -> Result<Proposal> {
        let t = self.property_type(slug)?;
        let mut all = self.defined_for(&t);
        let p = self.check(&t, &spec, &all)?;
        let mut cs = self.definition(&t, &p);
        let before = all.iter().position(|o| o.iri == p.iri);
        let had: Vec<String> = before.map(|i| all[i].columns.clone()).into_iter().chain(self.waiting_properties(slug).get(&p.iri).and_then(as_wanted).map(|w| w.columns)).flatten().collect();
        match before {
            Some(i) => all[i] = p.clone(),
            None => all.push(p.clone()),
        }
        if p.role != PropertyRole::Identifier && !all.iter().any(|o| o.role == PropertyRole::Identifier) {
            all = [all, self.found_properties(&t).into_iter().filter(|p| p.role == PropertyRole::Identifier).collect()].concat();
        }
        let said = self.read_properties(&t, &all, Some(&p.iri), true).await?;
        let values: Vec<(String, String)> = said
            .cs
            .added
            .iter()
            .filter(|q| q.predicate.as_str() == p.iri)
            .filter_map(|q| Some((invariant_core::graph::subject_of(q.clone())?, invariant_core::graph::text_of(q.object.clone())?)))
            .collect();
        cs.extend(said.cs);
        if let Some(e) = &p.external {
            cs.extend(self.describing(e));
        }
        let cs = cs.normalized();
        let key = format!("property:{}", p.iri);
        if cs.is_empty() {
            self.no_longer_waits(&key)?;
            bail!("nothing changed");
        }
        let role = match p.role {
            PropertyRole::Identifier => "Identifier: the same value is the same thing",
            PropertyRole::Label => "Name",
            PropertyRole::Attribute => "Attribute",
            PropertyRole::Relationship => "Relationship",
        };
        let mut evidence = vec![told("Role", role)];
        if !p.description.is_empty() {
            evidence.push(told("Description", &p.description));
        }
        if let Some(d) = p.datatype.as_ref().filter(|_| p.role == PropertyRole::Attribute) {
            evidence.push(told("Values are", last(d)));
        }
        if let Some(e) = &p.external {
            let e = shown(e);
            evidence.push(told("Means the same as", format!("{} on {}", e.id, e.vocabulary)));
        }
        evidence.extend(self.meaning_evidence(&p, &values));
        if p.columns.is_empty() {
            evidence.push(told("Columns", "None yet"));
        }
        for (c, to) in &p.about {
            evidence.push(told("Belongs to", format!("{} says something about the {} in {}", self.named_column(c), inside(&one_of(&t.title)), self.named_column(to))));
        }
        evidence.extend(said.evidence);
        let names: Vec<String> = p.columns.iter().map(|c| self.named_column(c)).collect();
        let title = format!(
            "{}: {}{}",
            capital(&one_of(&t.title)),
            p.title,
            match &names[..] {
                [] => String::new(),
                [a] => format!(" from {a}"),
                [a, b] => format!(" from {a} and {b}"),
                all => format!(" from {} columns", all.len()),
            }
        );
        let spec = Spec {
            iri: Some(p.iri.clone()),
            title: p.title.clone(),
            description: p.description.clone(),
            role: p.role,
            datatype: p.datatype.clone(),
            to: p.range.clone(),
            external: p.external.clone(),
            columns: p.columns.clone(),
            ignore: Some(p.ignore.clone()),
            preferred: p.preferred.clone(),
            about: p.about.iter().cloned().collect(),
        };
        let paid = !self.costly_columns(&p.columns).is_empty();
        let proposal = self.put_forward(
            Finding { key, domain: "shared".into(), title, subject: p.iri.clone(), evidence, columns: vec![], asked: true, more: json!({"of": slug, "property": spec, "paid": paid}) },
            &cs,
            said.head,
            who,
        )?;
        // Who takes a column away does not want to be asked about it again, and the other way round.
        self.choose(|c| {
            had.iter().filter(|x| !p.columns.contains(*x)).for_each(|x| {
                c.declined.insert(decline_key(&p.iri, x));
            });
            p.columns.iter().for_each(|x| {
                c.declined.remove(&decline_key(&p.iri, x));
            });
        })?;
        Ok(proposal)
    }

    /// Takes a property away, with its columns and values. One that only waits is withdrawn.
    pub fn propose_no_property(&self, slug: &str, iri: &str, who: &str) -> Result<Option<Proposal>> {
        let t = self.property_type(slug)?;
        let key = format!("property:{iri}");
        let Some(p) = self.defined_for(&t).into_iter().find(|p| p.iri == iri) else {
            let waits = self.review.find_key(&key).filter(|p| p.status == Status::Pending && p.payload["of"] == slug).ok_or_else(|| anyhow!("{} have no such property", t.title))?;
            self.decide(&waits.id, false, who, Some("Withdrawn".into()), None)?;
            return Ok(None);
        };
        let cs = self.no_property(&p);
        let n = cs.removed.iter().filter(|q| q.predicate.as_str() == iri).count();
        let evidence = vec![told("What goes", format!("The property, {} columns that say it and {} values. The tables stay as they are", p.columns.len(), number(n)))];
        self.put_forward(
            Finding {
                key,
                domain: "shared".into(),
                title: format!("{}: remove {}", capital(&one_of(&t.title)), p.title),
                subject: iri.into(),
                evidence,
                columns: vec![],
                asked: true,
                more: json!({"of": slug, "leaves": true}),
            },
            &cs,
            self.ks.head(),
            who,
        )
        .map(Some)
    }

    pub(super) fn no_property(&self, p: &Defined) -> Changeset {
        let keys = self.listed_keys();
        let v = self.ks.read();
        let mut cs = Changeset::default();
        cs.removed.extend(v.store.about(&p.iri).into_iter().filter(authored));
        cs.removed.extend(mapping::saying(v.store, &p.iri));
        cs.removed.extend(v.store.quads_for_pattern(None, Some(nn(&p.iri).as_ref()), None, None).flatten().filter(authored));
        for s in v.store.subjects(rdf::PREDICATE, &p.iri) {
            cs.removed.extend(v.store.about(&s));
        }
        for (c, to) in &p.about {
            let shared = mapping::properties(v.store, c).iter().any(|x| *x != p.iri && read_defined(v.store, &self.ks.iris, x).is_some_and(|x| x.about.contains(&(c.clone(), to.clone()))));
            if !shared {
                cs.removed.extend(v.store.quads_for_pattern(Some(nn(c).as_ref().into()), Some(inv::ABOUT_COLUMN), Some(nn(to).as_ref().into()), None).flatten());
            }
        }
        for c in &p.columns {
            cs.removed.extend(Self::no_longer_names(v.store, &keys, p, c));
        }
        cs.normalized()
    }

    /// The change of a property as it is right for the graph of now.
    pub(crate) fn property_as_approved(&self, p: &Proposal, whole: Changeset) -> Result<Changeset> {
        let (slug, iri) = (p.payload["of"].as_str().unwrap_or_default(), p.subject.as_str());
        let t = self.property_type(slug)?;
        if p.payload["leaves"] == true {
            let now = self.defined_for(&t).into_iter().find(|x| x.iri == iri).ok_or_else(|| anyhow!("\"{}\": it is gone already; reject this", p.title))?;
            return Ok(self.no_property(&now));
        }
        let spec: Spec = serde_json::from_value(p.payload["property"].clone())?;
        let mut cs = self.definition(&t, &self.check(&t, &spec, &self.defined_for(&t))?);
        // What was read then still holds for the things that are still there.
        let v = self.ks.read();
        let entity = format!("{}entity/", self.ks.iris.base);
        let there = |s: &str| !s.starts_with(&entity) || v.store.known(s);
        let defines = |q: &Quad| matches!(&q.subject, NamedOrBlankNode::NamedNode(n) if n.as_str() == iri) || mapping::assigns(q) || q.predicate == inv::ABOUT_COLUMN;
        cs.added.extend(
            whole
                .added
                .into_iter()
                .filter(|q| !defines(q) && !v.store.contains(q).unwrap_or(false))
                .filter(|q| matches!(&q.subject, NamedOrBlankNode::NamedNode(s) if there(s.as_str())) && !matches!(&q.object, Term::NamedNode(o) if !there(o.as_str()))),
        );
        cs.removed.extend(whole.removed.into_iter().filter(|q| !defines(q) && v.store.contains(q).unwrap_or(false)));
        Ok(cs.normalized())
    }

    /// Adds a column to a property, or takes it away, as its page does.
    pub async fn assign_column(self: &Arc<Self>, slug: &str, property: &str, column: &str, on: bool, about: Option<&str>, paid: bool, who: &str) -> Result<Proposal> {
        let p = self.properties(slug)?.into_iter().find(|p| p.iri == property).ok_or_else(|| anyhow!("there is no such property"))?;
        if p.leaves {
            bail!("\"{}\" waits to be removed. Decide about that in Review first", p.title)
        }
        let mut belongs: BTreeMap<String, String> = p.columns.iter().filter_map(|c| Some((c.column.clone(), c.ways.iter().find(|w| w.on)?.column.clone()))).collect();
        if let Some(a) = about {
            belongs.insert(column.into(), a.into());
        }
        // Who says that a column fits though the other one has zeros in front says that they do
        // not matter. The proposal names it.
        let mut ignore = p.ignore;
        if on && p.fits.iter().any(|f| f.column == column && f.zeros) {
            ignore.push(Ignore::LeadingZeros);
        }
        let mut columns: Vec<String> = p.columns.into_iter().map(|c| c.column).filter(|c| c != column).collect();
        if on {
            columns.push(column.into());
        }
        if !paid && self.property_costs(slug, &columns)? {
            bail!("this reads a source that is paid by use; agree to that first")
        }
        self.propose_property(
            slug,
            Spec {
                iri: Some(p.iri),
                title: p.title,
                description: p.description,
                role: p.role,
                datatype: p.datatype,
                to: p.to.map(|k| k.list),
                external: p.external.map(|e| e.iri),
                ignore: Some(ignore),
                preferred: p.preferred.filter(|c| on || c != column),
                about: belongs,
                columns,
            },
            who,
        )
        .await
    }
}

pub(super) fn as_wanted(p: &Proposal) -> Option<Defined> {
    let s: Spec = serde_json::from_value(p.payload["property"].clone()).ok()?;
    Some(Defined {
        iri: s.iri?,
        title: s.title,
        description: s.description,
        role: s.role,
        datatype: s.datatype,
        range: s.to,
        external: s.external,
        columns: s.columns,
        ignore: s.ignore.unwrap_or_default(),
        preferred: s.preferred,
        about: s.about.into_iter().collect(),
    })
}
