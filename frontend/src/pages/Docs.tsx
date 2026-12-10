import { useEffect, useState } from "react";
import type { AgentInfo } from "../api";
import { CodeBlock, CopyButton, Hero } from "../components/ui";

const BASE = window.location.port === "5173" ? "http://127.0.0.1:8787" : window.location.origin;

const ENDPOINTS: [string, string, string, "token" | "admin" | "public"][] = [
  ["POST", "/v1/requests", "Submit an agent request; returns an id immediately", "token"],
  ["GET", "/v1/requests", "List requests · ?status= &agent= &q= &limit= &offset=", "token"],
  ["GET", "/v1/requests/{id}", "Request details including the full event history", "token"],
  ["GET", "/v1/requests/{id}/events", "SSE stream (replay + live), ends with event: end", "token"],
  ["POST", "/v1/requests/{id}/cancel", "Cancel a queued or running request", "token"],
  ["GET", "/v1/stream", "SSE stream of request changes for dashboards", "token"],
  ["GET", "/v1/agents", "Installed agent CLIs, versions and login state · ?refresh=true", "token"],
  ["GET", "/v1/metrics", "Gateway load + aggregated run metrics · ?window=50", "token"],
  ["POST", "/v1/chat/completions", "OpenAI-compatible chat completions (stream supported)", "token"],
  ["GET", "/v1/models", "OpenAI-compatible model list", "token"],
  ["GET", "/v1/me", "Your user, policy, limits and usage", "token"],
  ["GET", "/v1/admin/keys", "List API keys (POST to create one)", "admin"],
  ["POST", "/v1/admin/keys/{id}/revoke", "Revoke an API key", "admin"],
  ["GET", "/v1/admin/policies", "Configured key policies", "admin"],
  ["GET", "/health", "Health check", "public"],
  ["GET", "/openapi.json", "OpenAPI 3.1 specification", "public"],
];

const EVENTS: [string, string][] = [
  ["request.created", "Request accepted and queued. data: agent, application, workspace, model, timeout_seconds"],
  ["agent.started", "CLI process spawned. data: pid, program, args (prompt is sent on stdin, never in argv), cwd"],
  ["output", "Text output. data.stream is assistant | stdout | stderr | error; data.text"],
  ["tool.activity", "Only when the agent protocol reports it. data: phase (started|completed|updated), tool, input/output"],
  ["file.change", "Only when reported (Claude Edit/Write results, Codex file_change items). data: path, kind"],
  ["agent.completed", "Success. data: exit_code, duration_ms, result, summary (usage, cost, turns)"],
  ["agent.failed", "Failure, timeout or missing/unauthenticated CLI. data: error, exit_code"],
  ["request.cancelled", "Cancelled via the API. data: while (queued|running)"],
  ["provider.event", "Native provider event without a normalized mapping; original kept in raw"],
];

/** Example workspace path in JSON, for the gateway host's OS (backslashes JSON-escaped). */
const workspaceExample = (platform: string | null) =>
  platform === "windows"
    ? "C:\\\\Users\\\\me\\\\Projects\\\\myapp"
    : platform === "linux"
      ? "/home/me/projects/myapp"
      : "/Users/me/Projects/myapp";

/** True when the dashboard is opened from another machine than the gateway's (e.g. a server). */
const REMOTE = !["localhost", "127.0.0.1", "[::1]"].includes(window.location.hostname);

const createBody = (ws: string) => `{
  "agent": "claude",
  "prompt": "Refactor the authentication module",
  "workspace": "${ws}", // optional for profile "text"
  "profile": "lean",               // full | lean (default) | text
  "application": "my-tool",        // optional, shown in the dashboard
  "model": "sonnet",               // optional
  "max_tokens": 200000,            // optional: stop the run past this many tokens
  "timeout_seconds": 900,          // optional
  "metadata": { "ticket": "ENG-42" } // optional, stored as-is
}`;

const PROFILES: [string, string, string, string][] = [
  ["text", "≈ 0.4k", "No tools, minimal system prompt, no workspace needed", "Summaries, rewrites, extraction, Q&A"],
  ["lean", "≈ 13k", "Read/Edit/Write/Glob/Grep/Bash; no MCP servers or skills", "Most coding tasks (default)"],
  ["full", "≈ 24k", "Everything your Claude Code has: MCP servers, skills, plugins", "Tasks that need your MCP tools"],
];

