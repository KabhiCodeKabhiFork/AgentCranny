//! Configuration: defaults <- TOML file <- environment variables.
//!
//! Lookup order for the TOML file:
//!   1. `--config <path>` / `AGENTCRANNY_CONFIG`
//!   2. `./agentcranny.toml`
//!   3. `~/.agentcranny/config.toml`

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Interface to bind. Keep 127.0.0.1 unless you put an authenticated proxy in front.
    pub host: String,
    pub port: u16,
    /// Address people use to reach the gateway (e.g. `https://relay.example.com` behind a proxy).
    /// Only used for the links printed at startup. Unset = derived from host and port.
    pub public_url: Option<String>,
    /// Directory for the SQLite database and the gateway token.
    pub data_dir: PathBuf,
    /// Database URL. Defaults to `sqlite://<data_dir>/agentcranny.db`.
    pub database_url: Option<String>,
    /// Directory holding the built dashboard (`frontend/dist`). Auto-detected when unset.
    pub frontend_dir: Option<PathBuf>,
    /// Workspaces must resolve (after symlinks) to a path inside one of these roots.
    pub allowed_workspace_roots: Vec<PathBuf>,
    /// Maximum number of agent processes running at once. Extra requests wait in the queue.
    pub max_concurrent: usize,
    /// Default per-request timeout.
    pub default_timeout_secs: u64,
    /// Upper bound a client may request via `timeout_seconds`.
    pub max_timeout_secs: u64,
    pub max_prompt_bytes: usize,
    pub usage: UsageConfig,
    pub agents: AgentsConfig,
    /// Model catalog entries (merged over the built-in ones by `id`).
    pub models: Vec<ModelConfig>,
    /// Named access policies for API keys. `admin` and `member` exist by default.
    pub policies: BTreeMap<String, PolicyConfig>,
    /// Legacy multi-account settings (`[[accounts]]`, `[routing]`). Accepted so old config
    /// files still load, but ignored: that feature is not on this branch.
    accounts: Option<toml::Value>,
    routing: Option<toml::Value>,
}

/// A model clients can name in `model`.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ModelConfig {
    pub id: String,
    pub provider: String,
    /// Value passed to the CLI's `--model` (unset = the CLI's default model).
    pub cli_model: Option<String>,
    pub aliases: Vec<String>,
    pub description: Option<String>,
    /// Legacy (model fallback chains). Accepted and ignored.
    pub fallback: Option<toml::Value>,
}

/// What an API key may do. Unset fields take the defaults below.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PolicyConfig {
    /// Model globs, matched against the catalog id (`sonnet`) and `provider/cli_model`.
    pub models: Vec<String>,
    pub profiles: Vec<String>,
    /// requests:write, requests:read:own, requests:read:all, metrics:read, admin
    pub scopes: Vec<String>,
    /// Extra restriction on workspaces (empty = only the global allowed_workspace_roots).
    pub workspace_roots: Vec<PathBuf>,
    pub max_tokens_per_window: Option<u64>,
    /// Queued + running requests per user.
    pub max_concurrent: Option<usize>,
    /// Admission rate limit per key (token bucket).
    pub requests_per_minute: Option<u32>,
    /// Legacy multi-account policy settings. Accepted and ignored.
    #[serde(skip_serializing)]
    pub pools: Option<toml::Value>,
    #[serde(skip_serializing)]
    pub allow_overflow: Option<toml::Value>,
    #[serde(skip_serializing)]
    pub allow_fallback: Option<toml::Value>,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            models: vec!["*".into()],
            profiles: PROFILES.iter().map(|p| p.to_string()).collect(),
            scopes: vec!["requests:write".into(), "requests:read:own".into()],
            workspace_roots: vec![],
            max_tokens_per_window: None,
            max_concurrent: None,
            requests_per_minute: None,
            pools: None,
            allow_overflow: None,
            allow_fallback: None,
        }
    }
}

