//! OpenAI Codex adapter: `codex exec --json --cd <ws> --sandbox <mode> -` (prompt on stdin).
//!
//! `codex exec --json` emits JSONL events:
//!   {"type":"thread.started","thread_id":".."}
//!   {"type":"turn.started"}
//!   {"type":"item.started|item.updated|item.completed","item":{"id":"..","type":"agent_message|reasoning|
//!        command_execution|file_change|mcp_tool_call|web_search|todo_list|error", ...}}
//!   {"type":"turn.completed","usage":{..}} | {"type":"turn.failed","error":{"message":".."}}
//!   {"type":"error","message":".."}
//! Unknown shapes are preserved as `provider.event` rather than guessed at.

use super::{resolve_binary, run_probe, validate_model, AgentRunner, Capabilities, Invocation, LoginCommand, Outcome, OutputParser, Parsed, RunSpec};
use crate::config::CodexConfig;
use crate::hub::truncate_str;
use crate::model::{AgentInfo, EventKind};
use async_trait::async_trait;
use serde_json::{json, Value};

pub struct CodexRunner {
    cfg: CodexConfig,
}

impl CodexRunner {
    pub fn new(cfg: CodexConfig) -> Self {
        Self { cfg }
    }
}

#[async_trait]
impl AgentRunner for CodexRunner {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn display_name(&self) -> &'static str {
        "OpenAI Codex"
    }

    fn enabled(&self) -> bool {
        self.cfg.enabled
    }

    /// Structured output and resume exist in newer Codex releases but are not wired up until they
    /// can be verified against a real install; the API rejects those options for Codex.
    /// `effort` maps to `-c model_reasoning_effort=<level>`. Not verified against a local Codex
    /// install yet; a wrong mapping shows up as a failed run, never as a silent no-op.
    fn capabilities(&self) -> Capabilities {
        Capabilities { effort_levels: &["low", "medium", "high"], ..Capabilities::default() }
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
                "'{}' not found. Install with `npm i -g @openai/codex`{}, then run `codex login`.",
                self.cfg.binary,
                if cfg!(windows) { "" } else { " (or `brew install codex`)" }
            ));
            return info;
        };
        info.binary = Some(bin.describe());
        match run_probe(&bin, &["--version"], &[]).await {
            Some(out) if out.success => {
                info.available = true;
                info.version = Some(out.stdout.lines().next().unwrap_or_default().to_string());
            }
            _ => {
                info.detail = Some("`codex --version` failed".into());
                return info;
            }
        }
        let (authenticated, detail) = self.probe_auth().await;
        info.authenticated = authenticated;
        info.detail = Some(detail);
        info
    }

    async fn probe_auth(&self) -> (Option<bool>, String) {
        let Some(bin) = resolve_binary(&self.cfg.binary) else {
            return (None, format!("'{}' not found", self.cfg.binary));
        };
        // `codex login status` exits 0 when credentials are present.
        match run_probe(&bin, &["login", "status"], &[]).await {
            Some(out) if out.success => {
                let msg = if out.stdout.is_empty() { out.stderr } else { out.stdout };
                (Some(true), msg.lines().next().unwrap_or("Authenticated").to_string())
            }
            Some(_) => (
                Some(false),
                format!(
                    "Not logged in. On the machine running agentCranny, run `{}` (or `codex login`; \
                     `codex login --device-auth` over SSH).",
                    super::login_hint("codex")
                ),
            ),
            None => (None, "Login state unknown (`codex login status` timed out)".into()),
        }
    }

    /// Plain `codex login` waits for a browser redirect to localhost, which a server never gets;
    /// headless machines use the device-code flow instead.
    fn login_command(&self, headless: bool) -> anyhow::Result<LoginCommand> {
        let launch =
            resolve_binary(&self.cfg.binary).ok_or_else(|| anyhow::anyhow!("Codex CLI '{}' not found", self.cfg.binary))?;
        let mut args = vec!["login".to_string()];
        if headless {
            args.push("--device-auth".into());
        }
        Ok(LoginCommand { launch, args, env_remove: &[] })
    }

    fn build_invocation(&self, spec: &RunSpec) -> anyhow::Result<Invocation> {
        let launch =
            resolve_binary(&self.cfg.binary).ok_or_else(|| anyhow::anyhow!("Codex CLI '{}' not found", self.cfg.binary))?;
        let mut args: Vec<String> = vec![
            "exec".into(),
            "--json".into(),
            "--cd".into(),
            spec.workspace.display().to_string(),
            "--sandbox".into(),
            // The text profile never needs to write; use the stricter read-only sandbox.
            if spec.profile == "text" { "read-only".into() } else { self.cfg.sandbox.clone() },
        ];
        if let Some(model) = spec.model.as_ref().or(self.cfg.model.as_ref()) {
            validate_model(model)?;
            args.push("--model".into());
            args.push(model.clone());
        }
        if let Some(effort) = &spec.effort {
            args.push("-c".into());
            args.push(format!("model_reasoning_effort={effort}"));
        }
        if self.cfg.skip_git_repo_check {
            args.push("--skip-git-repo-check".into());
        }
        args.push("-".into()); // read instructions from stdin
        Ok(Invocation { program: launch.program.clone(), args: launch.args(args), cwd: spec.workspace.clone(), stdin: spec.prompt.clone(), env_remove: vec![], expected_permission_mode: None })
    }

    fn new_parser(&self) -> Box<dyn OutputParser> {
        Box::new(CodexParser::default())
    }
}

