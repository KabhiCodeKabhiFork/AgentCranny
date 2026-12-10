//! Claude Code adapter: `claude -p --output-format stream-json --verbose`, prompt on stdin.
//!
//! stream-json emits one JSON object per line:
//!   {"type":"system","subtype":"init","session_id":..}      -> session id
//!   {"type":"assistant","message":{"content":[text|tool_use|thinking]}}
//!   {"type":"user","message":{"content":[tool_result]}}
//!   {"type":"result","subtype":"success","is_error":false,"result":"..",...}
//! Tool and file events are emitted only from tool_use/tool_result blocks the CLI reports.

use super::{resolve_binary, run_probe, validate_model, AgentRunner, Capabilities, Invocation, LoginCommand, Outcome, OutputParser, Parsed, RunSpec};
use crate::config::ClaudeConfig;
use crate::hub::truncate_str;
use crate::model::{AgentInfo, EventKind};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashMap;

/// Variables set by an enclosing Claude Code session. If agentCranny itself is launched
/// from inside Claude Code these would make the child think it is a nested session.
const HOST_SESSION_ENV: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_PID",
    "CLAUDE_AGENT_SDK_VERSION",
];

const FILE_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit"];

pub struct ClaudeRunner {
    cfg: ClaudeConfig,
}

impl ClaudeRunner {
    pub fn new(cfg: ClaudeConfig) -> Self {
        Self { cfg }
    }
}

