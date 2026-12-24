//! Deciding on proposals and publishing revisions.

use super::*;

impl App {
    /// Decides many proposals at once. Returns how many were decided and what failed.
    pub fn decide_all(&self, ids: &[String], approve: bool, reviewer: &str) -> Result<(usize, Vec<String>)> {
        let mut refused = vec![];
        let mut allowed = ids.to_vec();
        if approve {
            allowed.retain(|id| match self.review.get(id).map(|p| self.may_approve(&p)) {
                Some(Err(e)) => {
                    refused.push(format!("{id}: {e:#}"));
                    false
                }
                _ => true,
            });
        }
        let mut done = self.settle_all(&allowed, approve, reviewer, None)?;
        done.1.extend(refused);
        if !approve {
            for p in ids.iter().filter_map(|id| self.review.get(id)).filter(|p| p.status == Status::Rejected) {
                self.take_back(&p)?;
            }
        }
        self.emit("review");
        Ok(done)
    }

    pub fn decide(&self, id: &str, approve: bool, reviewer: &str, note: Option<String>, link_type: Option<String>) -> Result<Proposal> {
        if approve && let Some(p) = self.review.get(id) {
            self.may_approve(&p)?;
        }
        if let Some(lt) = &link_type {
            if !["exact_match", "close_match", "identity"].contains(&lt.as_str()) {
                bail!("link type must be exact_match, close_match or identity");
            }
            let iris = self.ks.iris.clone();
            self.review.update(id, |p| {
                if p.kind != ProposalKind::ExternalLink {
                    bail!("only external links have a link type");
                }
                p.payload["link_type"] = serde_json::json!(lt);
                let cs = semantics::finalize_link(&iris, p, "pending-review", Some(lt))?;
                let (a, r) = cs.to_nquads();
                p.added = a;
                p.removed = r;
                Ok(())
            })?;
        }
        if let Some(e) = self.settle_all(std::slice::from_ref(&id.to_string()), approve, reviewer, note.as_deref())?.1.pop() {
            bail!("{}", e.trim_start_matches(&format!("{id}: ")));
        }
        let p = self.review.get(id).ok_or_else(|| anyhow!("proposal {id} not found"))?;
        if !approve {
            self.take_back(&p)?;
        }
        self.emit("review");
        Ok(p)
    }

    /// Publishes every approved proposal as one revision: SHACL-validated, written ahead,
    /// applied atomically, then the resolver index is swapped. SQL, SPARQL and MCP all see
    /// the new revision at the same moment.
    pub(crate) fn publish_semantic(&self, cs: Changeset, kind: RevisionKind, who: &str, message: &str, proposals: Vec<String>, expected_head: Option<u64>) -> Result<RevisionMeta> {
        let mut checks = vec![];
        // An owner agreed to each proposal when it was approved.
        let reviewed = !proposals.is_empty();
        let revision = self.ks.publish_checked(cs, kind, who, message, proposals, expected_head, |store, after, cs| {
            if !reviewed {
                self.may_change(store, cs.added.iter().chain(&cs.removed))?;
            }
            checks = self.check_publication(store, after, cs)?;
            Ok(())
        })?;
        for (rule, result) in checks {
            self.set_rule_status(&rule.iri, revision.number, result.map(|c| (c.violations, c.columns, c.sample)), 0.0);
        }
        Ok(revision)
    }

    /// The checks a publication of these statements would have to pass.
    pub(crate) fn check_statements(&self, cs: Changeset) -> Result<()> {
        self.ks.check_only(cs, |store, after, cs| self.check_publication(store, after, cs).map(drop))
    }