impl PolicyConfig {
    pub fn admin() -> Self {
        Self {
            scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }
}

pub const SCOPES: &[&str] = &["requests:write", "requests:read:own", "requests:read:all", "metrics:read", "admin"];

/// Guardrails against excessive provider usage.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsageConfig {
    /// Rolling window for `max_tokens_per_window` (Claude subscription limits are 5-hourly).
    pub window_hours: u64,
    /// Reject new requests (HTTP 429) once this many tokens were processed in the window.
    pub max_tokens_per_window: Option<u64>,
    /// Default per-request token cap; the run is stopped once exceeded. Requests may lower it.
    pub max_tokens_per_request: Option<u64>,
    /// How long cached `text` answers stay valid (requests opt in with `"cache": true`).
    pub cache_ttl_secs: u64,
    /// Honor the provider's own rate-limit signal and refuse new requests until it resets.
    pub respect_provider_rate_limits: bool,
}

impl Default for UsageConfig {
    fn default() -> Self {
        Self {
            window_hours: 5,
            max_tokens_per_window: None,
            max_tokens_per_request: None,
            cache_ttl_secs: 24 * 3600,
            respect_provider_rate_limits: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct AgentsConfig {
    pub claude: ClaudeConfig,
    pub codex: CodexConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClaudeConfig {
    pub enabled: bool,
    /// Executable name (resolved via PATH) or absolute path.
    pub binary: String,
    /// Claude Code permission mode: default | acceptEdits | plan | dontAsk | auto.
    /// `bypassPermissions` is refused.
    pub permission_mode: String,
    /// Optional `--allowedTools` entries, e.g. ["Read", "Edit", "Bash(git status)"].
    pub allowed_tools: Vec<String>,
    /// Optional `--disallowedTools` entries.
    pub disallowed_tools: Vec<String>,
    /// Default model when the request does not specify one.
    pub model: Option<String>,
    /// Profile used when a request doesn't name one: full | lean | text.
    pub default_profile: String,
    /// Built-in tools available in the `lean` profile.
    pub lean_tools: Vec<String>,
    /// System prompt for the `text` profile when the request doesn't supply one.
    pub text_system_prompt: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CodexConfig {
    pub enabled: bool,
    pub binary: String,
    /// Codex sandbox policy: read-only | workspace-write. `danger-full-access` is refused.
    pub sandbox: String,
    pub model: Option<String>,
    /// Pass `--skip-git-repo-check` (allow running in non-git directories).
    pub skip_git_repo_check: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 8787,
            public_url: None,
            data_dir: home_dir().join(".agentcranny"),
            database_url: None,
            frontend_dir: None,
            allowed_workspace_roots: vec![home_dir()],
            max_concurrent: 2,
            default_timeout_secs: 1800,
            max_timeout_secs: 4 * 3600,
            max_prompt_bytes: 200_000,
            usage: UsageConfig::default(),
            agents: AgentsConfig::default(),
            models: vec![],
            policies: BTreeMap::new(),
            accounts: None,
            routing: None,
        }
    }
}

impl Default for ClaudeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            binary: "claude".into(),
            permission_mode: "acceptEdits".into(),
            allowed_tools: vec![],
            disallowed_tools: vec![],
            model: None,
            default_profile: "lean".into(),
            lean_tools: ["Read", "Edit", "Write", "Glob", "Grep", "Bash"].map(String::from).to_vec(),
            text_system_prompt: "You are a concise, accurate assistant. Answer the user's request directly.".into(),
        }
    }
}

impl Default for CodexConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            binary: "codex".into(),
            sandbox: "workspace-write".into(),
            model: None,
            skip_git_repo_check: false,
        }
    }
}

