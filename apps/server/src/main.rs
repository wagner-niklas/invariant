//! `invariant` — the self-hosted context layer.
//!
//! ```text
//! invariant serve  [--data DIR] [--addr HOST:PORT] [--base-iri IRI] [--public-url URL] [--ui DIR]
//! invariant restore FILE [--data DIR]
//! invariant account --email ADDRESS [--scopes admin] [--data DIR]
//! invariant token  --name NAME --scopes read,query [--days N] [--data DIR]
//! ```
//! Every flag also reads an environment variable: INVARIANT_DATA, INVARIANT_ADDR,
//! INVARIANT_BASE_IRI, INVARIANT_PUBLIC_URL, INVARIANT_UI_DIR. INVARIANT_ADMIN_EMAIL names the
//! first administrator, INVARIANT_SECRET_KEY encrypts stored credentials, and
//! INVARIANT_ADMIN_TOKEN registers a known administrator token (at least 16 characters).

use anyhow::{Context, Result, bail};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use invariant_api::auth::{self, Auth, Scope};
use invariant_api::state::AppState;
use invariant_api::{accounts, keep_warm, oidc, plugins, serve_pages};
use invariant_engine::app::App;
use invariant_engine::llm::LlmHub;
use invariant_query::secret_file::{self, SecretKey};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(rust_embed::RustEmbed)]
#[folder = "$CARGO_MANIFEST_DIR/../web/dist"]
struct UiAssets;

struct Opts {
    cmd: String,
    file: Option<PathBuf>,
    data: Option<PathBuf>,
    addr: String,
    base_iri: String,
    public_url: Option<String>,
    ui_dir: Option<PathBuf>,
    name: Option<String>,
    email: Option<String>,
    scopes: Option<String>,
    days: Option<i64>,
}

fn parse_args() -> Result<Opts> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut o = Opts {
        cmd: "serve".into(),
        file: None,
        data: Some(PathBuf::from(env("INVARIANT_DATA").unwrap_or_else(|| "data".into()))),
        addr: env("INVARIANT_ADDR").unwrap_or_else(|| "127.0.0.1:8080".into()),
        base_iri: env("INVARIANT_BASE_IRI").unwrap_or_default(),
        public_url: env("INVARIANT_PUBLIC_URL"),
        ui_dir: env("INVARIANT_UI_DIR").map(PathBuf::from),
        name: None,
        email: None,
        scopes: None,
        days: None,
    };
    let mut args = std::env::args().skip(1).peekable();
    if let Some(a) = args.peek()
        && !a.starts_with('-')
    {
        o.cmd = args.next().unwrap();
    }
    while let Some(a) = args.next() {
        let mut val = || args.next().with_context(|| format!("{a} needs a value"));
        match a.as_str() {
            "--data" => o.data = Some(PathBuf::from(val()?)),
            "--memory" => o.data = None,
            "--addr" => o.addr = val()?,
            "--base-iri" => o.base_iri = val()?,
            "--public-url" => o.public_url = Some(val()?),
            "--ui" => o.ui_dir = Some(PathBuf::from(val()?)),
            "--email" => o.email = Some(val()?),
            "--name" => o.name = Some(val()?),
            "--scopes" => o.scopes = Some(val()?),
            "--days" => o.days = Some(val()?.parse()?),
            "-h" | "--help" => {
                println!("{}", include_str!("usage.txt"));
                std::process::exit(0);
            }
            file if o.cmd == "restore" && o.file.is_none() && !file.starts_with('-') => o.file = Some(PathBuf::from(file)),
            other => bail!("unknown argument {other}; see --help"),
        }
    }
    if o.base_iri.is_empty() {
        // Restored knowledge goes on under its own addresses.
        o.base_iri = o.data.as_deref().and_then(invariant_semantic::archive::base_of).unwrap_or_else(|| "https://kg.example.com/".into());
    }
    let base: axum::http::Uri = o.base_iri.trim().parse().context("invalid base IRI")?;
    if !matches!(base.scheme_str(), Some("https" | "http"))
        || base.host().is_none()
        || base.authority().is_some_and(|authority| authority.as_str().contains('@'))
        || base.query().is_some()
        || o.base_iri.contains('#')
    {
        bail!("the base IRI must be an http(s) IRI you control, e.g. https://kg.example.com/");
    }
    Ok(o)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info,datafusion=warn,tower_http=warn".into())).init();
    let o = parse_args()?;
    match o.cmd.as_str() {
        "serve" => serve(o).await,
        "token" => issue_cli_token(o),
        "account" => account_link(o),
        "restore" => restore(o),
        other => bail!("unknown command {other}; use serve, restore, account or token"),
    }
}

