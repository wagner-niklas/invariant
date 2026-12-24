//! Optional help of a language model: it suggests concepts and relationships.
//!
//! Rules this module enforces:
//! * Nothing leaves the process until a person has approved a [`Disclosure`]: the exact system
//!   prompt and user message that will be sent, the provider, model and endpoint. Approval sends
//!   those bytes and nothing else (the hash is checked).
//! * Only metadata goes out by default. Values are added only when the reviewer asks for them,
//!   and only already-published codes from fields whose extraction decision is `Extract`
//!   (never secret, high-cardinality, key or non-text fields). Transaction rows never.
//! * Suggestions become ordinary review proposals with `proposed_by = llm:<provider>/<model>`.
//!   They change nothing until approved and published.
//! * Listing a provider's models sends that provider its API key and nothing else.
//! * Inference is never on the lookup path: the resolver, SQL, SPARQL and MCP lookups never call
//!   this module.

use crate::app::App;
use anyhow::{Context, Result, anyhow, bail};
use invariant_core::vocab::{ColumnRef, Layer, TableRef, inv, owl, rdf, rdfs, rr};
use invariant_query::secret_file::{SecretFile, SecretKey};
use invariant_semantic::mapping;
use invariant_semantic::model::{ExtractionDecision, extraction_decision};
use invariant_semantic::oxigraph::model::{Literal, NamedNode, Term};
use invariant_semantic::review::{Evidence, Proposal, ProposalKind};
use invariant_semantic::semantics::{concept_changeset, title_case};
use invariant_semantic::store::Changeset;
use invariant_state::State;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(schemars::JsonSchema, Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// Any OpenAI-compatible server on your own hardware (Ollama, vLLM, llama.cpp, LM Studio).
    Local,
    OpenAi,
    Anthropic,
    OpenRouter,
    /// Any other service or gateway with an OpenAI-compatible API, at a URL the operator gives.
    OpenAiCompatible,
}

/// What Invariant knows about a provider.
pub struct ProviderDef {
    pub kind: ProviderKind,
    /// Names it in `proposed_by` and in URLs.
    pub slug: &'static str,
    pub title: &'static str,
    /// One line for the person choosing.
    pub about: &'static str,
    pub endpoint: &'static str,
    /// A model to start from, or empty when the operator picks from the provider's list.
    pub model: &'static str,
    pub needs_key: bool,
    /// The operator says where it is; `endpoint` is only what the form starts with.
    pub custom_endpoint: bool,
}

/// Every provider on offer. To add one that speaks the OpenAI protocol, add its
/// [`ProviderKind`] and an entry here; the API and the Models page follow this table.
pub const PROVIDERS: &[ProviderDef] = &[
    ProviderDef {
        kind: ProviderKind::Anthropic,
        slug: "anthropic",
        title: "Anthropic",
        about: "Claude models",
        endpoint: "https://api.anthropic.com",
        model: "claude-opus-5-5",
        needs_key: true,
        custom_endpoint: false,
    },
    ProviderDef { kind: ProviderKind::OpenAi, slug: "openai", title: "OpenAI", about: "GPT models", endpoint: "https://api.openai.com/v1", model: "", needs_key: true, custom_endpoint: false },
    ProviderDef {
        kind: ProviderKind::OpenRouter,
        slug: "openrouter",
        title: "OpenRouter",
        about: "Models from many vendors with one key",
        endpoint: "https://openrouter.ai/api/v1",
        model: "",
        needs_key: true,
        custom_endpoint: false,
    },
    ProviderDef {
        kind: ProviderKind::Local,
        slug: "local",
        title: "Local model",
        about: "Ollama, vLLM or LM Studio on your own hardware",
        endpoint: "http://localhost:11434/v1",
        model: "",
        needs_key: false,
        custom_endpoint: true,
    },
    ProviderDef {
        kind: ProviderKind::OpenAiCompatible,
        slug: "openai-compatible",
        title: "OpenAI compatible",
        about: "Any service or gateway with an OpenAI-style API, at your own URL",
        endpoint: "",
        model: "",
        needs_key: false,
        custom_endpoint: true,
    },
];

impl ProviderKind {
    pub fn def(self) -> &'static ProviderDef {
        PROVIDERS.iter().find(|d| d.kind == self).expect("every provider kind has an entry in PROVIDERS")
    }
    pub fn slug(self) -> &'static str {
        self.def().slug
    }
    pub fn title(self) -> &'static str {
        self.def().title
    }
    pub fn default_endpoint(self) -> &'static str {
        self.def().endpoint
    }
    pub fn needs_key(self) -> bool {
        self.def().needs_key
    }
    pub fn custom_endpoint(self) -> bool {
        self.def().custom_endpoint
    }
    /// By slug, or by the name used in JSON.
    pub fn parse(name: &str) -> Option<ProviderKind> {
        PROVIDERS.iter().map(|d| d.kind).find(|k| k.slug() == name || serde_json::to_value(k).is_ok_and(|v| v == name))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub model: String,
    /// Only for providers with a custom endpoint: where the OpenAI-compatible server listens.
    #[serde(default)]
    pub endpoint: Option<String>,
    /// The provider offered first. Changed with [`LlmHub::set_default`].
    #[serde(default)]
    pub default: bool,
}

/// A model a provider offers.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ModelOption {
    pub id: String,
    pub name: String,
    /// How much it reads at once, in tokens, when the provider says so.
    pub context: Option<i64>,
}

