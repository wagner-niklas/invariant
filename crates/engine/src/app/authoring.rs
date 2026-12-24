//! What people write: aliases, views, metrics, rules and pages.

use super::*;

impl App {
    pub fn propose_alias(&self, entity: &str, alias: &str, lang: &str, by: &str) -> Result<Proposal> {
        let v = self.ks.read();
        let idx = self.resolver.get();
        let p = semantics::alias_proposal(&self.ks.iris, v.store, &idx, entity, alias, lang, "shared", by)?;
        drop(v);
        let ids = self.review.submit(vec![p.clone()])?;
        self.log("review", format!("Alias \"{alias}\" proposed for {}", idx.entity(entity).map(|e| e.label.clone()).unwrap_or_default()));
        self.emit("review");
        Ok(ids.first().and_then(|id| self.review.get(id)).unwrap_or(p))
    }

    /// Plans a view definition and runs it with a small limit, without proposing anything.
    /// `engine`: of whoever asks, so that the rows are only those they may read.
    pub async fn preview_view(&self, engine: &HybridEngine, sql: &str) -> Result<ViewPreview> {
        let (cols, tables, uses_views) = engine.plan_view(sql).await?;
        let q = format!("SELECT * FROM ({}) AS view_preview LIMIT 20", sql.trim().trim_end_matches(';'));
        let result = engine.sql(&q, &Default::default(), 20, false).await?;
        Ok(ViewPreview {
            columns: cols.into_iter().map(|(name, data_type)| invariant_semantic::views::ViewColumn { name, data_type }).collect(),
            based_on: tables.iter().map(|t| self.ks.iris.table(t).as_str().to_string()).collect(),
            uses_views,
            result,
        })
    }

    pub async fn propose_view(&self, mut spec: invariant_semantic::views::ViewSpec, by: &str) -> Result<Proposal> {
        spec.sql = spec.sql.trim().trim_end_matches(';').to_string();
        spec.sql = self.engine.exact(&spec.sql).await?;
        let (cols, tables, uses) = self.engine.plan_view(&spec.sql).await?;
        if uses.contains(&spec.name) {
            bail!("a view cannot read itself");
        }
        spec.columns = cols.into_iter().map(|(name, data_type)| invariant_semantic::views::ViewColumn { name, data_type }).collect();
        spec.based_on = tables.iter().map(|t| self.ks.iris.table(t).as_str().to_string()).chain(uses.iter().map(|u| self.ks.iris.view(u).as_str().to_string())).collect();
        if let Some(c) = &spec.concept
            && c.trim().is_empty()
        {
            spec.concept = None;
        }
        let p = {
            let v = self.ks.read();
            invariant_semantic::views::proposal(&self.ks.iris, v.store, &spec, by)?
        };
        self.submit_one(p, "View proposed")
    }

    pub fn retire_view(&self, name: &str, by: &str) -> Result<Proposal> {
        let p = {
            let v = self.ks.read();
            invariant_semantic::views::retire_proposal(&self.ks.iris, v.store, name, by)?
        };
        self.submit_one(p, "View retirement proposed")
    }

    pub fn views(&self) -> Vec<invariant_semantic::views::ViewInfo> {
        let v = self.ks.read();
        invariant_semantic::views::list(v.store, &self.ks.iris)
    }

    /// Concept pages that are calculated.
    pub fn metrics(&self) -> Vec<invariant_semantic::pages::PageInfo> {
        self.pages().into_iter().filter(|p| p.metric.is_some()).collect()
    }

