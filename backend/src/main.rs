mod agents;
mod api;
mod auth;
mod catalog;
mod config;
mod hub;
mod metrics;
mod model;
mod platform;
mod store;
mod usage;
mod worker;

use anyhow::{bail, Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const USAGE: &str = "\
agentCranny — local gateway for AI coding agent CLIs

USAGE:
    agentcranny [serve]          Start the gateway (default)
    agentcranny token            Print the gateway token
    agentcranny agents           Probe installed agent CLIs and exit
    agentcranny login [claude|codex]
                                 Log a provider CLI in (no argument: every enabled one that is logged out)
    agentcranny keys create <user> [--policy <name>] [--expires-days <n>]
    agentcranny keys list
    agentcranny keys revoke <key id>
    agentcranny openapi          Print the OpenAPI document

OPTIONS:
    -c, --config <path>          Config file (default: ./agentcranny.toml or ~/.agentcranny/config.toml)
    -h, --help                   Show this help
";

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut command = "serve".to_string();
    let mut config_path: Option<PathBuf> = None;
    let mut rest: Vec<String> = vec![];
    while let Some(a) = args.next() {
        match a.as_str() {
            "-c" | "--config" => config_path = Some(args.next().context("--config needs a path")?.into()),
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            "serve" | "token" | "agents" | "keys" | "login" | "openapi" if rest.is_empty() && command == "serve" => command = a,
            _ if command == "keys" || command == "login" => rest.push(a),
            other => bail!("unknown argument '{other}'\n\n{USAGE}"),
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "agentcranny=info,tower_http=warn".into()),
        )
        .with_target(false)
        .init();

    if command == "openapi" {
        use utoipa::OpenApi;
        println!("{}", api::ApiDoc::openapi().to_pretty_json()?);
        return Ok(());
    }

    let (cfg, source) = config::Config::load(config_path)?;
    ensure_private_dir(&cfg.data_dir)?;
    let token = load_or_create_token(&cfg.data_dir)?;

    match command.as_str() {
        "token" => {
            println!("{token}");
            return Ok(());
        }
        "agents" => {
            let reg = Arc::new(agents::AgentRegistry::from_config(&cfg));
            println!("{}", serde_json::to_string_pretty(&reg.all(true).await)?);
            return Ok(());
        }
        "keys" => return keys_command(&cfg, &rest).await,
        "login" => return login_command(&cfg, &rest).await,
        _ => {}
    }

    match &source {
        Some(p) => tracing::info!("config: {}", p.display()),
        None => tracing::info!("config: built-in defaults (no agentcranny.toml found)"),
    }

    let store: Arc<dyn store::Store> = Arc::new(store::SqliteStore::connect(&cfg.database()).await?);
    reap_orphans(store.as_ref()).await;
    let n = store.fail_interrupted().await?;
    if n > 0 {
        tracing::warn!("marked {n} interrupted request(s) from a previous run as failed");
    }

    let hub = hub::Hub::new(store.clone());
    let registry = Arc::new(agents::AgentRegistry::from_config(&cfg));
    std::fs::create_dir_all(cfg.scratch_dir())?;
    let load = metrics::LoadMonitor::start();
    let usage = Arc::new(usage::UsageGuard::new(cfg.usage.clone()));
    let worker: Arc<dyn worker::Worker> =
        worker::LocalWorker::new(registry.clone(), hub.clone(), cfg.max_concurrent, load.clone(), usage.clone());

    let agents = registry.all(true).await;
    let none_ready = !agents.iter().any(|a| a.available && a.authenticated != Some(false));
    for info in agents {
        let state = match (info.available, info.authenticated) {
            (false, _) => "unavailable",
            (true, Some(true)) => "ready",
            (true, Some(false)) => "not logged in",
            (true, None) => "available (login state unknown)",
        };
        tracing::info!("agent {:<7} {state} {}", info.id, info.detail.unwrap_or_default());
    }
    if none_ready {
        tracing::warn!(
            "no agent is ready: requests will be refused until one is installed and logged in. \
             Log in with `{}` on this machine (works over SSH; no restart needed)",
            agents::login_hint("<claude|codex>")
        );
    }

    let frontend = cfg.resolve_frontend_dir();
    let cfg = Arc::new(cfg);
    let state = api::AppState {
        cfg: cfg.clone(),
        store,
        hub,
        registry,
        worker: worker.clone(),
        auth: auth::Auth::new(&cfg, token.clone()),
        catalog: Arc::new(catalog::Catalog::from_config(&cfg)),
        load,
        usage,
    };
    let app = api::router(state, frontend.clone());

    let addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = tokio::net::TcpListener::bind(&addr).await.with_context(|| format!("binding {addr}"))?;
    let is_loopback = listener.local_addr()?.ip().is_loopback();
    let base = public_base(&cfg, &listener.local_addr()?);
    if !is_loopback {
        tracing::warn!("listening on a non-loopback address ({addr}); every /v1 call still requires the gateway token");
        if !base.starts_with("https://") {
            tracing::warn!(
                "tokens travel in plain HTTP on this address. Over a network, keep host = 127.0.0.1 and use an \
                 SSH tunnel, or put a TLS reverse proxy in front and set public_url (see README \"Linux server\")"
            );
        }
    }

    tracing::info!("API        {base}  (docs: {base}/openapi.json)");
    match &frontend {
        Some(dir) => tracing::info!("dashboard  {base}/#token={token}   [{}]", dir.display()),
        None => tracing::warn!("dashboard not built — run: npm --prefix frontend install && npm --prefix frontend run build"),
    }
    tracing::info!("token file {}", cfg.data_dir.join("token").display());

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            platform::shutdown_signal().await;
            tracing::info!("shutting down; cancelling running agents");
        })
        .await?;
    worker.shutdown().await;
    Ok(())
}

