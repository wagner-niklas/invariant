//! Browser sessions, kept where the users are, and the lasting record of who signed in.
//!
//! The browser holds a random id in a cookie that page scripts cannot read. A session says which
//! account it is and in what state that account was. Rights are looked up at each request, and a
//! new password or a removed account ends every session of it at once.

use crate::{Auth, SESSION, Scope, TokenKind, TokenRecord, hash, now};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use tower_sessions::session::{Id, Record};
use tower_sessions::session_store::{self, SessionStore};

/// How long a sign-in lasts.
pub const SESSION_DAYS: i64 = 14;
/// The key under which a session says who it is.
pub const WHO: &str = "who";

/// What a session holds.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Who {
    pub account: String,
    pub epoch: u32,
}

/// Something that happened around signing in.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub at: String,
    /// `signed_in`, `failed`, `password`, `invited`, `signed_up`, `rights`, `removed`, `token`.
    pub kind: String,
    pub message: String,
}

#[derive(Default)]
pub(crate) struct Memory {
    sessions: BTreeMap<String, (String, String)>,
    events: Vec<Event>,
}

impl Auth {
    /// What the holder of a session may do now, or nothing if the session has ended.
    pub fn session(&self, who: &Who) -> Option<TokenRecord> {
        let g = self.read();
        let a = g.accounts.iter().find(|a| a.id == who.account && a.epoch == who.epoch && !a.scopes.is_empty())?;
        Some(TokenRecord {
            id: format!("session:{}", a.id),
            name: a.name.clone(),
            prefix: String::new(),
            hash: String::new(),
            kind: TokenKind::Access,
            scopes: Scope::ALL.into_iter().filter(|s| a.scopes.contains(s)).collect(),
            created_at: a.signed_in_at.clone().unwrap_or_else(now),
            created_by: a.name.clone(),
            expires_at: None,
            last_used_at: None,
            revoked_at: None,
            origin: SESSION.into(),
            pair: None,
            granted_by: Some(a.id.clone()),
            login: Some(a.email.clone()).filter(|e| !e.is_empty()),
            epoch: a.epoch,
        })
    }

    /// Whether what somebody held a while ago still counts, for answers that go on for long.
    pub fn still(&self, held: &TokenRecord) -> bool {
        if held.origin == SESSION {
            let account = held.granted_by.clone().unwrap_or_default();
            return self.session(&Who { account, epoch: held.epoch }).is_some_and(|now| now.scopes == held.scopes);
        }
        let g = self.read();
        g.tokens.iter().find(|t| t.id == held.id).and_then(|t| g.standing(t)).is_some_and(|t| t.scopes == held.scopes)
    }

    /// Writes down what happened. A failure to do so is logged and stops nothing.
    pub fn record(&self, kind: &str, message: impl Into<String>) {
        let event = Event { at: now(), kind: kind.into(), message: message.into() };
        tracing::info!(kind, message = %event.message);
        match &self.directory {
            Some(d) => {
                if let Err(e) = d.record(&uuid::Uuid::now_v7().to_string(), &event) {
                    tracing::warn!("A sign-in record could not be stored: {e:#}");
                }
            }
            None => self.memory.lock().events.push(event),
        }
    }

    /// The newest first.
    pub fn events(&self, most: usize) -> anyhow::Result<Vec<Event>> {
        match &self.directory {
            Some(d) => d.events(most),
            None => Ok(self.memory.lock().events.iter().rev().take(most).cloned().collect()),
        }
    }
}

/// The sessions of [`tower_sessions`], beside the users.
#[derive(Clone)]
pub struct Store(pub Arc<Auth>);

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Store")
    }
}

fn failed(e: impl std::fmt::Display) -> session_store::Error {
    session_store::Error::Backend(format!("{e:#}"))
}

/// Stored by its hash, so that whoever reads the database holds no session.
fn key(id: &Id) -> String {
    hash(&id.to_string())
}

fn until(record: &Record) -> String {
    let at = chrono::DateTime::from_timestamp(record.expiry_date.unix_timestamp(), 0).unwrap_or_default();
    at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[async_trait::async_trait]
impl SessionStore for Store {
    async fn create(&self, record: &mut Record) -> session_store::Result<()> {
        // Ids are 128 random bits: two of them do not meet.
        if let Some(d) = &self.0.directory {
            d.delete_ended_sessions(&now()).map_err(failed)?;
        }
        self.save(record).await
    }

    async fn save(&self, record: &Record) -> session_store::Result<()> {
        let body = serde_json::to_string(record).map_err(failed)?;
        match &self.0.directory {
            Some(d) => d.save_session(&key(&record.id), &until(record), &body).map_err(failed),
            None => {
                self.0.memory.lock().sessions.insert(key(&record.id), (until(record), body));
                Ok(())
            }
        }
    }

    async fn load(&self, id: &Id) -> session_store::Result<Option<Record>> {
        let body = match &self.0.directory {
            Some(d) => d.session(&key(id), &now()).map_err(failed)?,
            None => self.0.memory.lock().sessions.get(&key(id)).filter(|(until, _)| *until > now()).map(|(_, body)| body.clone()),
        };
        body.map(|b| serde_json::from_str(&b).map_err(failed)).transpose()
    }

    async fn delete(&self, id: &Id) -> session_store::Result<()> {
        match &self.0.directory {
            Some(d) => d.delete_session(&key(id)).map_err(failed),
            None => {
                self.0.memory.lock().sessions.remove(&key(id));
                Ok(())
            }
        }
    }
}
