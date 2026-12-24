//! Talking to the reconciliation service and to Wikidata.

use super::*;

impl Linking {
    /// The properties that things of a kind have there, as the service says.
    pub(super) async fn properties_of(&self, kind: &str) -> Vec<String> {
        let proposed = self.get("/propose_properties", &[("type", kind), ("limit", "40")]).await.unwrap_or_default();
        let mut out: Vec<String> = vec![];
        for p in proposed["properties"].as_array().into_iter().flatten() {
            let (Some(id), Some(name)) = (p["id"].as_str(), p["name"].as_str()) else { continue };
            let lower = name.to_lowercase();
            if id.starts_with('P') && is_id(id) && !lower.ends_with(" id") && !NO_FACT.iter().any(|w| lower.contains(w)) && !out.iter().any(|x| x == id) && out.len() < 24 {
                out.push(id.into());
            }
        }
        out
    }

    /// Asks another service instead, such as the stand-in of the tests.
    pub fn use_service(&self, url: &str) {
        *self.url.write() = Some(url.to_string());
        *self.api.write() = reqwest::Url::parse(url).ok().and_then(|u| u.join("/w/api.php").ok()).map(String::from);
    }

    pub(crate) fn host(&self) -> Option<String> {
        reqwest::Url::parse(self.url.read().as_ref()?).ok()?.host_str().map(str::to_string)
    }

    /// Entries for which several things of a provider fit, with the provider.
    pub(crate) fn to_choose(&self) -> Vec<(String, String)> {
        self.jobs.read().values().flat_map(|j| j.found.iter().flat_map(|f| &f.matches).filter(|m| matches!(m.state, State::Choose)).map(|m| (m.entry.clone(), j.provider.clone()))).collect()
    }

    pub(crate) fn update(&self, list: &str, change: impl FnOnce(&mut Job)) {
        if let Some(j) = self.jobs.write().get_mut(list) {
            change(j);
        }
    }