impl Config {
    pub fn load(explicit: Option<PathBuf>) -> Result<(Self, Option<PathBuf>)> {
        let candidates: Vec<PathBuf> = match explicit.or_else(|| env("AGENTCRANNY_CONFIG").map(PathBuf::from)) {
            Some(p) => vec![p],
            None => vec![PathBuf::from("agentcranny.toml"), home_dir().join(".agentcranny/config.toml")],
        };
        let mut source = None;
        let mut cfg = Config::default();
        for path in candidates {
            if path.is_file() {
                let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
                cfg = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
                source = Some(path);
                break;
            }
        }
        for w in cfg.legacy_settings() {
            tracing::warn!("config: `{w}` is ignored (multi-account routing is not part of this build); remove it to silence this warning");
        }
        cfg.apply_env()?;
        cfg.normalize();
        cfg.validate()?;
        Ok((cfg, source))
    }

    /// Names of legacy multi-account settings present in the loaded file.
    fn legacy_settings(&self) -> Vec<String> {
        let mut out = vec![];
        if self.accounts.is_some() { out.push("[[accounts]]".to_string()); }
        if self.routing.is_some() { out.push("[routing]".to_string()); }
        for m in &self.models {
            if m.fallback.is_some() { out.push(format!("models.{}.fallback", m.id)); }
        }
        for (name, p) in &self.policies {
            for (key, v) in [("pools", &p.pools), ("allow_overflow", &p.allow_overflow), ("allow_fallback", &p.allow_fallback)] {
                if v.is_some() { out.push(format!("policies.{name}.{key}")); }
            }
        }
        out
    }

    fn apply_env(&mut self) -> Result<()> {
        if let Some(v) = env("AGENTCRANNY_HOST") { self.host = v; }
        if let Some(v) = env("AGENTCRANNY_PORT") { self.port = v.parse().context("AGENTCRANNY_PORT")?; }
        if let Some(v) = env("AGENTCRANNY_PUBLIC_URL") { self.public_url = Some(v); }
        if let Some(v) = env("AGENTCRANNY_DATA_DIR") { self.data_dir = v.into(); }
        if let Some(v) = env("AGENTCRANNY_DATABASE_URL") { self.database_url = Some(v); }
        if let Some(v) = env("AGENTCRANNY_FRONTEND_DIR") { self.frontend_dir = Some(v.into()); }
        if let Some(v) = env("AGENTCRANNY_ALLOWED_ROOTS") {
            self.allowed_workspace_roots = v.split(':').filter(|s| !s.is_empty()).map(PathBuf::from).collect();
        }
        if let Some(v) = env("AGENTCRANNY_MAX_CONCURRENT") { self.max_concurrent = v.parse().context("AGENTCRANNY_MAX_CONCURRENT")?; }
        if let Some(v) = env("AGENTCRANNY_TIMEOUT_SECS") { self.default_timeout_secs = v.parse().context("AGENTCRANNY_TIMEOUT_SECS")?; }
        if let Some(v) = env("AGENTCRANNY_CLAUDE_BIN") { self.agents.claude.binary = v; }
        if let Some(v) = env("AGENTCRANNY_CODEX_BIN") { self.agents.codex.binary = v; }
        if let Some(v) = env("AGENTCRANNY_CLAUDE_PERMISSION_MODE") { self.agents.claude.permission_mode = v; }
        if let Some(v) = env("AGENTCRANNY_CODEX_SANDBOX") { self.agents.codex.sandbox = v; }
        if let Some(v) = env("AGENTCRANNY_DEFAULT_PROFILE") { self.agents.claude.default_profile = v; }
        if let Some(v) = env("AGENTCRANNY_MAX_TOKENS_PER_WINDOW") { self.usage.max_tokens_per_window = Some(v.parse().context("AGENTCRANNY_MAX_TOKENS_PER_WINDOW")?); }
        if let Some(v) = env("AGENTCRANNY_MAX_TOKENS_PER_REQUEST") { self.usage.max_tokens_per_request = Some(v.parse().context("AGENTCRANNY_MAX_TOKENS_PER_REQUEST")?); }
        Ok(())
    }

