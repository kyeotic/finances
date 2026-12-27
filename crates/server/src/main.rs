mod amazon;
mod auth;
mod beacon;
mod buckets;
mod claude;
mod funding;
mod http;
mod internal_tls;
mod logos;
mod matching;
mod plaid;
mod push;
mod secrets;
mod snapshot;
mod sqlexec;
mod store;
mod transfers;
mod web;
mod webhooks;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;
use std::time::Duration;
use store::Database;

#[derive(Parser)]
#[command(name = "finances", version, about = "The Kyeeper server")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)] // parsed once at startup
enum Cmd {
    /// Run the server: the HTTP API and the UI.
    Serve(ServeArgs),
    /// Copy the database to a new file, also while the server runs. The copy has the same key.
    Copy {
        #[command(flatten)]
        file: FileArgs,
        dest: PathBuf,
        /// Don't encrypt the copy, so that any SQLite tool can read it. Delete it afterwards.
        #[arg(long)]
        plain: bool,
    },
    /// Secrets in env files: generate ours (SESSION_KEY, INTERNAL_API_KEY, INTERNAL_TLS_KEY,
    /// PLAID_TOKEN_KEY, DATABASE_ENCRYPTION_KEY), or store one from stdin.
    Secrets {
        #[command(subcommand)]
        cmd: SecretsCmd,
    },
    /// Exit 0 if the local server answers /healthz (for Docker HEALTHCHECK).
    Healthcheck {
        #[arg(
            long,
            env = "HEALTHCHECK_URL",
            default_value = "http://127.0.0.1:8080/healthz"
        )]
        url: String,
    },
}