    pub(crate) async fn send(&self, make: impl Fn() -> reqwest::RequestBuilder) -> Result<Value> {
        let answer = self.sent(make).await;
        *self.last.lock() = Some((chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true), answer.as_ref().err().map(|e| format!("{e:#}"))));
        answer
    }

    pub(super) async fn sent(&self, make: impl Fn() -> reqwest::RequestBuilder) -> Result<Value> {
        for turn in 0..4u32 {
            let r = match make().send().await {
                Ok(r) => r,
                // A host that cannot be reached at all is not asked many times.
                Err(e) if turn < if e.is_connect() || e.is_timeout() { 1 } else { 3 } => {
                    tokio::time::sleep(Duration::from_secs(1 << turn)).await;
                    continue;
                }
                Err(e) => return Err(anyhow!("Wikidata's matching service cannot be reached: {}", e.without_url())),
            };
            let status = r.status();
            if status.is_success() {
                return r.json().await.context("the answer of the matching service cannot be read");
            }
            // It passes on a refusal of Wikidata itself as 403; that is over a moment later.
            if turn == 3 || !(matches!(status.as_u16(), 403 | 429) || status.is_server_error()) {
                bail!("Wikidata's matching service answered {status}. Try again later");
            }
            let wait = r.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse::<u64>().ok()).unwrap_or(1 << turn).min(8);
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
        unreachable!("the last turn returns")
    }

    pub(super) async fn post(&self, field: &str, body: Value) -> Result<Value> {
        let (url, form) = (self.base()?, [(field.to_string(), body.to_string())]);
        self.send(|| self.http.post(&url).form(&form)).await
    }

    pub(super) async fn get(&self, path: &str, args: &[(&str, &str)]) -> Result<Value> {
        let base = self.base()?;
        let url = format!("{}{path}", base.strip_suffix("/api").unwrap_or(&base));
        self.send(|| self.http.get(&url).query(args)).await
    }

    pub(super) fn base(&self) -> Result<String> {
        self.url.read().clone().ok_or_else(|| anyhow!("links to Wikidata are switched off on this server"))
    }

    /// Things with a name like this, best known first.
    pub(crate) async fn search(&self, name: &str) -> Result<Vec<Candidate>> {
        let v = self.get("/suggest/entity", &[("prefix", name)]).await?;
        Ok(v["result"].as_array().into_iter().flatten().filter_map(candidate).take(5).collect())
    }

    /// Things of one kind that have these names.
    pub(super) async fn query(&self, names: &[&str], kind: &str) -> Result<Vec<Vec<Candidate>>> {
        let q: serde_json::Map<String, Value> = names.iter().enumerate().map(|(i, n)| (format!("q{i}"), json!({"query": n, "type": kind, "limit": 5}))).collect();
        let v = self.post("queries", Value::Object(q)).await?;
        Ok((0..names.len()).map(|i| v[format!("q{i}")]["result"].as_array().into_iter().flatten().filter_map(candidate).collect()).collect())
    }

    /// Properties of things, by identifier. Names of the properties are kept in `labels`.
    pub(crate) async fn extend(&self, ids: &[String], properties: &[String]) -> Result<HashMap<String, Row>> {
        let parts: Vec<HashMap<String, Row>> = together(ids.chunks(40).map(|ids| async move {
            let v = self.post("extend", json!({"ids": ids, "properties": properties.iter().map(|p| json!({"id": p, "settings": {"rank": "best"}})).collect::<Vec<_>>()})).await?;
            let mut labels = self.labels.lock();
            for m in v["meta"].as_array().into_iter().flatten() {
                if let (Some(id), Some(name)) = (m["id"].as_str(), m["name"].as_str()) {
                    labels.insert(id.into(), name.into());
                }
            }
            let rows = v["rows"].as_object().into_iter().flatten();
            Ok(rows
                .map(|(id, row)| {
                    let row = row.as_object().into_iter().flatten().map(|(p, v)| (p.clone(), v.as_array().into_iter().flatten().filter_map(Fact::read).collect())).collect();
                    (id.clone(), row)
                })
                .collect())
        }))
        .await?;
        Ok(parts.into_iter().flatten().collect())
    }

    /// Every kind these belong to, directly or through a broader one.
    pub(super) async fn kinds(&self, direct: &HashSet<String>) -> Result<()> {
        let mut todo: Vec<String> = direct.iter().cloned().collect();
        for _ in 0..3 {
            todo.retain(|k| !self.broader.lock().contains_key(k));
            if todo.is_empty() {
                break;
            }
            let rows = self.extend(&todo, &[BROADER.to_string()]).await?;
            let mut next = BTreeSet::new();
            let (mut broader, mut labels) = (self.broader.lock(), self.labels.lock());
            for k in &todo {
                let up: Vec<String> = rows
                    .get(k)
                    .and_then(|r| r.get(BROADER))
                    .into_iter()
                    .flatten()
                    .filter_map(|f| match f {
                        Fact::Item { id, label } => {
                            labels.insert(id.clone(), label.clone());
                            Some(id.clone())
                        }
                        _ => None,
                    })
                    .collect();
                next.extend(up.iter().cloned());
                broader.insert(k.clone(), up);
            }
            todo = next.into_iter().collect();
        }
        Ok(())
    }

    pub(super) fn all_kinds<'a>(&self, direct: impl Iterator<Item = &'a String>) -> HashSet<String> {
        let broader = self.broader.lock();
        let (mut seen, mut open) = (HashSet::new(), direct.cloned().collect::<Vec<_>>());
        while let Some(k) = open.pop() {
            if seen.insert(k.clone()) {
                open.extend(broader.get(&k).into_iter().flatten().cloned());
            }
        }
        seen
    }

    /// Gives things that are facts the name they have in English or everywhere.
    pub(crate) async fn name_things(&self, facts: Vec<&mut Fact>) -> Result<()> {
        let named: Vec<String> = facts
            .iter()
            .filter_map(|f| match f {
                Fact::Item { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if named.is_empty() {
            return Ok(());
        }
        let rows = self.extend(&named, &["Len".to_string(), "Lmul".to_string()]).await?;
        for f in facts {
            if let Fact::Item { id, label } = f
                && let Some(row) = rows.get(id)
                && let Some(Fact::Text(n)) = ["Len", "Lmul"].iter().find_map(|l| row.get(*l)?.first())
            {
                *label = n.clone();
            }
        }
        Ok(())
    }

    pub(crate) fn label(&self, id: &str) -> String {
        self.labels.lock().get(id).cloned().unwrap_or_else(|| id.to_string())
    }
}

/// Runs requests a few at a time, and keeps their order.
pub(crate) async fn together<T, F: Future<Output = Result<T>>>(requests: impl Iterator<Item = F>) -> Result<Vec<T>> {
    let requests: Vec<F> = requests.collect();
    futures::stream::iter(requests).buffered(PARALLEL).try_collect().await
}

pub(super) fn candidate(v: &Value) -> Option<Candidate> {
    let id = v["id"].as_str().filter(|id| id.starts_with('Q') && is_id(id))?;
    Some(Candidate {
        id: id.into(),
        iri: format!("{}{id}", vocab::WD),
        label: v["name"].as_str().unwrap_or(id).into(),
        description: v["description"].as_str().unwrap_or_default().into(),
        score: v["score"].as_f64().unwrap_or(0.0),
        rank: usize::MAX,
        ..Default::default()
    })
}
