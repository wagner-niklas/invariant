//! Where users and workspaces are stored: SQLite in the data folder where one hosts for oneself,
//! PostgreSQL where the service is hosted. Both speak through [`Sql`], so there is one layout and
//! one way of changing it.
//!
//! A change is a transaction: what is stored is read, changed, and only what differs is written.
//! Two programs that change it at once go one after the other.

use super::{OAuthClient, Persisted, TokenRecord};
use crate::accounts::{Account, Link};
use crate::sessions::Event;
use anyhow::{Context, Result, anyhow};
use invariant_query::sources::pg_tls;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::Path;

/// The one workspace of a server. The knowledge of a server is one, so it has one; rights are
/// stored per workspace all the same.
pub const WORKSPACE: &str = "default";

/// A database that holds text. Placeholders are `$1`, `$2`, …, each used once and in order.
pub(crate) trait Sql: Send {
    fn run(&mut self, statement: &str, values: &[&str]) -> Result<()>;
    fn rows(&mut self, query: &str, values: &[&str]) -> Result<Vec<Vec<String>>>;
    /// Starts a transaction that others who want to change wait for.
    fn begin_change(&mut self) -> Result<()>;
}

const LAYOUT: [&str; 10] = [
    "CREATE TABLE IF NOT EXISTS invariant_revision (id TEXT PRIMARY KEY, revision TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS invariant_workspaces (id TEXT PRIMARY KEY, name TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS invariant_accounts (id TEXT PRIMARY KEY, email TEXT NOT NULL, body TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS invariant_memberships (account TEXT PRIMARY KEY, workspace TEXT NOT NULL, scopes TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS invariant_tokens (id TEXT PRIMARY KEY, body TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS invariant_links (id TEXT PRIMARY KEY, body TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS invariant_clients (id TEXT PRIMARY KEY, body TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS invariant_settings (id TEXT PRIMARY KEY, body TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS invariant_sessions (id TEXT PRIMARY KEY, expires TEXT NOT NULL, body TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS invariant_events (id TEXT PRIMARY KEY, body TEXT NOT NULL)",
];
/// The most sign-in records that are kept.
const EVENTS: usize = 10_000;