    fn normalize(&mut self) {
        self.public_url = self.public_url.take().map(|u| u.trim().trim_end_matches('/').to_string()).filter(|u| !u.is_empty());
        self.data_dir = expand_tilde(&self.data_dir);
        self.frontend_dir = self.frontend_dir.as_deref().map(expand_tilde);
        self.allowed_workspace_roots = self
            .allowed_workspace_roots
            .iter()
            .map(|p| expand_tilde(p))
            // Canonicalize so symlinked roots (e.g. /tmp -> /private/tmp on macOS) compare correctly.
            .map(|p| crate::platform::canonicalize(&p).unwrap_or(p))
            .collect();
        for p in self.policies.values_mut() {
            p.workspace_roots = p.workspace_roots.iter().map(|r| expand_tilde(r)).map(|r| crate::platform::canonicalize(&r).unwrap_or(r)).collect();
        }
        self.policies.entry("admin".into()).or_insert_with(PolicyConfig::admin);
        self.policies.entry("member".into()).or_default();
    }

    fn validate(&self) -> Result<()> {
        if self.max_concurrent == 0 { bail!("max_concurrent must be >= 1"); }
        if self.allowed_workspace_roots.is_empty() { bail!("allowed_workspace_roots must not be empty"); }
        if let Some(u) = &self.public_url {
            if !(u.starts_with("http://") || u.starts_with("https://")) {
                bail!("public_url must start with http:// or https:// (got '{u}')");
            }
        }
        for root in &self.allowed_workspace_roots {
            if !root.is_absolute() { bail!("allowed workspace root must be absolute: {}", root.display()); }
        }
        const CLAUDE_MODES: &[&str] = &["default", "acceptEdits", "plan", "dontAsk", "auto"];
        if !CLAUDE_MODES.contains(&self.agents.claude.permission_mode.as_str()) {
            bail!(
                "agents.claude.permission_mode '{}' is not allowed (choose one of {:?}; bypassPermissions is never permitted)",
                self.agents.claude.permission_mode, CLAUDE_MODES
            );
        }
        if !PROFILES.contains(&self.agents.claude.default_profile.as_str()) {
            bail!("agents.claude.default_profile must be one of {PROFILES:?}");
        }
        const CODEX_SANDBOXES: &[&str] = &["read-only", "workspace-write"];
        if !CODEX_SANDBOXES.contains(&self.agents.codex.sandbox.as_str()) {
            bail!(
                "agents.codex.sandbox '{}' is not allowed (choose one of {:?}; danger-full-access is never permitted)",
                self.agents.codex.sandbox, CODEX_SANDBOXES
            );
        }
        for m in &self.models {
            if m.id.is_empty() { bail!("every [[models]] entry needs an id"); }
            if !PROVIDERS.contains(&m.provider.as_str()) { bail!("model '{}': provider must be one of {PROVIDERS:?}", m.id); }
            if let Some(cm) = &m.cli_model { crate::agents::validate_model(cm).with_context(|| format!("model '{}'", m.id))?; }
        }
        for (name, p) in &self.policies {
            for sc in &p.scopes {
                if !SCOPES.contains(&sc.as_str()) { bail!("policy '{name}': unknown scope '{sc}' (choose from {SCOPES:?})"); }
            }
            for pr in &p.profiles {
                if !PROFILES.contains(&pr.as_str()) { bail!("policy '{name}': unknown profile '{pr}'"); }
            }
            for r in &p.workspace_roots {
                if !r.is_absolute() { bail!("policy '{name}': workspace root must be absolute: {}", r.display()); }
            }
        }
        Ok(())
    }

    /// Empty directory used as the working directory for `text` requests without a workspace.
    pub fn scratch_dir(&self) -> PathBuf {
        self.data_dir.join("scratch")
    }