impl ProviderConfig {
    pub fn endpoint(&self) -> String {
        match (self.kind, &self.endpoint) {
            (k, Some(e)) if k.custom_endpoint() && !e.trim().is_empty() => e.trim().trim_end_matches('/').to_string(),
            (k, _) => k.default_endpoint().to_string(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ProviderStatus {
    pub kind: ProviderKind,
    pub title: &'static str,
    pub about: &'static str,
    pub enabled: bool,
    pub model: String,
    pub endpoint: String,
    pub needs_key: bool,
    pub custom_endpoint: bool,
    pub key_set: bool,
    pub ready: bool,
    /// The chosen default, or the first ready provider while the chosen one is not ready.
    pub default: bool,
}

#[derive(schemars::JsonSchema, Clone, Debug, Serialize, Deserialize, Default)]
pub struct SuggestRequest {
    /// Source ids to describe; empty means every connected source.
    #[serde(default)]
    pub sources: Vec<String>,
    /// Also disclose already-published codes from approved, non-sensitive fields.
    #[serde(default)]
    pub include_values: bool,
    /// At most this many codes per field.
    #[serde(default)]
    pub max_values_per_field: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DisclosureStatus {
    Pending,
    Sent,
    Denied,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DisclosedItem {
    pub kind: String,
    pub label: String,
    pub count: usize,
}

/// Exactly what would leave the process, shown to a person before anything is sent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Disclosure {
    pub id: String,
    pub provider: ProviderKind,
    pub model: String,
    pub endpoint: String,
    pub purpose: String,
    pub created_at: String,
    pub created_by: String,
    pub system: String,
    pub user: String,
    pub bytes: usize,
    pub sha256: String,
    pub items: Vec<DisclosedItem>,
    /// Fields that were deliberately left out, with the reason.
    pub withheld: Vec<String>,
    pub status: DisclosureStatus,
    pub decided_by: Option<String>,
    pub decided_at: Option<String>,
    pub result: Option<SuggestResult>,
    pub error: Option<String>,
    /// "suggest" (concepts from metadata), "ask" (write a query), "draft" (pages from a
    /// document), "explain" or "fix" (a query someone wrote).
    #[serde(default = "suggest_task")]
    pub task: String,
    /// The question, the document id or the query the task is about.
    #[serde(default)]
    pub subject: String,
}

fn suggest_task() -> String {
    "suggest".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SuggestResult {
    pub proposals: Vec<String>,
    pub ignored: Vec<String>,
    pub model_reply_bytes: usize,
    pub millis: u64,
    /// Set when Anthropic's server-side fallback answered instead of the requested model.
    pub served_by: Option<String>,
    /// For "ask": the query the model wrote and what running it returned.
    #[serde(default)]
    pub answer: Option<serde_json::Value>,
    /// For "explain" and "fix": what the model says about a query.
    #[serde(default)]
    pub help: Option<crate::query_help::QueryHelp>,
}

#[derive(Default, Serialize, Deserialize)]
struct Keys {
    values: BTreeMap<ProviderKind, String>,
}

pub struct LlmHub {
    configs: RwLock<BTreeMap<ProviderKind, ProviderConfig>>,
    keys: RwLock<Keys>,
    key_file: SecretFile,
    disclosures: RwLock<Vec<Disclosure>>,
    state: Arc<State>,
    http: reqwest::Client,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

const SYSTEM_PROMPT: &str = "You help a data steward build a semantic layer. You receive database metadata \
(tables, columns, types, keys, comments and sometimes a few code values). Propose business concepts \
(classes) the tables describe, which tables across sources describe the same concept, and relationships \
(properties) between them. Use only table and column names that appear in the input, written exactly as given. \
Give a short reason for each suggestion that a reviewer can check against the metadata. \
Reply with one JSON object and nothing else, in this shape: \
{\"concepts\":[{\"label\":\"Customer\",\"definition\":\"...\",\"tables\":[\"source.schema.table\"],\"reason\":\"...\",\"confidence\":0.0}],\
\"relationships\":[{\"label\":\"shipped to customer\",\"from_table\":\"source.schema.table\",\"from_column\":\"column\",\
\"to_table\":\"source.schema.table\",\"reason\":\"...\",\"confidence\":0.0}]}";

impl LlmHub {
    pub fn open(dir: Option<PathBuf>) -> Result<Arc<LlmHub>> {
        LlmHub::open_with(dir, None)
    }

    /// `key`: what the API keys are encrypted with.
    pub fn open_with(dir: Option<PathBuf>, key: Option<SecretKey>) -> Result<Arc<LlmHub>> {
        let mut configs: BTreeMap<ProviderKind, ProviderConfig> =
            PROVIDERS.iter().map(|d| (d.kind, ProviderConfig { kind: d.kind, enabled: false, model: d.model.to_string(), endpoint: None, default: false })).collect();
        let state = Arc::new(match &dir {
            Some(d) => State::open(d)?,
            None => State::in_memory()?,
        });
        let (key_file, keys) = SecretFile::open(state.clone(), "llm-keys.json", key)?;
        for c in state.read::<Vec<ProviderConfig>>("llm.json")? {
            configs.insert(c.kind, c);
        }
        let disclosures: Vec<Disclosure> = state.read("disclosures.json").unwrap_or_default();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(600)).build()?;
        Ok(Arc::new(LlmHub { configs: RwLock::new(configs), keys: RwLock::new(keys), key_file, disclosures: RwLock::new(disclosures), state, http }))
    }

    /// How the API keys are stored.
    pub fn key_file(&self) -> &SecretFile {
        &self.key_file
    }

    fn save(&self) -> Result<()> {
        let cfgs: Vec<ProviderConfig> = self.configs.read().values().cloned().collect();
        self.state.write("llm.json", &cfgs)?;
        let keys = self.keys.read();
        self.key_file.save(&*keys, keys.values.is_empty())?;
        drop(keys);
        self.state.write("disclosures.json", &*self.disclosures.read())
    }

    /// Every provider, the default one first.
    pub fn providers(&self) -> Vec<ProviderStatus> {
        let keys = self.keys.read();
        let mut chosen = None;
        let mut all: Vec<ProviderStatus> = self
            .configs
            .read()
            .values()
            .map(|c| {
                let key_set = keys.values.contains_key(&c.kind);
                if c.default {
                    chosen = Some(c.kind);
                }
                ProviderStatus {
                    kind: c.kind,
                    title: c.kind.title(),
                    about: c.kind.def().about,
                    enabled: c.enabled,
                    model: c.model.clone(),
                    endpoint: c.endpoint(),
                    needs_key: c.kind.needs_key(),
                    custom_endpoint: c.kind.custom_endpoint(),
                    key_set,
                    ready: c.enabled && !c.model.trim().is_empty() && !c.endpoint().is_empty() && (key_set || !c.kind.needs_key()),
                    default: false,
                }
            })
            .collect();
        if let Some(i) = all.iter().position(|p| p.ready && Some(p.kind) == chosen).or_else(|| all.iter().position(|p| p.ready)) {
            all[i].default = true;
            all[..=i].rotate_right(1);
        }
        all
    }

    /// Offer this provider first wherever a model is used.
    pub fn set_default(&self, provider: ProviderKind) -> Result<()> {
        self.ready(provider)?;
        for c in self.configs.write().values_mut() {
            c.default = c.kind == provider;
        }
        self.save()
    }

    /// The models a provider offers, newest first. `key` and `endpoint` try settings that are
    /// not stored yet. Only the key is sent, and a stored key only to the endpoint it was
    /// stored for.
    pub async fn models(&self, provider: ProviderKind, key: Option<String>, endpoint: Option<String>) -> Result<Vec<ModelOption>> {
        let mut cfg = self.configs.read().get(&provider).cloned().ok_or_else(|| anyhow!("unknown provider"))?;
        let stored = cfg.endpoint();
        if let Some(e) = endpoint.filter(|_| provider.custom_endpoint()) {
            cfg.endpoint = Some(e.trim().to_string());
        }
        check_endpoint(&cfg)?;
        if cfg.endpoint().is_empty() {
            bail!("{} needs a URL", provider.title());
        }
        let key = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).or_else(|| self.keys.read().values.get(&provider).filter(|_| cfg.endpoint() == stored).cloned());
        if provider.needs_key() && key.is_none() {
            bail!("{} needs an API key", provider.title());
        }
        let list = async {
            match provider {
                ProviderKind::Anthropic => anthropic_models(key.as_deref().unwrap_or_default()).await,
                _ => {
                    // OpenRouter lists its models to anyone, so ask about the key as well.
                    if provider == ProviderKind::OpenRouter {
                        self.get_json(provider, &format!("{}/key", cfg.endpoint()), key.as_deref()).await?;
                    }
                    Ok(chat_models(provider, &self.get_json(provider, &format!("{}/models", cfg.endpoint()), key.as_deref()).await?))
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), list).await.map_err(|_| anyhow!("{} did not answer within 30 seconds", provider.title()))?
    }

    async fn get_json(&self, kind: ProviderKind, url: &str, key: Option<&str>) -> Result<serde_json::Value> {
        let mut rb = self.http.get(url);
        if let Some(k) = key {
            rb = rb.bearer_auth(k);
        }
        let resp = rb.send().await.with_context(|| format!("could not reach {url}"))?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            bail!("{} did not accept this API key", kind.title());
        }
        if !status.is_success() {
            bail!("{} returned {status} for {url}", kind.title());
        }
        resp.json().await.with_context(|| format!("{url} did not return JSON"))
    }

    /// Update a provider. `key`: `Some("")` removes the stored key, `None` keeps it. Keys are
    /// write-only: no API returns them, and a new endpoint drops the key stored for the old one.
    /// Which provider is the default stays as it is; see [`LlmHub::set_default`].
    pub fn configure(&self, mut cfg: ProviderConfig, key: Option<String>) -> Result<()> {
        check_endpoint(&cfg)?;
        if !cfg.kind.custom_endpoint() && cfg.endpoint.as_deref().is_some_and(|e| !e.is_empty()) {
            bail!("{} does not take a custom endpoint", cfg.kind.title());
        }
        if cfg.enabled && cfg.endpoint().is_empty() {
            bail!("{} needs a URL", cfg.kind.title());
        }
        let moved = self.configs.read().get(&cfg.kind).is_some_and(|c| c.endpoint() != cfg.endpoint());
        match key {
            Some(k) if k.trim().is_empty() => {
                self.keys.write().values.remove(&cfg.kind);
            }
            Some(k) => {
                self.keys.write().values.insert(cfg.kind, k.trim().to_string());
            }
            None if moved => {
                self.keys.write().values.remove(&cfg.kind);
            }
            None => {}
        }
        {
            let mut configs = self.configs.write();
            cfg.default = configs.get(&cfg.kind).is_some_and(|c| c.default);
            configs.insert(cfg.kind, cfg);
        }
        self.save()
    }

    pub fn disclosures(&self) -> Vec<Disclosure> {
        let mut v = self.disclosures.read().clone();
        v.reverse();
        v
    }

    pub fn disclosure(&self, id: &str) -> Option<Disclosure> {
        self.disclosures.read().iter().find(|d| d.id == id).cloned()
    }

    fn ready(&self, provider: ProviderKind) -> Result<ProviderConfig> {
        let cfg = self.configs.read().get(&provider).cloned().ok_or_else(|| anyhow!("unknown provider"))?;
        let status = self.providers().into_iter().find(|p| p.kind == provider).unwrap();
        if !status.ready {
            bail!("{} is not ready: enable it, name a model{}", provider.title(), if provider.needs_key() { " and store an API key" } else { "" });
        }
        Ok(cfg)
    }

    /// Stores the exact payload for a person to read. Sends nothing.
    #[allow(clippy::too_many_arguments)]
    fn preview(
        &self,
        app: &App,
        provider: ProviderKind,
        task: &str,
        subject: &str,
        purpose: String,
        system: &str,
        user: String,
        items: Vec<DisclosedItem>,
        withheld: Vec<String>,
        who: &str,
    ) -> Result<Disclosure> {
        let cfg = self.ready(provider)?;
        let d = Disclosure {
            id: uuid::Uuid::now_v7().to_string(),
            provider,
            model: cfg.model.clone(),
            endpoint: cfg.endpoint(),
            purpose,
            created_at: now(),
            created_by: who.to_string(),
            sha256: digest(system, &user),
            bytes: system.len() + user.len(),
            system: system.to_string(),
            user,
            items,
            withheld,
            status: DisclosureStatus::Pending,
            decided_by: None,
            decided_at: None,
            result: None,
            error: None,
            task: task.to_string(),
            subject: subject.to_string(),
        };
        self.disclosures.write().push(d.clone());
        self.save()?;
        app.log("llm", format!("prepared disclosure {} for {} ({} bytes, nothing sent)", d.id, provider.title(), d.bytes));
        Ok(d)
    }

    /// Build the preview for concept suggestions from metadata.
    pub fn prepare(&self, app: &App, provider: ProviderKind, req: &SuggestRequest, who: &str) -> Result<Disclosure> {
        self.ready(provider)?;
        let (user, items, withheld) = describe_metadata(app, req)?;
        if items.is_empty() {
            bail!("no connected source matches; connect a source first");
        }
        self.preview(app, provider, "suggest", "", "Propose business concepts and relationships for review".into(), SYSTEM_PROMPT, user, items, withheld, who)
    }

    /// Preview for Ask: the question, page definitions, typed links and column names. No rows.
    pub fn prepare_ask(&self, app: &App, provider: ProviderKind, question: &str, who: &str) -> Result<Disclosure> {
        let question = question.trim();
        if question.is_empty() || question.len() > 2000 {
            bail!("ask a question of at most 2000 characters");
        }
        let (user, items) = describe_question(app, question);
        let withheld = vec!["Row data and column values are never included".to_string()];
        self.preview(app, provider, "ask", question, format!("Write a query that answers: {question}"), ASK_PROMPT, user, items, withheld, who)
    }

    /// Preview for explaining a query or fixing its error: the query and what it touches.
    pub fn prepare_help(&self, app: &App, provider: ProviderKind, request: &crate::query_help::HelpRequest, who: &str) -> Result<Disclosure> {
        self.ready(provider)?;
        let p = crate::query_help::prepare(app, request)?;
        let language = if request.language == "sql" { "SQL" } else { "SPARQL" };
        let purpose = match request.task {
            crate::query_help::HelpTask::Explain => format!("Explain a {language} query"),
            crate::query_help::HelpTask::Fix => format!("Propose a fix for a {language} query that failed"),
        };
        self.preview(app, provider, request.task.slug(), request.query.trim(), purpose, &p.system, p.user, p.items, p.withheld, who)
    }

    /// Preview for drafting concept pages from an uploaded document: its text leaves.
    pub fn prepare_draft(&self, app: &App, provider: ProviderKind, document: &str, who: &str) -> Result<Disclosure> {
        let doc = app.document(document).ok_or_else(|| anyhow!("no such document"))?;
        let mut text = app.document_text(document)?;
        let mut withheld = vec![];
        if text.chars().count() > 40_000 {
            text = text.chars().take(40_000).collect();
            withheld.push("The document is longer than 40,000 characters; the rest is not sent".to_string());
        }
        if text.trim().is_empty() {
            bail!("no text could be read from {}", doc.title);
        }
        let existing = app.pages().iter().map(|p| p.title.clone()).collect::<Vec<_>>().join(", ");
        let items = vec![
            DisclosedItem { kind: "document".into(), label: format!("Full text of {}", doc.title), count: text.chars().count() },
            DisclosedItem { kind: "page".into(), label: "Titles of existing concept pages".into(), count: app.pages().len() },
        ];
        let user = format!("Existing concept pages: {existing}\n\nDocument \"{}\":\n{text}", doc.title);
        self.preview(app, provider, "draft", document, format!("Draft concept pages from {}", doc.title), DRAFT_PROMPT, user, items, withheld, who)
    }

    pub fn deny(&self, app: &App, id: &str, who: &str) -> Result<Disclosure> {
        let d = self.set_status(id, |d| {
            if d.status != DisclosureStatus::Pending {
                bail!("this disclosure was already decided");
            }
            d.status = DisclosureStatus::Denied;
            d.decided_by = Some(who.to_string());
            d.decided_at = Some(now());
            Ok(())
        })?;
        app.log("llm", format!("{who} denied disclosure {id}; nothing was sent"));
        Ok(d)
    }

    /// The explicit permission step: send exactly the previewed payload, then turn the reply into
    /// review proposals.
    pub async fn approve_and_send(&self, app: &App, engine: &invariant_query::hybrid::HybridEngine, id: &str, who: &str) -> Result<Disclosure> {
        let d = self.set_status(id, |d| {
            if d.status != DisclosureStatus::Pending {
                bail!("this disclosure was already decided");
            }
            if digest(&d.system, &d.user) != d.sha256 {
                bail!("the payload changed after preview; prepare a new disclosure");
            }
            d.decided_by = Some(who.to_string());
            d.decided_at = Some(now());
            Ok(())
        })?;
        let cfg = self.configs.read().get(&d.provider).cloned().ok_or_else(|| anyhow!("unknown provider"))?;
        if cfg.model != d.model || cfg.endpoint() != d.endpoint {
            self.set_status(id, |x| {
                x.status = DisclosureStatus::Failed;
                x.error = Some("provider settings changed after preview".into());
                Ok(())
            })?;
            bail!("the provider settings changed after the preview; prepare a new disclosure");
        }
        let key = self.keys.read().values.get(&d.provider).cloned();
        // Nothing leaves before the approval is on record.
        let (subject, proposal) = (app.ks.iris.node(&format!("disclosure/{id}")).into_string(), format!("disclosure:{id}"));
        let title = format!("Send {} bytes to {}", d.bytes, d.provider.title());
        app.ks.ledger.decide(
            &app.ks.iris,
            &[invariant_ledger::Decision {
                proposal: &proposal,
                approved: true,
                by: who,
                title: &title,
                subject: &subject,
                object: &d.endpoint,
                proposed_by: &d.created_by,
                note: None,
                digest: d.sha256.clone(),
                added: &[],
                removed: &[],
                at: None,
            }],
        )?;
        app.log("llm", format!("{who} approved disclosure {id}: sending {} bytes to {} ({})", d.bytes, d.provider.title(), d.endpoint));
        let started = std::time::Instant::now();
        let reply = match d.provider {
            ProviderKind::Anthropic => anthropic_call(key.as_deref().unwrap_or_default(), &d.model, &d.system, &d.user).await,
            _ => self.openai_compatible_call(d.provider, &d.endpoint, key.as_deref(), &d.model, &d.system, &d.user).await.map(|t| (t, None)),
        };
        let millis = started.elapsed().as_millis() as u64;
        match reply {
            Ok((text, served_by)) => {
                let proposed_by = format!("llm:{}/{}", d.provider.slug(), served_by.clone().unwrap_or_else(|| d.model.clone()));
                let mut help = None;
                let (props, ignored, answer) = match d.task.as_str() {
                    "explain" | "fix" => match crate::query_help::read_reply(d.task == "fix", &d.subject, &text) {
                        Ok(h) => {
                            help = Some(h);
                            (vec![], vec![], None)
                        }
                        Err(e) => (vec![], vec![format!("{e:#}")], None),
                    },
                    "ask" => {
                        let answer = answer_question(app, engine, &text).await;
                        match answer {
                            Ok(a) => (vec![], vec![], Some(a)),
                            Err(e) => (vec![], vec![format!("{e:#}")], None),
                        }
                    }
                    "draft" => {
                        let (p, i) = drafts_to_proposals(app, &text, &d.subject, &proposed_by)?;
                        (p, i, None)
                    }
                    _ => {
                        let (p, i) = suggestions_to_proposals(app, &text, &proposed_by)?;
                        (p, i, None)
                    }
                };
                let ids = app.review.submit(props)?;
                app.log(
                    "llm",
                    match d.task.as_str() {
                        "ask" | "explain" | "fix" => format!("{proposed_by} answered: {}", d.purpose),
                        _ => format!("{} suggestion(s) from {} added to review; {} ignored", ids.len(), proposed_by, ignored.len()),
                    },
                );
                let _ = app.events.send(serde_json::json!({"type": "review"}));
                self.set_status(id, |x| {
                    x.status = DisclosureStatus::Sent;
                    x.result = Some(SuggestResult { proposals: ids, ignored, model_reply_bytes: text.len(), millis, served_by, answer, help });
                    Ok(())
                })
            }
            Err(e) => {
                let msg = format!("{e:#}");
                app.log("llm", format!("disclosure {id} failed: {msg}"));
                self.set_status(id, |x| {
                    x.status = DisclosureStatus::Failed;
                    x.error = Some(msg.clone());
                    Ok(())
                })?;
                Err(e)
            }
        }
    }

    fn set_status<F: FnOnce(&mut Disclosure) -> Result<()>>(&self, id: &str, f: F) -> Result<Disclosure> {
        let out = {
            let mut g = self.disclosures.write();
            let d = g.iter_mut().find(|d| d.id == id).ok_or_else(|| anyhow!("no such disclosure"))?;
            f(d)?;
            d.clone()
        };
        self.save()?;
        Ok(out)
    }

    async fn openai_compatible_call(&self, kind: ProviderKind, endpoint: &str, key: Option<&str>, model: &str, system: &str, user: &str) -> Result<String> {
        let mut body = serde_json::json!({
            "model": model,
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        });
        // Not every compatible server knows this option; the prompt asks for JSON anyway.
        if !kind.custom_endpoint() {
            body["response_format"] = serde_json::json!({"type": "json_object"});
        }
        let mut rb = self.http.post(format!("{endpoint}/chat/completions")).json(&body);
        if let Some(k) = key {
            rb = rb.bearer_auth(k);
        }
        if kind == ProviderKind::OpenRouter {
            rb = rb.header("X-Title", "Invariant");
        }
        let resp = rb.send().await.with_context(|| format!("could not reach {endpoint}"))?;
        let status = resp.status();
        let v: serde_json::Value = resp.json().await.context("the provider did not return JSON")?;
        if !status.is_success() {
            let msg = v.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("request failed");
            bail!("{} returned {status}: {msg}", kind.title());
        }
        v.pointer("/choices/0/message/content").and_then(|c| c.as_str()).map(str::to_string).ok_or_else(|| anyhow!("{} returned no message content", kind.title()))
    }
}

fn check_endpoint(cfg: &ProviderConfig) -> Result<()> {
    match cfg.endpoint.as_deref().map(str::trim) {
        Some(e) if !e.is_empty() && !(e.starts_with("http://") || e.starts_with("https://")) => bail!("the endpoint must be an http(s) URL"),
        _ => Ok(()),
    }
}

/// Reads an OpenAI-style model list. OpenAI lists every kind of model without saying which can
/// chat, so the others are recognised by name; a model left out by mistake can still be typed.
fn chat_models(kind: ProviderKind, list: &serde_json::Value) -> Vec<ModelOption> {
    const OTHER: [&str; 15] = ["embedding", "tts", "whisper", "dall-e", "image", "moderation", "realtime", "transcribe", "audio", "sora", "babbage", "davinci", "instruct", "live", "translate"];
    let mut found: Vec<(i64, ModelOption)> = list["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["id"].as_str()?.to_string();
            if kind == ProviderKind::OpenAi && OTHER.iter().any(|o| id.contains(o)) {
                return None;
            }
            // OpenRouter says what a model writes.
            if m.pointer("/architecture/output_modalities").and_then(|o| o.as_array()).is_some_and(|o| !o.iter().any(|x| x == "text")) {
                return None;
            }
            let name = m["name"].as_str().unwrap_or(&id).to_string();
            Some((m["created"].as_i64().unwrap_or(0), ModelOption { id, name, context: m["context_length"].as_i64() }))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    found.into_iter().map(|(_, m)| m).collect()
}

/// Anthropic Models API through the official SDK, which returns the newest models first.
async fn anthropic_models(key: &str) -> Result<Vec<ModelOption>> {
    use anthropic::{Client, types::models::ModelListParams};
    let client = Client::new(key.to_string()).map_err(|e| anyhow!("invalid Anthropic API key: {e}"))?;
    let mut pages = client.models().list(ModelListParams::new().limit(1000)).auto_pager();
    let mut out = vec![];
    while let Some(m) = pages.try_next().await.map_err(|e| match &e {
        anthropic::CallError::Api(a) if a.status() == reqwest::StatusCode::UNAUTHORIZED => anyhow!("Anthropic did not accept this API key"),
        _ => anyhow!("Anthropic request failed: {e}"),
    })? {
        out.push(ModelOption { id: m.id.to_string(), name: m.display_name.clone(), context: m.max_input_tokens });
    }
    Ok(out)
}

/// Anthropic Messages API through the official SDK. Adaptive thinking, with the server-side
/// refusal fallback enabled so a declined request is answered by the fallback model instead of
/// failing. Returns the reply text and, when a fallback served it, that model's id.
async fn anthropic_call(key: &str, model: &str, system: &str, user: &str) -> Result<(String, Option<String>)> {
    use anthropic::Client;
    use anthropic::types::beta::messages::{
        BetaContentBlock, BetaEffortLevel, BetaFallbacksParam, BetaMessageParam, BetaOutputConfig, BetaStopReason, BetaThinkingConfigAdaptive, MessageCreateParams,
    };
    let client = Client::new(key.to_string()).map_err(|e| anyhow!("invalid Anthropic API key: {e}"))?;
    let params = MessageCreateParams::new(model.to_string(), [BetaMessageParam::user(user.to_string())], 16000)
        .system(system.to_string())
        .thinking(BetaThinkingConfigAdaptive::new())
        .output_config(BetaOutputConfig::new().effort(BetaEffortLevel::Medium))
        .add_beta("server-side-fallback-2026-07-01")
        .fallbacks(BetaFallbacksParam::Default);
    let message = client.beta().messages().create(params).await.map_err(|e| anyhow!("Anthropic request failed: {e}"))?;
    match message.stop_reason {
        Some(BetaStopReason::Refusal) => bail!("the model declined this request"),
        Some(BetaStopReason::MaxTokens) => bail!("the reply was cut off at the token limit"),
        _ => {}
    }
    // Blocks before the last `fallback` block come from the model that declined; read only the
    // answer that follows it.
    let start = message.content.iter().rposition(|b| b.kind() == "fallback").map(|i| i + 1).unwrap_or(0);
    let text: String = message.content[start..]
        .iter()
        .filter_map(|b| match b {
            BetaContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    let served_by = if start > 0 { Some(message.model.to_string()) } else { None };
    Ok((text, served_by))
}

fn digest(system: &str, user: &str) -> String {
    let mut h = Sha256::new();
    h.update(system.as_bytes());
    h.update([0u8]);
    h.update(user.as_bytes());
    hex::encode(h.finalize())
}

const ASK_PROMPT: &str = "You translate a business question into one read-only query. You receive concept pages \
(definitions and what holds them), tables with column names and types, and entities with the columns that hold \
them. You never see rows. SQL is Apache DataFusion dialect; name tables source.schema.table with each part \
double-quoted. To filter a column by meaning, join SPARQL_TABLE, for example: JOIN SPARQL_TABLE('SELECT ?raw WHERE \
{ GRAPH ?m { ?fv inv:field <COLUMN_IRI> ; inv:value ?raw ; inv:denotes <ENTITY_IRI> } }') g ON t.\"col\" = g.raw. \
When a page has a metric, never write its calculation yourself: SELECT METRIC(name) from the metric's own \
table, which must come first in FROM, and group or filter as the question asks. Do not hard-code raw values when an entity is given. Prefer SQL; use SPARQL only for questions about the \
vocabulary itself. Reply with one JSON object and nothing else: \
{\"language\":\"sql\",\"query\":\"...\",\"explanation\":\"one sentence\",\"pages\":[\"page IRIs you relied on\"]}";

const DRAFT_PROMPT: &str = "You draft concept pages for a business glossary from one document. For each business \
concept the document defines (not every noun), give a title, synonyms, a one or two sentence definition taken \
from the document, and a short Markdown body. Do not repeat concepts that already have a page. Reply with one JSON \
object and nothing else: {\"pages\":[{\"title\":\"...\",\"synonyms\":[],\"definition\":\"...\",\"markdown\":\"...\"}]}";

fn describe_question(app: &App, question: &str) -> (String, Vec<DisclosedItem>) {
    let (matched_pages, matched_entities) = crate::ask::matches(app, question);
    let all = app.pages();
    let mut pages: Vec<_> = all.iter().filter(|p| matched_pages.iter().any(|m| m.iri == p.iri)).collect();
    for p in &all {
        if pages.len() >= 40 {
            break;
        }
        if !pages.iter().any(|x| x.iri == p.iri) {
            pages.push(p);
        }
    }
    let mut out = format!("Question: {question}\n\nConcept pages:\n");
    let mut tables: std::collections::BTreeSet<String> = Default::default();
    for p in &pages {
        out.push_str(&format!("- <{}> {}: {}\n", p.iri, p.title, one_line(&p.definition)));
        if !p.markdown.trim().is_empty() && matched_pages.iter().any(|m| m.iri == p.iri) {
            out.push_str(&format!("  notes: {}\n", p.markdown.chars().take(1500).collect::<String>().replace('\n', " ")));
        }
        if let Some(m) = p.metric.as_ref().filter(|_| p.status != "deprecated") {
            out.push_str(&format!("  metric: METRIC({}) from {}: {}\n", m.name, m.base.label, one_line(&m.sql)));
            if let Some(t) = invariant_semantic::semantics::table_ref_from_iri(&app.ks.iris, &m.base.iri) {
                tables.insert(t.sql_name());
            }
        }
        for h in &p.held_in {
            out.push_str(&format!("  held in {}\n", h.label));
            if let Some(c) = invariant_semantic::semantics::column_ref_from_iri(&app.ks.iris, &h.iri) {
                tables.insert(c.table.sql_name());
            } else if let Some(t) = invariant_semantic::semantics::table_ref_from_iri(&app.ks.iris, &h.iri) {
                tables.insert(t.sql_name());
            }
        }
    }
    if !matched_entities.is_empty() {
        out.push_str("\nEntities named in the question:\n");
        for e in &matched_entities {
            out.push_str(&format!("- <{}> {} (written \"{}\")\n", e.iri, e.label, e.matched));
            for c in &e.columns {
                out.push_str(&format!("  held in column {}.{} <{}>\n", c.table, c.column, c.iri));
                tables.insert(c.table.clone());
            }
        }
    }
    // Columns bound to entity sets, so the model can filter by meaning.
    let columns = app.columns();
    for c in columns.iter().filter(|c| c.scheme.is_some()) {
        tables.insert(c.table.clone());
    }
    out.push_str("\nTables:\n");
    let mut n_tables = 0;
    let mut n_columns = 0;
    for m in app.metas() {
        for t in &m.tables {
            if !tables.contains(&t.table.sql_name()) && n_tables >= 1 && !tables.is_empty() {
                continue;
            }
            n_tables += 1;
            if n_tables > 40 {
                break;
            }
            out.push_str(&format!("{}\n", t.table.sql_name()));
            for c in &t.columns {
                n_columns += 1;
                let col = app.ks.iris.column(&t.column_ref(&c.name));
                let set = columns.iter().find(|x| x.iri == col.as_str()).and_then(|x| x.scheme.as_ref()).map(|s| format!(" holds {}; column IRI <{}>", s.1, col.as_str())).unwrap_or_default();
                out.push_str(&format!("  - {} {}{set}\n", c.name, c.data_type));
            }
        }
    }
    let items = vec![
        DisclosedItem { kind: "question".into(), label: "Your question".into(), count: 1 },
        DisclosedItem { kind: "page".into(), label: "Concept page titles, definitions, metric calculations and links".into(), count: pages.len() },
        DisclosedItem { kind: "entity".into(), label: "Entity names and IRIs from the question".into(), count: matched_entities.len() },
        DisclosedItem { kind: "column".into(), label: "Table and column names and types".into(), count: n_columns },
    ];
    (out, items)
}

#[derive(Deserialize)]
struct AnswerReply {
    #[serde(default)]
    language: String,
    query: String,
    #[serde(default)]
    explanation: String,
    #[serde(default)]
    pages: Vec<String>,
}

fn json_part(reply: &str) -> Result<&str> {
    match (reply.find('{'), reply.rfind('}')) {
        (Some(a), Some(b)) if b > a => Ok(&reply[a..=b]),
        _ => bail!("the model did not return a JSON object"),
    }
}

/// Runs the model's query read-only. The query is returned even when it fails, so the person
/// can see what was written.
async fn answer_question(app: &App, engine: &invariant_query::hybrid::HybridEngine, reply: &str) -> Result<serde_json::Value> {
    let a: AnswerReply = serde_json::from_str(json_part(reply)?).context("the model's JSON did not match the requested shape")?;
    let language = if a.language.eq_ignore_ascii_case("sparql") { "sparql" } else { "sql" };
    let pages: Vec<_> = a.pages.iter().filter_map(|i| app.page(i)).map(|p| serde_json::json!({"iri": p.iri, "title": p.title})).collect();
    let (result, error) = match app.run_in(engine, language, &a.query).await {
        Ok(r) => (Some(r), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    Ok(serde_json::json!({"language": language, "query": a.query, "explanation": a.explanation, "pages": pages, "result": result, "error": error}))
}

#[derive(Deserialize)]
struct Drafts {
    #[serde(default)]
    pages: Vec<DraftPage>,
}

#[derive(Deserialize)]
struct DraftPage {
    title: String,
    #[serde(default)]
    synonyms: Vec<String>,
    #[serde(default)]
    definition: String,
    #[serde(default)]
    markdown: String,
}

/// Each draft is an ordinary page proposal citing the document; nothing publishes itself.
fn drafts_to_proposals(app: &App, reply: &str, document: &str, proposed_by: &str) -> Result<(Vec<Proposal>, Vec<String>)> {
    let d: Drafts = serde_json::from_str(json_part(reply)?).context("the model's JSON did not match the requested shape")?;
    let doc = app.document(document).ok_or_else(|| anyhow!("the document was removed"))?;
    let existing: Vec<String> = app.pages().iter().map(|p| p.title.to_lowercase()).collect();
    let mut props = vec![];
    let mut ignored = vec![];
    for p in d.pages.into_iter().take(30) {
        if existing.contains(&p.title.trim().to_lowercase()) {
            ignored.push(format!("{}: a page already exists", p.title));
            continue;
        }
        let spec = invariant_semantic::pages::PageSpec {
            title: p.title.clone(),
            synonyms: p.synonyms,
            definition: p.definition,
            markdown: p.markdown,
            domain: doc.domain.clone(),
            sources: vec![doc.iri.clone()],
            ..Default::default()
        };
        let v = app.ks.read();
        match invariant_semantic::pages::proposal(&app.ks.iris, v.store, spec, proposed_by) {
            Ok(x) => props.push(x),
            Err(e) => ignored.push(format!("{}: {e:#}", p.title)),
        }
    }
    Ok((props, ignored))
}

/// The user message: metadata only, plus (on request) published codes of approved fields.
fn describe_metadata(app: &App, req: &SuggestRequest) -> Result<(String, Vec<DisclosedItem>, Vec<String>)> {
    let metas = app.metas();
    let mut out = String::new();
    let mut tables = 0usize;
    let mut columns = 0usize;
    let mut values = 0usize;
    let mut withheld = vec![];
    let max_v = req.max_values_per_field.unwrap_or(20).min(50);
    let mut sources = 0usize;
    for m in metas.iter().filter(|m| req.sources.is_empty() || req.sources.contains(&m.id)) {
        sources += 1;
        out.push_str(&format!("Source {} ({:?})\n", m.id, m.kind));
        for t in &m.tables {
            tables += 1;
            out.push_str(&format!("\nTable {} [{}]", t.table.sql_name(), t.kind));
            if let Some(c) = &t.comment {
                out.push_str(&format!(" — {}", one_line(c)));
            }
            out.push('\n');
            if !t.primary_key.is_empty() {
                out.push_str(&format!("  primary key: {}\n", t.primary_key.join(", ")));
            }
            for fk in &t.foreign_keys {
                out.push_str(&format!("  foreign key: ({}) -> {}({})\n", fk.columns.join(", "), fk.references.sql_name(), fk.referenced_columns.join(", ")));
            }
            for c in &t.columns {
                columns += 1;
                out.push_str(&format!("  - {} {}", c.name, c.data_type));
                if let Some(cm) = &c.comment {
                    out.push_str(&format!(" — {}", one_line(cm)));
                }
                let decision = extraction_decision(t, c, &app.policy);
                if req.include_values {
                    match decision {
                        ExtractionDecision::Extract => {
                            let col = ColumnRef { table: t.table.clone(), column: c.name.clone() };
                            let codes = published_codes(app, &col, max_v)?;
                            if !codes.is_empty() {
                                values += codes.len();
                                out.push_str(&format!(" (codes: {})", codes.join(", ")));
                            }
                        }
                        other => withheld.push(format!("{}.{}: values withheld ({})", t.table.sql_name(), c.name, reason(&other))),
                    }
                }
                out.push('\n');
            }
        }
        out.push('\n');
    }
    let mut items = vec![];
    if sources > 0 {
        items.push(DisclosedItem { kind: "source".into(), label: "Source ids and kinds".into(), count: sources });
        items.push(DisclosedItem { kind: "table".into(), label: "Table names, comments, keys".into(), count: tables });
        items.push(DisclosedItem { kind: "column".into(), label: "Column names, types, comments".into(), count: columns });
        if req.include_values {
            items.push(DisclosedItem { kind: "value".into(), label: "Published codes from approved fields".into(), count: values });
        }
    }
    Ok((out, items, withheld))
}

fn reason(d: &ExtractionDecision) -> String {
    match d {
        ExtractionDecision::Extract => "approved".into(),
        ExtractionDecision::SkipSensitive { sensitivity } => format!("sensitive: {sensitivity:?}").to_lowercase(),
        ExtractionDecision::SkipHighCardinality { distinct } => format!("high cardinality: ~{distinct} distinct"),
        ExtractionDecision::SkipType { data_type } => format!("not a code field: {data_type}"),
        ExtractionDecision::SkipKey => "row identifier".into(),
    }
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(240).collect()
}

fn published_codes(app: &App, col: &ColumnRef, max: usize) -> Result<Vec<String>> {
    let ci = app.ks.iris.column(col);
    let q = format!(
        "SELECT ?v ?n WHERE {{ GRAPH ?g {{ ?fv <{}> <{}> ; <{}> ?v . OPTIONAL {{ ?fv <{}> ?n }} }} }} ORDER BY DESC(?n) LIMIT {max}",
        inv::FIELD.as_str(),
        ci.as_str(),
        inv::VALUE.as_str(),
        inv::OCCURRENCES.as_str()
    );
    let out = app.ks.sparql(&q, &[])?;
    Ok(out
        .table()
        .ok()
        .map(|t| {
            t.rows
                .iter()
                .filter_map(|r| match r.first() {
                    Some(Some(Term::Literal(l))) => Some(l.value().to_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default())
}

#[derive(Deserialize, Default)]
struct Suggestions {
    #[serde(default)]
    concepts: Vec<ConceptSuggestion>,
    #[serde(default)]
    relationships: Vec<RelationshipSuggestion>,
}

#[derive(Deserialize)]
struct ConceptSuggestion {
    label: String,
    #[serde(default)]
    definition: String,
    #[serde(default)]
    tables: Vec<String>,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    confidence: Option<f64>,
}

#[derive(Deserialize)]
struct RelationshipSuggestion {
    label: String,
    from_table: String,
    from_column: String,
    to_table: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    confidence: Option<f64>,
}

fn slug(label: &str) -> String {
    let s: String = label.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}

fn camel(label: &str) -> String {
    let mut out = String::new();
    for (i, w) in label.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).enumerate() {
        let w = w.to_lowercase();
        if i == 0 {
            out.push_str(&w);
        } else {
            out.push_str(&title_case(&w));
        }
    }
    out
}

/// Parse the model's JSON. Every table and column it names must exist in discovered metadata;
/// anything else is ignored and reported, never published.
pub fn suggestions_to_proposals(app: &App, reply: &str, proposed_by: &str) -> Result<(Vec<Proposal>, Vec<String>)> {
    let json = match (reply.find('{'), reply.rfind('}')) {
        (Some(a), Some(b)) if b > a => &reply[a..=b],
        _ => bail!("the model did not return a JSON object"),
    };
    let s: Suggestions = serde_json::from_str(json).context("the model's JSON did not match the requested shape")?;
    let metas = app.metas();
    let tables: BTreeMap<String, &invariant_semantic::model::TableMeta> = metas.iter().flat_map(|m| m.tables.iter()).map(|t| (t.table.sql_name(), t)).collect();
    let iris = &app.ks.iris;
    let mut props = vec![];
    let mut ignored = vec![];
    for c in s.concepts.into_iter().take(50) {
        let sl = slug(&c.label);
        if sl.is_empty() {
            ignored.push("concept without a label".into());
            continue;
        }
        let (known, unknown): (Vec<String>, Vec<String>) = c.tables.iter().cloned().partition(|t| tables.contains_key(t));
        for u in unknown {
            ignored.push(format!("concept {}: unknown table {u}", c.label));
        }
        if known.is_empty() {
            continue;
        }
        let refs: Vec<TableRef> = known.iter().map(|k| tables[k].table.clone()).collect();
        let domain = app.domain_of(&refs[0]);
        let label = title_case(c.label.trim());
        let definition = if c.definition.trim().is_empty() { format!("{label} (definition to be written by a reviewer).") } else { c.definition.trim().to_string() };
        let cs = {
            let view = app.ks.read();
            concept_changeset(iris, view.store, &sl, &label, &definition, &domain, &refs)
        };
        let Some(cs) = cs else {
            ignored.push(format!("concept {label}: its IRI is already used by another resource"));
            continue;
        };
        let title = if refs.len() > 1 { format!("{} tables describe the same concept: {label}", refs.len()) } else { format!("{} describes {label}", known[0]) };
        let mut p = Proposal::new(
            ProposalKind::ConceptMatch,
            format!("concept:{sl}:{}", known.join("+")),
            &domain,
            title,
            known.join(", "),
            iris.concept(&sl).into_string(),
            c.confidence.unwrap_or(0.5).clamp(0.0, 0.95),
            vec![Evidence { label: "Model rationale".into(), detail: c.reason.clone(), weight: 0.5 }, Evidence { label: "Proposed definition".into(), detail: definition.clone(), weight: 0.0 }],
            &cs,
        );
        p.proposed_by = proposed_by.to_string();
        p.payload = serde_json::json!({"concept": sl, "label": label, "tables": known});
        props.push(p);
    }
    for r in s.relationships.into_iter().take(100) {
        let (Some(from), Some(to)) = (tables.get(&r.from_table), tables.get(&r.to_table)) else {
            ignored.push(format!("relationship {}: unknown table", r.label));
            continue;
        };
        if !from.columns.iter().any(|c| c.name == r.from_column) {
            ignored.push(format!("relationship {}: unknown column {}.{}", r.label, r.from_table, r.from_column));
            continue;
        }
        let name = camel(&r.label);
        if name.is_empty() {
            ignored.push("relationship without a label".into());
            continue;
        }
        let domain = app.domain_of(&from.table);
        let col = ColumnRef { table: from.table.clone(), column: r.from_column.clone() };
        let from_iri = iris.column(&col);
        let to_iri = iris.table(&to.table);
        let signature = format!("{from_iri} {to_iri} {name}");
        let property = iris.ontology_term(&domain, &format!("relationship-{}", invariant_core::vocab::short_hash(&signature)));
        let cs = relationship_changeset(app, &col, &to.table, &property, r.label.trim(), &r.reason, &domain);
        let fk_backed = from.foreign_keys.iter().any(|fk| fk.columns == [r.from_column.clone()] && fk.references == to.table);
        let mut evidence = vec![Evidence { label: "Model rationale".into(), detail: r.reason.clone(), weight: 0.5 }];
        if fk_backed {
            evidence.push(Evidence { label: "Foreign key".into(), detail: format!("{}.{} references {}", r.from_table, r.from_column, r.to_table), weight: 0.4 });
        }
        let mut p = Proposal::new(
            ProposalKind::Relationship,
            format!("relationship:{}.{}->{}:{name}", r.from_table, r.from_column, r.to_table),
            &domain,
            format!("{}.{} {} {}", r.from_table, r.from_column, r.label.trim(), r.to_table),
            format!("{}.{}", r.from_table, r.from_column),
            property.into_string(),
            (r.confidence.unwrap_or(0.5) + if fk_backed { 0.2 } else { 0.0 }).clamp(0.0, 0.95),
            evidence,
            &cs,
        );
        p.proposed_by = proposed_by.to_string();
        if !fk_backed {
            p.flags.push("no_foreign_key".into());
        }
        props.push(p);
    }
    Ok((props, ignored))
}

fn relationship_changeset(app: &App, col: &ColumnRef, to: &TableRef, prop: &NamedNode, label: &str, reason: &str, domain: &str) -> Changeset {
    let iris = &app.ks.iris;
    let mut cs = Changeset::default();
    let og = iris.graph(Layer::Concepts, domain);
    let mg = iris.graph(Layer::Mappings, domain);
    let en = |s: &str| -> Term { Literal::new_language_tagged_literal_unchecked(s, "en").into() };
    cs.add(prop.clone(), rdf::TYPE.into_owned(), owl::OBJECT_PROPERTY.into_owned(), &og);
    cs.add(prop.clone(), rdfs::LABEL.into_owned(), en(label), &og);
    if !reason.trim().is_empty() {
        cs.add(prop.clone(), rdfs::COMMENT.into_owned(), en(reason.trim()), &og);
    }
    // Domain and range follow the classes the tables are already mapped to, when published.
    if let Some(c) = mapped_class(app, &col.table) {
        cs.add(prop.clone(), rdfs::DOMAIN.into_owned(), c, &og);
    }
    if let Some(c) = mapped_class(app, to) {
        cs.add(prop.clone(), rdfs::RANGE.into_owned(), c, &og);
    }
    let ci = iris.column(col);
    cs.added.push(mapping::property_quad(ci.as_str(), prop.clone(), &mg));
    // Without one key column there is nothing to join on.
    if let Some(key) = app.metas().iter().flat_map(|m| &m.tables).find(|t| t.table == *to).and_then(|t| match t.primary_key.as_slice() {
        [key] => Some(iris.column(&t.column_ref(key))),
        _ => None,
    }) {
        cs.added.extend(mapping::reference_quads(ci.as_str(), key.as_str(), false, &mg));
    }
    cs
}

fn mapped_class(app: &App, t: &TableRef) -> Option<NamedNode> {
    let ti = app.ks.iris.table(t);
    let q = format!(
        "SELECT DISTINCT ?c WHERE {{ GRAPH ?g {{ <{}#subject> <{}> ?c }} GRAPH ?o {{ ?c a ?kind }} VALUES ?kind {{ <{}> <{}> }} }} LIMIT 2",
        ti.as_str(),
        rr::CLASS.as_str(),
        owl::CLASS.as_str(),
        rdfs::CLASS.as_str()
    );
    let out = app.ks.sparql(&q, &[]).ok()?;
    let t = out.table().ok()?;
    if t.rows.len() != 1 {
        return None;
    }
    match t.rows.first()?.first()? {
        Some(Term::NamedNode(n)) => Some(n.clone()),
        _ => None,
    }
}
