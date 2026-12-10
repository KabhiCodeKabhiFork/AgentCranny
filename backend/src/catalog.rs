//! Model catalog: turns the `model` a client sends into (provider, CLI model).
//!
//! Resolution order for a name:
//!   1. a catalog id or alias (`sonnet`, `claude`, `codex`, configured entries);
//!   2. `provider/<x>`: a catalog entry of that provider named `<x>`, else passed through
//!      to that provider's CLI as `--model <x>`;
//!   3. full provider model names: `claude-*` -> Claude, `gpt-*` / `o<digit>*` -> Codex.
//!
//! The resolved `id` is what policy `models` globs are matched against
//! (together with `provider/cli_model`).

use crate::config::{Config, ModelConfig};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Resolved {
    /// Canonical name: catalog id, or `provider/cli_model` for pass-through names.
    pub id: String,
    pub provider: String,
    /// Passed to the CLI as `--model`; None = the CLI's (or agent config's) default.
    pub cli_model: Option<String>,
}

impl Resolved {
    /// Names a glob may match: the canonical id, `provider/cli_model` and the bare CLI model,
    /// so a rule about `haiku` also covers aliases that run haiku underneath.
    pub fn match_names(&self) -> Vec<String> {
        let mut v = vec![self.id.clone()];
        let cli = self.cli_model.as_deref().unwrap_or("default");
        for n in [format!("{}/{cli}", self.provider), cli.to_string()] {
            if !v.contains(&n) && !(n == "default") {
                v.push(n);
            }
        }
        v
    }

    /// True when any of `globs` matches this model (empty list = no restriction).
    pub fn allowed_by(&self, globs: &[String]) -> bool {
        globs.is_empty() || self.match_names().iter().any(|n| globs.iter().any(|g| glob_match(g, n)))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelEntry {
    pub id: String,
    pub provider: String,
    pub cli_model: Option<String>,
    pub aliases: Vec<String>,
    pub description: Option<String>,
}

impl ModelEntry {
    fn resolved(&self) -> Resolved {
        Resolved { id: self.id.clone(), provider: self.provider.clone(), cli_model: self.cli_model.clone() }
    }
}

pub struct Catalog {
    entries: Vec<ModelEntry>,
}

fn builtin() -> Vec<ModelConfig> {
    let m = |id: &str, provider: &str, cli: Option<&str>, desc: &str| ModelConfig {
        id: id.into(),
        provider: provider.into(),
        cli_model: cli.map(str::to_string),
        description: Some(desc.into()),
        ..Default::default()
    };
    vec![
        m("claude", "claude", None, "Claude Code with its configured default model"),
        m("haiku", "claude", Some("haiku"), "Claude Haiku (latest)"),
        m("sonnet", "claude", Some("sonnet"), "Claude Sonnet (latest)"),
        m("opus", "claude", Some("opus"), "Claude Opus (latest)"),
        m("codex", "codex", None, "OpenAI Codex with its configured default model"),
    ]
}

impl Catalog {
    pub fn from_config(cfg: &Config) -> Self {
        let mut list = builtin();
        for m in &cfg.models {
            match list.iter_mut().find(|e| e.id == m.id) {
                Some(e) => *e = m.clone(),
                None => list.push(m.clone()),
            }
        }
        let entries = list
            .into_iter()
            .map(|m| ModelEntry {
                id: m.id,
                provider: m.provider,
                cli_model: m.cli_model,
                aliases: m.aliases,
                description: m.description,
            })
            .collect();
        Self { entries }
    }

    pub fn entries(&self) -> &[ModelEntry] {
        &self.entries
    }

    fn find(&self, name: &str) -> Option<&ModelEntry> {
        self.entries.iter().find(|e| e.id == name || e.aliases.iter().any(|a| a == name))
    }

    pub fn resolve(&self, name: &str) -> Option<Resolved> {
        let name = name.trim();
        if crate::agents::validate_model(name).is_err() {
            return None;
        }
        if let Some(e) = self.find(name) {
            return Some(e.resolved());
        }
        if let Some((provider, model)) = name.split_once('/') {
            if !crate::config::PROVIDERS.contains(&provider) || model.is_empty() {
                return None;
            }
            if let Some(e) = self.find(model).filter(|e| e.provider == provider) {
                return Some(e.resolved());
            }
            return Some(Resolved { id: name.into(), provider: provider.into(), cli_model: Some(model.into()) });
        }
        let provider = if name.starts_with("claude-") {
            "claude"
        } else if name.starts_with("gpt-") || (name.starts_with('o') && name[1..].starts_with(|c: char| c.is_ascii_digit())) {
            "codex"
        } else {
            return None;
        };
        Some(Resolved { id: format!("{provider}/{name}"), provider: provider.into(), cli_model: Some(name.into()) })
    }

}

/// Glob with `*` (any run of characters). Everything else matches literally.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || !text[first.len()..].ends_with(last) || text.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat() -> Catalog {
        let mut cfg = Config::default();
        cfg.models.push(ModelConfig {
            id: "fast".into(),
            provider: "claude".into(),
            cli_model: Some("haiku".into()),
            ..Default::default()
        });
        Catalog::from_config(&cfg)
    }

    #[test]
    fn resolves_names() {
        let c = cat();
        assert_eq!(c.resolve("sonnet").unwrap().provider, "claude");
        assert_eq!(c.resolve("claude/sonnet").unwrap().id, "sonnet");
        let p = c.resolve("claude/claude-opus-4-1").unwrap();
        assert_eq!((p.id.as_str(), p.cli_model.as_deref()), ("claude/claude-opus-4-1", Some("claude-opus-4-1")));
        assert_eq!(c.resolve("claude-sonnet-4-5").unwrap().id, "claude/claude-sonnet-4-5");
        assert_eq!(c.resolve("gpt-5-codex").unwrap().provider, "codex");
        assert_eq!(c.resolve("codex").unwrap().cli_model, None);
        assert!(c.resolve("gemini").is_none());
        assert!(c.resolve("other/x").is_none());
        assert!(c.resolve("--model").is_none());
    }

    #[test]
    fn globs() {
        assert!(glob_match("*", "anything"));
        assert!(glob_match("claude/*", "claude/claude-opus-4"));
        assert!(!glob_match("claude/*", "codex/default"));
        assert!(glob_match("*sonnet*", "claude/claude-sonnet-4-5"));
        assert!(glob_match("haiku", "haiku"));
        assert!(!glob_match("haiku", "haiku2"));
        assert!(!glob_match("a*a", "a"));
        let fast = cat().resolve("fast").unwrap();
        assert!(fast.allowed_by(&["haiku".into()]), "an alias is covered by a rule about its underlying model");
        assert!(!cat().resolve("claude").unwrap().allowed_by(&["default".into()]));
        let r = cat().resolve("opus").unwrap();
        assert!(r.allowed_by(&["claude/*".into()]));
        assert!(!r.allowed_by(&["haiku".into(), "sonnet".into()]));
        assert!(r.allowed_by(&[]));
    }
}