    pub(super) fn check_publication(
        &self,
        store: &invariant_semantic::oxigraph::store::Store,
        after: &invariant_semantic::oxigraph::store::Transaction<'_>,
        cs: &Changeset,
    ) -> Result<Vec<(invariant_semantic::rules::RuleInfo, Result<invariant_semantic::rules::CheckResult, String>)>> {
        shacl::check_changeset(store, &self.ks.iris, cs)?;
        // Graph rules are evaluated against the revision as it would be; blocking ones stop it.
        let checks = invariant_semantic::rules::check_changeset(store, after, &self.ks.iris, cs)?;
        let blocked: Vec<String> = checks
            .iter()
            .filter(|(r, res)| r.severity == "block" && res.as_ref().map(|c| c.violations > 0).unwrap_or(true))
            .map(|(r, res)| match res {
                Ok(c) => format!("\"{}\" ({} violation(s))", r.title, c.violations),
                Err(e) => format!("\"{}\" (check failed: {e})", r.title),
            })
            .collect();
        if !blocked.is_empty() {
            bail!("blocked by rule {}", blocked.join(", "));
        }
        Ok(checks)
    }

    pub async fn publish(self: &Arc<Self>, reviewer: &str, message: Option<String>) -> Result<RevisionMeta> {
        self.publish_only(reviewer, message, None).await
    }

    /// Approves and publishes one change in a single step, for someone who may do both. What
    /// cannot be published is withdrawn, so that it can be corrected and sent again.
    pub async fn publish_now(self: &Arc<Self>, id: &str, who: &str) -> Result<RevisionMeta> {
        let p = self.review.get(id).ok_or_else(|| anyhow!("proposal {id} not found"))?;
        match p.status {
            Status::Pending => drop(self.decide(id, true, who, None, None)?),
            Status::Approved => {}
            _ => bail!("\"{}\" was already published; nothing changed", p.title),
        }
        let only = [p.id];
        let done = self.publish_only(who, Some(p.title), Some(&only)).await;
        if done.is_err() {
            self.review.supersede(&only, "could not be published")?;
            self.emit("review");
        }
        done
    }

    /// The version now of the page a proposal edits.
    pub(crate) fn page_version(&self, p: &Proposal) -> String {
        let v = self.ks.read();
        if p.kind == ProposalKind::SemanticResource {
            return invariant_semantic::edits::version(v.store, &self.ks.iris, &p.subject);
        }
        let quads = if p.kind == ProposalKind::Knowledge {
            invariant_semantic::pages::page_snapshot(v.store, &self.ks.iris, &p.subject)
        } else {
            invariant_semantic::pages::asset_quads(v.store, &self.ks.iris, &p.subject)
        };
        invariant_semantic::pages::fingerprint(&quads)
    }

