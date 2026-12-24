//! People: invitations, sign-up, passwords and links. Only a slow, salted hash (Argon2id) of a
//! password is stored.

use crate::sessions::Who;
use crate::{Auth, Scope, hash, now, random_secret};
use anyhow::{Result, anyhow, bail};
use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use parking_lot::Mutex;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const INVITATION_DAYS: i64 = 7;
const RESET_DAYS: i64 = 1;
/// What NIST SP 800-63B asks of a password that is used alone.
pub const SHORTEST_PASSWORD: usize = 8;
const LONGEST_PASSWORD: usize = 1000;
/// Who made an account that somebody asked for themselves.
pub const SIGN_UP: &str = "sign-up";
/// The most requests that wait for an administrator.
const MOST_WAITING: usize = 100;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    /// Empty only for the first administrator, until they enter it.
    pub email: String,
    pub name: String,
    /// None for somebody who signed up and waits to be let in.
    #[serde(deserialize_with = "crate::known_scopes")]
    pub scopes: Vec<Scope>,
    /// Argon2id. None until the person has chosen a password.
    pub password: Option<String>,
    pub created_at: String,
    pub created_by: String,
    pub signed_in_at: Option<String>,
    /// Who they are at the identity provider, once they signed in through it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// Goes up when the password changes, which ends the sessions from before.
    #[serde(default)]
    pub epoch: u32,
}

impl Account {
    pub(crate) fn is_admin_who_can_sign_in(&self) -> bool {
        self.scopes.contains(&Scope::Admin) && (self.password.is_some() || self.identity.is_some())
    }

    /// Signed up, and nobody let them in yet.
    pub fn waits(&self) -> bool {
        self.scopes.is_empty()
    }

    fn who(&mut self) -> Who {
        self.signed_in_at = Some(now());
        Who { account: self.id.clone(), epoch: self.epoch }
    }
}

/// Lets somebody choose the password of an account, once.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Link {
    hash: String,
    account: String,
    pub(crate) expires_at: String,
}

impl Link {
    /// Stored by the hash of its secret.
    pub(crate) fn id(&self) -> &str {
        &self.hash
    }
}

fn in_days(days: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::days(days)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn email(text: &str) -> Result<String> {
    let e = text.trim().to_lowercase();
    match e.split_once('@') {
        Some((name, host)) if !name.is_empty() && !host.is_empty() && !host.contains('@') && e.len() <= 254 && !e.chars().any(|c| c.is_whitespace() || c.is_control()) => Ok(e),
        _ => bail!("\"{}\" is not an email address", text.trim()),
    }
}

fn short_name(name: &str) -> Result<String> {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).take(80).collect();
    if name.is_empty() {
        bail!("Enter your name.");
    }
    Ok(name)
}

/// Why a password is not taken, if it is not. Only its length counts.
pub fn acceptable_password(password: &str) -> Result<()> {
    if !(SHORTEST_PASSWORD..=LONGEST_PASSWORD).contains(&password.chars().count()) {
        bail!("The password needs at least {SHORTEST_PASSWORD} characters and at most {LONGEST_PASSWORD}.");
    }
    Ok(())
}

/// Takes memory and a processor on purpose.
pub fn make_password_hash(password: &str) -> Result<String> {
    let mut salt = [0u8; 16];
    rand::rng().fill_bytes(&mut salt);
    let salt = SaltString::encode_b64(&salt).map_err(|e| anyhow!("{e}"))?;
    Ok(Argon2::default().hash_password(password.as_bytes(), &salt).map_err(|e| anyhow!("{e}"))?.to_string())
}

/// Takes as long without an account as with one, so the time does not tell which addresses exist.
pub fn is_password(stored: Option<&str>, password: &str) -> bool {
    static NOBODY: LazyLock<String> = LazyLock::new(|| make_password_hash(&random_secret("")).unwrap_or_default());
    let right = PasswordHash::new(stored.unwrap_or(&NOBODY)).is_ok_and(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok());
    right && stored.is_some()
}

/// Slows down guessing. Addresses share a fixed number of places, so nobody can fill the memory,
/// and an address without an account is treated like any other.
pub struct Attempts(Mutex<Vec<(u32, Option<Instant>)>>);

