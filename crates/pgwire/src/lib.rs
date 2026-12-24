//! The server as a read-only PostgreSQL database, for Power BI, Tableau, DBeaver, psql and
//! everything else that speaks its protocol. It is off until it gets an address.
//!
//! The password is an access token with the right to query, and what a token may not read does
//! not exist for it, as everywhere else. Each source is a database, and `invariant` has the
//! tables of all sources. A query goes through the same engine as in the app, so views, metrics
//! and names work alike; questions about tables and types are answered by [`catalog`].

mod catalog;
#[cfg(test)]
mod tests;
mod values;

use anyhow::{Context, Result, anyhow, bail};
use catalog::{Catalog, EVERYTHING, VERSION};
use datafusion::arrow::datatypes::{DataType, Schema};
use datafusion::sql::sqlparser::ast::{self, Expr, Ident, ObjectNamePart, Statement, visit_expressions, visit_expressions_mut, visit_relations, visit_relations_mut};
use datafusion::sql::sqlparser::{
    dialect::PostgreSqlDialect,
    parser::Parser,
    tokenizer::{Token, Tokenizer},
};
use futures::{Sink, SinkExt, StreamExt, stream};
use invariant_api::auth::Scope;
use invariant_api::state::Endpoint;
use invariant_api::state::{AppState, Caller};
use invariant_engine::names::Sees;
use invariant_query::hybrid::Params;
use invariant_query::writing::Problem;
use pgwire::api::auth::{DefaultServerParameterProvider, StartupHandler, finish_authentication, protocol_negotiation, save_startup_parameters_to_metadata};
use pgwire::api::portal::{Format, Portal};
use pgwire::api::query::{ExtendedQueryHandler, SimpleQueryHandler};
use pgwire::api::results::{DescribePortalResponse, DescribeStatementResponse, FieldFormat, FieldInfo, QueryResponse, Response, Tag};
use pgwire::api::stmt::{QueryParser, StoredStatement};
use pgwire::api::{ClientInfo, METADATA_DATABASE, PgWireConnectionState, PgWireServerHandlers, Type};
use pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use pgwire::messages::startup::Authentication;
use pgwire::messages::{PgWireBackendMessage, PgWireFrontendMessage};
use pgwire::tokio::TlsAcceptor;
use pgwire::tokio::tokio_rustls::rustls;
use std::collections::{HashMap, HashSet};
use std::fmt::Debug;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the list of tables is used again.
const FRESH: Duration = Duration::from_secs(30);

const SETTINGS: [(&str, &str); 14] = [
    ("server_version", VERSION),
    ("server_version_num", "160000"),
    ("server_encoding", "UTF8"),
    ("client_encoding", "UTF8"),
    ("standard_conforming_strings", "on"),
    ("integer_datetimes", "on"),
    ("datestyle", "ISO, MDY"),
    ("intervalstyle", "postgres"),
    ("timezone", "UTC"),
    ("search_path", "public"),
    ("transaction_read_only", "on"),
    ("default_transaction_read_only", "on"),
    ("transaction_isolation", "read committed"),
    ("max_identifier_length", "63"),
];

fn setting(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    let name = match name.as_str() {
        "transaction isolation level" => "transaction_isolation",
        "time zone" => "timezone",
        n => n,
    };
    SETTINGS.iter().find(|s| s.0 == name).map(|s| s.1.to_string()).unwrap_or_default()
}

pub struct Options {
    pub addr: String,
    pub cert: Option<PathBuf>,
    pub key: Option<PathBuf>,
    /// Tokens may cross the network unencrypted.
    pub plain: bool,
}

impl Options {
    pub fn from_env() -> Option<Options> {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        Some(Options {
            addr: env("INVARIANT_PG_ADDR")?,
            cert: env("INVARIANT_PG_TLS_CERT").map(Into::into),
            key: env("INVARIANT_PG_TLS_KEY").map(Into::into),
            plain: env("INVARIANT_PG_PLAIN").is_some_and(|v| v == "1" || v == "true"),
        })
    }