    /// Publishes just the named approved proposals, leaving other approvals waiting. `None`
    /// publishes everything that is approved.
    pub(crate) async fn publish_only(self: &Arc<Self>, reviewer: &str, message: Option<String>, only: Option<&[String]>) -> Result<RevisionMeta> {
        let mut approved = self.review.approved_unpublished();
        if let Some(only) = only {
            approved.retain(|p| only.contains(&p.id));
        }
        if approved.is_empty() {
            bail!("nothing approved to publish");
        }
        // How entities belong together follows from which there are: it is worked out again after
        // them, and looked at then.
        if approved.iter().any(|p| p.payload["slug"].is_string())
            && let Some(i) = approved.iter().position(|p| p.key == crate::waiting::RELATIONS)
        {
            self.review.reopen(std::slice::from_ref(&approved.remove(i).id))?;
        }
        // What belongs to a domain is worked out when it is published, each change on its own.
        let (mut domains, approved): (Vec<Proposal>, Vec<Proposal>) = approved.into_iter().partition(|p| p.kind == ProposalKind::Domain);
        domains.sort_by(|a, b| a.id.cmp(&b.id));
        for p in &domains {
            self.apply_domain(p, p.reviewed_by.as_deref().unwrap_or(reviewer)).await?;
        }
        if approved.is_empty() {
            self.emit("review");
            return self.ks.revisions().pop().ok_or_else(|| anyhow!("nothing is published"));
        }
        let _pipeline = self.pipeline.lock().await;
        let expected_head = self.ks.head();
        // Nothing is published that was not agreed to, as it says now.
        for p in &approved {
            self.approved_as_it_is(p)?;
        }
        let Compiled { cs, ids, new_bindings, unread, switched_off, approved } = self.compile(&approved, reviewer)?;
        let n = approved.len();
        let msg = message.unwrap_or_else(|| {
            let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
            for p in &approved {
                *kinds.entry(p.kind.title()).or_default() += 1;
            }
            format!("Published {n} approved change(s): {}", kinds.iter().map(|(k, v)| format!("{v} {}", k.to_lowercase())).collect::<Vec<_>>().join(", "))
        });
        let moved: Vec<Quad> = cs.added.iter().filter(|q| q.predicate == vocab::dct::IS_REPLACED_BY).cloned().collect();
        let rev = self.publish_semantic(cs, RevisionKind::Publish, reviewer, &msg, ids.clone(), Some(expected_head))?;
        self.review.mark_published(&ids, rev.number)?;
        self.retire_moved(&moved)?;
        // A column switched off (or on again) makes earlier decisions about it history, so
        // that the same proposals can be made again later.
        let read: HashSet<String> = approved.iter().filter(|p| p.kind == ProposalKind::Entities).flat_map(|p| columns_of(p)).map(str::to_string).collect();
        let switched_on: HashSet<String> = new_bindings.iter().chain(&unread).chain(&read).cloned().collect();
        let retired: Vec<String> = self
            .review
            .list()
            .iter()
            .filter(|p| !ids.contains(&p.id) || (p.kind != ProposalKind::Unbinding && of_column(p, &switched_off)))
            .filter(|p| p.kind != ProposalKind::Entities)
            .filter(|p| {
                (of_column(p, &read) && matches!(p.status, Status::Pending | Status::Approved))
                    || (of_column(p, &switched_off) && p.status != invariant_semantic::review::Status::Rejected)
                    || (p.kind == ProposalKind::Unbinding && p.status == invariant_semantic::review::Status::Published && of_column(p, &switched_on))
            })
            .map(|p| p.id.clone())
            .collect();
        self.review.supersede(&retired, "replaced by the column's switch")?;
        for p in &approved {
            match p.kind {
                ProposalKind::Names => self.protect(&serde_json::from_value::<Vec<_>>(p.payload["changes"].clone()).unwrap_or_default())?,
                ProposalKind::Entities => {
                    if let (Some(slug), Some(at)) = (p.payload["slug"].as_str(), p.payload["at"].as_str()) {
                        self.mark_found_published(slug, at)
                    }
                }
                _ => {}
            }
        }
        self.refresh_values()?;
        self.log("revision", format!("Revision {}: {msg}", rev.number));
        let _ = self.events.send(serde_json::json!({"type": "published", "revision": rev.number}));
        if !unread.is_empty() {
            let app = self.clone();
            // Newly approved fields are extracted right away (selective extraction).
            if let Err(e) = app.extract(Some(&unread)).await {
                self.log("error", format!("Extraction after publish failed: {e:#}"));
            }
        }
        self.follow_up(&approved);
        self.emit("review");
        Ok(rev)
    }

