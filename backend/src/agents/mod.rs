//! Agent adapters.
//!
//! An adapter only knows how to (1) probe its CLI, (2) build an argv for a run and
//! (3) translate the CLI's stdout lines into normalized events. Spawning, streaming,
//! timeouts and cancellation are shared (see `crate::worker`). Adding a provider means
//! implementing `AgentRunner` and registering it in `AgentRegistry::from_config`.

mod claude;
mod codex;

pub use claude::ClaudeRunner;
pub use codex::CodexRunner;

use crate::config::Config;
use crate::platform;
use crate::model::{AgentInfo, EventKind};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// What a run needs to know. Prompt is delivered over stdin, never interpolated into argv.
#[derive(Debug, Clone)]
pub struct RunSpec {
    pub prompt: String,
    pub workspace: PathBuf,
    pub model: Option<String>,
    /// full | lean | text (already validated).
    pub profile: String,
    pub system_prompt: Option<String>,
    pub output_schema: Option<Value>,
    /// Native session id to continue.
    pub resume_session: Option<String>,
    /// Reasoning effort, already validated against `Capabilities::effort_levels`.
    pub effort: Option<String>,
}

/// Optional features an adapter supports; the API rejects requests that need others.
#[derive(Debug, Clone, Copy, Default)]
pub struct Capabilities {
    pub structured_output: bool,
    pub resume: bool,
    /// Accepted values for the `effort` request parameter (empty = not supported).
    pub effort_levels: &'static [&'static str],
}

/// A fully-specified process invocation (no shell involved).
#[derive(Debug, Clone)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub stdin: String,
    /// Environment variables to strip from the inherited environment.
    pub env_remove: Vec<&'static str>,
    /// Permission/sandbox mode the agent is expected to report back (for adherence checks).
    pub expected_permission_mode: Option<String>,
}

/// One normalized item produced from a provider output line.
#[derive(Debug, Clone)]
pub enum Parsed {
    Event { kind: EventKind, data: Value, raw: Option<Value> },
    SessionId(String),
    /// Cumulative tokens processed so far in this run (for per-request budgets).
    Usage(u64),
    /// Provider rate-limit signal, e.g. status "allowed" | "allowed_warning" | "rejected".
    RateLimit { status: String, resets_at: Option<i64>, window: Option<String> },
}

impl Parsed {
    pub fn event(kind: EventKind, data: Value, raw: Option<Value>) -> Self {
        Parsed::Event { kind, data, raw }
    }
}

/// Parser's view of how the run ended (combined with the exit status by the worker).
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub result_text: Option<String>,
    /// Provider explicitly reported failure.
    pub is_error: bool,
    pub error: Option<String>,
    /// Extra summary fields (usage, cost, turns...) merged into the terminal event.
    pub summary: Value,
    /// Parsed object for requests with an output schema.
    pub structured: Option<Value>,
    /// Total tokens processed (input + cache + output) as reported by the provider.
    pub tokens: Option<i64>,
}

pub trait OutputParser: Send {
    fn on_line(&mut self, line: &str) -> Vec<Parsed>;
    fn finish(&mut self) -> Outcome;
}

#[async_trait]
pub trait AgentRunner: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn enabled(&self) -> bool;
    fn capabilities(&self) -> Capabilities;
    /// Check binary presence, version and login state (default login). Must not trigger a login flow.
    async fn probe(&self) -> AgentInfo;
    /// Login state of the CLI's default login: (logged in?, human-readable detail).
    async fn probe_auth(&self) -> (Option<bool>, String);
    fn build_invocation(&self, spec: &RunSpec) -> anyhow::Result<Invocation>;
    fn new_parser(&self) -> Box<dyn OutputParser>;
    /// The CLI's own interactive login (run with the terminal attached, for `agentcranny login`).
    /// `headless`: no browser on this machine (SSH session / server), so prefer a flow that
    /// prints a URL or code to open on another device.
    fn login_command(&self, headless: bool) -> anyhow::Result<LoginCommand>;
}

/// The launcher command that logs `target` (a provider) in, for hints.
pub fn login_hint(target: &str) -> String {
    if cfg!(windows) { format!(r".\agentcranny.ps1 login {target}") } else { format!("./agentcranny login {target}") }
}

/// An interactive login invocation. agentCranny only starts it; credentials stay with the CLI.
pub struct LoginCommand {
    pub launch: Launch,
    pub args: Vec<String>,
    pub env_remove: &'static [&'static str],
}

pub struct AgentRegistry {
    runners: Vec<Arc<dyn AgentRunner>>,
    cache: Mutex<HashMap<String, (Instant, AgentInfo)>>,
}

const PROBE_TTL: Duration = Duration::from_secs(30);