const FEATURES = `// Structured output: the answer is validated against your JSON Schema
{ "agent": "claude", "profile": "text",
  "prompt": "Ada Lovelace was born in 1815 in London.",
  "system_prompt": "Extract the person.",
  "output_schema": { "type": "object", "required": ["name", "born"],
    "properties": { "name": { "type": "string" }, "born": { "type": "integer" } } } }
// → "structured_output": { "name": "Ada Lovelace", "born": 1815 }

// Continue a previous request's session (refinements keep context, workspace is inherited)
{ "agent": "claude", "profile": "text", "continue_from": "req_…", "prompt": "Make it shorter." }

// Response cache (text profile): an identical request returns the stored answer, 0 tokens
{ "agent": "claude", "profile": "text", "cache": true, "prompt": "Summarize: …" }`;

const OPENAI_PY = `import os
from openai import OpenAI   # pip install openai

client = OpenAI(base_url="${BASE}/v1", api_key=open(os.path.expanduser("~/.agentcranny/token")).read().strip())

r = client.chat.completions.create(
    model="claude/haiku",            # claude | claude/<model> | haiku | sonnet | opus | codex
    messages=[{"role": "system", "content": "Be brief."},
              {"role": "user", "content": "Summarize this changelog: …"}],
    # response_format={"type": "json_schema", "json_schema": {"name": "x", "schema": {...}}},
    # stream=True,
    extra_body={"agentcranny": {"cache": True}},   # optional: profile, workspace, cache, continue_from, max_tokens
)
print(r.choices[0].message.content)`;

const CREATE_RESPONSE = `HTTP/1.1 202 Accepted
{
  "id": "req_6f1c0d6a3e9b4e0f8a1d2c3b4a5e6f70",
  "status": "queued",
  "url": "/v1/requests/req_6f1c0d6a3e9b4e0f8a1d2c3b4a5e6f70",
  "events_url": "/v1/requests/req_6f1c0d6a3e9b4e0f8a1d2c3b4a5e6f70/events"
}`;

const SSE_SAMPLE = `id: 2
data: {"request_id":"req_…","seq":2,"type":"agent.started","timestamp":"…","data":{"pid":4242,…}}

id: 5
data: {"request_id":"req_…","seq":5,"type":"tool.activity","data":{"phase":"started","tool":"Edit",…},"raw":{…}}

id: 9
data: {"request_id":"req_…","seq":9,"type":"agent.completed","data":{"exit_code":0,"result":"Done.",…}}

event: end
data: {}`;

const detailResponse = (ws: string) => `{
  "id": "req_…", "application": "my-tool", "agent": "claude",
  "prompt": "Refactor the authentication module",
  "workspace": "${ws}", "model": null,
  "status": "completed",            // queued | running | completed | failed | cancelled
  "session_id": "7c9bd89d-…",       // native Claude session / Codex thread id
  "exit_code": 0, "error": null, "result": "I refactored …",
  "payload": { … original body … },
  "created_at": "…", "started_at": "…", "finished_at": "…", "duration_ms": 41230,
  "events": [ { "seq": 1, "type": "request.created", … }, … ]
}`;

const ERROR_SAMPLE = `HTTP/1.1 503 Service Unavailable
{ "error": { "code": "agent_unauthenticated", "message": "Not logged in. On the machine running agentCranny, run \`./agentcranny login codex\` (or \`codex login\`; \`codex login --device-auth\` over SSH)." } }`;

const ERRORS: [string, string, string][] = [
  ["401", "missing_token · invalid_token · key_revoked · key_expired", "Send a valid Authorization: Bearer <token>"],
  ["400", "invalid_request · invalid_prompt · invalid_workspace · unknown_agent · invalid_model", "Fix the request body"],
  ["400", "invalid_profile · invalid_schema · invalid_continuation · invalid_cache · unsupported_option", "Fix the option or pick another agent"],
  ["403", "workspace_not_allowed", "Workspace is outside allowed_workspace_roots"],
  ["403", "model_not_allowed · profile_not_allowed · unknown_policy", "Your key's policy does not allow this"],
  ["404", "not_found", "Unknown request id"],
  ["409", "already_finished", "Cancel on a finished request"],
  ["429", "usage_budget_exceeded · user_budget_exceeded · provider_rate_limited · rate_limited", "Wait for the window, the provider reset or Retry-After"],
  ["503", "agent_unavailable · agent_unauthenticated", "Install the CLI, or log in with agentcranny login on the gateway machine"],
];