/// The tokens and accounts of a data folder. A server that uses it notices what changes.
fn open_auth(o: &Opts) -> Result<Auth> {
    let dir = o.data.as_ref().context("--data is required")?;
    std::fs::create_dir_all(dir)?;
    users(Some(dir))
}

/// Where users and workspaces are: the PostgreSQL database that `INVARIANT_DATABASE_URL` names,
/// or `users.db` in the data folder.
fn users(folder: Option<&std::path::Path>) -> Result<Auth> {
    match std::env::var("INVARIANT_DATABASE_URL").ok().filter(|u| !u.trim().is_empty()) {
        Some(url) => Auth::open_postgres(url.trim()),
        None => Auth::open(folder.map(|d| d.join("users.db"))),
    }
}

fn issue_cli_token(o: Opts) -> Result<()> {
    let scopes = Scope::parse_list(o.scopes.as_deref().unwrap_or("read,query"));
    let t = open_auth(&o)?.issue(o.name.as_deref().unwrap_or("CLI token"), scopes, "cli", o.days, "app")?;
    println!("{}", t.token);
    Ok(())
}

/// A data folder from an archive of everything.
fn restore(o: Opts) -> Result<()> {
    let file = o.file.as_ref().context("name the archive: invariant restore FILE --data DIR")?;
    let dir = o.data.as_ref().context("--data is required")?;
    let m = invariant_semantic::archive::restore(file, dir)?;
    println!("Restored revision {} with {} statements into {}. They belong to {}.", m.revision, m.statements, dir.display(), m.base_iri);
    for (source, names) in &m.credentials {
        println!("Enter again in the app: {} of the source {source}", names.join(", "));
    }
    println!("Not in an archive: {}.", m.left_out.join("; "));
    Ok(())
}

/// A link to choose a password: for an account that exists, or for a new one.
fn account_link(o: Opts) -> Result<()> {
    let email = accounts::email(o.email.as_deref().context("--email is required")?)?;
    let auth = open_auth(&o)?;
    let (_, link) = match auth.accounts().into_iter().find(|a| a.email == email) {
        Some(_) if o.scopes.is_some() => bail!("{email} already has an account. Change its rights in the app; leave out --scopes for a new link"),
        Some(a) => auth.renew_link(&a.id)?,
        None => auth.invite(&email, Scope::parse_list(o.scopes.as_deref().unwrap_or("admin")), "cli")?,
    };
    println!("{}", accounts::link_url(&public_url(&o), &link));
    Ok(())
}

fn public_url(o: &Opts) -> String {
    let port = o.addr.rsplit(':').next().unwrap_or("8080");
    o.public_url.clone().unwrap_or_else(|| format!("http://localhost:{port}")).trim_end_matches('/').to_string()
}

/// Whether other computers may reach the server: directly, or through a proxy in front of it.
fn is_shared(addr: &str, public_url: &str) -> bool {
    let host = addr.rsplit_once(':').map_or(addr, |(h, _)| h).trim_matches(['[', ']']);
    let loopback = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    !loopback || !auth::on_this_machine(public_url)
}