    fn tls(&self) -> Result<Option<TlsAcceptor>> {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
        let (cert, key) = match (&self.cert, &self.key) {
            (Some(c), Some(k)) => (c, k),
            (None, None) => return Ok(None),
            _ => bail!("INVARIANT_PG_TLS_CERT and INVARIANT_PG_TLS_KEY belong together"),
        };
        let chain = CertificateDer::pem_file_iter(cert).and_then(|c| c.collect::<Result<Vec<_>, _>>()).with_context(|| format!("reading the certificate {}", cert.display()))?;
        let key = PrivateKeyDer::from_pem_file(key).with_context(|| format!("reading the key {}", key.display()))?;
        let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, key)?;
        config.alpn_protocols = vec![b"postgresql".to_vec()];
        Ok(Some(TlsAcceptor::from(Arc::new(config))))
    }
}

pub struct Listening {
    listener: tokio::net::TcpListener,
    tls: Option<TlsAcceptor>,
}

impl Listening {
    pub async fn new(o: &Options) -> Result<Listening> {
        let tls = o.tls()?;
        let listener = tokio::net::TcpListener::bind(&o.addr).await.with_context(|| format!("binding INVARIANT_PG_ADDR {}", o.addr))?;
        if tls.is_none() && !o.plain && !listener.local_addr()?.ip().is_loopback() {
            bail!(
                "other computers can reach {}, and tokens would cross the network unencrypted. Set INVARIANT_PG_TLS_CERT and INVARIANT_PG_TLS_KEY, or INVARIANT_PG_PLAIN=1 if something else encrypts the connection",
                o.addr
            );
        }
        Ok(Listening { listener, tls })
    }

    pub fn addr(&self) -> std::net::SocketAddr {
        self.listener.local_addr().expect("the listener is bound")
    }

    /// What people need to know to connect.
    pub fn told(&self) -> Endpoint {
        Endpoint { port: self.addr().port(), here_only: self.addr().ip().is_loopback(), encrypted: self.tls.is_some() }
    }