#[async_trait]
impl AgentRunner for ClaudeRunner {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn display_name(&self) -> &'static str {
        "Claude Code"
    }

    fn enabled(&self) -> bool {
        self.cfg.enabled
    }

    fn capabilities(&self) -> Capabilities {
        // `--effort` levels as listed by `claude --help` (Claude Code 2.1.236).
        Capabilities { structured_output: true, resume: true, effort_levels: &["low", "medium", "high", "xhigh", "max"] }
    }

    async fn probe(&self) -> AgentInfo {
        let mut info = AgentInfo {
            id: self.id().into(),
            name: self.display_name().into(),
            enabled: true,
            available: false,
            authenticated: None,
            version: None,
            binary: None,
            detail: None,
        };
        let Some(bin) = resolve_binary(&self.cfg.binary) else {
            info.detail = Some(format!(
                "'{}' not found. Install Claude Code ({}) or set agents.claude.binary.",
                self.cfg.binary,
                if cfg!(windows) {
                    "PowerShell: `irm https://claude.ai/install.ps1 | iex`"
                } else {
                    "https://docs.claude.com/claude-code"
                }
            ));
            return info;
        };
        info.binary = Some(bin.describe());
        match run_probe(&bin, &["--version"], HOST_SESSION_ENV).await {
            Some(out) if out.success => {
                info.available = true;
                info.version = Some(out.stdout.lines().next().unwrap_or_default().to_string());
            }
            _ => {
                info.detail = Some("`claude --version` failed".into());
                return info;
            }
        }
        let (authenticated, mut detail) = self.probe_auth().await;
        if cfg!(windows) && !git_bash_available() {
            detail.push_str(
                ". Warning: Git for Windows (bash.exe) was not found; Claude Code needs it on Windows. \
                 Install it or set CLAUDE_CODE_GIT_BASH_PATH.",
            );
        }
        info.authenticated = authenticated;
        info.detail = Some(detail);
        info
    }

    async fn probe_auth(&self) -> (Option<bool>, String) {
        let Some(bin) = resolve_binary(&self.cfg.binary) else {
            return (None, format!("'{}' not found", self.cfg.binary));
        };
        // `claude auth status` prints JSON with `loggedIn`. Only that flag and the auth method
        // are read; account details (email, org) are deliberately not kept.
        match run_probe(&bin, &["auth", "status"], HOST_SESSION_ENV).await {
            Some(out) => match serde_json::from_str::<Value>(&out.stdout) {
                Ok(v) => {
                    let logged_in = v.get("loggedIn").and_then(Value::as_bool);
                    let detail = match logged_in {
                        Some(true) => format!(
                            "Authenticated via {}",
                            v.get("authMethod").and_then(Value::as_str).unwrap_or("unknown method")
                        ),
                        Some(false) => format!(
                            "Not logged in. On the machine running agentCranny, run `{}` (or `claude auth login`).",
                            super::login_hint("claude")
                        ),
                        None => "Could not determine login state".into(),
                    };
                    (logged_in, detail)
                }
                Err(_) => (None, "Login state unknown (`claude auth status` returned non-JSON)".into()),
            },
            None => (None, "Login state unknown (`claude auth status` timed out)".into()),
        }
    }

    /// `claude auth login` already copes without a browser: it prints a URL to open on any
    /// device and waits for the code to be pasted back.
    fn login_command(&self, _headless: bool) -> anyhow::Result<LoginCommand> {
        let launch = resolve_binary(&self.cfg.binary)
            .ok_or_else(|| anyhow::anyhow!("Claude Code CLI '{}' not found", self.cfg.binary))?;
        Ok(LoginCommand { launch, args: vec!["auth".into(), "login".into()], env_remove: HOST_SESSION_ENV })
    }

    fn build_invocation(&self, spec: &RunSpec) -> anyhow::Result<Invocation> {
        let launch = resolve_binary(&self.cfg.binary)
            .ok_or_else(|| anyhow::anyhow!("Claude Code CLI '{}' not found", self.cfg.binary))?;
        let mut args: Vec<String> = vec![
            "-p".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--permission-mode".into(),
            self.cfg.permission_mode.clone(),
        ];
        if let Some(model) = spec.model.as_ref().or(self.cfg.model.as_ref()) {
            validate_model(model)?;
            args.push("--model".into());
            args.push(model.clone());
        }
        // Profiles trade capability for context size (measured on Claude Code 2.1.236, trivial
        // prompt): full ≈ 24k tokens, lean ≈ 13k, text ≈ 0.4k. Hooks, CLAUDE.md and permission
        // settings still apply in every profile.
        match spec.profile.as_str() {
            "text" => {
                args.extend(["--strict-mcp-config".into(), "--disable-slash-commands".into()]);
                args.push("--tools".into());
                args.push(String::new());
                let sp = spec.system_prompt.clone().unwrap_or_else(|| self.cfg.text_system_prompt.clone());
                args.push(format!("--system-prompt={sp}"));
            }
            profile => {
                if profile == "lean" {
                    args.extend(["--strict-mcp-config".into(), "--disable-slash-commands".into()]);
                    args.push("--tools".into());
                    args.push(self.cfg.lean_tools.join(","));
                }
                if !self.cfg.allowed_tools.is_empty() {
                    args.push("--allowedTools".into());
                    args.push(self.cfg.allowed_tools.join(","));
                }
                if !self.cfg.disallowed_tools.is_empty() {
                    args.push("--disallowedTools".into());
                    args.push(self.cfg.disallowed_tools.join(","));
                }
                if let Some(sp) = &spec.system_prompt {
                    args.push(format!("--append-system-prompt={sp}"));
                }
            }
        }
        if let Some(schema) = &spec.output_schema {
            args.push(format!("--json-schema={schema}"));
        }
        if let Some(effort) = &spec.effort {
            args.push("--effort".into());
            args.push(effort.clone());
        }
        if let Some(sid) = &spec.resume_session {
            if !sid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
                anyhow::bail!("invalid session id");
            }
            args.push("--resume".into());
            args.push(sid.clone());
        }
        Ok(Invocation {
            program: launch.program.clone(),
            args: launch.args(args),
            cwd: spec.workspace.clone(),
            stdin: spec.prompt.clone(),
            env_remove: HOST_SESSION_ENV.to_vec(),
            expected_permission_mode: Some(self.cfg.permission_mode.clone()),
        })
    }

    fn new_parser(&self) -> Box<dyn OutputParser> {
        Box::new(ClaudeParser::default())
    }
}

#[derive(Default)]
struct ClaudeParser {
    /// tool_use_id -> (tool name, input) so results can be correlated.
    tools: HashMap<String, (String, Value)>,
    /// message id -> tokens for that API call (blocks of one message repeat the same usage).
    calls: HashMap<String, u64>,
    outcome: Option<Outcome>,
    last_text: Option<String>,
}