impl AgentRegistry {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            runners: vec![
                Arc::new(ClaudeRunner::new(cfg.agents.claude.clone())),
                Arc::new(CodexRunner::new(cfg.agents.codex.clone())),
            ],
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn AgentRunner>> {
        self.runners.iter().find(|r| r.id() == id).cloned()
    }

    pub fn ids(&self) -> Vec<&'static str> {
        self.runners.iter().map(|r| r.id()).collect()
    }

    /// Probe one agent. Cached for PROBE_TTL; a stale entry is returned immediately while a
    /// background re-probe runs, so request admission never waits on `auth status` calls.
    pub async fn info(self: &Arc<Self>, id: &str, refresh: bool) -> Option<AgentInfo> {
        self.get(id)?;
        if !refresh {
            let cached = self.cache.lock().await.get(id).cloned();
            if let Some((at, info)) = cached {
                if at.elapsed() >= PROBE_TTL {
                    let me = self.clone();
                    let id = id.to_string();
                    // Bump the timestamp so concurrent callers don't all spawn a re-probe.
                    self.cache.lock().await.insert(id.clone(), (Instant::now(), info.clone()));
                    tokio::spawn(async move { me.probe_now(&id).await });
                }
                return Some(info);
            }
        }
        self.probe_now(id).await
    }

    async fn probe_now(&self, id: &str) -> Option<AgentInfo> {
        let runner = self.get(id)?;
        let info = if runner.enabled() {
            runner.probe().await
        } else {
            AgentInfo {
                id: runner.id().into(),
                name: runner.display_name().into(),
                enabled: false,
                available: false,
                authenticated: None,
                version: None,
                binary: None,
                detail: Some("Disabled in configuration".into()),
            }
        };
        self.cache.lock().await.insert(id.to_string(), (Instant::now(), info.clone()));
        Some(info)
    }

    pub async fn all(self: &Arc<Self>, refresh: bool) -> Vec<AgentInfo> {
        let futs = self.ids().into_iter().map(|id| self.info(id, refresh));
        futures::future::join_all(futs).await.into_iter().flatten().collect()
    }

    pub async fn invalidate(&self, id: &str) {
        self.cache.lock().await.remove(id);
    }
}

/// How to start an agent CLI: `program` followed by `prefix` args, then the run's own args.
/// Usually just the executable; for a Windows npm `.cmd` shim it is `node.exe <script>`, so
/// arguments never pass through `cmd.exe` (whose quoting rules can't safely carry free text such
/// as system prompts, and which Rust refuses to use for arguments it can't escape).
#[derive(Debug, Clone)]
pub struct Launch {
    pub program: PathBuf,
    pub prefix: Vec<String>,
    /// What was found on disk (the shim itself when unwrapped).
    pub path: PathBuf,
}

impl Launch {
    pub fn describe(&self) -> String {
        if self.prefix.is_empty() {
            self.path.display().to_string()
        } else {
            format!("{} (via {})", self.path.display(), self.program.display())
        }
    }

    /// Full argv for a run: the prefix, then `args`.
    pub fn args(&self, args: Vec<String>) -> Vec<String> {
        let mut v = self.prefix.clone();
        v.extend(args);
        v
    }
}

/// Resolve an agent CLI: a path as given, else PATH plus common install dirs (useful when
/// launched from launchd/systemd/a tray app with a minimal PATH). On Windows, bare names also
/// match `name.exe`, `name.cmd`, ... (PATHEXT) and npm shims are unwrapped (see `Launch`).
pub fn resolve_binary(name: &str) -> Option<Launch> {
    let path = find_executable(name)?;
    if platform::is_batch(&path) {
        let unwrapped = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| unwrap_npm_shim(&path, &text, || find_executable("node")));
        if let Some((program, prefix)) = unwrapped {
            return Some(Launch { program, prefix, path });
        }
    }
    Some(Launch { program: path.clone(), prefix: vec![], path })
}

fn find_executable(name: &str) -> Option<PathBuf> {
    if platform::is_explicit_path(name) {
        let p = crate::config::expand_tilde(Path::new(name));
        return platform::exe_candidates(&p.to_string_lossy()).into_iter().map(PathBuf::from).find(|c| platform::is_executable(c));
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(platform::extra_bin_dirs());
    let names = platform::exe_candidates(name);
    dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| platform::is_executable(p))
}