#[derive(Default)]
struct CodexParser {
    last_message: Option<String>,
    error: Option<String>,
    usage: Option<Value>,
}

impl OutputParser for CodexParser {
    fn on_line(&mut self, line: &str) -> Vec<Parsed> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return vec![Parsed::event(EventKind::Output, json!({ "stream": "stdout", "text": line }), None)];
        };
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("").to_string();
        let mut out = vec![];
        match ty.as_str() {
            "thread.started" => {
                if let Some(id) = v.get("thread_id").and_then(Value::as_str) {
                    out.push(Parsed::SessionId(id.to_string()));
                }
                out.push(Parsed::event(EventKind::ProviderEvent, json!({ "provider_type": ty }), Some(v)));
            }
            "item.started" | "item.updated" | "item.completed" => {
                let phase = ty.trim_start_matches("item.").to_string();
                let item = v.get("item").cloned().unwrap_or(Value::Null);
                out.extend(self.map_item(&phase, &item, &v));
            }
            "turn.completed" => {
                self.usage = v.get("usage").cloned();
                if let Some(t) = self.tokens() {
                    out.push(Parsed::Usage(t as u64));
                }
                out.push(Parsed::event(EventKind::ProviderEvent, json!({ "provider_type": ty, "usage": v.get("usage") }), Some(v)));
            }
            "turn.failed" => {
                self.error = v.pointer("/error/message").and_then(Value::as_str).map(str::to_string).or(Some("turn failed".into()));
                out.push(Parsed::event(EventKind::ProviderEvent, json!({ "provider_type": ty, "error": self.error }), Some(v)));
            }
            "error" => {
                self.error = v.get("message").and_then(Value::as_str).map(str::to_string).or(Some("codex error".into()));
                out.push(Parsed::event(EventKind::ProviderEvent, json!({ "provider_type": ty, "error": self.error }), Some(v)));
            }
            _ => out.push(Parsed::event(EventKind::ProviderEvent, json!({ "provider_type": ty }), Some(v))),
        }
        out
    }

    fn finish(&mut self) -> Outcome {
        Outcome {
            result_text: self.last_message.take(),
            is_error: self.error.is_some(),
            error: self.error.take(),
            tokens: self.tokens(),
            structured: None,
            summary: json!({ "usage": self.usage.take() }),
        }
    }
}