impl OutputParser for ClaudeParser {
    fn on_line(&mut self, line: &str) -> Vec<Parsed> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![Parsed::event(EventKind::Output, json!({ "stream": "stdout", "text": line }), None)];
        };
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        let mut out = vec![];
        match ty {
            "system" if v.get("subtype").and_then(Value::as_str) == Some("init") => {
                if let Some(sid) = v.get("session_id").and_then(Value::as_str) {
                    out.push(Parsed::SessionId(sid.to_string()));
                }
                out.push(Parsed::event(
                    EventKind::ProviderEvent,
                    json!({
                        "provider_type": "system.init",
                        "session_id": v.get("session_id"),
                        "model": v.get("model"),
                        "cwd": v.get("cwd"),
                        "permission_mode": v.get("permissionMode"),
                        "claude_code_version": v.get("claude_code_version"),
                    }),
                    Some(v),
                ));
            }
            "assistant" => {
                if let (Some(mid), Some(u)) = (v.pointer("/message/id").and_then(Value::as_str), v.pointer("/message/usage")) {
                    let t = usage_total(u);
                    if self.calls.insert(mid.to_string(), t) != Some(t) {
                        out.push(Parsed::Usage(self.calls.values().sum()));
                    }
                }
                let blocks = v.pointer("/message/content").and_then(Value::as_array).cloned().unwrap_or_default();
                for b in blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let text = b.get("text").and_then(Value::as_str).unwrap_or_default().to_string();
                            if !text.is_empty() {
                                self.last_text = Some(text.clone());
                                out.push(Parsed::event(
                                    EventKind::Output,
                                    json!({ "stream": "assistant", "text": text }),
                                    Some(b.clone()),
                                ));
                            }
                        }
                        Some("tool_use") => {
                            let id = b.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
                            let name = b.get("name").and_then(Value::as_str).unwrap_or("unknown").to_string();
                            let input = b.get("input").cloned().unwrap_or(Value::Null);
                            out.push(Parsed::event(
                                EventKind::ToolActivity,
                                json!({
                                    "phase": "started",
                                    "tool": name,
                                    "tool_use_id": id,
                                    "input": preview_value(&input, 2000),
                                }),
                                Some(b.clone()),
                            ));
                            self.tools.insert(id, (name, input));
                        }
                        _ => {} // thinking / redacted blocks are not surfaced
                    }
                }
            }
            "user" => {
                let blocks = v.pointer("/message/content").and_then(Value::as_array).cloned().unwrap_or_default();
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) != Some("tool_result") {
                        continue;
                    }
                    let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or_default();
                    let is_error = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                    let (name, input) = self.tools.remove(id).unwrap_or_else(|| ("unknown".into(), Value::Null));
                    out.push(Parsed::event(
                        EventKind::ToolActivity,
                        json!({
                            "phase": "completed",
                            "tool": name,
                            "tool_use_id": id,
                            "is_error": is_error,
                            "output": truncate_str(&tool_result_text(&b), 2000),
                        }),
                        Some(b.clone()),
                    ));
                    if !is_error && FILE_TOOLS.contains(&name.as_str()) {
                        let path = input.get("file_path").or_else(|| input.get("notebook_path")).cloned();
                        out.push(Parsed::event(
                            EventKind::FileChange,
                            json!({
                                "path": path,
                                "kind": if name == "Write" { "write" } else { "edit" },
                                "tool": name,
                            }),
                            None,
                        ));
                    }
                }
            }
            "result" => {
                let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(false)
                    || v.get("subtype").and_then(Value::as_str).map(|s| s != "success").unwrap_or(false);
                let result = v.get("result").and_then(Value::as_str).map(str::to_string);
                let denials = v.get("permission_denials").cloned().unwrap_or(Value::Null);
                let tokens = v.get("usage").map(usage_total).map(|t| t as i64);
                self.outcome = Some(Outcome {
                    structured: v.get("structured_output").filter(|s| !s.is_null()).cloned(),
                    tokens,
                    result_text: result.clone(),
                    is_error,
                    error: is_error.then(|| {
                        result.clone().unwrap_or_else(|| {
                            format!("Claude reported {}", v.get("subtype").and_then(Value::as_str).unwrap_or("an error"))
                        })
                    }),
                    summary: json!({
                        "num_turns": v.get("num_turns"),
                        "duration_ms": v.get("duration_ms"),
                        "duration_api_ms": v.get("duration_api_ms"),
                        "total_cost_usd": v.get("total_cost_usd"),
                        "usage": v.get("usage"),
                        "stop_reason": v.get("stop_reason"),
                        "permission_denials": denials,
                    }),
                });
                out.push(Parsed::event(
                    EventKind::ProviderEvent,
                    json!({ "provider_type": "result", "subtype": v.get("subtype") }),
                    Some(v),
                ));
            }
            "rate_limit_event" => {
                let info = v.get("rate_limit_info").cloned().unwrap_or(Value::Null);
                out.push(Parsed::RateLimit {
                    status: info.get("status").and_then(Value::as_str).unwrap_or("unknown").to_string(),
                    resets_at: info.get("resetsAt").and_then(Value::as_i64),
                    window: info.get("rateLimitType").and_then(Value::as_str).map(str::to_string),
                });
                out.push(Parsed::event(EventKind::ProviderEvent, json!({ "provider_type": "rate_limit_event", "status": info.get("status") }), Some(v)));
            }
            other => {
                out.push(Parsed::event(EventKind::ProviderEvent, json!({ "provider_type": other }), Some(v)));
            }
        }
        out
    }

    fn finish(&mut self) -> Outcome {
        let tokens = (!self.calls.is_empty()).then(|| self.calls.values().sum::<u64>() as i64);
        self.outcome.take().unwrap_or_else(|| Outcome {
            result_text: self.last_text.take(),
            is_error: false,
            error: None,
            summary: Value::Null,
            structured: None,
            tokens,
        })
    }
}