/// Base URL for the startup links: `public_url` when set; otherwise the bound address, with a
/// wildcard bind (0.0.0.0 / ::) replaced by this machine's host name so the link works remotely.
fn public_base(cfg: &config::Config, local: &std::net::SocketAddr) -> String {
    if let Some(u) = &cfg.public_url {
        return u.clone();
    }
    if local.ip().is_unspecified() {
        let host = sysinfo::System::host_name().filter(|h| !h.is_empty()).unwrap_or_else(|| "<server>".into());
        return format!("http://{host}:{}", local.port());
    }
    format!("http://{local}")
}

/// `agentcranny login [claude|codex]`: run the provider CLI's own login with the terminal
/// attached, then re-probe. Meant for servers: works over SSH, where the CLI prints a URL/code
/// to finish the login in a browser on another device. agentCranny never sees the credentials.
async fn login_command(cfg: &config::Config, args: &[String]) -> Result<()> {
    if args.len() > 1 {
        bail!("usage: agentcranny login [claude|codex]");
    }
    let reg = agents::AgentRegistry::from_config(cfg);
    let runners: Vec<_> = reg.ids().into_iter().filter_map(|id| reg.get(id)).filter(|r| r.enabled()).collect();

    let chosen = match args.first().map(String::as_str) {
        Some(t) => {
            let runner = reg.get(t).with_context(|| {
                let ids: Vec<_> = runners.iter().map(|r| r.id()).collect();
                format!("no provider named '{t}' (enabled: {})", ids.join(", "))
            })?;
            if !runner.enabled() {
                bail!("provider '{t}' is disabled in the configuration");
            }
            vec![runner]
        }
        None => {
            // Every enabled provider that is not logged in yet.
            let mut out = vec![];
            for r in runners {
                if r.probe_auth().await.0 != Some(true) {
                    out.push(r);
                }
            }
            if out.is_empty() {
                println!("Every enabled agent is already logged in. `agentcranny agents` shows the details.");
                return Ok(());
            }
            out
        }
    };

    let headless = platform::is_headless();
    for runner in &chosen {
        let login = match runner.login_command(headless) {
            Ok(l) => l,
            Err(e) => {
                println!("✗ {}: {e}; skipped.", runner.id());
                continue;
            }
        };
        println!(
            "\n── {} ── running `{} {}`",
            runner.id(),
            login.launch.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            login.args.join(" ")
        );
        if headless {
            println!("   No browser here: open the URL the CLI prints on any device, then finish the prompt below.");
        }
        let mut cmd = tokio::process::Command::new(&login.launch.program);
        cmd.args(&login.launch.prefix).args(&login.args);
        for k in login.env_remove {
            cmd.env_remove(k);
        }
        let status = cmd.status().await.with_context(|| format!("starting {}", login.launch.program.display()))?;
        let (ok, detail) = runner.probe_auth().await;
        match ok {
            Some(true) => println!("✓ {}: {detail}", runner.id()),
            _ if !status.success() => println!("✗ {}: login exited with {status}. {detail}", runner.id()),
            _ => println!("✗ {}: {detail}", runner.id()),
        }
    }
    println!("\nA running gateway picks the new login up on its next check; no restart needed.");
    Ok(())
}