/// Table, key and the other columns.
type Rows = BTreeMap<(&'static str, String), Vec<String>>;

/// The columns of each table after `id` (`account` for memberships).
fn columns(table: &str) -> (&'static str, &'static [&'static str]) {
    match table {
        "invariant_accounts" => ("id", &["email", "body"]),
        "invariant_memberships" => ("account", &["workspace", "scopes"]),
        _ => ("id", &["body"]),
    }
}

fn rows_of(p: &Persisted) -> Result<Rows> {
    let mut all = Rows::new();
    for a in &p.accounts {
        // Rights belong to the membership.
        let body = Account { scopes: vec![], ..a.clone() };
        all.insert(("invariant_accounts", a.id.clone()), vec![a.email.clone(), serde_json::to_string(&body)?]);
        all.insert(("invariant_memberships", a.id.clone()), vec![WORKSPACE.into(), serde_json::to_string(&a.scopes)?]);
    }
    for t in &p.tokens {
        all.insert(("invariant_tokens", t.id.clone()), vec![serde_json::to_string(t)?]);
    }
    for l in &p.links {
        all.insert(("invariant_links", l.id().to_string()), vec![serde_json::to_string(l)?]);
    }
    for c in &p.clients {
        all.insert(("invariant_clients", c.client_id.clone()), vec![serde_json::to_string(c)?]);
    }
    if p.set_up {
        all.insert(("invariant_settings", "set_up".to_string()), vec!["true".into()]);
    }
    Ok(all)
}

fn load(db: &mut dyn Sql) -> Result<Persisted> {
    fn all<T: serde::de::DeserializeOwned>(db: &mut dyn Sql, table: &str) -> Result<Vec<T>> {
        db.rows(&format!("SELECT body FROM {table} ORDER BY id"), &[])?.iter().map(|r| serde_json::from_str(&r[0]).with_context(|| format!("a row of {table}"))).collect()
    }
    let mut accounts: Vec<Account> = all(db, "invariant_accounts")?;
    let memberships = db.rows("SELECT account, scopes FROM invariant_memberships WHERE workspace = $1", &[WORKSPACE])?;
    for a in &mut accounts {
        // An account without a membership may do nothing here.
        a.scopes = match memberships.iter().find(|m| m[0] == a.id) {
            Some(m) => crate::known_scopes(&mut serde_json::Deserializer::from_str(&m[1]))?,
            None => vec![],
        };
    }
    let tokens: Vec<TokenRecord> = all(db, "invariant_tokens")?;
    let links: Vec<Link> = all(db, "invariant_links")?;
    let clients: Vec<OAuthClient> = all(db, "invariant_clients")?;
    let set_up = !db.rows("SELECT body FROM invariant_settings WHERE id = $1", &["set_up"])?.is_empty();
    Ok(Persisted { set_up, tokens, clients, accounts, links })
}

fn write(db: &mut dyn Sql, before: &Rows, after: &Rows) -> Result<()> {
    // Removals first, so that an address can move to another account.
    for (table, id) in before.keys().filter(|k| !after.contains_key(*k)) {
        db.run(&format!("DELETE FROM {table} WHERE {} = $1", columns(table).0), &[id])?;
    }
    for ((table, id), values) in after {
        if before.get(&(*table, id.clone())) == Some(values) {
            continue;
        }
        let (key, names) = columns(table);
        let marks: Vec<String> = (1..=names.len() + 1).map(|i| format!("${i}")).collect();
        let set: Vec<String> = names.iter().map(|n| format!("{n} = excluded.{n}")).collect();
        let statement = format!("INSERT INTO {table} ({key}, {}) VALUES ({}) ON CONFLICT ({key}) DO UPDATE SET {}", names.join(", "), marks.join(", "), set.join(", "));
        let all: Vec<&str> = std::iter::once(id.as_str()).chain(values.iter().map(String::as_str)).collect();
        db.run(&statement, &all)?;
    }
    Ok(())
}

pub(crate) struct Directory {
    db: Mutex<Box<dyn Sql>>,
}

impl Directory {
    fn new(mut db: Box<dyn Sql>) -> Result<Directory> {
        for statement in LAYOUT {
            db.run(statement, &[])?;
        }
        db.run("INSERT INTO invariant_revision (id, revision) VALUES ($1, $2) ON CONFLICT (id) DO NOTHING", &[WORKSPACE, "0"])?;
        db.run("INSERT INTO invariant_workspaces (id, name) VALUES ($1, $2) ON CONFLICT (id) DO NOTHING", &[WORKSPACE, "Workspace"])?;
        Ok(Directory { db: Mutex::new(db) })
    }

    pub fn sqlite(path: &Path) -> Result<Directory> {
        // It holds hashes of passwords and tokens: for its owner only, from the first byte.
        let mut open = std::fs::OpenOptions::new();
        open.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        open.open(path).with_context(|| format!("opening {}", path.display()))?;
        let db = rusqlite::Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        Directory::new(Box::new(Sqlite(db)))
    }

    pub fn postgres(url: &str) -> Result<Directory> {
        Directory::new(Box::new(Postgres::connect(url)?))
    }

    // Sessions and records change often and are read one at a time, so they are not part of what
    // is loaded as a whole.

    pub fn save_session(&self, id: &str, expires: &str, body: &str) -> Result<()> {
        self.db
            .lock()
            .run("INSERT INTO invariant_sessions (id, expires, body) VALUES ($1, $2, $3) ON CONFLICT (id) DO UPDATE SET expires = excluded.expires, body = excluded.body", &[id, expires, body])
    }

    pub fn session(&self, id: &str, now: &str) -> Result<Option<String>> {
        let rows = self.db.lock().rows("SELECT body FROM invariant_sessions WHERE id = $1 AND expires > $2", &[id, now])?;
        Ok(rows.into_iter().next().and_then(|r| r.into_iter().next()))
    }

    pub fn delete_session(&self, id: &str) -> Result<()> {
        self.db.lock().run("DELETE FROM invariant_sessions WHERE id = $1", &[id])
    }

    pub fn delete_ended_sessions(&self, now: &str) -> Result<()> {
        self.db.lock().run("DELETE FROM invariant_sessions WHERE expires <= $1", &[now])
    }

    pub fn record(&self, id: &str, event: &Event) -> Result<()> {
        let mut db = self.db.lock();
        db.run("INSERT INTO invariant_events (id, body) VALUES ($1, $2)", &[id, &serde_json::to_string(event)?])?;
        // Ids are in the order of time. Failed sign-ins must not fill the disk.
        db.run(&format!("DELETE FROM invariant_events WHERE id <= (SELECT id FROM invariant_events ORDER BY id DESC LIMIT 1 OFFSET {EVENTS})"), &[])
    }

    pub fn events(&self, most: usize) -> Result<Vec<Event>> {
        let rows = self.db.lock().rows(&format!("SELECT body FROM invariant_events ORDER BY id DESC LIMIT {most}"), &[])?;
        rows.iter().map(|r| serde_json::from_str(&r[0]).context("a record of a sign-in")).collect()
    }

    /// Changes each time something is stored.
    pub fn revision(&self) -> Result<String> {
        let rows = self.db.lock().rows("SELECT revision FROM invariant_revision WHERE id = $1", &[WORKSPACE])?;
        rows.into_iter().next().and_then(|r| r.into_iter().next()).ok_or_else(|| anyhow!("the database of users has lost its revision"))
    }

    pub fn load(&self) -> Result<Persisted> {
        load(&mut **self.db.lock())
    }

    /// All of the change, or nothing if something fails. Returns what is stored afterwards.
    pub fn change<R>(&self, f: impl FnOnce(&mut Persisted) -> Result<R>) -> Result<(R, Persisted, String)> {
        let mut db = self.db.lock();
        db.begin_change()?;
        let done = (|| {
            let mut state = load(&mut **db)?;
            let before = rows_of(&state)?;
            let out = f(&mut state)?;
            write(&mut **db, &before, &rows_of(&state)?)?;
            let revision: u64 = db.rows("SELECT revision FROM invariant_revision WHERE id = $1", &[WORKSPACE])?[0][0].parse()?;
            let revision = (revision + 1).to_string();
            db.run("UPDATE invariant_revision SET revision = $1 WHERE id = $2", &[&revision, WORKSPACE])?;
            Ok((out, state, revision))
        })();
        match done {
            Ok(done) => db.run("COMMIT", &[]).map(|()| done),
            Err(e) => {
                let _ = db.run("ROLLBACK", &[]);
                Err(e)
            }
        }
    }
}

struct Sqlite(rusqlite::Connection);

impl Sql for Sqlite {
    fn run(&mut self, statement: &str, values: &[&str]) -> Result<()> {
        self.0.prepare_cached(statement)?.execute(rusqlite::params_from_iter(values))?;
        Ok(())
    }

    fn rows(&mut self, query: &str, values: &[&str]) -> Result<Vec<Vec<String>>> {
        let mut statement = self.0.prepare_cached(query)?;
        let width = statement.column_count();
        let rows = statement.query_map(rusqlite::params_from_iter(values), |r| (0..width).map(|i| r.get(i)).collect())?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn begin_change(&mut self) -> Result<()> {
        self.run("BEGIN IMMEDIATE", &[])
    }
}

/// What is asked of the connection, and where the answer goes.
type Asked = (String, Vec<String>, std::sync::mpsc::Sender<Result<Vec<Vec<String>>>>);

/// The connection lives on a thread of its own, so that it can be asked from anywhere, whether
/// or not a runtime is there.
struct Postgres(tokio::sync::mpsc::UnboundedSender<Asked>);

impl Postgres {
    fn connect(url: &str) -> Result<Postgres> {
        let (url, asked, ca) = pg_tls::from_url(url)?;
        let mut config: tokio_postgres::Config = url.parse().map_err(|_| anyhow!("the address of the database of users is not a PostgreSQL URL"))?;
        config.connect_timeout(std::time::Duration::from_secs(10));
        // Across the internet the other side has to show who it is.
        let tls = asked.unwrap_or(if matches!(pg_tls::reach(&config), pg_tls::Reach::Far) { pg_tls::Tls::Verify } else { pg_tls::Tls::Prefer });
        let connector = pg_tls::connector(&mut config, tls, ca.as_deref())?;
        let (send, mut receive) = tokio::sync::mpsc::unbounded_channel::<Asked>();
        let (ready, connected) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("users-database".into()).spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(r) => r,
                Err(e) => return drop(ready.send(Err(anyhow!(e)))),
            };
            runtime.block_on(async move {
                let open = async || -> Result<tokio_postgres::Client> {
                    let (client, connection) = config.connect(connector.clone()).await.context("cannot connect to the database of users")?;
                    tokio::spawn(connection);
                    Ok(client)
                };
                let mut client = match open().await {
                    Ok(c) => {
                        let _ = ready.send(Ok(()));
                        c
                    }
                    Err(e) => return drop(ready.send(Err(e))),
                };
                while let Some((statement, values, answer)) = receive.recv().await {
                    if client.is_closed() {
                        match open().await {
                            Ok(c) => client = c,
                            Err(e) => {
                                let _ = answer.send(Err(e));
                                continue;
                            }
                        }
                    }
                    let values: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = values.iter().map(|v| v as _).collect();
                    let rows = client
                        .query(&statement, &values)
                        .await
                        .map_err(|e| anyhow!("the database of users: {}", e.as_db_error().map_or_else(|| e.to_string(), |d| d.message().to_string())))
                        .map(|rows| rows.iter().map(|r| (0..r.len()).map(|i| r.get(i)).collect()).collect());
                    let _ = answer.send(rows);
                }
            });
        })?;
        connected.recv().context("the database of users could not be opened")??;
        Ok(Postgres(send))
    }
}

impl Sql for Postgres {
    fn run(&mut self, statement: &str, values: &[&str]) -> Result<()> {
        self.rows(statement, values).map(drop)
    }

    fn rows(&mut self, query: &str, values: &[&str]) -> Result<Vec<Vec<String>>> {
        let (answer, answered) = std::sync::mpsc::channel();
        self.0.send((query.to_string(), values.iter().map(|v| v.to_string()).collect(), answer)).map_err(|_| anyhow!("the database of users is gone"))?;
        answered.recv().context("the database of users did not answer")?
    }

    fn begin_change(&mut self) -> Result<()> {
        self.run("BEGIN", &[])?;
        // Whoever else wants to change waits here until this is done.
        self.run("SELECT revision FROM invariant_revision WHERE id = $1 FOR UPDATE", &[WORKSPACE])
    }
}