/// Tokens processed by one API call (or the run total): input + cache writes + cache reads + output.
fn usage_total(u: &Value) -> u64 {
    ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens"]
        .iter()
        .filter_map(|k| u.get(*k).and_then(Value::as_u64))
        .sum()
}

fn tool_result_text(block: &Value) -> String {
    match block.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// Keep small tool inputs as-is; summarize large ones as a truncated string.
fn preview_value(v: &Value, max: usize) -> Value {
    let s = v.to_string();
    if s.len() <= max { v.clone() } else { Value::String(truncate_str(&s, max)) }
}

/// Claude Code on Windows runs its shell tools through Git Bash. Look where it does: the
/// `CLAUDE_CODE_GIT_BASH_PATH` override, then the Git installation that `git` on PATH belongs to,
/// then the default install location.
fn git_bash_available() -> bool {
    if let Some(p) = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH") {
        return std::path::Path::new(&p).is_file();
    }
    let from_git = super::resolve_binary("git")
        .and_then(|l| l.path.parent()?.parent().map(|root| root.join("bin").join("bash.exe")));
    let default = std::env::var_os("ProgramFiles").map(|pf| std::path::PathBuf::from(pf).join("Git").join("bin").join("bash.exe"));
    from_git.into_iter().chain(default).any(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_stream_json() {
        let mut p = ClaudeParser::default();
        let init = r#"{"type":"system","subtype":"init","session_id":"s1","model":"m"}"#;
        assert!(matches!(p.on_line(init)[0], Parsed::SessionId(ref s) if s == "s1"));

        let tool = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"/x/a.rs"}}]}}"#;
        assert!(matches!(p.on_line(tool)[0], Parsed::Event { kind: EventKind::ToolActivity, .. }));

        let res = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#;
        let evs = p.on_line(res);
        assert_eq!(evs.len(), 2);
        assert!(matches!(evs[1], Parsed::Event { kind: EventKind::FileChange, .. }));

        let fin = r#"{"type":"result","subtype":"success","is_error":false,"result":"done"}"#;
        p.on_line(fin);
        let o = p.finish();
        assert!(!o.is_error);
        assert_eq!(o.result_text.as_deref(), Some("done"));
    }

    #[test]
    fn non_json_is_output() {
        let mut p = ClaudeParser::default();
        assert!(matches!(p.on_line("plain")[0], Parsed::Event { kind: EventKind::Output, .. }));
    }
}
