export type Status = "queued" | "running" | "completed" | "failed" | "cancelled";

type EventType =
  | "request.created"
  | "agent.started"
  | "output"
  | "tool.activity"
  | "file.change"
  | "agent.completed"
  | "agent.failed"
  | "request.cancelled"
  | "provider.event";

export interface RequestRecord {
  id: string;
  application: string;
  agent: string;
  prompt: string;
  workspace: string;
  model: string | null;
  profile: string;
  status: Status;
  session_id: string | null;
  exit_code: number | null;
  error: string | null;
  result: string | null;
  structured_output?: unknown;
  tokens: number | null;
  cached_from: string | null;
  payload: unknown;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  duration_ms: number | null;
  metrics?: any;
  user_name: string | null;
  api_key_id: string | null;
}

export interface KeyRecord {
  id: string;
  user_name: string;
  policy: string;
  prefix: string;
  created_at: string;
  last_used_at: string | null;
  expires_at: string | null;
  revoked_at: string | null;
}

export interface Me {
  user: string;
  key_id: string | null;
  policy: string;
  limits: { models: string[]; profiles: string[]; scopes: string[]; [k: string]: unknown };
  usage: Record<string, number | null>;
}

export interface AgentEvent {
  request_id: string;
  seq: number;
  type: EventType;
  timestamp: string;
  data: Record<string, any>;
  raw?: unknown;
}

interface Counts {
  total: number;
  queued: number;
  running: number;
  completed: number;
  failed: number;
  cancelled: number;
}

export interface RequestList {
  requests: RequestRecord[];
  matched: number;
  counts: Counts;
}

export interface AgentInfo {
  id: string;
  name: string;
  enabled: boolean;
  available: boolean;
  authenticated: boolean | null;
  version: string | null;
  binary: string | null;
  detail: string | null;
}

const TOKEN_KEY = "agentcranny.token";

export function getToken(): string | null {
  try {
    return localStorage.getItem(TOKEN_KEY);
  } catch {
    return null;
  }
}

export function setToken(t: string | null) {
  try {
    if (t) localStorage.setItem(TOKEN_KEY, t);
    else localStorage.removeItem(TOKEN_KEY);
  } catch {
    /* storage unavailable */
  }
}

/** Pick up `#token=...` from the URL the gateway prints at startup, then strip it. */
export function absorbTokenFromHash() {
  // Accepts `#token=X` and deep links like `#/requests/<id>?token=X` (route is kept).
  const m = window.location.hash.match(/token=([^&]+)/);
  if (m) {
    setToken(decodeURIComponent(m[1]));
    const route = window.location.hash.replace(/[?&]?token=[^&]+/, "").replace(/^#?$/, "#/");
    history.replaceState(null, "", window.location.pathname + (route === "#" ? "#/" : route));
  }
}

export class UnauthorizedError extends Error {}

async function call<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, {
    ...init,
    headers: { Authorization: `Bearer ${getToken() ?? ""}`, "Content-Type": "application/json", ...init?.headers },
  });
  if (res.status === 401) throw new UnauthorizedError("unauthorized");
  const body = await res.json().catch(() => null);
  if (!res.ok) throw new Error(body?.error?.message ?? `HTTP ${res.status}`);
  return body as T;
}

export const api = {
  list: (params: { status?: string; q?: string; limit?: number }) => {
    const qs = new URLSearchParams();
    if (params.status) qs.set("status", params.status);
    if (params.q) qs.set("q", params.q);
    qs.set("limit", String(params.limit ?? 100));
    return call<RequestList>(`/v1/requests?${qs}`);
  },
  get: (id: string) => call<RequestRecord & { events: AgentEvent[] }>(`/v1/requests/${encodeURIComponent(id)}`),
  cancel: (id: string) => call(`/v1/requests/${encodeURIComponent(id)}/cancel`, { method: "POST" }),
  metrics: (window = 50) => call<unknown>(`/v1/metrics?window=${window}`),
  agents: (refresh = false) => call<AgentInfo[]>(`/v1/agents${refresh ? "?refresh=true" : ""}`),
  me: () => call<Me>("/v1/me"),
  keys: () => call<KeyRecord[]>("/v1/admin/keys"),
  createKey: (body: { user: string; policy?: string; expires_in_days?: number }) =>
    call<KeyRecord & { key: string }>("/v1/admin/keys", { method: "POST", body: JSON.stringify(body) }),
  revokeKey: (id: string) => call(`/v1/admin/keys/${encodeURIComponent(id)}/revoke`, { method: "POST" }),
  policies: () => call<Record<string, Me["limits"]>>("/v1/admin/policies"),
};

/** EventSource can't send headers, so the token goes in the query string. */
export function sseUrl(path: string, params: Record<string, string> = {}) {
  const qs = new URLSearchParams({ ...params, token: getToken() ?? "" });
  return `${path}?${qs}`;
}

export function fmtDuration(ms: number | null | undefined): string {
  if (ms == null) return "—";
  if (ms < 1000) return `${ms} ms`;
  const s = ms / 1000;
  if (s < 60) return `${s.toFixed(1)} s`;
  const m = Math.floor(s / 60);
  return `${m}m ${Math.round(s % 60)}s`;
}

export function liveDuration(r: RequestRecord, now: number): number | null {
  if (r.duration_ms != null) return r.duration_ms;
  if (r.started_at && r.status === "running") return now - Date.parse(r.started_at);
  return null;
}

export function fmtTokens(n: number | null | undefined): string {
  if (n == null) return "—";
  if (n < 1000) return String(n);
  return n < 1_000_000 ? `${(n / 1000).toFixed(1)}k` : `${(n / 1_000_000).toFixed(2)}M`;
}

export function fmtTime(iso: string | null): string {
  if (!iso) return "—";
  return new Date(iso).toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}