#[derive(Args)]
struct ServeArgs {
    #[command(flatten)]
    data: DataArgs,
    #[command(flatten)]
    auth: AuthArgs,
    #[command(flatten)]
    internal: InternalArgs,
    #[command(flatten)]
    plaid: plaid::PlaidArgs,
    #[command(flatten)]
    claude: claude::ClaudeArgs,
    #[command(flatten)]
    webhooks: webhooks::WebhookArgs,
    #[arg(long, env = "BIND", default_value = "0.0.0.0:8080")]
    bind: String,
    /// Directory with the built UI (index.html + assets). Unset = API only.
    #[arg(long, env = "UI_DIR")]
    ui_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
enum SecretsCmd {
    /// Fill in missing secrets in an env file (32 random bytes, hex). Keeps every other line
    /// and never prints a value.
    Init {
        #[arg(long)]
        env_file: PathBuf,
        /// Replace this secret even if it is set (repeatable).
        #[arg(long, value_name = "NAME")]
        rotate: Vec<String>,
    },
    /// Set NAME in an env file to the value read from stdin (e.g. a Terraform output). Adds or
    /// replaces the line and never prints the value.
    Put {
        #[arg(long)]
        env_file: PathBuf,
        name: String,
    },
}

/// The internal API: the same `/api` on a second, LAN-only listener, authorized by
/// `Authorization: Bearer <INTERNAL_API_KEY>` acting as the owner, over TLS unless it
/// binds to loopback. Unset = no second listener.
#[derive(Args, Clone)]
pub struct InternalArgs {
    /// e.g. 0.0.0.0:8081. Never put it behind the tunnel.
    #[arg(long, env = "INTERNAL_BIND")]
    pub internal_bind: Option<String>,
    /// The bearer key (32 bytes hex, `secrets init`). Required with INTERNAL_BIND.
    #[arg(long, env = "INTERNAL_API_KEY", hide_env_values = true)]
    pub internal_api_key: Option<String>,
    /// The listener's TLS key (32 bytes hex, an Ed25519 seed, `secrets init`). Required unless
    /// INTERNAL_BIND is a loopback address.
    #[arg(long, env = "INTERNAL_TLS_KEY", hide_env_values = true)]
    pub internal_tls_key: Option<String>,
}

/// The internal listener's settings, checked.
struct Internal {
    bind: String,
    key: std::sync::Arc<str>,
    /// `None`: plain HTTP, loopback only.
    tls: Option<(std::sync::Arc<tokio_rustls::rustls::ServerConfig>, String)>,
}

impl InternalArgs {
    /// The internal listener's settings when it's on, checked before anything starts.
    fn checked(&self) -> Result<Option<Internal>> {
        let Some(bind) = self.internal_bind.clone().filter(|b| !b.is_empty()) else {
            return Ok(None);
        };
        let addr = bind
            .parse::<std::net::SocketAddr>()
            .with_context(|| format!("INTERNAL_BIND {bind:?} must be ip:port"))?;
        let key = self.internal_api_key.as_deref().unwrap_or_default();
        anyhow::ensure!(
            !key.is_empty(),
            "INTERNAL_BIND needs INTERNAL_API_KEY (finances secrets init --env-file <file>)"
        );
        anyhow::ensure!(
            key.len() >= auth::MIN_KEY_LEN && key.bytes().all(|b| b.is_ascii_graphic()),
            "INTERNAL_API_KEY must be at least {} printable characters (finances secrets init)",
            auth::MIN_KEY_LEN
        );
        let tls = match self.internal_tls_key.as_deref().filter(|k| !k.is_empty()) {
            Some(k) => Some(internal_tls::server_config(k)?),
            None => {
                anyhow::ensure!(
                    addr.ip().is_loopback(),
                    "INTERNAL_BIND {bind} isn't loopback, so it needs INTERNAL_TLS_KEY: the bearer key must never cross the network in the clear (finances secrets init --env-file <file>)"
                );
                None
            }
        };
        Ok(Some(Internal {
            bind,
            key: key.into(),
            tls,
        }))
    }
}

/// UI login. `oidc` is the default; `none` is for development and only binds to loopback.
#[derive(Args, Clone)]
pub struct AuthArgs {
    #[arg(long, env = "AUTH_MODE", default_value = "oidc")]
    pub auth_mode: String,
    /// e.g. https://auth.finances.example.com/
    #[arg(long, env = "OIDC_ISSUER")]
    pub oidc_issuer: Option<String>,
    #[arg(long, env = "OIDC_CLIENT_ID")]
    pub oidc_client_id: Option<String>,
    #[arg(long, env = "OIDC_CLIENT_SECRET", hide_env_values = true)]
    pub oidc_client_secret: Option<String>,
    /// The URL users open, e.g. https://finances.example.com (callback: {PUBLIC_URL}/auth/callback).
    #[arg(long, env = "PUBLIC_URL")]
    pub public_url: Option<String>,
    /// A second HTTPS hostname served by the same Cloudflare Access application.
    #[arg(long, env = "PUBLIC_ALIAS_HOST")]
    pub public_alias_host: Option<String>,
    /// The Cloudflare Access team domain, e.g. team.cloudflareaccess.com.
    #[arg(long, env = "ACCESS_TEAM_DOMAIN")]
    pub access_team_domain: Option<String>,
    /// The Access app's AUD tag: only its tokens are accepted.
    #[arg(long, env = "ACCESS_AUD")]
    pub access_aud: Option<String>,
    /// Seals the session cookie (32 bytes hex, `secrets init`).
    #[arg(long, env = "SESSION_KEY", hide_env_values = true)]
    pub session_key: Option<String>,
}

impl AuthArgs {
    fn oidc(&self) -> Result<auth::OidcConfig> {
        let need = |v: &Option<String>, name: &str| {
            v.clone()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| name.to_string())
        };
        let fields = [
            need(&self.oidc_issuer, "OIDC_ISSUER"),
            need(&self.oidc_client_id, "OIDC_CLIENT_ID"),
            need(&self.public_url, "PUBLIC_URL"),
            need(&self.session_key, "SESSION_KEY"),
            need(&self.access_team_domain, "ACCESS_TEAM_DOMAIN"),
            need(&self.access_aud, "ACCESS_AUD"),
        ];
        let missing: Vec<String> = fields.iter().filter_map(|f| f.clone().err()).collect();
        anyhow::ensure!(
            missing.is_empty(),
            "AUTH_MODE=oidc needs {} (or AUTH_MODE=none for local development)",
            missing.join(", ")
        );
        let [
            issuer,
            client_id,
            public_url,
            session_key,
            access_team_domain,
            access_aud,
        ] = fields.map(|f| f.expect("checked"));
        Ok(auth::OidcConfig {
            issuer,
            client_id,
            // Unset: a public client (PKCE only).
            client_secret: self
                .oidc_client_secret
                .clone()
                .filter(|s| !s.trim().is_empty()),
            public_url,
            public_alias_host: self.public_alias_host.clone(),
            session_key: finances_crypto::Key::from_hex(&session_key).context("SESSION_KEY")?,
            access_team_domain: access_team_domain
                .trim()
                .trim_start_matches("https://")
                .trim_end_matches('/')
                .into(),
            access_aud,
        })
    }
}