impl Default for Attempts {
    fn default() -> Self {
        Attempts(Mutex::new(vec![(0, None); 4096]))
    }
}

impl Attempts {
    pub const FREE: u32 = 5;

    fn place(email: &str) -> usize {
        usize::from_str_radix(&hash(email)[..3], 16).unwrap_or(0)
    }

    /// Counts an attempt, or says how many seconds to wait. Counted before the password is
    /// checked, so that many at once gain nothing.
    pub fn start(&self, email: &str) -> Result<(), u64> {
        let mut g = self.0.lock();
        let (count, last) = &mut g[Self::place(email)];
        let since = last.map_or(Duration::MAX, |l| l.elapsed());
        if since > Duration::from_secs(15 * 60) {
            *count = 0;
        }
        let wait = Duration::from_secs(if *count < Self::FREE { 0 } else { 1 << (*count - Self::FREE).min(6) });
        if since < wait {
            return Err((wait - since).as_secs() + 1);
        }
        *count += 1;
        *last = Some(Instant::now());
        Ok(())
    }

    pub fn succeeded(&self, email: &str) {
        self.0.lock()[Self::place(email)] = (0, None);
    }
}

const USED: &str = "This link has been used or has expired. Ask an administrator for a new one.";
const WRONG: &str = "The email address or the password is wrong.";

/// A link that does not work, or a password that is not the right one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unusable {
    Link,
    Password,
}

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Unusable::Link => USED,
            Unusable::Password => WRONG,
        })
    }
}

impl std::error::Error for Unusable {}

fn new_link(links: &mut Vec<Link>, account: &str, days: i64) -> String {
    let secret = random_secret("link_");
    links.retain(|l| l.account != account && l.expires_at > now());
    links.push(Link { hash: hash(&secret), account: account.into(), expires_at: in_days(days) });
    secret
}

fn new_account(email: String, name: String, scopes: Vec<Scope>, by: &str) -> Account {
    Account { id: uuid::Uuid::now_v7().to_string(), email, name, scopes, password: None, created_at: now(), created_by: by.into(), signed_in_at: None, identity: None, epoch: 0 }
}

impl Auth {
    /// Whether somebody can sign in with a password.
    pub fn has_accounts(&self) -> bool {
        self.read().accounts.iter().any(|a| a.password.is_some())
    }

    /// Whether an administrator has signed in. From then on there is no setup link.
    pub fn is_set_up(&self) -> bool {
        let g = self.read();
        g.set_up || g.accounts.iter().any(Account::is_admin_who_can_sign_in)
    }

    pub fn accounts(&self) -> Vec<Account> {
        self.read().accounts.clone()
    }

    /// A new account and the link to choose its password.
    pub fn invite(&self, address: &str, scopes: Vec<Scope>, by: &str) -> Result<(Account, String)> {
        let address = email(address)?;
        if scopes.is_empty() {
            bail!("Choose at least one right.");
        }
        self.change(|g| {
            if let Some(a) = g.accounts.iter().find(|a| a.email == address) {
                if a.waits() {
                    bail!("{address} has signed up and waits. Let them in, or remove the request and invite them");
                }
                bail!("{address} already has an account");
            }
            let a = new_account(address, String::new(), scopes, by);
            g.accounts.push(a.clone());
            Ok((a.clone(), new_link(&mut g.links, &a.id, INVITATION_DAYS)))
        })
    }

    /// Somebody asks for an account. It may do nothing until an administrator gives it rights.
    /// Nothing tells them whether the address was known already.
    pub fn sign_up(&self, address: &str, name: &str, password: String) -> Result<bool> {
        let address = email(address)?;
        let name = short_name(name)?;
        self.change(|g| {
            if !g.set_up {
                bail!("This server has no administrator yet. Open the setup link from its log.");
            }
            if g.accounts.iter().filter(|a| a.waits()).count() >= MOST_WAITING {
                bail!("Too many requests are waiting. Ask an administrator for an invitation.");
            }
            if g.accounts.iter().any(|a| a.email == address) {
                return Ok(false);
            }
            let taken = g.accounts.iter().any(|a| a.name.to_lowercase() == name.to_lowercase());
            let name = if taken { format!("{name} ({address})") } else { name };
            g.accounts.push(Account { password: Some(password), ..new_account(address, name, vec![], SIGN_UP) });
            Ok(true)
        })
    }

