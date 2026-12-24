//! Discovery, extraction and maintenance.

use super::*;

impl App {
    /// After a revision: a fresh lookup index, and in Review exactly the observed values that
    /// still have no meaning. A value someone chose to leave open is not asked about again.
    pub(crate) fn refresh_values(&self) -> Result<()> {
        self.resolver.rebuild(&self.ks);
        let idx = self.resolver.get();
        let mut open = vec![];
        for column in self.bound_columns() {
            let Some(col) = semantics::column_ref_from_iri(&self.ks.iris, &column) else { continue };
            let values = self.observed_values(&column).into_iter().map(|(_, value, n)| (value, n)).collect::<Vec<_>>();
            open.extend(semantics::open_value_proposals(&self.ks.iris, &idx, &col, &values, &self.domain_of(&col.table)));
        }
        let keys: HashSet<&str> = open.iter().map(|p| p.key.as_str()).collect();
        let answered: Vec<String> = self
            .review
            .list()
            .into_iter()
            .filter(|p| p.kind == ProposalKind::Ambiguity && p.key.starts_with("map:") && p.status == Status::Pending && !keys.contains(p.key.as_str()))
            .map(|p| p.id)
            .collect();
        if !answered.is_empty() {
            self.review.supersede(&answered, "answered")?;
        }
        open.retain(|p| self.review.find_key(&p.key).is_none_or(|old| old.status != Status::Rejected));
        self.review.submit(open)?;
        self.emit("review");
        Ok(())
    }