#[derive(Args, Clone)]
pub struct FileArgs {
    /// The SQLite file: all of the app's state. `/data/finances.db` in the image.
    #[arg(long, env = "DATABASE_PATH")]
    pub database_path: PathBuf,
    /// Encrypts the SQLite file (32 bytes hex, `secrets init`). Only AUTH_MODE=none runs without it.
    #[arg(long, env = "DATABASE_ENCRYPTION_KEY", hide_env_values = true)]
    pub database_encryption_key: Option<String>,
}

impl FileArgs {
    fn key(&self) -> Result<Option<sqlexec::DbKey>> {
        self.database_encryption_key
            .as_deref()
            .filter(|k| !k.trim().is_empty())
            .map(sqlexec::DbKey::from_hex)
            .transpose()
    }
}

#[derive(Args, Clone)]
pub struct DataArgs {
    #[command(flatten)]
    pub file: FileArgs,
    /// Where the periodic snapshot for restic goes; empty = off. `/data/backup` in
    /// the image.
    #[arg(long, env = "SNAPSHOT_DIR")]
    pub snapshot_dir: Option<PathBuf>,
    #[arg(long, env = "SNAPSHOT_INTERVAL_SECS", default_value_t = 3600)]
    pub snapshot_interval_secs: u64,
}

fn main() -> Result<()> {
    // Before the runtime starts its threads: it sets env vars.
    secrets::load_files();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run())
}