    /// A new link for somebody who has none any more or forgot the password. Earlier ones end.
    pub fn renew_link(&self, id: &str) -> Result<(Account, String)> {
        self.change(|g| {
            let a = g.accounts.iter().find(|a| a.id == id).cloned().ok_or_else(|| anyhow!("no such account"))?;
            if a.waits() {
                bail!("Let {} in first.", a.email);
            }
            let days = if a.password.is_some() { RESET_DAYS } else { INVITATION_DAYS };
            let link = new_link(&mut g.links, id, days);
            Ok((a, link))
        })
    }

    /// The link for the first administrator. Every start makes a new one until one of them can
    /// sign in, and never after that.
    pub fn first_admin_link(&self, address: Option<&str>) -> Result<String> {
        let address = address.map(email).transpose()?.unwrap_or_default();
        self.change(|g| {
            if g.set_up {
                bail!("This server has an administrator. Use `invariant account` for a new link.");
            }
            if let Some(a) = g.accounts.iter_mut().find(|a| a.email == address) {
                a.scopes = vec![Scope::Admin];
                let id = a.id.clone();
                return Ok(new_link(&mut g.links, &id, INVITATION_DAYS));
            }
            // One that nobody used, for another address.
            let unused: Vec<String> = g.accounts.iter().filter(|a| a.password.is_none() && a.identity.is_none() && a.created_by == "system").map(|a| a.id.clone()).collect();
            g.accounts.retain(|a| !unused.contains(&a.id));
            g.links.retain(|l| !unused.contains(&l.account));
            let a = new_account(address, String::new(), vec![Scope::Admin], "system");
            let link = new_link(&mut g.links, &a.id, INVITATION_DAYS);
            g.accounts.push(a);
            Ok(link)
        })
    }

    /// Whose link this is, as long as it works.
    pub fn link(&self, secret: &str) -> Option<Account> {
        let g = self.read();
        let l = g.links.iter().find(|l| l.hash == hash(secret) && l.expires_at > now())?;
        g.accounts.iter().find(|a| a.id == l.account).cloned()
    }

    /// Uses the link up. Whoever was signed in with this account, and every assistant they
    /// approved, has to sign in again.
    pub fn use_link(&self, secret: &str, address: Option<&str>, name: &str, password: String) -> Result<Who> {
        let name = short_name(name)?;
        self.change(|g| {
            let at = g.links.iter().position(|l| l.hash == hash(secret) && l.expires_at > now()).ok_or(Unusable::Link)?;
            let id = g.links.remove(at).account;
            let mut a = g.accounts.iter().find(|a| a.id == id).cloned().ok_or(Unusable::Link)?;
            if a.email.is_empty() {
                a.email = email(address.unwrap_or_default())?;
            }
            let others = || g.accounts.iter().filter(|o| o.id != id);
            if others().any(|o| o.email == a.email) {
                bail!("{} already has an account", a.email);
            }
            // The name is recorded with what a person decides.
            if others().any(|o| o.name.to_lowercase() == name.to_lowercase()) {
                bail!("Somebody here is already called {name}. Add something that tells you apart.");
            }
            a.name = name;
            a.password = Some(password);
            a.epoch += 1;
            g.links.retain(|l| l.account != id);
            g.end_granted(&id);
            let who = a.who();
            if let Some(stored) = g.accounts.iter_mut().find(|o| o.id == id) {
                *stored = a;
            }
            Ok(who)
        })
    }

    /// Signs in, if the password is still the one that was checked. None for an account that
    /// waits to be let in.
    pub fn signed_in(&self, id: &str, checked: &str) -> Result<Option<Who>> {
        self.change(|g| {
            let a = g.accounts.iter_mut().find(|a| a.id == id && a.password.as_deref() == Some(checked)).ok_or(Unusable::Password)?;
            Ok((!a.waits()).then(|| a.who()))
        })
    }