async fn serve(o: Opts) -> Result<()> {
    if let Some(d) = &o.data {
        std::fs::create_dir_all(d)?;
    }
    let t0 = std::time::Instant::now();
    let key = SecretKey::from_env()?;
    let public_url = public_url(&o);
    if !public_url.starts_with("https://") && !auth::on_this_machine(&public_url) {
        bail!("{public_url} is reachable by others and not encrypted. Put HTTPS in front, for example with the setup in deploy/, and set INVARIANT_PUBLIC_URL to the https:// address");
    }
    let shared = is_shared(&o.addr, &public_url);
    if shared && key.is_none() {
        tracing::warn!(
            "Other computers can reach this server, and passwords of sources and API keys are stored unencrypted. Set {} to encrypt them (create a key with: openssl rand -base64 32)",
            secret_file::VARIABLE
        );
    }
    let app = App::open_with(o.data.as_deref(), &o.base_iri, key.clone())?;
    let llm = LlmHub::open_with(o.data.clone(), key)?;
    let auth = Arc::new(users(o.data.as_deref())?);
    if let Some(settings) = oidc::Settings::from_environment()? {
        auth.use_oidc(settings);
    }

    if let Ok(t) = std::env::var("INVARIANT_ADMIN_TOKEN")
        && !t.is_empty()
    {
        auth.ensure_secret(&t, "Administrator (environment)", vec![Scope::Admin], "environment")?;
    }
    if matches!(std::env::var("INVARIANT_SIGN_UP").as_deref(), Ok("0" | "false" | "off")) {
        auth.close_sign_up();
    }
    #[cfg(debug_assertions)]
    if std::env::var("INVARIANT_DEV_USERS").is_ok_and(|v| v == "1") {
        if shared {
            bail!("INVARIANT_DEV_USERS is for a developer's own machine only");
        }
        for (email, password) in auth.create_test_users()? {
            tracing::info!("Test user {email}, password {password}");
        }
    }
    if !auth.is_set_up() {
        let admin_email = std::env::var("INVARIANT_ADMIN_EMAIL").ok().filter(|e| !e.trim().is_empty());
        let link = auth.first_admin_link(admin_email.as_deref()).context("INVARIANT_ADMIN_EMAIL")?;
        tracing::info!("Create the administrator account with this link. It works once: {}", accounts::link_url(&public_url, &link));
    }

    let pg = match invariant_pgwire::Options::from_env() {
        Some(o) => Some(invariant_pgwire::Listening::new(&o).await?),
        None => None,
    };
    let plugins = plugins::Links::load(&app, &public_url)?;
    let (close, mut closing) = tokio::sync::watch::channel(false);
    let st = AppState {
        app: app.clone(),
        llm,
        auth,
        plugins,
        closing: closing.clone(),
        graph: Default::default(),
        public_url: public_url.clone(),
        shared,
        started: std::time::Instant::now(),
        started_at: auth::now(),
        postgres: pg.as_ref().map(|l| l.told()),
    };
    // Connect configured sources in the background; the server answers meanwhile.
    {
        let app = app.clone();
        tokio::spawn(async move {
            app.connect_all().await;
            // Versions of uploaded files that are too old go once a day, not only at an upload.
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(86_400)).await;
                if let Err(e) = app.forget_versions().await {
                    tracing::warn!("earlier versions of uploaded files: {e:#}");
                }
            }
        });
    }
    tokio::spawn(keep_warm(app.clone(), st.graph.clone()));

    let for_pg = st.clone();
    let ui_dir = o.ui_dir.clone();
    let router = serve_pages(st, invariant_mcp::routes(), move |path| static_file(path, ui_dir.as_deref()));

    if let Some(l) = pg {
        tracing::info!("PostgreSQL clients can connect to {} with a token as the password", l.addr());
        tokio::spawn(l.serve(for_pg));
    }
    let listener = tokio::net::TcpListener::bind(&o.addr).await.with_context(|| format!("binding {}", o.addr))?;
    tracing::info!(
        "Invariant {} listening on {} ({} quads, revision {}, cold start {:.0} ms); base IRI {}",
        env!("CARGO_PKG_VERSION"),
        public_url,
        app.ks.len(),
        app.ks.head(),
        t0.elapsed().as_secs_f64() * 1000.0,
        o.base_iri
    );
    let serving = axum::serve(listener, router).with_graceful_shutdown(async move {
        stop_requested().await;
        tracing::info!("Stopping");
        let _ = close.send(true);
    });
    // Running requests may finish, but Docker waits only ten seconds before it ends the process.
    tokio::select! {
        served = async { serving.await } => served?,
        _ = async { let _ = closing.wait_for(|c| *c).await; tokio::time::sleep(std::time::Duration::from_secs(8)).await } => tracing::warn!("Some requests did not finish before the server stopped"),
    }
    Ok(())
}

/// Ctrl-C, or the signal that Docker, systemd and `bun dev` send.
async fn stop_requested() {
    #[cfg(unix)]
    if let Ok(mut terminate) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

fn static_file(path: &str, dir: Option<&std::path::Path>) -> Response {
    let rel = path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    if rel.contains("..") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (bytes, name): (Option<Vec<u8>>, &str) = match dir {
        Some(d) => (std::fs::read(d.join(rel)).ok(), rel),
        None => (UiAssets::get(rel).map(|f| f.data.into_owned()), rel),
    };
    let (bytes, name) = match bytes {
        Some(b) => (b, name),
        None => return StatusCode::NOT_FOUND.into_response(),
    };
    let mime = mime_guess::from_path(name).first_or_octet_stream();
    // Served from a folder (development): always revalidate. Vite puts a hash of the content into
    // the names under assets/, so those never change.
    let cache = if name == "index.html" || dir.is_some() {
        "no-cache"
    } else if name.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=300"
    };
    ([(header::CONTENT_TYPE, mime.as_ref().to_string()), (header::CACHE_CONTROL, cache.to_string())], bytes).into_response()
}

#[cfg(test)]
mod tests {
    #[test]
    fn shared_means_others_can_reach_it() {
        for (addr, url, shared) in [
            ("127.0.0.1:8080", "http://localhost:8080", false),
            ("[::1]:8080", "http://localhost:3000", false),
            ("localhost:8080", "http://127.0.0.1:8080", false),
            ("0.0.0.0:8080", "http://localhost:8080", true),
            ("127.0.0.1:8080", "https://kg.example.com", true),
            ("[::]:8080", "http://localhost:8080", true),
        ] {
            assert_eq!(super::is_shared(addr, url), shared, "{addr} {url}");
        }
    }
}
