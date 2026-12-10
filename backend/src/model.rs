//! Wire types shared by the API, store, worker and OpenAPI document.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl RequestStatus {
    pub const ALL: [RequestStatus; 5] = [Self::Queued, Self::Running, Self::Completed, Self::Failed, Self::Cancelled];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// Normalized event types. Provider-specific events that do not map onto one of these
/// are kept as `provider.event` with the raw payload attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum EventKind {
    #[serde(rename = "request.created")]
    RequestCreated,
    #[serde(rename = "agent.started")]
    AgentStarted,
    #[serde(rename = "output")]
    Output,
    #[serde(rename = "tool.activity")]
    ToolActivity,
    #[serde(rename = "file.change")]
    FileChange,
    #[serde(rename = "agent.completed")]
    AgentCompleted,
    #[serde(rename = "agent.failed")]
    AgentFailed,
    #[serde(rename = "request.cancelled")]
    RequestCancelled,
    #[serde(rename = "provider.event")]
    ProviderEvent,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RequestCreated => "request.created",
            Self::AgentStarted => "agent.started",
            Self::Output => "output",
            Self::ToolActivity => "tool.activity",
            Self::FileChange => "file.change",
            Self::AgentCompleted => "agent.completed",
            Self::AgentFailed => "agent.failed",
            Self::RequestCancelled => "request.cancelled",
            Self::ProviderEvent => "provider.event",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(Value::String(s.to_string())).ok()
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::AgentCompleted | Self::AgentFailed | Self::RequestCancelled)
    }
}