    /// The distinct values recorded for a column: observation, value and number of rows.
    pub(crate) fn observed_values(&self, column: &str) -> Vec<(String, String, i64)> {
        let v = self.ks.read();
        let mut out: Vec<(String, String, i64)> = v
            .store
            .subjects(inv::FIELD, column)
            .into_iter()
            .filter_map(|o| {
                let value = v.store.text(&o, inv::VALUE)?;
                let rows = v.store.text(&o, inv::OCCURRENCES).and_then(|n| n.parse().ok()).unwrap_or(0);
                Some((o, value, rows))
            })
            .collect();
        out.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));
        out.dedup();
        out
    }

    /// Reads the structure of one source again: publish what changed, raise schema-change
    /// proposals for affected mappings, then propose concepts and code-list bindings.
    pub async fn discover(self: &Arc<Self>, id: &str) -> Result<serde_json::Value> {
        let _g = self.pipeline.lock().await;
        let st = self.connect_only(id, false).await?;
        if !st.connected {
            bail!("{}", st.error.unwrap_or_else(|| "not connected".into()));
        }
        let meta = self.source_meta(id).ok_or_else(|| anyhow!("no metadata for {id}"))?;
        let iris = self.ks.iris.clone();
        let n_schema = self.publish_structure(id, true)?;
        // Concepts across all sources and bindings for this source.
        let all = self.metas();
        let domain_of = |t: &TableRef| self.domain_of(t);
        let concepts = {
            let view = self.ks.read();
            semantics::concept_proposals(&iris, view.store, &all, &domain_of)
        };
        // A person reads each of them, so some at a time. Those that are waiting or were decided do not
        // keep the others back.
        let asked: HashSet<String> = self.review.list().into_iter().filter(|p| p.kind == ProposalKind::ConceptMatch).map(|p| p.key).collect();
        let (known, new): (Vec<Proposal>, Vec<Proposal>) = concepts.into_iter().partition(|p| asked.contains(&p.key));
        let later = new.len().saturating_sub(CONCEPTS);
        let n_concepts = self.review.submit(known.into_iter().chain(new.into_iter().take(CONCEPTS)).collect())?.len();
        if later > 0 {
            self.log("discovery", format!("{id}: {later} more concepts can be suggested. They come the next time this source is read"));
        }
        // Looking for dictionaries reads each column of each table in full. Where that costs money a
        // person switches a dictionary on for the columns that need one.
        let looks = !paid(&meta.kind);
        let profiles = if looks { self.profile(&meta).await } else { vec![] };
        let schemes = self.schemes();
        let bindings = semantics::binding_proposals(&iris, &schemes, &profiles, &domain_of, &|c, list| self.looks_like(c, list));
        let bound: HashSet<String> = self.bound_columns().into_iter().collect();
        // A column that is matched, already waiting, or declined by a person is left alone.
        let mut settled: HashSet<String> = bound.clone();
        settled.extend(self.declined_columns());
        settled.extend(self.waiting_columns().into_keys());
        let bindings: Vec<Proposal> = bindings.into_iter().filter(|p| !settled.contains(p.payload["column"].as_str().unwrap_or(""))).collect();
        let n_bind = self.review.submit(bindings)?.len();
        // Small code-like columns that match no known list may hold entities of their own.
        let mut taken: HashSet<String> = settled;
        taken.extend(self.review.list().iter().filter(|p| matches!(p.kind, ProposalKind::CodeListBinding | ProposalKind::EntitySet)).filter_map(|p| p.payload["column"].as_str().map(str::to_string)));
        let tables: Vec<TableRef> = meta.tables.iter().filter(|_| looks).map(|t| t.table.clone()).collect();
        let sets = self.entity_set_candidates(&tables, &taken).await;
        let n_sets = self.review.submit(sets)?.len() + if looks { self.suggest_lists(id).await? } else { 0 };
        self.log("discovery", format!("{id}: {} tables; {n_concepts} concept, {n_bind} binding, {n_schema} schema-change proposals, {n_sets} new entity set candidates", meta.tables.len()));
        self.emit("review");
        Ok(
            serde_json::json!({"source": id, "tables": meta.tables.len(), "concept_proposals": n_concepts, "concepts_later": later, "binding_proposals": n_bind, "schema_change_proposals": n_schema, "entity_set_proposals": n_sets, "revision": self.ks.head()}),
        )
    }

    /// Bounded profiling of eligible fields for binding evidence. Values are kept in the
    /// proposal only, never in the graph.
    pub(super) async fn profile(&self, meta: &SourceMeta) -> Vec<ValueSample> {
        let Some(src) = self.engine.source(&meta.id) else { return vec![] };
        let mut out = vec![];
        for t in &meta.tables {
            if t.is_computed() {
                continue;
            }
            for c in &t.columns {
                if extraction_decision(t, c, &self.policy) != ExtractionDecision::Extract {
                    continue;
                }
                if let Ok(s) = src.distinct_values(&t.column_ref(&c.name), 50).await {
                    if s.truncated {
                        continue; // more than 50 distinct values: not a code field
                    }
                    out.push(s);
                }
            }
        }
        out
    }

    pub fn bound_columns(&self) -> Vec<String> {
        let v = self.ks.read();
        v.store.quads_for_pattern(None, Some(inv::USES_CODE_LIST), None, None).flatten().filter_map(subject_of).collect()
    }

    pub(super) fn schema_change_proposals(&self, meta: &SourceMeta, cs: &Changeset, vanished: &[(String, Vec<Quad>)]) -> Vec<Proposal> {
        let bound: HashSet<String> = self.bound_columns().into_iter().collect();
        let mut out = vec![];
        let changed_type: BTreeSet<String> = cs.added.iter().filter(|q| q.predicate.as_ref() == inv::DATA_TYPE).filter_map(|q| subject_of(q.clone())).filter(|c| bound.contains(c)).collect();
        for (col, mapping) in vanished {
            // Retract the binding and every mapping of the vanished field.
            let retract = Changeset { added: vec![], removed: mapping.clone() };
            let mut p = Proposal::new(
                ProposalKind::SchemaChange,
                format!("schema:removed:{col}"),
                "shared",
                format!("Column {} was removed at the source", col.rsplit('/').next().unwrap_or(col)),
                col.clone(),
                String::new(),
                0.9,
                vec![Evidence { label: "Detected".into(), detail: format!("{} no longer reports this column; {} quads depend on it", meta.id, retract.removed.len()), weight: 0.9 }],
                &retract,
            );
            // Someone who chose to keep the mapping is not asked again on every connection.
            if self.review.find_key(&p.key).is_some_and(|old| old.status == Status::Rejected && old.removed == p.removed) {
                continue;
            }
            p.flags.push("affects mappings".into());
            out.push(p);
        }
        for col in changed_type {
            out.push(Proposal::new(
                ProposalKind::SchemaChange,
                format!(
                    "schema:type:{col}:{}",
                    cs.added.iter().find(|q| q.subject.to_string().contains(&col) && q.predicate.as_ref() == inv::DATA_TYPE).map(|q| q.object.to_string()).unwrap_or_default()
                ),
                "shared",
                format!("Type of bound column {} changed", col.rsplit('/').next().unwrap_or(&col)),
                col.clone(),
                String::new(),
                0.5,
                vec![Evidence { label: "Review".into(), detail: "The code-list binding may no longer hold. Approving keeps it; rejecting has no effect on the graph.".into(), weight: 0.5 }],
                &Changeset::default(),
            ));
        }
        out
    }

    /// Reads the different values of approved fields and publishes them as observations. What they denote follows from the column's dictionary in
    /// the same revision; only values it does not explain are put up for review.
    /// `only` limits the work to the given columns (incremental reprocessing).
    pub async fn extract(self: &Arc<Self>, only: Option<&[String]>) -> Result<serde_json::Value> {
        let iris = self.ks.iris.clone();
        let bound = self.bound_columns();
        let mut extracted = 0;
        let mut skipped_unchanged = 0;
        let mut proposals = 0;
        let waiting = |app: &App| app.proposals_of(Some(ProposalKind::Ambiguity), Some(Status::Pending)).len();
        let before = waiting(self);
        for col_iri in bound {
            if let Some(o) = only
                && !o.contains(&col_iri)
            {
                continue;
            }
            let Some(col) = semantics::column_ref_from_iri(&iris, &col_iri) else { continue };
            let Some(src) = self.engine.source(&col.table.source) else { continue };
            // A previously approved binding must not bypass the current table selection.
            let Some(meta) = self.source_meta(&col.table.source) else { continue };
            let Some(table) = meta.tables.iter().find(|t| t.table == col.table) else { continue };
            let Some(column) = table.column(&col.column) else { continue };
            if let ExtractionDecision::SkipSensitive { .. } = extraction_decision(table, column, &self.policy) {
                self.log("policy", format!("Skipped {}: sensitive field", col.display()));
                continue;
            }
            let sample = src.distinct_values(&col, invariant_query::limits::values()).await.with_context(|| format!("extracting {}", col.display()))?;
            if sample.truncated {
                self.log("policy", format!("{} was not read again: it has more different values than fit into the memory of this server. What is known stays", col.display()));
                continue;
            }
            let fp = semantics::value_fingerprint(&sample);
            let domain = self.domain_of(&col.table);
            let pg = iris.graph(Layer::Sources, &col.table.source);
            let current_fp = {
                let v = self.ks.read();
                let n = NamedNode::new_unchecked(col_iri.clone());
                v.store
                    .quads_for_pattern(Some(n.as_ref().into()), Some(inv::FINGERPRINT), None, Some(pg.as_ref().into()))
                    .flatten()
                    .find_map(|q| if let Term::Literal(l) = q.object { Some(l.value().to_string()) } else { None })
            };
            let mut cs = semantics::extraction_changeset(&iris, &sample, &domain);
            // Replace observation counts that changed; drop values that vanished.
            let mg = iris.graph(Layer::Mappings, &domain);
            let present: HashSet<String> = sample.values.iter().map(|(v, _)| iris.field_value(&col, v).into_string()).collect();
            let mut vanished = vec![];
            {
                let v = self.ks.read();
                let n = NamedNode::new_unchecked(col_iri.clone());
                for q in v.store.quads_for_pattern(None, Some(inv::FIELD), Some(n.as_ref().into()), Some(mg.as_ref().into())).flatten() {
                    let fv = q.subject;
                    for oq in v.store.quads_for_pattern(Some(fv.as_ref()), Some(inv::OCCURRENCES), None, Some(mg.as_ref().into())).flatten() {
                        cs.removed.push(oq);
                    }
                    if let NamedOrBlankNode::NamedNode(fvn) = &fv
                        && !present.contains(fvn.as_str())
                    {
                        // Nobody decided anything about this value: the observation just ends.
                        // With an exception, a reviewer sees it go.
                        if v.store.iri(fvn.as_str(), inv::EXCLUDED_FROM).is_none() && (v.store.iri(fvn.as_str(), inv::DENOTES).is_none() || v.store.iri(fvn.as_str(), inv::MATCHED_IN).is_some()) {
                            cs.removed.extend(v.store.about(fvn.as_str()));
                        } else {
                            vanished.push(fvn.as_str().to_string());
                        }
                    }
                }
                cs.removed.extend(v.store.quads_for_pattern(Some(n.as_ref().into()), Some(inv::FINGERPRINT), None, Some(pg.as_ref().into())).flatten());
            }
            cs.add(NamedNode::new_unchecked(col_iri.clone()), inv::FINGERPRINT.into_owned(), Literal::new_simple_literal(&fp), &pg);
            if current_fp.as_deref() == Some(fp.as_str()) && only.is_none() {
                skipped_unchanged += 1;
            }
            let rev = self.publish_semantic(
                cs,
                RevisionKind::Discovery,
                &format!("process:extraction:{}", col.table.source),
                &format!("Extracted {} distinct values from {}", sample.values.len(), col.display()),
                vec![],
                None,
            )?;
            if rev.added + rev.removed > 0 {
                extracted += 1;
            }
            for fv in vanished {
                let value = fv.rsplit("/value/").next().map(vocab::dec).unwrap_or_default();
                let v = self.ks.read();
                let n = NamedNode::new_unchecked(fv.clone());
                let mut retract = Changeset::default();
                retract.removed.extend(v.store.about(n.as_str()));
                retract.removed.extend(v.store.subjects(rdf::SUBJECT, n.as_str()).iter().flat_map(|m| v.store.about(m)));
                let p = Proposal::new(
                    ProposalKind::StaleLink,
                    format!("stale:{fv}"),
                    &domain,
                    format!("\"{value}\" no longer occurs in {}", col.column),
                    fv.clone(),
                    String::new(),
                    0.8,
                    vec![Evidence {
                        label: "Detected".into(),
                        detail: format!("The value is absent from {}; approving retracts it and the column's exception for it ({} statements).", col.display(), retract.removed.len()),
                        weight: 0.8,
                    }],
                    &retract,
                );
                proposals += self.review.submit(vec![p])?.len();
            }
        }
        self.refresh_values()?;
        proposals += waiting(self).saturating_sub(before);
        if extracted + proposals > 0 {
            self.log("extraction", format!("Extracted {extracted} field(s); {proposals} new value(s) for review"));
        }
        self.emit("review");
        Ok(serde_json::json!({"fields_extracted": extracted, "unchanged": skipped_unchanged, "proposals": proposals, "revision": self.ks.head()}))
    }

    /// Re-runs discovery and extraction everywhere; only changed fields re-map.
    pub async fn maintain(self: &Arc<Self>) -> Result<serde_json::Value> {
        let ids: Vec<String> = self.configs.read().iter().map(|c| c.id.clone()).collect();
        let mut out = vec![];
        for id in &ids {
            match self.discover(id).await {
                Ok(v) => out.push(v),
                Err(e) => self.log("error", format!("Maintenance of {id} failed: {e:#}")),
            }
        }
        self.forget_versions().await?;
        let ex = self.extract(None).await?;
        let stale = self.check_stale_links()?;
        let rules = self.check_rules()?;
        Ok(serde_json::json!({"sources": out, "extraction": ex, "stale_links": stale, "rules_checked": rules.len()}))
    }

    /// Links whose reference copy no longer describes the target are flagged for review.
    pub fn check_stale_links(&self) -> Result<usize> {
        let v = self.ks.read();
        let mut props = vec![];
        for q in v.store.quads_for_pattern(None, Some(rdf::OBJECT), None, None).flatten() {
            let Term::NamedNode(t) = &q.object else { continue };
            let NamedOrBlankNode::NamedNode(link) = &q.subject else { continue };
            if !v.store.is_a(link.as_str(), inv::LINK_ASSERTION) {
                continue;
            }
            let described = v.store.quads_for_pattern(Some(t.as_ref().into()), None, None, None).next().is_some();
            if !described {
                let a = q.subject.clone();
                let retract = Changeset { added: vec![], removed: v.store.quads_for_pattern(Some(a.as_ref()), None, None, None).flatten().collect() };
                props.push(Proposal::new(
                    ProposalKind::StaleLink,
                    format!("stale-link:{}", a),
                    "shared",
                    format!("Link target {} is missing from the reference copy", t.as_str()),
                    a.to_string(),
                    t.as_str().to_string(),
                    0.7,
                    vec![Evidence { label: "Detected".into(), detail: "The local reference copy no longer describes this resource. Refresh the reference or retract the link.".into(), weight: 0.7 }],
                    &retract,
                ));
            }
        }
        drop(v);
        Ok(self.review.submit(props)?.len())
    }
}

/// Whether a proposal is about one of these columns.
pub(super) fn of_column(p: &Proposal, columns: &HashSet<String>) -> bool {
    columns_of(p).into_iter().chain(p.payload["field"].as_str()).any(|c| columns.contains(c))
}