    /// Reads a metric's SQL against the sources, without running it.
    pub(super) async fn plan_metric(&self, sql: &str) -> Result<(invariant_semantic::metrics::Calculation, invariant_semantic::metrics::Planned)> {
        let calc = invariant_semantic::metrics::Calculation::parse(sql)?;
        let data_type = self.engine.plan_metric(sql).await?;
        let iris = &self.ks.iris;
        let name = calc.base.join(".");
        let known: Vec<String> = self.engine.origins(&calc.base_sql()).await?.into_iter().map(|c| c.0).collect();
        // A column may hold fields of its own; only the column is an asset.
        let columns = calc.columns().into_iter().filter(|c| known.contains(c));
        let (base, columns) = match calc.base.as_slice() {
            [views, view] if views == "views" => (iris.view(view), columns.map(|c| iris.view_column(view, &c)).collect::<Vec<_>>()),
            _ => {
                let table =
                    self.metas().into_iter().flat_map(|m| m.tables).map(|t| t.table).find(|t| t.sql_name() == name).ok_or_else(|| anyhow!("{name} is not a table of a connected source or a view"))?;
                (iris.table(&table), columns.map(|c| iris.column(&vocab::ColumnRef::new(table.clone(), &c))).collect())
            }
        };
        let planned = invariant_semantic::metrics::Planned { base: base.into_string(), columns: columns.into_iter().map(|c| c.into_string()).collect(), data_type };
        Ok((calc, planned))
    }

    /// The number a calculation gives over all rows now, next to the published one.
    pub async fn preview_metric(&self, engine: &HybridEngine, sql: &str, name: Option<&str>) -> Result<MetricPreview> {
        // Says first what a metric has to look like.
        invariant_semantic::metrics::Calculation::parse(sql)?;
        let sql = &*engine.exact(sql.trim().trim_end_matches(';')).await?;
        let (calc, planned) = self.plan_metric(sql).await?;
        let value = async |sql: &str| -> Result<serde_json::Value> { Ok(engine.sql(sql, &Default::default(), 1, false).await?.rows.into_iter().flatten().next().unwrap_or_default()) };
        let published = {
            let v = self.ks.read();
            name.and_then(|n| invariant_semantic::metrics::by_name(v.store, &self.ks.iris, n))
        };
        let current = match published {
            Some(m) => value(&m.sql).await.ok(),
            None => None,
        };
        Ok(MetricPreview { value: value(sql).await?, current, base: calc.base_sql(), columns: calc.columns().into_iter().collect(), data_type: planned.data_type })
    }

    pub async fn propose_metric(&self, mut spec: invariant_semantic::metrics::MetricSpec, by: &str) -> Result<Proposal> {
        {
            let v = self.ks.read();
            invariant_semantic::metrics::complete(&self.ks.iris, v.store, &mut spec)?;
        }
        invariant_semantic::metrics::Calculation::parse(&spec.sql)?;
        spec.sql = self.engine.exact(&spec.sql).await?;
        // It has to run, not only to plan.
        self.preview_metric(&self.engine, &spec.sql, None).await?;
        let (_, planned) = self.plan_metric(&spec.sql).await?;
        let p = {
            let v = self.ks.read();
            invariant_semantic::metrics::proposal(&self.ks.iris, v.store, spec, &planned, by)?
        };
        self.submit_one(p, "Metric proposed")
    }

    pub fn retire_metric(&self, name: &str, by: &str) -> Result<Proposal> {
        let p = {
            let v = self.ks.read();
            invariant_semantic::metrics::retire_proposal(&self.ks.iris, v.store, name, by)?
        };
        self.submit_one(p, "Metric retirement proposed")
    }

    pub fn propose_rule(&self, spec: invariant_semantic::rules::RuleSpec, by: &str) -> Result<Proposal> {
        let p = {
            let v = self.ks.read();
            invariant_semantic::rules::proposal(&self.ks.iris, v.store, spec, by)?
        };
        self.submit_one(p, "Rule proposed")
    }

    pub fn retire_rule(&self, slug: &str, by: &str) -> Result<Proposal> {
        let p = {
            let v = self.ks.read();
            invariant_semantic::rules::retire_proposal(&self.ks.iris, v.store, slug, by)?
        };
        self.submit_one(p, "Rule retirement proposed")
    }