    /// Where the SQLite database lives: an explicit `database_url`, else `<data_dir>/agentcranny.db`
    /// as a plain file path (no URL round-trip, so Windows paths like `C:\...` work as-is).
    pub fn database(&self) -> Database {
        match &self.database_url {
            Some(url) => Database::Url(url.clone()),
            None => Database::File(self.data_dir.join("agentcranny.db")),
        }
    }

    /// Locate the built dashboard: explicit setting, then common locations relative to cwd / binary.
    pub fn resolve_frontend_dir(&self) -> Option<PathBuf> {
        let mut candidates = vec![];
        if let Some(d) = &self.frontend_dir { candidates.push(d.clone()); }
        candidates.push(PathBuf::from("frontend/dist"));
        candidates.push(PathBuf::from("../frontend/dist"));
        if let Ok(exe) = std::env::current_exe() {
            // backend/target/<profile>/agentcranny -> <repo>/frontend/dist
            if let Some(repo) = exe.parent().and_then(Path::parent).and_then(Path::parent).and_then(Path::parent) {
                candidates.push(repo.join("frontend/dist"));
            }
        }
        candidates.into_iter().find(|d| d.join("index.html").is_file()).map(|d| crate::platform::canonicalize(&d).unwrap_or(d))
    }
}

/// Execution profiles, cheapest last. See README "Profiles".
pub const PROFILES: &[&str] = &["full", "lean", "text"];

pub const PROVIDERS: &[&str] = &["claude", "codex"];

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// SQLite location (see `Config::database`).
#[derive(Debug, Clone)]
pub enum Database {
    Url(String),
    File(PathBuf),
}

pub use crate::platform::home_dir;

/// Expand a leading `~` (`~/x`, and `~\x` on Windows) to the home directory.
pub fn expand_tilde(p: &Path) -> PathBuf {
    match p.to_str() {
        Some("~") => home_dir(),
        Some(s) if s.starts_with("~/") || (cfg!(windows) && s.starts_with("~\\")) => home_dir().join(&s[2..]),
        _ => p.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_expands_to_home() {
        assert_eq!(expand_tilde(Path::new("~")), home_dir());
        assert_eq!(expand_tilde(Path::new("~/proj")), home_dir().join("proj"));
        assert_eq!(expand_tilde(Path::new("/abs/~")), PathBuf::from("/abs/~"));
        if cfg!(windows) {
            assert_eq!(expand_tilde(Path::new(r"~\proj")), home_dir().join("proj"));
        }
    }

    #[test]
    fn default_database_is_a_file_path() {
        let cfg: Config = toml::from_str("").unwrap();
        assert!(matches!(cfg.database(), Database::File(p) if p.ends_with("agentcranny.db")));
    }

    #[test]
    fn legacy_multi_account_settings_still_parse() {
        let text = r#"
            [routing]
            strategy = "headroom"
            max_attempts = 3

            [[accounts]]
            id = "claude-1"
            provider = "claude"
            pool = "default"

            [[models]]
            id = "fast"
            provider = "claude"
            cli_model = "haiku"
            fallback = ["codex"]

            [policies.intern]
            models = ["haiku"]
            pools = ["default"]
            allow_overflow = false
            allow_fallback = true
        "#;
        let cfg: Config = toml::from_str(text).expect("legacy config must still load");
        let legacy = cfg.legacy_settings();
        for k in ["[[accounts]]", "[routing]", "models.fast.fallback", "policies.intern.pools", "policies.intern.allow_overflow", "policies.intern.allow_fallback"] {
            assert!(legacy.iter().any(|l| l == k), "missing warning for {k}");
        }
        // Ignored fields never show up in a policy's public view (`GET /v1/me`).
        let json = serde_json::to_value(&cfg.policies["intern"]).unwrap();
        assert!(json.get("pools").is_none());
        // Unknown keys that were never valid are still rejected.
        assert!(toml::from_str::<Config>("bogus = 1").is_err());
    }
}