    pub async fn serve(self, state: AppState) {
        let mut closing = state.closing.clone();
        let server = Arc::new(Server { state, catalogs: Default::default() });
        let mut open = tokio::task::JoinSet::new();
        loop {
            let next = tokio::select! {
                n = self.listener.accept() => n,
                Some(_) = open.join_next() => continue,
                // The connections end with the set.
                _ = closing.wait_for(|c| *c) => return,
            };
            match next {
                Ok((socket, _)) => {
                    let _ = socket.set_nodelay(true);
                    let (tls, server) = (self.tls.clone(), Handlers(server.clone()));
                    open.spawn(async move {
                        if let Err(e) = pgwire::tokio::process_socket(socket, tls, server).await {
                            tracing::debug!("PostgreSQL connection: {e}");
                        }
                    });
                }
                Err(e) => {
                    tracing::warn!("PostgreSQL endpoint: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    }
}

type Kept = HashMap<(String, u8), (Instant, u64, Arc<Catalog>)>;

#[derive(Clone)]
struct Server {
    state: AppState,
    catalogs: Arc<tokio::sync::Mutex<Kept>>,
}

/// Who is connected, and to what.
struct Session {
    secret: String,
    database: String,
}

struct Handlers(Arc<Server>);

impl PgWireServerHandlers for Handlers {
    fn simple_query_handler(&self) -> Arc<impl SimpleQueryHandler> {
        self.0.clone()
    }
    fn extended_query_handler(&self) -> Arc<impl ExtendedQueryHandler> {
        self.0.clone()
    }
    fn startup_handler(&self) -> Arc<impl StartupHandler> {
        self.0.clone()
    }
}

fn refuse(severity: &str, code: &str, message: impl Into<String>) -> PgWireError {
    PgWireError::UserError(Box::new(ErrorInfo::new(severity.into(), code.into(), message.into())))
}

fn told(e: anyhow::Error) -> PgWireError {
    let mut info = ErrorInfo::new("ERROR".into(), "42000".into(), format!("{e:#}"));
    info.hint = e.downcast_ref::<Problem>().and_then(|p| p.fixes.first()).map(|f| f.title.clone());
    PgWireError::UserError(Box::new(info))
}

#[async_trait::async_trait]
impl StartupHandler for Server {
    async fn on_startup<C>(&self, client: &mut C, message: PgWireFrontendMessage) -> PgWireResult<()>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        match message {
            PgWireFrontendMessage::Startup(ref startup) => {
                protocol_negotiation(client, startup).await?;
                save_startup_parameters_to_metadata(client, startup);
                client.set_state(PgWireConnectionState::AuthenticationInProgress);
                client.send(PgWireBackendMessage::Authentication(Authentication::CleartextPassword)).await?;
            }
            PgWireFrontendMessage::PasswordMessageFamily(p) => {
                let secret = p.into_password()?.password.trim().to_string();
                let token = self
                    .state
                    .auth
                    .check(&secret)
                    .ok_or_else(|| refuse("FATAL", "28P01", "the password has to be an access token of Invariant. Create one under Settings, Access; this one is unknown, expired or revoked"))?;
                if !token.allows(Scope::Query) {
                    return Err(refuse("FATAL", "28000", "this token lacks the \"query\" scope"));
                }
                let database = client.metadata().get(METADATA_DATABASE).cloned().filter(|d| !d.is_empty()).unwrap_or_else(|| EVERYTHING.into());
                let all = self.databases();
                if !all.contains(&database) {
                    return Err(refuse("FATAL", "3D000", format!("there is no database {database}. There are: {}", all.join(", "))));
                }
                client.session_extensions().insert(Session { secret, database });
                client.set_cancel_on_disconnect(true);
                let mut told = DefaultServerParameterProvider::default();
                told.server_version = VERSION.into();
                finish_authentication(client, &told).await?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// One statement, understood.
#[derive(Clone)]
struct Prepared {
    what: What,
    schema: Arc<Schema>,
    asks: Vec<Type>,
}

#[derive(Clone)]
enum What {
    /// It has no effect here, such as SET; the client only wants to hear that it is done.
    Done(&'static str),
    Begin(&'static str),
    End(&'static str),
    Show(String),
    Rows(Box<Statement>, bool),
    /// Text that only the engine can explain.
    Text(String),
}

struct Asking {
    caller: Caller,
    catalog: Arc<Catalog>,
}

impl Server {
    fn databases(&self) -> Vec<String> {
        let mut all: Vec<String> = self.state.app.engine.sources().iter().map(|s| s.config().id.clone()).filter(|s| s != EVERYTHING).collect();
        all.push(EVERYTHING.into());
        all
    }

    /// Looks at the token again each time: it may have been revoked meanwhile.
    async fn asking<C: ClientInfo>(&self, client: &C) -> PgWireResult<Asking> {
        let session = client.session_extensions().get::<Session>().ok_or_else(|| refuse("FATAL", "28000", "sign in first"))?;
        let token = self.state.auth.check(&session.secret).filter(|t| t.allows(Scope::Query)).ok_or_else(|| refuse("FATAL", "28000", "the token has expired or was revoked"))?;
        let caller = Caller(token);
        let sees = caller.sees();
        let slot = (
            session.database.clone(),
            match sees {
                Sees::Open => 0,
                Sees::All => 2,
            },
        );
        let mut kept = self.catalogs.lock().await;
        let head = self.state.app.ks.head();
        if let Some((at, h, c)) = kept.get(&slot)
            && at.elapsed() < FRESH
            && *h == head
        {
            return Ok(Asking { caller, catalog: c.clone() });
        }
        let source = (session.database != EVERYTHING).then_some(session.database.as_str());
        let outline = self.state.app.outline(sees, source).await;
        let catalog = Arc::new(Catalog::new(outline, &session.database, &self.databases()).map_err(told)?);
        kept.retain(|_, (at, ..)| at.elapsed() < FRESH);
        kept.insert(slot, (Instant::now(), head, catalog.clone()));
        Ok(Asking { caller, catalog })
    }

    async fn prepare(&self, a: &Asking, sql: &str, given: &[Option<Type>]) -> PgWireResult<Prepared> {
        let nothing = |what| Ok(Prepared { what, schema: Arc::new(Schema::empty()), asks: vec![] });
        let words: Vec<String> = sql.split(|c: char| c.is_whitespace() || c == ';').filter(|w| !w.is_empty()).take(2).map(|w| w.to_ascii_uppercase()).collect();
        match words.first().map(String::as_str) {
            Some("SET") => return nothing(What::Done("SET")),
            Some("RESET") => return nothing(What::Done("RESET")),
            Some("DISCARD") => return nothing(What::Done("DISCARD ALL")),
            Some("DEALLOCATE") => return nothing(What::Done("DEALLOCATE")),
            Some("CLOSE") => return nothing(What::Done("CLOSE CURSOR")),
            Some("UNLISTEN") => return nothing(What::Done("UNLISTEN")),
            Some("SAVEPOINT") => return nothing(What::Done("SAVEPOINT")),
            Some("RELEASE") => return nothing(What::Done("RELEASE")),
            Some("BEGIN") => return nothing(What::Begin("BEGIN")),
            Some("START") => return nothing(What::Begin("START TRANSACTION")),
            Some("COMMIT" | "END") => return nothing(What::End("COMMIT")),
            Some("ROLLBACK") if words.get(1).is_some_and(|w| w == "TO") => return nothing(What::Done("ROLLBACK")),
            Some("ROLLBACK" | "ABORT") => return nothing(What::End("ROLLBACK")),
            Some("SHOW") => {
                let name = sql.trim().trim_end_matches(';').trim()[4..].trim().trim_matches('"').to_string();
                let schema = Schema::new(vec![datafusion::arrow::datatypes::Field::new(name.to_ascii_lowercase().replace(' ', "_"), DataType::Utf8, true)]);
                return Ok(Prepared { what: What::Show(name), schema: Arc::new(schema), asks: vec![] });
            }
            Some("SELECT" | "WITH" | "VALUES" | "TABLE" | "EXPLAIN") => {}
            Some(w) if w.starts_with('(') => {}
            Some(w) => return Err(refuse("ERROR", "25006", format!("this database is read-only: {w} is not possible"))),
            None => return nothing(What::Done("")),
        }
        let engine = a.caller.engine(&self.state.app);
        let mut statement = match Parser::parse_sql(&PostgreSqlDialect {}, sql).map(|mut s| (s.len(), s.pop())) {
            Ok((1, Some(s @ (Statement::Query(_) | Statement::Explain { .. })))) => s,
            Ok((1, Some(_))) => return Err(refuse("ERROR", "25006", "this database is read-only")),
            // It may use something PostgreSQL does not have, or be wrong: the engine knows.
            _ => {
                let schema = engine.shape(sql, &Params::new()).await.map_err(told)?;
                return Ok(Prepared { what: What::Text(sql.into()), schema, asks: vec![] });
            }
        };
        let about_catalog = a.belongs(&statement);
        if !about_catalog {
            a.name_tables(&mut statement);
        }
        // The types of parameters the client leaves open are those the query has for them.
        let count = placeholders(&statement);
        let mut found = HashMap::new();
        if (0..count).any(|i| given.get(i).cloned().flatten().is_none_or(|t| t == Type::UNKNOWN)) {
            found = if about_catalog {
                a.catalog.plan(statement.clone(), a.user()).await.ok().and_then(|p| p.logical_plan().get_parameter_types().ok())
            } else {
                engine.parameters(&statement.to_string()).await.ok()
            }
            .unwrap_or_default();
        }
        let asks: Vec<Type> = (0..count)
            .map(|i| match given.get(i).cloned().flatten() {
                Some(t) if t != Type::UNKNOWN => t,
                _ => found.get(&format!("${}", i + 1)).cloned().flatten().map_or(Type::TEXT, |t| values::pg_type(&t, about_catalog).0),
            })
            .collect();
        let empty = fill(
            &statement,
            &asks
                .iter()
                .map(|t| match *t {
                    Type::INT2 | Type::INT4 | Type::INT8 | Type::OID => "CAST(NULL AS BIGINT)".into(),
                    ref t => values::literal(None, t, false).unwrap_or_else(|_| "NULL".into()),
                })
                .collect::<Vec<_>>(),
        );
        let schema = if about_catalog {
            Arc::new(a.catalog.plan(reread(&empty)?, a.user()).await.map_err(told)?.schema().as_arrow().clone())
        } else {
            engine.shape(&empty.to_string(), &Params::new()).await.map_err(told)?
        };
        Ok(Prepared { what: What::Rows(Box::new(statement), about_catalog), schema, asks })
    }

    async fn run(&self, a: &Asking, p: &Prepared, given: &[String], format: impl Fn(usize) -> FieldFormat) -> PgWireResult<Response> {
        let (sql, catalog) = match &p.what {
            What::Done("") => return Ok(Response::EmptyQuery),
            What::Done(tag) => return Ok(Response::Execution(Tag::new(tag))),
            What::Begin(tag) => return Ok(Response::TransactionStart(Tag::new(tag))),
            What::End(tag) => return Ok(Response::TransactionEnd(Tag::new(tag))),
            What::Show(name) => {
                let fields = Arc::new(p.fields(format));
                let array: datafusion::arrow::array::ArrayRef = Arc::new(datafusion::arrow::array::StringArray::from(vec![setting(name)]));
                let batch = datafusion::arrow::array::RecordBatch::try_new(p.schema.clone(), vec![array]).map_err(|e| told(e.into()))?;
                let rows = values::rows(&batch, &fields).map_err(told)?;
                return Ok(Response::Query(QueryResponse::new(fields, stream::iter(rows.into_iter().map(Ok)))));
            }
            What::Text(sql) => (sql.clone(), None),
            What::Rows(s, catalog) => {
                let s = if given.is_empty() { (**s).clone() } else { fill(s, given) };
                (s.to_string(), catalog.then_some(s))
            }
        };
        let fields = Arc::new(p.fields(format));
        let batches = match catalog {
            Some(s) => {
                let s = if given.is_empty() { s } else { reread(&s)? };
                let rows = a.catalog.plan(s, a.user()).await.map_err(told)?.collect().await.map_err(|e| told(catalog::explained(e)))?;
                stream::iter(rows.into_iter().map(Ok)).boxed()
            }
            None => a.caller.engine(&self.state.app).reusing().sql_stream(&sql, &Params::new()).await.map_err(told)?,
        };
        let to = fields.clone();
        let rows = batches.flat_map(move |b| {
            let rows = b.and_then(|b| values::rows(&b, &to));
            stream::iter(match rows {
                Ok(rows) => rows.into_iter().map(Ok).collect::<Vec<_>>(),
                Err(e) => vec![Err(told(e))],
            })
        });
        Ok(Response::Query(QueryResponse::new(fields, rows)))
    }
}

impl Prepared {
    fn fields(&self, format: impl Fn(usize) -> FieldFormat) -> Vec<FieldInfo> {
        values::fields(&self.schema, matches!(self.what, What::Rows(_, true)), format)
    }
}

impl Asking {
    fn user(&self) -> &str {
        &self.caller.0.name
    }

    /// Whether the statement asks about the database and not about what is in it.
    fn belongs(&self, s: &Statement) -> bool {
        let (mut any, mut ours) = (false, false);
        let _: ControlFlow<()> = visit_relations(s, |r| {
            any = true;
            let parts: Vec<&str> = r.0.iter().filter_map(|p| p.as_ident()).map(|i| i.value.as_str()).collect();
            ours |= self.catalog.describes(&parts);
            ControlFlow::Continue(())
        });
        if any {
            return ours;
        }
        // SELECT 1 and SELECT version(), but not SELECT METRIC(revenue).
        let mut known = true;
        let _: ControlFlow<()> = visit_expressions(s, |e| {
            if let Expr::Function(f) = e {
                known &= !["metric", "label", "entity", "measure"].contains(&f.name.to_string().to_ascii_lowercase().as_str());
            }
            ControlFlow::Continue(())
        });
        known
    }

    /// Gives the tables the names they have here: `public.orders` in the database `erp` is
    /// `erp.public.orders`.
    fn name_tables(&self, s: &mut Statement) {
        let mut own = HashSet::new();
        named_parts(s, &mut own);
        let same = |i: &Ident, name: &str| if i.quote_style.is_some() { i.value == name } else { i.value.eq_ignore_ascii_case(name) };
        let mut used: Vec<(Ident, Ident)> = vec![];
        let _: ControlFlow<()> = visit_relations_mut(s, |r| {
            let parts: Vec<Ident> = r.0.iter().filter_map(|p| p.as_ident().cloned()).collect();
            let hit = match parts.as_slice() {
                [one] if !own.contains(&one.value.to_lowercase()) => {
                    let mut hits = self.catalog.tables.iter().filter(|t| same(one, &t.name));
                    hits.next().filter(|_| hits.next().is_none())
                }
                [.., schema, name] => self.catalog.tables.iter().find(|t| same(name, &t.name) && same(schema, &t.schema)),
                _ => None,
            };
            if let Some(t) = hit {
                if let [.., schema, name] = parts.as_slice() {
                    used.push((schema.clone(), name.clone()))
                }
                // Printed as it is: it is quoted already where it has to be.
                r.0 = vec![ObjectNamePart::Identifier(Ident::new(t.sql.clone()))];
            }
            ControlFlow::Continue(())
        });
        // A column can be written with its schema: "public"."orders"."id".
        let _: ControlFlow<()> = visit_expressions_mut(s, |e| {
            if let Expr::CompoundIdentifier(p) = e
                && p.len() >= 3
                && used.iter().any(|(schema, name)| p[0].value == schema.value && p[1].value == name.value)
            {
                p.remove(0);
            }
            ControlFlow::Continue(())
        });
    }
}

/// The names a statement gives to its own parts in WITH.
fn named_parts(s: &mut Statement, into: &mut HashSet<String>) {
    struct Names<'a>(&'a mut HashSet<String>);
    impl ast::VisitorMut for Names<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, q: &mut ast::Query) -> ControlFlow<()> {
            self.0.extend(q.with.iter().flat_map(|w| &w.cte_tables).map(|c| c.alias.name.value.to_lowercase()));
            ControlFlow::Continue(())
        }
    }
    let _ = ast::VisitMut::visit(s, &mut Names(into));
}

fn placeholder(e: &Expr) -> Option<usize> {
    if let Expr::Value(v) = e
        && let ast::Value::Placeholder(p) = &v.value
    {
        p.strip_prefix('$')?.parse().ok().filter(|n| *n > 0 && *n <= u16::MAX as usize)
    } else {
        None
    }
}

/// The highest number of a parameter.
fn placeholders(s: &Statement) -> usize {
    let mut most = 0;
    let _: ControlFlow<()> = visit_expressions(s, |e| {
        most = most.max(placeholder(e).unwrap_or(0));
        ControlFlow::Continue(())
    });
    most
}

/// The statement with values, as they stand in SQL, in the place of its parameters.
fn fill(s: &Statement, values: &[String]) -> Statement {
    let mut s = s.clone();
    let _: ControlFlow<()> = visit_expressions_mut(&mut s, |e| {
        if let Some(v) = placeholder(e).and_then(|n| values.get(n - 1)) {
            *e = Expr::Identifier(Ident::new(v))
        }
        ControlFlow::Continue(())
    });
    s
}

fn reread(s: &Statement) -> PgWireResult<Statement> {
    Parser::parse_sql(&PostgreSqlDialect {}, &s.to_string()).map_err(|e| told(e.into()))?.pop().ok_or_else(|| told(anyhow!("an empty query")))
}

/// The statements of a text, which are separated by semicolons.
fn split(sql: &str) -> Vec<String> {
    let Ok(tokens) = Tokenizer::new(&PostgreSqlDialect {}, sql).with_unescape(false).tokenize() else { return vec![sql.into()] };
    if tokens.iter().filter(|t| !matches!(t, Token::Whitespace(_))).rev().skip_while(|t| **t == Token::SemiColon).all(|t| *t != Token::SemiColon) {
        // Only one, which can stay as it was written, without its comments in front.
        let first = tokens.iter().take_while(|t| matches!(t, Token::Whitespace(_))).map(|t| t.to_string().len()).sum::<usize>();
        return vec![sql.get(first..).unwrap_or(sql).trim_end().trim_end_matches(';').to_string()];
    }
    tokens.split(|t| *t == Token::SemiColon).map(|p| p.iter().skip_while(|t| matches!(t, Token::Whitespace(_))).map(|t| t.to_string()).collect::<String>()).filter(|p| !p.trim().is_empty()).collect()
}

#[async_trait::async_trait]
impl SimpleQueryHandler for Server {
    async fn do_query<C>(&self, client: &mut C, query: &str) -> PgWireResult<Vec<Response>>
    where
        C: ClientInfo + Unpin + Send + Sync,
    {
        let a = self.asking(client).await?;
        let mut out = vec![];
        for sql in split(query) {
            let p = self.prepare(&a, &sql, &[]).await?;
            if !p.asks.is_empty() {
                return Err(refuse("ERROR", "42P02", "there is no value for the parameter $1"));
            }
            out.push(self.run(&a, &p, &[], |_| FieldFormat::Text).await?);
        }
        Ok(out)
    }
}

struct Reader(Server);

#[async_trait::async_trait]
impl QueryParser for Reader {
    type Statement = Prepared;
    async fn parse_sql<C>(&self, client: &C, sql: &str, types: &[Option<Type>]) -> PgWireResult<Option<Prepared>>
    where
        C: ClientInfo + Unpin + Send + Sync,
    {
        let a = self.0.asking(client).await?;
        let mut all = split(sql);
        if all.len() > 1 {
            return Err(refuse("ERROR", "42601", "cannot insert multiple commands into a prepared statement"));
        }
        Ok(match all.pop() {
            Some(s) => Some(self.0.prepare(&a, &s, types).await?),
            None => None,
        })
    }
    fn get_parameter_types(&self, s: &Prepared) -> PgWireResult<Vec<Type>> {
        Ok(s.asks.clone())
    }
    fn get_result_schema(&self, s: &Prepared, format: Option<&Format>) -> PgWireResult<Vec<FieldInfo>> {
        Ok(s.fields(|i| format.map_or(FieldFormat::Text, |f| f.format_for(i))))
    }
}

#[async_trait::async_trait]
impl ExtendedQueryHandler for Server {
    type Statement = Prepared;
    type QueryParser = Reader;

    fn query_parser(&self) -> Arc<Reader> {
        Arc::new(Reader(self.clone()))
    }

    async fn do_describe_statement<C>(&self, _: &mut C, s: &StoredStatement<Prepared>) -> PgWireResult<DescribeStatementResponse>
    where
        C: ClientInfo + Unpin + Send + Sync,
    {
        Ok(DescribeStatementResponse::new(s.statement.asks.clone(), s.statement.fields(|_| FieldFormat::Text)))
    }

    async fn do_describe_portal<C>(&self, _: &mut C, p: &Portal<Prepared>) -> PgWireResult<DescribePortalResponse>
    where
        C: ClientInfo + Unpin + Send + Sync,
    {
        Ok(DescribePortalResponse::new(p.statement.statement.fields(|i| p.result_column_format.format_for(i))))
    }

    async fn do_query<C>(&self, client: &mut C, portal: &Portal<Prepared>, _: usize) -> PgWireResult<Response>
    where
        C: ClientInfo + Unpin + Send + Sync,
    {
        let a = self.asking(client).await?;
        let p = &portal.statement.statement;
        if portal.parameters.len() < p.asks.len() {
            return Err(refuse("ERROR", "08P01", format!("the query has {} parameters, but {} values were sent", p.asks.len(), portal.parameters.len())));
        }
        let given = p.asks.iter().enumerate().map(|(i, t)| values::literal(portal.parameters[i].as_deref(), t, portal.parameter_format.is_binary(i))).collect::<Result<Vec<_>>>().map_err(told)?;
        self.run(&a, p, &given, |i| portal.result_column_format.format_for(i)).await
    }
}