async fn run() -> Result<()> {
    let json_logs = std::env::var("LOG_FORMAT").is_ok_and(|v| v == "json");
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    if json_logs {
        tracing_subscriber::fmt()
            .json()
            .with_env_filter(filter)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

    match Cli::parse().cmd {
        Cmd::Serve(args) => serve(args).await,
        Cmd::Copy { file, dest, plain } => {
            snapshot::copy(&file.database_path, file.key()?.as_ref(), &dest, plain)
                .with_context(|| format!("copying {}", file.database_path.display()))
        }
        Cmd::Secrets {
            cmd: SecretsCmd::Init { env_file, rotate },
        } => secrets::init(secrets::InitArgs { env_file, rotate }),
        Cmd::Secrets {
            cmd: SecretsCmd::Put { env_file, name },
        } => secrets::put(&env_file, &name),
        Cmd::Healthcheck { url } => {
            let resp = reqwest::Client::new()
                .get(&url)
                .timeout(Duration::from_secs(3))
                .send()
                .await?;
            anyhow::ensure!(
                resp.status().is_success(),
                "healthcheck returned {}",
                resp.status()
            );
            Ok(())
        }
    }
}

async fn serve(args: ServeArgs) -> Result<()> {
    let ServeArgs {
        data,
        auth: auth_args,
        internal,
        plaid,
        claude,
        webhooks,
        bind,
        ui_dir,
    } = args;
    // Check the settings before touching the database.
    let internal = internal.checked()?;
    let origin = webhooks.webhook_origin.filter(|o| !o.trim().is_empty());
    let webhooks = webhooks::Webhooks::new(
        plaid
            .token_key()?
            .map(|key| finances_crypto::Keyring::new(key, vec![])),
        &origin.unwrap_or_else(|| format!("http://{bind}")),
    );
    let plaid = plaid.checked(auth_args.public_url.as_deref())?;
    if let Some(p) = &plaid {
        tracing::info!(environment = p.environment(), "Plaid is on");
    }
    let claude = claude.client()?;
    if claude.is_some() {
        tracing::info!("Claude is on");
    }
    let oidc = match auth_args.auth_mode.as_str() {
        "oidc" => Some(auth_args.oidc()?),
        "none" => {
            auth::check_bind_for_none(&bind)?;
            tracing::warn!("AUTH_MODE=none: no login, every request acts as the local user");
            None
        }
        other => anyhow::bail!("unknown AUTH_MODE {other:?} (oidc or none)"),
    };
    let key = data.file.key()?;
    anyhow::ensure!(
        key.is_some() || oidc.is_none(),
        "AUTH_MODE=oidc needs DATABASE_ENCRYPTION_KEY (finances secrets init --env-file <file>)"
    );
    if let Some(dir) = &ui_dir {
        anyhow::ensure!(
            dir.join("index.html").is_file(),
            "UI_DIR {} has no index.html",
            dir.display()
        );
    }

    let path = &data.file.database_path;
    if let Some(key) = &key
        && snapshot::encrypt_in_place(path, key)
            .with_context(|| format!("encrypting {}", path.display()))?
    {
        tracing::info!(path = %path.display(), "the database is encrypted now");
    }
    let db = sqlexec::Db::open(path, key.as_ref())
        .with_context(|| format!("opening {}", path.display()))?;
    let db = Database::open(db).await.context("opening the store")?;
    tracing::info!(path = %path.display(), encrypted = key.is_some(), "database open");
    if let Some(dir) = data.snapshot_dir.filter(|d| !d.as_os_str().is_empty()) {
        snapshot::spawn(
            path.clone(),
            key,
            dir,
            Duration::from_secs(data.snapshot_interval_secs.max(1)),
        );
    }

    let plaid = plaid.map(std::sync::Arc::new);
    if let Some(plaid) = &plaid {
        plaid::spawn(plaid.clone(), db.clone());
    }

    let auth = match oidc {
        Some(cfg) => auth::Auth::Oidc(std::sync::Arc::new(auth::Oidc::new(cfg)?)),
        None => auth::Auth::None {
            local_user: db.local_user().await?,
        },
    };
    let state = http::AppState {
        auth,
        db,
        plaid,
        claude: claude.map(std::sync::Arc::new),
        webhooks,
    };
    // The internal listener acts as the owner, the first user.
    let internal_app = match internal {
        Some(Internal {
            bind: internal_bind,
            key,
            tls,
        }) => {
            let user = state.db.local_user().await?;
            let app = http::internal_router(http::AppState {
                auth: auth::Auth::Key { key, user },
                ..state.clone()
            });
            let listener = tokio::net::TcpListener::bind(&internal_bind)
                .await
                .with_context(|| format!("binding INTERNAL_BIND {internal_bind}"))?;
            match &tls {
                Some((_, pin)) => {
                    tracing::info!(bind = %internal_bind, %pin, "internal API listening (TLS)")
                }
                None => {
                    tracing::info!(bind = %internal_bind, "internal API listening (plain, loopback)")
                }
            }
            Some((listener, app, tls.map(|(cfg, _)| cfg)))
        }
        None => None,
    };
    let app = http::router(state, ui_dir);
    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .with_context(|| format!("binding {bind}"))?;
    tracing::info!(%bind, "HTTP listening");
    let public = async {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown())
            .await
    };
    let internal = async {
        match internal_app {
            Some((listener, app, Some(cfg))) => {
                axum::serve(internal_tls::TlsListener::new(listener, cfg)?, app)
                    .with_graceful_shutdown(shutdown())
                    .await
            }
            Some((listener, app, None)) => {
                axum::serve(listener, app)
                    .with_graceful_shutdown(shutdown())
                    .await
            }
            None => Ok(()),
        }
    };
    tokio::try_join!(public, internal)?;
    Ok(())
}

async fn shutdown() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} }
    }
    #[cfg(not(unix))]
    let _ = ctrl_c.await;
    tracing::info!("shutting down");
}