/// Body of `POST /v1/requests`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[schema(example = json!({
    "model": "sonnet",
    "prompt": "Refactor the authentication module",
    "workspace": "/Users/me/Projects/myapp",
    "application": "my-script"
}))]
pub struct CreateRequest {
    /// Agent id (`claude` or `codex`). Optional when `model` is given: the model decides the
    /// provider. If both are given they must agree.
    #[serde(default)]
    pub agent: Option<String>,
    /// Task for the agent.
    pub prompt: String,
    /// Absolute path of the working directory. Must be inside an allowed workspace root.
    /// Optional for the `text` profile (a private empty directory is used).
    #[serde(default)]
    pub workspace: Option<String>,
    /// Execution profile: `full` (all customizations, MCP, skills), `lean` (core tools only;
    /// hooks and CLAUDE.md still apply) or `text` (no tools, minimal system prompt).
    /// Defaults to the agent's configured default (`lean`).
    #[serde(default)]
    pub profile: Option<String>,
    /// System prompt for the `text` profile.
    #[serde(default)]
    pub system_prompt: Option<String>,
    /// JSON Schema the final answer must satisfy; the parsed object is returned as
    /// `structured_output`. Claude only.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub output_schema: Option<Value>,
    /// Continue the agent session of an earlier request (same agent and workspace). Claude only.
    #[serde(default)]
    pub continue_from: Option<String>,
    /// Stop the run once it has processed more than this many tokens (input + cache + output).
    #[serde(default)]
    pub max_tokens: Option<u64>,
    /// `text` profile only: reuse a stored answer for an identical request (zero tokens).
    #[serde(default)]
    pub cache: Option<bool>,
    /// Name of the calling application, shown in the dashboard. Falls back to the
    /// `X-AgentCranny-Application` header, then `"unknown"`.
    #[serde(default)]
    pub application: Option<String>,
    /// Model: a catalog id from `GET /v1/models` (`haiku`, `sonnet`, `opus`, `codex`, ...),
    /// `provider/<cli model>` (e.g. `claude/claude-opus-4-1`) or a full model name
    /// (`claude-*`, `gpt-*`). Routes the request to Claude or Codex.
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning effort. Claude: low | medium | high | xhigh | max. Codex: low | medium | high.
    #[serde(default)]
    pub effort: Option<String>,
    /// Optional timeout in seconds (capped by the server's `max_timeout_secs`).
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    /// Arbitrary JSON stored with the request for your own correlation.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RequestRecord {
    pub id: String,
    pub application: String,
    pub agent: String,
    pub prompt: String,
    pub workspace: String,
    pub model: Option<String>,
    /// Execution profile used (full | lean | text).
    pub profile: String,
    pub status: RequestStatus,
    /// Native agent session id (Claude session / Codex thread), once reported.
    pub session_id: Option<String>,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    /// Final agent answer. Omitted from list responses.
    pub result: Option<String>,
    /// Parsed object when the request supplied `output_schema`.
    #[schema(value_type = Option<Object>)]
    pub structured_output: Option<Value>,
    /// Total tokens processed by the provider for this request (input + cache + output).
    pub tokens: Option<i64>,
    /// Set when the answer was served from the response cache (source request id).
    pub cached_from: Option<String>,
    /// Original request payload as received.
    #[schema(value_type = Object)]
    pub payload: Value,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<i64>,
    /// Run metrics: timing overhead, load, degradation, tool efficiency, parameter adherence.
    /// Present once the request finishes; omitted from list responses.
    #[schema(value_type = Option<Object>)]
    pub metrics: Option<Value>,
    /// Owner: the API key's user (`admin` for the gateway token).
    pub user_name: Option<String>,
    pub api_key_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AgentEvent {
    pub request_id: String,
    /// Monotonic per-request sequence number (also the SSE `id`).
    pub seq: i64,
    #[serde(rename = "type")]
    pub kind: EventKind,
    pub timestamp: DateTime<Utc>,
    /// Normalized payload; shape depends on `type`.
    #[schema(value_type = Object)]
    pub data: Value,
    /// Original provider event, when one exists (truncated if very large).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub raw: Option<Value>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CreateResponse {
    pub id: String,
    pub status: RequestStatus,
    /// Relative URL of the request resource.
    pub url: String,
    /// Relative URL of the SSE event stream.
    pub events_url: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RequestDetail {
    #[serde(flatten)]
    pub request: RequestRecord,
    pub events: Vec<AgentEvent>,
}

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct StatusCounts {
    pub total: i64,
    pub queued: i64,
    pub running: i64,
    pub completed: i64,
    pub failed: i64,
    pub cancelled: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RequestList {
    pub requests: Vec<RequestRecord>,
    /// Number of requests matching the filter (ignoring limit/offset).
    pub matched: i64,
    /// Global counts by status (ignoring filters).
    pub counts: StatusCounts,
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// Filter by status (queued, running, completed, failed, cancelled).
    pub status: Option<String>,
    /// Filter by agent id.
    pub agent: Option<String>,
    /// Filter by owner (only honoured for keys with `requests:read:all`).
    pub user: Option<String>,
    /// Case-insensitive search over prompt, application, workspace and id.
    pub q: Option<String>,
    /// Page size (default 50, max 500).
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AgentInfo {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// The CLI executable was found and responded to `--version`.
    pub available: bool,
    /// `true`/`false` when the CLI reports login state; `null` when it cannot be determined.
    pub authenticated: Option<bool>,
    pub version: Option<String>,
    pub binary: Option<String>,
    /// Human-readable status or remediation hint.
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CancelResponse {
    pub id: String,
    pub status: RequestStatus,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub running: usize,
    pub max_concurrent: usize,
    /// Operating system of the gateway host (`macos`, `windows`, `linux`, ...). Workspace paths
    /// in requests must be valid on this host.
    pub platform: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ErrorDetail {
    /// Stable machine-readable code, e.g. `agent_unavailable`, `invalid_workspace`.
    pub code: String,
    pub message: String,
}

/// An API key as listed (never includes the key or its hash).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct KeyRecord {
    pub id: String,
    pub user_name: String,
    pub policy: String,
    /// First characters of the key, to recognise it.
    pub prefix: String,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

/// Body of `POST /v1/admin/keys`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateKey {
    /// Person or service the key belongs to (requests are tracked under this name).
    pub user: String,
    /// Policy name from the config (`member` by default).
    #[serde(default)]
    pub policy: Option<String>,
    #[serde(default)]
    pub expires_in_days: Option<u64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CreatedKey {
    /// The API key. Shown once; only its hash is stored.
    pub key: String,
    #[serde(flatten)]
    pub record: KeyRecord,
}