function examples(base: string) {
  return {
    cURL: `export AGENTCRANNY_TOKEN=$(cat ~/.agentcranny/token)

# 1. Submit
curl -s -X POST ${base}/v1/requests \\
  -H "Authorization: Bearer $AGENTCRANNY_TOKEN" \\
  -H "Content-Type: application/json" \\
  -d '{"agent":"claude","prompt":"Summarize README.md","workspace":"'"$PWD"'","application":"curl"}'

# 2. Follow progress (replays history, then streams live; ends with "event: end")
curl -N ${base}/v1/requests/<id>/events -H "Authorization: Bearer $AGENTCRANNY_TOKEN"

# 3. Fetch the final result
curl -s ${base}/v1/requests/<id> -H "Authorization: Bearer $AGENTCRANNY_TOKEN"

# Cancel
curl -s -X POST ${base}/v1/requests/<id>/cancel -H "Authorization: Bearer $AGENTCRANNY_TOKEN"`,

    PowerShell: `# Windows PowerShell 5.1+ / PowerShell 7
$env:AGENTCRANNY_TOKEN = (Get-Content "$env:USERPROFILE\\.agentcranny\\token").Trim()
$headers = @{ Authorization = "Bearer $env:AGENTCRANNY_TOKEN" }

# 1. Submit
$body = @{ agent = "claude"; prompt = "Summarize README.md"; workspace = (Get-Location).Path; application = "powershell" } | ConvertTo-Json
$req = Invoke-RestMethod -Method Post ${base}/v1/requests -Headers $headers -ContentType "application/json" -Body $body

# 2. Follow progress (SSE; curl.exe ships with Windows 10+, ends with "event: end")
curl.exe -N ${base}/v1/requests/$($req.id)/events -H "Authorization: Bearer $env:AGENTCRANNY_TOKEN"

# 3. Fetch the final result
Invoke-RestMethod ${base}/v1/requests/$($req.id) -Headers $headers

# Cancel
Invoke-RestMethod -Method Post ${base}/v1/requests/$($req.id)/cancel -Headers $headers`,

    JavaScript: `// Node 18+ (no dependencies). Full client: examples/client.mjs
const BASE = "${base}";
const TOKEN = process.env.AGENTCRANNY_TOKEN;
const headers = { Authorization: \`Bearer \${TOKEN}\`, "Content-Type": "application/json" };

const res = await fetch(\`\${BASE}/v1/requests\`, {
  method: "POST",
  headers,
  body: JSON.stringify({ agent: "claude", prompt: "Summarize README.md", workspace: process.cwd(), application: "node" }),
});
const { id } = await res.json();

// Stream events (SSE): each "data:" line is one AgentEvent JSON.
const stream = await fetch(\`\${BASE}/v1/requests/\${id}/events\`, { headers });
const decoder = new TextDecoder();
let buf = "";
for await (const chunk of stream.body) {
  buf += decoder.decode(chunk, { stream: true });
  let i;
  while ((i = buf.indexOf("\\n\\n")) >= 0) {
    const frame = buf.slice(0, i); buf = buf.slice(i + 2);
    const data = frame.split("\\n").filter(l => l.startsWith("data:")).map(l => l.slice(5).trim()).join("\\n");
    if (frame.includes("event: end")) break;
    if (!data) continue;
    const ev = JSON.parse(data);
    if (ev.type === "output") process.stdout.write(ev.data.text + "\\n");
    else console.log(\`[\${ev.type}]\`);
  }
}

const final = await (await fetch(\`\${BASE}/v1/requests/\${id}\`, { headers })).json();
console.log(final.status, final.result);

// In a browser, use EventSource with ?token= (it cannot send headers):
// const es = new EventSource(\`\${BASE}/v1/requests/\${id}/events?token=\${TOKEN}\`);
// es.onmessage = (m) => console.log(JSON.parse(m.data));
// es.addEventListener("end", () => es.close());`,

    Python: `# Python 3.8+, standard library only. Full client: examples/client.py
import json, os, urllib.request

BASE = "${base}"
TOKEN = os.environ.get("AGENTCRANNY_TOKEN") or open(os.path.expanduser("~/.agentcranny/token")).read().strip()
HEADERS = {"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"}

def call(method, path, body=None):
    req = urllib.request.Request(BASE + path, method=method, headers=HEADERS,
                                 data=json.dumps(body).encode() if body else None)
    with urllib.request.urlopen(req) as r:
        return json.load(r)

created = call("POST", "/v1/requests", {
    "agent": "claude", "prompt": "Summarize README.md",
    "workspace": os.getcwd(), "application": "python",
})
rid = created["id"]

# Stream events (SSE)
req = urllib.request.Request(f"{BASE}/v1/requests/{rid}/events", headers=HEADERS)
with urllib.request.urlopen(req) as stream:
    event = None
    for raw in stream:
        line = raw.decode().rstrip("\\n")
        if line.startswith("event:"):
            event = line[6:].strip()
        elif line.startswith("data:") and event != "end":
            ev = json.loads(line[5:])
            print(ev["type"], ev["data"].get("text", ""))
        elif line == "" and event == "end":
            break

final = call("GET", f"/v1/requests/{rid}")
print(final["status"], final["result"])`,
  };
}