    /// The statements that publishing these proposals adds and takes away. Publishing and the
    /// check before an approval both work it out here, so that what is checked is what is
    /// published.
    pub(crate) fn compile(&self, approved: &[Proposal], reviewer: &str) -> Result<Compiled> {
        let approved: Vec<Proposal> = approved.iter().map(|p| self.as_approved(p)).collect::<Result<_>>()?;
        let iris = self.ks.iris.clone();
        let mut cs = Changeset::default();
        let mut ids = vec![];
        let (mut new_bindings, mut unread) = (vec![], vec![]);
        // Values read a moment ago, with the proposal itself, are not read again.
        let fresh =
            |p: &Proposal| p.payload["collected"].as_str().and_then(|at| at.parse::<chrono::DateTime<chrono::Utc>>().ok()).is_some_and(|at| chrono::Utc::now() - at < chrono::Duration::minutes(10));
        let switched_off: HashSet<String> = approved.iter().filter(|p| p.kind == ProposalKind::Unbinding).filter_map(|p| p.payload["column"].as_str().map(str::to_string)).collect();
        let mut edited = HashSet::new();
        for p in &approved {
            if let Some(expected) = p.payload["lists_version"].as_str() {
                let lists: Vec<String> = p.payload["replaces"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
                if invariant_semantic::things::list_version(self.ks.read().store, &lists) != expected {
                    // Superseded, so that discovery proposes it again as things are now.
                    self.review.supersede(std::slice::from_ref(&p.id), "its dictionaries changed")?;
                    self.emit("review");
                    bail!("\"{}\": a dictionary it replaces changed after this was written. It was taken back; process the source again for a new proposal", p.title);
                }
            }
            // A new class or entity is based on nothing; an edit of one names its version.
            if matches!(p.kind, ProposalKind::Knowledge | ProposalKind::AssetPage) || p.kind == ProposalKind::SemanticResource && p.payload["expected"].is_string() {
                if !edited.insert((p.kind, p.subject.clone())) {
                    bail!("two approved edits change the same thing; reject one before publishing");
                }
                if p.payload["field_edit"] != true && !p.changeset()?.removed.is_empty() {
                    bail!("{} uses the old page editor; reject it and submit the edit again to preserve existing statements", p.title);
                }
                let expected = p.payload["expected"].as_str().ok_or_else(|| anyhow!("page proposal has no base version"))?;
                if expected != self.page_version(p) {
                    bail!("\"{}\": it changed after this proposal was written; reject it and edit again", p.title);
                }
            }
        }
        let mut glossary_definitions = HashSet::new();
        for p in &approved {
            let who = p.reviewed_by.as_deref().unwrap_or(reviewer);
            // Mappings approved for a column that this same revision switches off are dropped.
            if !matches!(p.kind, ProposalKind::Unbinding | ProposalKind::Entities) && of_column(p, &switched_off) {
                continue;
            }
            let mut part = match p.kind {
                // Read again now: mappings may have been added since the switch was flipped.
                ProposalKind::Unbinding => Changeset { added: vec![], removed: self.entity_matching_quads(p.payload["column"].as_str().unwrap_or_default()) },
                ProposalKind::ExternalLink => semantics::finalize_link(&iris, p, who, p.payload["link_type"].as_str())?,
                ProposalKind::WorldLinks => self.finalize_links(p, who)?,
                _ => semantics::attribute(&iris, p, who)?,
            };
            for column in p.payload["attributes"].as_array().into_iter().flatten().filter_map(|c| c.as_str()) {
                part.removed.extend(self.entity_matching_quads(column));
            }
            if p.kind == ProposalKind::SemanticResource {
                let view = self.ks.read();
                invariant_semantic::ontology::validate_references(view.store, &part, &p.subject)?;
            }
            if p.kind == ProposalKind::Metric {
                let view = self.ks.read();
                if part.removed.iter().any(|q| !view.store.contains(q).unwrap_or(false)) {
                    bail!("\"{}\": the metric changed after this proposal was written; reject it and propose again", p.title);
                }
                if p.payload["new_concept"] == true && (view.store.known(&p.object) || !glossary_definitions.insert(p.object.clone())) {
                    bail!("\"{}\": the term has a concept page by now; reject this and choose that page", p.title);
                }
            }
            if matches!(p.kind, ProposalKind::Knowledge | ProposalKind::ConceptMatch) {
                let view = self.ks.read();
                let concept_iri = if p.kind == ProposalKind::ConceptMatch { &p.object } else { &p.subject };
                let adds_class = part.added.iter().any(|q| {
                    q.predicate == vocab::rdf::TYPE && q.object == Term::NamedNode(vocab::owl::CLASS.into_owned()) && matches!(&q.subject, NamedOrBlankNode::NamedNode(n) if n.as_str() == concept_iri)
                });
                if adds_class && (p.kind == ProposalKind::ConceptMatch || !view.store.is_a(concept_iri, vocab::owl::CLASS)) {
                    bail!("{} automatically creates a class. Reject this older proposal and recreate it as a glossary term.", p.title);
                }
                let defines_page = part.added.iter().any(|q| q.predicate == vocab::rdf::TYPE && q.object == Term::NamedNode(vocab::skos::CONCEPT.into_owned()));
                if defines_page && !glossary_definitions.insert(concept_iri.clone()) {
                    bail!("two approved proposals define {concept_iri}; publish one definition at a time");
                }
                if p.kind == ProposalKind::ConceptMatch && defines_page && view.store.known(concept_iri) {
                    bail!("{concept_iri} now has a published definition. Reject this proposal and run discovery again.");
                }
            }
            if matches!(p.kind, ProposalKind::CodeListBinding | ProposalKind::EntitySet) {
                if part.added.iter().any(|q| q.predicate == vocab::rdf::TYPE && q.object == Term::NamedNode(vocab::owl::OBJECT_PROPERTY.into_owned())) {
                    bail!("{} automatically creates a property. Reject this older proposal and configure entity matching again.", p.title);
                }
                if let Some(things) = p.payload["things"].as_bool() {
                    let title = p.payload["set_title"].as_str().map_or_else(|| invariant_semantic::rules::label_of(self.ks.read().store, &p.object), str::to_string);
                    let more = self.things_changeset(&p.object, &title, things, &part.added).0;
                    part.extend(more);
                }
                let columns = columns_of(p).into_iter().map(str::to_string);
                if fresh(p) { new_bindings.extend(columns) } else { unread.extend(columns) }
            }
            cs.extend(part);
            ids.push(p.id.clone());
        }
        Ok(Compiled { cs, ids, new_bindings, unread, switched_off, approved })
    }

    pub fn rollback(&self, target: u64, who: &str) -> Result<RevisionMeta> {
        self.rollback_as(target, who, Sees::All)
    }

    /// The same for somebody who may not read everything: what is protected from them stays so.
    pub fn rollback_as(&self, target: u64, who: &str, sees: Sees) -> Result<RevisionMeta> {
        let closed = self.closed_to(sees);
        let mut checks = vec![];
        let rev = self.ks.rollback_checked(target, who, |store, after, cs| {
            if let Some(column) = changes_protection(&closed, cs.added.iter().chain(&cs.removed)) {
                bail!("revision {target} is from before {column} was protected from you; an administrator can go back to it");
            }
            self.may_change(store, cs.added.iter().chain(&cs.removed))?;
            checks = self.check_publication(store, after, cs)?;
            Ok(())
        })?;
        for (rule, result) in checks {
            self.set_rule_status(&rule.iri, rev.number, result.map(|c| (c.violations, c.columns, c.sample)), 0.0);
        }
        let n = self.review.mark_rolled_back(target)?;
        self.refresh_values()?;
        self.log("revision", format!("Revision {}: rolled back to revision {target} ({n} proposals superseded)", rev.number));
        let _ = self.events.send(serde_json::json!({"type": "published", "revision": rev.number}));
        Ok(rev)
    }

    /// The same as [`App::import_rdf`] for somebody who may not read everything.
    pub fn import_rdf_as(&self, quads: Vec<Quad>, who: &str, message: &str, sees: Sees) -> Result<RevisionMeta> {
        if let Some(column) = changes_protection(&self.closed_to(sees), quads.iter()) {
            bail!("this would change who may read {column}, which is protected from you");
        }
        self.import_rdf(quads, who, message)
    }

    /// Imports RDF (for example an export from another instance) as one revision.
    pub fn import_rdf(&self, quads: Vec<Quad>, who: &str, message: &str) -> Result<RevisionMeta> {
        let system = format!("{}graph/system/", self.ks.iris.base);
        let shapes = GraphName::NamedNode(self.ks.iris.graph(Layer::Rules, "shapes"));
        let active_shapes = GraphName::NamedNode(shacl::active_shapes_graph(&self.ks.iris));
        let mut blank_nodes = HashMap::new();
        let rename = |map: &mut HashMap<BlankNode, BlankNode>, blank: BlankNode| map.entry(blank).or_default().clone();
        fn inside(t: Term, rename: &mut impl FnMut(BlankNode) -> BlankNode) -> Term {
            match t {
                Term::BlankNode(b) => rename(b).into(),
                Term::Triple(t) => {
                    let subject = match t.subject {
                        NamedOrBlankNode::BlankNode(b) => rename(b).into(),
                        named => named,
                    };
                    Triple::new(subject, t.predicate, inside(t.object, rename)).into()
                }
                other => other,
            }
        }
        let mut added = Vec::with_capacity(quads.len());
        {
            let view = self.ks.read();
            let (own, quads): (Vec<Quad>, Vec<Quad>) = quads.into_iter().partition(|q| q.graph_name == shapes || q.graph_name == active_shapes);
            // The checks of this server come back with each full export. Only their blank nodes have other names.
            if !shacl::has_all(view.store, &own) {
                bail!("the file has other checks (SHACL shapes) than this server, and an import does not change them. Set them in Conformance, or restore an archive of everything");
            }
            for mut q in quads {
                if matches!(&q.graph_name, GraphName::NamedNode(g) if g.as_str().starts_with(&system)) {
                    bail!("imports cannot write to Invariant's system graphs");
                }
                if let NamedOrBlankNode::BlankNode(b) = q.subject {
                    q.subject = rename(&mut blank_nodes, b).into();
                }
                q.object = inside(q.object, &mut |b| rename(&mut blank_nodes, b));
                if let GraphName::BlankNode(b) = q.graph_name {
                    q.graph_name = rename(&mut blank_nodes, b).into();
                }
                added.push(q);
            }
        }
        let cs = Changeset { added, removed: vec![] };
        let rev = self.publish_semantic(cs, RevisionKind::Import, who, message, vec![], None)?;
        self.refresh_values()?;
        self.log("revision", format!("Revision {}: {message} (+{})", rev.number, rev.added));
        Ok(rev)
    }

    /// Activate a local SHACL Core profile as a single validated revision.
    pub fn replace_shapes(&self, turtle: &[u8], who: &str) -> Result<RevisionMeta> {
        use invariant_semantic::oxigraph::io::{RdfFormat, RdfParser};

        let iris = &self.ks.iris;
        let graph = shacl::active_shapes_graph(iris);
        let added = RdfParser::from_format(RdfFormat::Turtle)
            .with_base_iri(&iris.base)?
            .with_default_graph(graph.clone())
            .rename_blank_nodes()
            .for_reader(turtle)
            .collect::<Result<Vec<_>, _>>()
            .context("reading SHACL Core Turtle")?;
        shacl::check_shape_vocabulary(&added)?;
        let reserved = format!("{}ontology/shapes#", iris.base);
        if added.iter().any(|q| matches!(&q.subject, NamedOrBlankNode::NamedNode(n) if n.as_str().starts_with(&reserved))) {
            bail!("custom shapes cannot redefine Invariant's bundled shapes");
        }
        let (head, removed) = {
            let view = self.ks.read();
            let removed = view.store.quads_for_pattern(None, None, None, Some(graph.as_ref().into())).collect::<Result<Vec<_>, _>>()?;
            (view.head, removed)
        };
        let cs = Changeset { added, removed };
        let revision = self.publish_semantic(cs, RevisionKind::Publish, who, "Replace active SHACL Core shapes", vec![], Some(head))?;
        self.resolver.rebuild(&self.ks);
        self.log("revision", format!("Revision {}: replaced active SHACL Core shapes", revision.number));
        self.emit("published");
        Ok(revision)
    }
}

/// The first of the columns, by IRI, whose protection is decided in one of these quads. What a
/// source says of itself is no decision.
pub(super) fn changes_protection<'a>(closed: &HashMap<String, String>, mut quads: impl Iterator<Item = &'a Quad>) -> Option<String> {
    if closed.is_empty() {
        return None;
    }
    quads.find_map(|q| match &q.subject {
        NamedOrBlankNode::NamedNode(s) if q.predicate.as_ref() == inv::SENSITIVITY && !q.graph_name.to_string().contains("/graph/sources/") => closed.get(s.as_str()).cloned(),
        _ => None,
    })
}