    pub fn rules(&self) -> Vec<(invariant_semantic::rules::RuleInfo, Option<RuleStatus>)> {
        let list = {
            let v = self.ks.read();
            invariant_semantic::rules::list(v.store, &self.ks.iris)
        };
        let st = self.rule_status.read();
        list.into_iter()
            .map(|r| {
                let s = st.get(&r.iri).cloned();
                (r, s)
            })
            .collect()
    }

    pub(super) fn set_rule_status(&self, iri: &str, revision: u64, res: Result<(usize, Vec<String>, Vec<Vec<String>>), String>, millis: f64) {
        let (violations, columns, sample, error) = match res {
            Ok((n, c, s)) => (Some(n), c, s, None),
            Err(e) => (None, vec![], vec![], Some(e)),
        };
        let mut st = self.rule_status.write();
        if st.get(iri).is_some_and(|current| current.revision > revision) {
            return;
        }
        st.insert(iri.to_string(), RuleStatus { checked_at: now(), revision, violations, columns, sample, error, millis });
        if let Err(e) = self.ks.state.write("rule-status.json", &*st) {
            tracing::warn!("the state of the rules could not be stored: {e}");
        }
    }

    /// Runs every rule that has a SHACL-SPARQL check on the published graph.
    pub fn check_rules(&self) -> Result<Vec<(String, RuleStatus)>> {
        let list = {
            let v = self.ks.read();
            invariant_semantic::rules::list(v.store, &self.ks.iris)
        };
        let head = self.ks.head();
        let mut out = vec![];
        for r in list.into_iter().filter(|r| r.select.is_some()) {
            let t0 = std::time::Instant::now();
            let res = {
                let v = self.ks.read();
                invariant_semantic::rules::check_store(v.store, &self.ks.iris, &r).map(|c| (c.violations, c.columns, c.sample)).map_err(|e| format!("{e:#}"))
            };
            self.set_rule_status(&r.iri, head, res, t0.elapsed().as_secs_f64() * 1000.0);
            if let Some(s) = self.rule_status.read().get(&r.iri).cloned() {
                out.push((r.iri.clone(), s));
            }
        }
        self.log("rules", format!("Checked {} rule(s)", out.len()));
        self.emit("rules");
        Ok(out)
    }

    pub(crate) fn submit_one(&self, p: Proposal, what: &str) -> Result<Proposal> {
        let ids = self.review.submit(vec![p.clone()])?;
        let kept = ids.first().and_then(|id| self.review.get(id)).or_else(|| self.review.find_key(&p.key)).unwrap_or(p);
        if ids.is_empty() && kept.status == Status::Approved {
            bail!("an approved change waits to be published: \"{}\"; publish it or withdraw it first", kept.title);
        }
        self.log("review", format!("{what}: {}", kept.title));
        self.emit("review");
        Ok(kept)
    }

    /// Concept pages, with quoted evidence marked current or changed.
    pub fn pages(&self) -> Vec<invariant_semantic::pages::PageInfo> {
        let mut out = {
            let v = self.ks.read();
            let known = self.page_list.read().as_ref().filter(|(r, _)| *r == v.head).map(|(_, list)| list.clone());
            known.unwrap_or_else(|| {
                let list = invariant_semantic::pages::list(v.store, &self.ks.iris);
                *self.page_list.write() = Some((v.head, list.clone()));
                list
            })
        };
        if out.iter().any(|p| !p.evidence.is_empty()) {
            let now = self.data_fingerprints();
            for p in &mut out {
                freshness(p, &now);
            }
        }
        out
    }

    pub fn page(&self, iri: &str) -> Option<invariant_semantic::pages::PageInfo> {
        let mut p = {
            let v = self.ks.read();
            invariant_semantic::pages::get(v.store, &self.ks.iris, iri)?
        };
        if !p.evidence.is_empty() {
            freshness(&mut p, &self.data_fingerprints());
        }
        Some(p)
    }