const TOC: [string, string][] = [
  ["quick", "Quick start"],
  ["auth", "Authentication"],
  ["endpoints", "Endpoints"],
  ["body", "Request body"],
  ["profiles", "Profiles"],
  ["features", "Output, continue, cache"],
  ["events", "Event types"],
  ["details", "Request details"],
  ["errors", "Errors"],
  ["openai", "OpenAI-compatible"],
  ["agents", "Agents"],
];

const M = ({ children }: { children: React.ReactNode }) => <span className="font-mono text-[13px]">{children}</span>;

/** The gateway host's OS (from the public /health endpoint), so examples use paths valid there. */
function useHostPlatform() {
  const [platform, setPlatform] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    fetch("/health")
      .then((r) => (r.ok ? r.json() : null))
      .then((h) => alive && h && typeof h.platform === "string" && setPlatform(h.platform))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, []);
  return platform;
}

export function Docs({ agents }: { agents: AgentInfo[] }) {
  const ex = examples(BASE);
  const platform = useHostPlatform();
  const windows = platform === "windows";
  const ws = workspaceExample(platform);
  const [picked, setTab] = useState<keyof typeof ex | null>(null);
  const tab = picked ?? (windows ? "PowerShell" : "cURL");

  return (
    <>
      <Hero kicker="Reference" title="API Documentation">
        Every endpoint, event and error, with copyable cURL, JavaScript and Python. Base URL{" "}
        <span className="font-mono text-[14px] text-ink">{BASE}</span>
        <CopyButton text={BASE} className="!text-slate hover:!text-ink" />
        <span className="mx-1">·</span>
        <a href="/openapi.json" target="_blank" rel="noreferrer" className="text-ink">
          OpenAPI spec ↗
        </a>
      </Hero>
      <div className="mx-auto grid max-w-[1280px] items-start gap-12 px-7 pb-20 pt-9 md:grid-cols-[200px_minmax(0,1fr)]">
        <nav className="sticky top-24 hidden flex-col border-t border-ink md:flex" aria-label="On this page">
          {TOC.map(([id, label], i) => (
            <a
              key={id}
              href={`#/docs`}
              onClick={(e) => {
                e.preventDefault();
                document.getElementById(id)?.scrollIntoView({ behavior: "smooth", block: "start" });
              }}
              className="flex items-baseline gap-2.5 whitespace-nowrap border-b border-hair py-[9px] text-sm leading-snug text-ink no-underline hover:text-slate"
            >
              <span className="font-mono text-[11px] text-faint">{String(i + 1).padStart(2, "0")}</span>
              <span>{label}</span>
            </a>
          ))}
        </nav>

        <div className="flex min-w-0 flex-col gap-14">
          <Block id="quick" title="Quick start">
            <P>
              Submit a request, follow it over Server-Sent Events, then fetch the result. Make sure the gateway is running
              (<M>./agentcranny start</M>) and an agent shows as ready. Your token lives in <M>~/.agentcranny/token</M>.
            </P>
            {REMOTE && (
              <P>
                This gateway runs on another machine. <M>workspace</M> is a directory <em>on that machine</em>, not
                yours, and the token file is there too (<M>./agentcranny token</M> on the server prints it).
              </P>
            )}
            <div className="flex flex-col">
              <div className="flex items-end justify-between border-b border-ink">
                <div className="flex" role="tablist">
                  {(Object.keys(ex) as (keyof typeof ex)[]).map((k) => (
                    <button
                      key={k}
                      role="tab"
                      aria-selected={tab === k}
                      onClick={() => setTab(k)}
                      className="cursor-pointer rounded-t px-4 py-2 text-[13.5px] hover:bg-cream hover:text-ink"
                      style={{ background: tab === k ? "var(--color-ink)" : "transparent", color: tab === k ? "var(--color-yellow)" : "var(--color-ink)" }}
                    >
                      {k}
                    </button>
                  ))}
                </div>
                <CopyButton text={ex[tab]} />
              </div>
              <pre className="terminal !rounded-t-none">{ex[tab]}</pre>
            </div>
            <div className="grid gap-4 md:grid-cols-2">
              <CodeBlock label="Response" code={CREATE_RESPONSE} />
              <CodeBlock label="Event stream" code={SSE_SAMPLE} />
            </div>
          </Block>

          <Block id="auth" title="Authentication">
            <P>
              Every <M>/v1</M> endpoint requires the local gateway token, generated on first start at <M>~/.agentcranny/token</M> (mode 0600)
              or set via <M>AGENTCRANNY_TOKEN</M>, or a per-person API key from the Keys page.
            </P>
            <pre className="terminal">Authorization: Bearer &lt;token&gt;</pre>
            <P>
              <M>X-AgentCranny-Token: &lt;token&gt;</M> is also accepted, and <M>?token=</M> works for browser <M>EventSource</M>, which cannot
              set headers. This token only protects agentCranny; provider credentials stay with the Claude Code / Codex CLIs and are never
              stored by agentCranny.
            </P>
          </Block>

          <Block id="endpoints" title="Endpoints">
            <div className="border-t border-ink">
              {ENDPOINTS.map(([m, p, d, auth]) => (
                <div
                  key={m + p}
                  className="grid grid-cols-[64px_minmax(0,1fr)] items-baseline gap-x-4 gap-y-1 border-b border-hair py-[11px] lg:grid-cols-[64px_minmax(200px,280px)_minmax(0,1fr)_auto]"
                >
                  <span
                    className="rounded-[3px] border border-ink py-0.5 text-center font-mono text-[11.5px]"
                    style={{ background: m === "POST" ? "var(--color-ink)" : "transparent", color: m === "POST" ? "var(--color-yellow)" : undefined }}
                  >
                    {m}
                  </span>
                  <span className="font-mono text-[13px] [overflow-wrap:anywhere]">{p}</span>
                  <span className="col-start-2 text-[13.5px] text-slate lg:col-start-auto">{d}</span>
                  <span className="col-start-2 whitespace-nowrap text-xs text-muted lg:col-start-auto">{auth}</span>
                </div>
              ))}
            </div>
          </Block>

          <Block id="body" title="Request body">
            <CodeBlock label="POST /v1/requests" code={createBody(ws)} />
            <P>
              The workspace must be an existing directory inside a configured <M>allowed_workspace_roots</M> entry (symlinks and <M>..</M> are
              resolved first). Requests beyond <M>max_concurrent</M> wait as <M>queued</M>.
            </P>
          </Block>

          <Block id="profiles" title="Profiles">
            <P>
              Each request starts a Claude Code session, and most of its cost is the context loaded before your prompt. Pick the smallest
              profile that can do the job. Context sizes were measured for a one-line prompt; multi-turn tool use adds more per turn.
            </P>
            <div className="tile-grid grid-cols-[repeat(auto-fit,minmax(180px,1fr))]">
              {PROFILES.map(([name, ctx, what, use]) => (
                <div key={name} className="flex flex-col gap-1.5 p-[18px]" style={name === "lean" ? { background: "var(--color-cream)" } : undefined}>
                  <span className="font-mono text-[13px]">{name}</span>
                  <span className="font-heading text-[40px] leading-none lining-nums tabular-nums">{ctx.replace("≈ ", "")}</span>
                  <span className="text-xs text-slate">tokens of context</span>
                  <span className="mt-1.5 text-[13.5px] leading-normal">{what}</span>
                  <span className="text-[13px] italic text-slate">{use}</span>
                </div>
              ))}
            </div>
            <ul className="m-0 flex list-disc flex-col gap-1 pl-5 text-[14px] text-slate">
              <li>
                <M>max_tokens</M> stops a run once it has processed that many tokens (checked after each model call, so one call can overshoot).
              </li>
              <li>
                <M>usage.max_tokens_per_window</M> in the config refuses new requests with <M>429 usage_budget_exceeded</M> once the rolling
                window is used up.
              </li>
              <li>
                When Claude reports its own usage limit is reached, new requests get <M>429 provider_rate_limited</M> until it resets.
              </li>
            </ul>
          </Block>

          <Block id="features" title="Structured output, continuation and cache">
            <CodeBlock label="POST /v1/requests" code={FEATURES} />
            <P>
              These three are Claude-only for now; Codex returns <M>400 unsupported_option</M>.
            </P>
          </Block>

          <Block id="events" title="Event types">
            <P>
              The stream replays stored events first, then sends live ones. Each message's <M>id</M> is the event <M>seq</M>; reconnect with{" "}
              <M>Last-Event-ID</M> or <M>?after=&lt;seq&gt;</M> to resume. After a terminal event the server sends <M>event: end</M> and closes.
            </P>
            <div className="border-t border-ink">
              {EVENTS.map(([t, d]) => (
                <div key={t} className="grid grid-cols-1 items-baseline gap-x-4 gap-y-1 border-b border-hair py-2.5 sm:grid-cols-[minmax(160px,200px)_minmax(0,1fr)]">
                  <span className="font-mono text-[12.5px]">{t}</span>
                  <span className="text-[13.5px] leading-normal text-slate">{d}</span>
                </div>
              ))}
            </div>
          </Block>

          <Block id="details" title="Request details">
            <CodeBlock label="GET /v1/requests/{id}" code={detailResponse(ws)} />
          </Block>

          <Block id="errors" title="Errors">
            <pre className="terminal">{ERROR_SAMPLE}</pre>
            <div className="border-t border-ink">
              {ERRORS.map(([code, ids, fix]) => (
                <div key={ids} className="grid grid-cols-[48px_minmax(0,1fr)] items-baseline gap-x-4 gap-y-1 border-b border-hair py-2.5 md:grid-cols-[48px_minmax(0,1.4fr)_minmax(0,1fr)]">
                  <span className="font-heading text-[22px] lining-nums tabular-nums">{code}</span>
                  <span className="font-mono text-xs [overflow-wrap:anywhere]">{ids}</span>
                  <span className="col-start-2 text-[13.5px] text-slate md:col-start-auto">{fix}</span>
                </div>
              ))}
            </div>
          </Block>

          <Block id="openai" title="OpenAI-compatible API">
            <P>
              Point any Chat Completions SDK at <M>{BASE}/v1</M> with the gateway token as the API key. Requests default to the <M>text</M>{" "}
              profile and go through the same dashboard, metrics and budgets. Supported: text messages, system prompts,{" "}
              <M>response_format</M> (json_schema / json_object), streaming. Client-side tool calling (<M>tools</M>), images and{" "}
              <M>n &gt; 1</M> return a 400. OpenAI's <M>max_tokens</M> is ignored; set a budget with <M>agentcranny.max_tokens</M>.
            </P>
            <CodeBlock label="Python (openai SDK)" code={OPENAI_PY} />
          </Block>

          <Block id="agents" title="Agents on this machine">
            {agents.length === 0 ? (
              <P>Enter the gateway token on the Requests page to see agent status.</P>
            ) : (
              <div className="tile-grid grid-cols-[repeat(auto-fit,minmax(260px,1fr))]">
                {agents.map((a) => {
                  const ready = a.available && a.authenticated !== false;
                  return (
                    <div key={a.id} className="flex flex-col gap-1.5 p-[18px]">
                      <div className="flex items-baseline justify-between gap-3">
                        <span className="font-heading text-[24px] leading-none">{a.name}</span>
                        <span className="flex items-center gap-1.5 whitespace-nowrap text-[12.5px]">
                          <span className="h-1.5 w-1.5 rounded-full border border-ink" style={{ background: ready ? "var(--color-ink)" : "transparent" }} />
                          {!a.available ? "not installed" : a.authenticated === false ? "not logged in" : "ready"}
                        </span>
                      </div>
                      <span className="font-mono text-xs text-muted">
                        "{a.id}"{a.version ? ` · ${a.version}` : ""}
                      </span>
                      {a.detail && <span className="text-[13px] text-slate">{a.detail}</span>}
                    </div>
                  );
                })}
              </div>
            )}
          </Block>
        </div>
      </div>
    </>
  );
}

function Block({ id, title, children }: { id: string; title: string; children: React.ReactNode }) {
  return (
    <section id={id} className="flex scroll-mt-24 flex-col gap-3.5">
      <h2 className="h-section">{title}</h2>
      {children}
    </section>
  );
}

function P({ children }: { children: React.ReactNode }) {
  return <p className="m-0 max-w-[680px] text-[15px] leading-relaxed [text-wrap:pretty]">{children}</p>;
}