impl CodexParser {
    /// OpenAI usage: cached input tokens are a subset of input tokens.
    fn tokens(&self) -> Option<i64> {
        let u = self.usage.as_ref()?;
        let get = |k: &str| u.get(k).and_then(Value::as_i64).unwrap_or(0);
        Some(get("input_tokens") + get("output_tokens"))
    }

    fn map_item(&mut self, phase: &str, item: &Value, raw: &Value) -> Vec<Parsed> {
        let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
        let id = item.get("id").cloned().unwrap_or(Value::Null);
        let raw = Some(raw.clone());
        let tool = |name: Value, extra: Value| {
            let mut data = json!({ "phase": phase, "tool": name, "item_id": id, "status": item.get("status") });
            if let (Some(d), Some(e)) = (data.as_object_mut(), extra.as_object()) {
                d.extend(e.clone());
            }
            Parsed::event(EventKind::ToolActivity, data, raw.clone())
        };
        match item_type {
            "agent_message" if phase == "completed" => {
                let text = item.get("text").and_then(Value::as_str).unwrap_or_default().to_string();
                self.last_message = Some(text.clone());
                vec![Parsed::event(EventKind::Output, json!({ "stream": "assistant", "text": text }), raw)]
            }
            "command_execution" => {
                let mut extra = json!({ "input": { "command": item.get("command") } });
                if phase == "completed" {
                    extra["exit_code"] = item.get("exit_code").cloned().unwrap_or(Value::Null);
                    let out = item.get("aggregated_output").and_then(Value::as_str).unwrap_or_default();
                    extra["output"] = Value::String(truncate_str(out, 2000));
                }
                vec![tool(json!("command"), extra)]
            }
            "mcp_tool_call" => {
                let name = format!(
                    "{}/{}",
                    item.get("server").and_then(Value::as_str).unwrap_or("mcp"),
                    item.get("tool").and_then(Value::as_str).unwrap_or("tool")
                );
                vec![tool(json!(name), json!({}))]
            }
            "web_search" => vec![tool(json!("web_search"), json!({ "input": { "query": item.get("query") } }))],
            "file_change" if phase == "completed" => {
                let changes = item.get("changes").and_then(Value::as_array).cloned().unwrap_or_default();
                let ok = item.get("status").and_then(Value::as_str) != Some("failed");
                changes
                    .into_iter()
                    .map(|c| {
                        Parsed::event(
                            EventKind::FileChange,
                            json!({ "path": c.get("path"), "kind": c.get("kind"), "applied": ok }),
                            raw.clone(),
                        )
                    })
                    .collect()
            }
            "error" => {
                vec![Parsed::event(EventKind::Output, json!({ "stream": "error", "text": item.get("message") }), raw)]
            }
            _ => vec![Parsed::event(
                EventKind::ProviderEvent,
                json!({ "provider_type": format!("item.{phase}"), "item_type": item_type }),
                raw,
            )],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_jsonl() {
        let mut p = CodexParser::default();
        assert!(matches!(p.on_line(r#"{"type":"thread.started","thread_id":"th"}"#)[0], Parsed::SessionId(_)));
        let fc = r#"{"type":"item.completed","item":{"id":"i1","type":"file_change","status":"completed","changes":[{"path":"a.rs","kind":"update"}]}}"#;
        assert!(matches!(p.on_line(fc)[0], Parsed::Event { kind: EventKind::FileChange, .. }));
        let msg = r#"{"type":"item.completed","item":{"id":"i2","type":"agent_message","text":"done"}}"#;
        p.on_line(msg);
        p.on_line(r#"{"type":"turn.completed","usage":{"input_tokens":1}}"#);
        let o = p.finish();
        assert!(!o.is_error);
        assert_eq!(o.result_text.as_deref(), Some("done"));
    }

    #[test]
    fn turn_failed_is_error() {
        let mut p = CodexParser::default();
        p.on_line(r#"{"type":"turn.failed","error":{"message":"boom"}}"#);
        assert!(p.finish().is_error);
    }
}
