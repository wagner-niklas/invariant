//! Credentials that are stored: readable only by the user who runs the server and, with a key
//! from outside the data folder (`INVARIANT_SECRET_KEY`), encrypted with AES-256-GCM.
//!
//! What cannot be decrypted stops nothing. It is left as it is, and kept aside only when
//! new credentials have to be stored.

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use invariant_state::State;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

pub const VARIABLE: &str = "INVARIANT_SECRET_KEY";
const METHOD: &str = "aes-256-gcm";

/// The key that credentials are encrypted with.
#[derive(Clone)]
pub struct SecretKey(Arc<LessSafeKey>);

impl SecretKey {
    /// 32 random bytes, in Base64 or as 64 hexadecimal digits.
    pub fn parse(text: &str) -> Result<SecretKey> {
        let text = text.trim();
        let bytes = match hex::decode(text) {
            Ok(b) if b.len() == 32 => b,
            _ => BASE64.decode(text).ok().filter(|b| b.len() == 32).ok_or_else(|| anyhow!("{VARIABLE} must be 32 random bytes in Base64. Create one with: openssl rand -base64 32"))?,
        };
        Ok(SecretKey(Arc::new(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &bytes).map_err(|_| anyhow!("{VARIABLE} cannot be used"))?))))
    }

    /// The key in the environment, if there is one.
    pub fn from_env() -> Result<Option<SecretKey>> {
        std::env::var(VARIABLE).ok().filter(|v| !v.trim().is_empty()).map(|v| SecretKey::parse(&v)).transpose()
    }

    /// `name` is part of what is protected: one file cannot be passed off as another.
    fn seal(&self, name: &str, mut data: Vec<u8>) -> Result<Sealed> {
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce).map_err(|_| anyhow!("no random numbers"))?;
        self.0.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(name), &mut data).map_err(|_| anyhow!("could not encrypt {name}"))?;
        Ok(Sealed { encrypted: METHOD.into(), nonce: BASE64.encode(nonce), data: BASE64.encode(data) })
    }

    fn open(&self, name: &str, sealed: &Sealed) -> Option<Vec<u8>> {
        let nonce = Nonce::try_assume_unique_for_key(&BASE64.decode(&sealed.nonce).ok()?).ok()?;
        let mut data = BASE64.decode(&sealed.data).ok()?;
        let plain = self.0.open_in_place(nonce, Aad::from(name), &mut data).ok()?.len();
        data.truncate(plain);
        Some(data)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sealed {
    encrypted: String,
    nonce: String,
    data: String,
}

pub struct SecretFile {
    state: Arc<State>,
    name: String,
    key: Option<SecretKey>,
    /// The file is encrypted, and not with this key.
    locked: parking_lot::Mutex<bool>,
}

impl SecretFile {
    /// Reads the document. One that is not encrypted yet is encrypted now, if there is a key.
    pub fn open<T: Default + Serialize + DeserializeOwned>(state: Arc<State>, name: &str, key: Option<SecretKey>) -> Result<(SecretFile, T)> {
        let file = SecretFile { state, name: name.to_string(), key, locked: false.into() };
        let Some(bytes) = file.state.get(name)? else { return Ok((file, T::default())) };
        let Ok(sealed) = serde_json::from_slice::<Sealed>(&bytes) else {
            let value: T = serde_json::from_slice(&bytes).with_context(|| format!("reading {name}"))?;
            if file.key.is_some() {
                file.save(&value, false)?;
                file.state.forget_replaced()?;
                tracing::info!("Encrypted {name}");
            }
            return Ok((file, value));
        };
        if sealed.encrypted != METHOD {
            bail!("{name} is encrypted with {}, which this version does not know", sealed.encrypted);
        }
        if let Some(plain) = file.key.as_ref().and_then(|k| k.open(name, &sealed)) {
            return Ok((file, serde_json::from_slice(&plain)?));
        }
        tracing::warn!(
            "{name} cannot be read: {}. Start with the right key, or enter these credentials again",
            if file.key.is_some() { format!("{VARIABLE} is not the key it was encrypted with") } else { format!("it is encrypted and {VARIABLE} is not set") }
        );
        *file.locked.lock() = true;
        Ok((file, T::default()))
    }

    /// Whether the stored credentials cannot be read with this key.
    pub fn locked(&self) -> bool {
        *self.locked.lock()
    }

    pub fn encrypted(&self) -> bool {
        self.key.is_some()
    }

    /// `empty`: there is nothing in it. Then it does not replace a file that cannot be read.
    pub fn save<T: Serialize>(&self, value: &T, empty: bool) -> Result<()> {
        // Held while writing, so that the last change is also the one that is stored.
        let mut locked = self.locked.lock();
        if *locked {
            if empty {
                return Ok(());
            }
            let aside = format!("{}.locked-{}.json", self.name.trim_end_matches(".json"), chrono::Utc::now().format("%Y%m%d%H%M%S"));
            if let Some(old) = self.state.get(&self.name)? {
                self.state.put(&aside, &old)?;
                tracing::warn!("Kept the credentials that cannot be read as {aside}");
            }
            *locked = false;
        }
        let bytes = serde_json::to_vec(value)?;
        match &self.key {
            Some(k) => self.state.write(&self.name, &k.seal(&self.name, bytes)?),
            None => self.state.put(&self.name, &bytes),
        }
    }
}

/// Replaces a file at once. It is readable only by the current user from its first moment.
pub fn write_private(p: &Path, bytes: &[u8]) -> Result<()> {
    let dir = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.persist(p)?;
    Ok(())
}