/// `agentcranny keys create|list|revoke` — works on the database directly (gateway may be running).
async fn keys_command(cfg: &config::Config, args: &[String]) -> Result<()> {
    let store = store::SqliteStore::connect(&cfg.database()).await?;
    use store::Store;
    match args.first().map(String::as_str) {
        Some("create") => {
            let user = args.get(1).context("usage: agentcranny keys create <user> [--policy <name>] [--expires-days <n>]")?;
            let mut policy = "member".to_string();
            let mut expires: Option<u64> = None;
            let mut it = args[2..].iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--policy" => policy = it.next().context("--policy needs a name")?.clone(),
                    "--expires-days" => expires = Some(it.next().context("--expires-days needs a number")?.parse()?),
                    other => bail!("unknown option '{other}'"),
                }
            }
            if !auth::valid_user_name(user) {
                bail!("user must be 1-64 characters: letters, digits, - _ . @");
            }
            if !cfg.policies.contains_key(&policy) {
                bail!("unknown policy '{policy}' (defined: {})", cfg.policies.keys().cloned().collect::<Vec<_>>().join(", "));
            }
            let exp = expires.map(|d| chrono::Utc::now() + chrono::Duration::days(d as i64));
            let (key, rec, hash) = auth::new_key(user, &policy, exp);
            store.insert_key(&rec, &hash).await?;
            eprintln!("Created {} for {} (policy {}). The key is shown only once:", rec.id, rec.user_name, rec.policy);
            println!("{key}");
        }
        Some("list") => {
            for k in store.list_keys().await? {
                let state = if k.revoked_at.is_some() { "revoked" } else if k.expires_at.map(|t| t <= chrono::Utc::now()).unwrap_or(false) { "expired" } else { "active" };
                println!(
                    "{:<17} {:<16} {:<10} {:<8} {}…  last used {}",
                    k.id,
                    k.user_name,
                    k.policy,
                    state,
                    k.prefix,
                    k.last_used_at.map(|t| t.to_rfc3339()).unwrap_or_else(|| "never".into())
                );
            }
        }
        Some("revoke") => {
            let id = args.get(1).context("usage: agentcranny keys revoke <key id>")?;
            if store.revoke_key(id, chrono::Utc::now()).await? {
                println!("revoked {id}");
            } else {
                bail!("no active key with id {id}");
            }
        }
        _ => bail!("usage: agentcranny keys create <user> [--policy <name>] [--expires-days <n>] | keys list | keys revoke <id>"),
    }
    Ok(())
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    platform::create_private_dir(dir).with_context(|| format!("creating {}", dir.display()))
}

/// The gateway token protects the API. `AGENTCRANNY_TOKEN` overrides; otherwise a random
/// 256-bit token is generated once into `<data_dir>/token` (private to the current user).
fn load_or_create_token(dir: &Path) -> Result<String> {
    if let Ok(t) = std::env::var("AGENTCRANNY_TOKEN") {
        if t.len() < 16 {
            bail!("AGENTCRANNY_TOKEN must be at least 16 characters");
        }
        return Ok(t);
    }
    let path = dir.join("token");
    if let Ok(t) = std::fs::read_to_string(&path) {
        let t = t.trim().to_string();
        if !t.is_empty() {
            return Ok(t);
        }
    }
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let token: String = format!("ac_{}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>());
    let mut f = platform::create_private_file(&path)?;
    writeln!(f, "{token}")?;
    Ok(token)
}

/// After a crash, agent processes from the previous run may still be alive (Unix: they run in
/// their own process group; Windows: their job object normally dies with the gateway). Terminate
/// them, but only when the live process's command line still matches the recorded agent
/// program, so a reused PID is never touched.
async fn reap_orphans(store: &dyn store::Store) {
    let Ok(procs) = store.interrupted_processes().await else { return };
    if procs.is_empty() {
        return;
    }
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always));
    for (id, pid, program) in procs {
        let Some(p) = sys.process(Pid::from_u32(pid as u32)) else { continue };
        let canon = platform::canonicalize(Path::new(&program)).ok();
        let matches = p.cmd().iter().any(|a| {
            let a = Path::new(a);
            platform::path_eq(a, Path::new(&program)) || canon.as_deref().is_some_and(|c| platform::path_eq(a, c))
        });
        if matches {
            tracing::warn!(request_id = %id, pid, "terminating orphaned agent process from previous run");
            platform::kill_orphan_tree(&sys, pid as u32);
        }
    }
}