    pub fn propose_page(&self, spec: invariant_semantic::pages::PageSpec, by: &str) -> Result<Proposal> {
        let p = {
            let v = self.ks.read();
            invariant_semantic::pages::proposal(&self.ks.iris, v.store, spec, by)?
        };
        self.submit_one(p, "Page proposed")
    }

    pub fn propose_semantic_resource(&self, spec: invariant_semantic::ontology::ResourceSpec, by: &str) -> Result<Proposal> {
        let proposal = {
            let view = self.ks.read();
            invariant_semantic::ontology::proposal(&self.ks.iris, view.store, spec, by)?
        };
        self.submit_one(proposal, "Semantic resource proposed")
    }

    pub fn edit_details(&self, iri: &str) -> Option<invariant_semantic::edits::Details> {
        let view = self.ks.read();
        invariant_semantic::edits::details(view.store, &self.ks.iris, iri)
    }

    pub fn propose_edit(&self, spec: &invariant_semantic::edits::EditSpec, by: &str) -> Result<Proposal> {
        let p = {
            let view = self.ks.read();
            invariant_semantic::edits::proposal(view.store, &self.ks.iris, spec, by)?
        };
        self.submit_one(p, "Edit proposed")
    }

    pub fn propose_removal(&self, iri: &str, expected: Option<&str>, by: &str) -> Result<Proposal> {
        let p = {
            let view = self.ks.read();
            invariant_semantic::edits::removal(view.store, &self.ks.iris, iri, expected, by)?
        };
        self.submit_one(p, "Deletion proposed")
    }

    /// Corrects the name, description and other names in a change that still waits.
    pub fn correct_proposal(&self, id: &str, spec: &invariant_semantic::edits::EditSpec, by: &str) -> Result<Proposal> {
        let p = {
            let v = self.ks.read();
            self.review.update(id, |p| invariant_semantic::edits::correct(v.store, &self.ks.iris, p, spec, by))?
        };
        self.log("review", format!("Corrected: {}", p.title));
        self.emit("review");
        Ok(p)
    }

    pub fn retire_page(&self, iri: &str, by: &str) -> Result<Proposal> {
        self.propose_page_status(iri, "deprecated", None, by)
    }

    pub fn propose_page_status(&self, iri: &str, status: &str, expected: Option<&str>, by: &str) -> Result<Proposal> {
        let p = {
            let view = self.ks.read();
            invariant_semantic::pages::status_proposal(&self.ks.iris, view.store, iri, status, expected, by)?
        };
        self.submit_one(p, "Page status proposed")
    }

    pub fn asset_page(&self, iri: &str) -> invariant_semantic::pages::AssetPage {
        let v = self.ks.read();
        invariant_semantic::pages::asset_page(v.store, &self.ks.iris, iri)
    }

    /// The domain of a table, view or document.
    pub(crate) fn asset_domain(&self, asset: &str) -> Option<String> {
        self.table_domains()
            .into_iter()
            .find(|t| t.iri == asset)
            .map(|t| t.domain)
            .or_else(|| self.views().into_iter().find(|v| v.iri == asset).map(|v| v.domain))
            .or_else(|| self.documents().into_iter().find(|d| d.iri == asset).map(|d| d.domain))
    }

    pub fn propose_asset_page(&self, mut spec: invariant_semantic::pages::AssetSpec, by: &str) -> Result<Proposal> {
        if let Some(domain) = self.asset_domain(&spec.asset) {
            spec.domain = domain;
        }
        let p = {
            let v = self.ks.read();
            invariant_semantic::pages::asset_proposal(&self.ks.iris, v.store, spec, by)?
        };
        self.submit_one(p, "Asset page proposed")
    }
}

pub(super) fn freshness(page: &mut invariant_semantic::pages::PageInfo, now: &BTreeMap<String, String>) {
    for e in &mut page.evidence {
        e.freshness = Some(
            match (&e.fingerprint, now.get(&e.source)) {
                (Some(a), Some(b)) if a == b => "current",
                (Some(_), Some(_)) => "changed",
                _ => "unknown",
            }
            .to_string(),
        );
    }
}