/// Read an npm `cmd-shim` wrapper (what `npm i -g` puts on PATH on Windows) and return the real
/// command it runs. The shim's last `"%dp0%\…"` (or `"%~dp0\…"`) token is the target, relative
/// to the shim's directory. JavaScript targets run under the shim's bundled `node.exe` if
/// present, else `node` from PATH. Returns `None` for anything that isn't recognizably a shim.
fn unwrap_npm_shim(shim: &Path, text: &str, find_node: impl Fn() -> Option<PathBuf>) -> Option<(PathBuf, Vec<String>)> {
    let dir = shim.parent()?;
    let mut target: Option<&str> = None;
    for marker in ["\"%dp0%\\", "\"%~dp0\\"] {
        for (at, _) in text.match_indices(marker) {
            let rest = &text[at + marker.len()..];
            let Some(end) = rest.find('"') else { continue };
            let rel = &rest[..end];
            if !rel.eq_ignore_ascii_case("node.exe") && !rel.contains('%') {
                target = Some(rel);
            }
        }
        if target.is_some() {
            break;
        }
    }
    let rel = target?;
    let target = rel.split(['\\', '/']).filter(|c| !c.is_empty()).fold(dir.to_path_buf(), |p, c| p.join(c));
    if !target.is_file() {
        return None;
    }
    let ext = target.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "js" | "mjs" | "cjs" => {
            let bundled = dir.join("node.exe");
            let node = if bundled.is_file() { bundled } else { find_node()? };
            Some((node, vec![target.display().to_string()]))
        }
        "exe" => Some((target, vec![])),
        _ => None,
    }
}

/// Output of a short probe command.
pub struct ProbeOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Run a quick, non-interactive probe command (stdin closed, 15s timeout).
pub async fn run_probe(launch: &Launch, args: &[&str], env_remove: &[&str]) -> Option<ProbeOutput> {
    let mut cmd = tokio::process::Command::new(&launch.program);
    cmd.args(&launch.prefix).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    for k in env_remove {
        cmd.env_remove(k);
    }
    let out = tokio::time::timeout(Duration::from_secs(15), cmd.output()).await.ok()?.ok()?;
    Some(ProbeOutput {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).trim().to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
    })
}

/// Model names are passed as a separate argv element, but still restrict them so a value
/// can never be interpreted as a flag.
pub fn validate_model(m: &str) -> anyhow::Result<()> {
    let ok = !m.is_empty()
        && m.len() <= 128
        && !m.starts_with('-')
        && m.chars().all(|c| c.is_ascii_alphanumeric() || "._:/-[]@".contains(c));
    if ok { Ok(()) } else { anyhow::bail!("invalid model name") }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real `cmd-shim` wrapper as written by `npm i -g @openai/codex` on Windows.
    const NPM_SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\n\
IF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\n\
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ac-shim-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn npm_shim_unwraps_to_node_and_script() {
        let dir = scratch("js");
        let script = dir.join("node_modules").join("@openai").join("codex").join("bin");
        std::fs::create_dir_all(&script).unwrap();
        std::fs::write(script.join("codex.js"), "").unwrap();
        let shim = dir.join("codex.cmd");
        let node = PathBuf::from("/fake/node.exe");
        let (program, prefix) = unwrap_npm_shim(&shim, NPM_SHIM, || Some(node.clone())).expect("shim recognized");
        assert_eq!(program, node);
        assert_eq!(prefix, vec![script.join("codex.js").display().to_string()]);

        // A node.exe next to the shim wins over PATH.
        std::fs::write(dir.join("node.exe"), "").unwrap();
        let (program, _) = unwrap_npm_shim(&shim, NPM_SHIM, || None).unwrap();
        assert_eq!(program, dir.join("node.exe"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn npm_shim_rejects_missing_or_foreign_targets() {
        let dir = scratch("bad");
        let shim = dir.join("codex.cmd");
        // Target doesn't exist.
        assert!(unwrap_npm_shim(&shim, NPM_SHIM, || Some(PathBuf::from("node"))).is_none());
        // Not an npm shim at all.
        assert!(unwrap_npm_shim(&shim, "@echo off\r\nsomething.exe %*\r\n", || None).is_none());
        // Shim pointing at a native exe runs it directly.
        std::fs::write(dir.join("tool.exe"), "").unwrap();
        let (program, prefix) = unwrap_npm_shim(&shim, "@\"%~dp0\\tool.exe\" %*\r\n", || None).unwrap();
        assert_eq!((program, prefix.len()), (dir.join("tool.exe"), 0));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn resolves_explicit_paths_and_prefixes_args() {
        let dir = scratch("exe");
        let name = if cfg!(windows) { "agent.exe" } else { "agent" };
        let bin = dir.join(name);
        std::fs::write(&bin, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // On Windows the extension is found via PATHEXT.
        let l = resolve_binary(&dir.join("agent").display().to_string()).expect("found");
        assert_eq!(l.program, bin);
        assert_eq!(l.args(vec!["-p".into()]), vec!["-p".to_string()]);
        assert!(resolve_binary(&dir.join("missing").display().to_string()).is_none());
        std::fs::remove_dir_all(dir).ok();
    }
}