    /// Replaces a password that its owner knows. Other sessions and the assistants they approved
    /// end; the returned one is for the browser that asked.
    pub fn change_password(&self, id: &str, checked: &str, password: String) -> Result<Who> {
        self.change(|g| {
            let a = g.accounts.iter_mut().find(|a| a.id == id && a.password.as_deref() == Some(checked)).ok_or(Unusable::Password)?;
            a.password = Some(password);
            a.epoch += 1;
            let who = a.who();
            g.links.retain(|l| l.account != id);
            g.end_granted(id);
            Ok(who)
        })
    }

    /// Signs in somebody the identity provider vouches for, if their address was invited.
    pub fn sign_in_as(&self, person: &crate::oidc::Person) -> Result<Who, crate::oidc::Refused> {
        use crate::oidc::Refused;
        let address = email(&person.email).map_err(|_| Refused::Unchecked)?;
        let found = self.change(|g| {
            // Who signed in before is found by the provider's name for them. Their address only
            // counts the first time.
            let at = g.accounts.iter().position(|a| a.identity.as_ref() == Some(&person.identity)).or_else(|| g.accounts.iter().position(|a| a.email == address && a.identity.is_none()));
            let Some(at) = at else { return Ok(Err(Refused::Unknown)) };
            let mut a = g.accounts[at].clone();
            if a.identity.is_none() {
                // Anybody may have signed up with this address. The provider says whose it is, so
                // the password that was chosen then does not count any more.
                if a.created_by == SIGN_UP && a.password.take().is_some() {
                    a.epoch += 1;
                    g.end_granted(&a.id);
                }
                a.identity = Some(person.identity.clone());
            }
            if a.waits() {
                g.accounts[at] = a;
                return Ok(Err(Refused::Waiting));
            }
            if a.name.is_empty() {
                let name: String = person.name.as_deref().unwrap_or(&a.email).trim().chars().take(80).collect();
                let taken = g.accounts.iter().any(|o| o.id != a.id && o.name.to_lowercase() == name.to_lowercase());
                a.name = if taken { format!("{name} ({})", a.email) } else { name };
                // The link that would have let somebody choose a password is not needed.
                g.links.retain(|l| l.account != a.id);
            }
            let who = a.who();
            g.accounts[at] = a;
            Ok(Ok(who))
        });
        found.unwrap_or_else(|e| {
            tracing::warn!("A sign-in could not be stored: {e:#}");
            Err(Refused::Failed)
        })
    }

    /// Gives rights, which also lets in somebody who signed up.
    pub fn set_rights(&self, id: &str, scopes: Vec<Scope>) -> Result<Account> {
        if scopes.is_empty() {
            bail!("Choose at least one right.");
        }
        self.change(|g| {
            let a = g.accounts.iter_mut().find(|a| a.id == id).ok_or_else(|| anyhow!("no such account"))?;
            a.scopes = scopes;
            Ok(a.clone())
        })
    }

    pub fn remove_account(&self, id: &str) -> Result<Account> {
        self.change(|g| {
            let at = g.accounts.iter().position(|a| a.id == id).ok_or_else(|| anyhow!("no such account"))?;
            g.links.retain(|l| l.account != id);
            g.end_granted(id);
            Ok(g.accounts.remove(at))
        })
    }

    /// People to try the rights with on a developer's machine. A release build does not have this.
    #[cfg(debug_assertions)]
    pub fn create_test_users(&self) -> Result<Vec<(String, &'static str)>> {
        const PASSWORD: &str = "local-development-only-7f3k";
        let mut made = vec![];
        for (name, scopes) in [
            ("admin", vec![Scope::Admin]),
            ("publisher", vec![Scope::Read, Scope::Query, Scope::Review, Scope::Publish]),
            ("reviewer", vec![Scope::Read, Scope::Query, Scope::Review]),
            ("analyst", vec![Scope::Read, Scope::Query]),
            ("viewer", vec![Scope::Read]),
        ] {
            let address = format!("{name}@dev.test");
            if self.accounts().iter().any(|a| a.email == address) {
                continue;
            }
            let password = make_password_hash(PASSWORD)?;
            self.change(|g| {
                g.accounts.push(Account { password: Some(password), ..new_account(address.clone(), format!("Test {name}"), scopes, "development") });
                Ok(())
            })?;
            made.push((address, PASSWORD));
        }
        Ok(made)
    }
}
