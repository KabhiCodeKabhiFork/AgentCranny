<p align="center"><img src="assets/logo.svg" width="96" alt="Agent Cranny logo"></p>

# agentCranny

A small local API gateway that takes requests from other applications and runs them with the
AI coding agent CLIs already logged in on your machine: **Claude Code** and **OpenAI Codex**.

```
your app / script / editor ──HTTP──▶ agentCranny (127.0.0.1:8787) ──argv + stdin──▶ claude -p / codex exec
                                         │  SQLite (history, events, metrics)
                                         └─ dashboard + SSE live updates
```

- You get a request id back right away. Progress streams over **Server-Sent Events**.
- Provider events are mapped to one common schema. The raw provider events are kept for debugging.
- Every request records **run metrics**: time overhead, extra load, degradation, tool efficiency
  and parameter adherence.
- One Rust binary of about 7 MB, using about 17 MB of RAM. It serves both the API and the dashboard.

## Requirements (macOS / Linux)

| Tool | Why | Check |
|---|---|---|
| Rust 1.80+ | backend | `cargo --version` (install: <https://rustup.rs> or `brew install rust`) |
| Node.js 18+ | builds the dashboard and runs the JS example | `node --version` |
| Claude Code CLI | `claude` agent | `claude --version` and `claude auth status` |
| Codex CLI (optional) | `codex` agent | `npm i -g @openai/codex` then `codex login` |

Each agent uses its own existing login. agentCranny never reads or stores provider credentials.
It only asks the CLI whether it is logged in (`claude auth status`, `codex login status`).

If no agent is logged in, the startup log warns, the dashboard shows a banner with each CLI's
login command, and requests are refused with `503 agent_not_logged_in` (a not-installed CLI
gives `503 agent_unavailable`). Log in from a terminal; no restart is needed.

## Start

```bash
./agentcranny            # builds what's missing (first run ≈ 1–2 min), then starts on 127.0.0.1:8787
```

The log prints a dashboard link that includes your token:

```
INFO agent claude  ready Authenticated via claude.ai
INFO agent codex   unavailable 'codex' not found. Install with `npm i -g @openai/codex` …
INFO API        http://127.0.0.1:8787  (docs: http://127.0.0.1:8787/openapi.json)
INFO dashboard  http://127.0.0.1:8787/#token=ac_…
```

**macOS one-click launcher:** `launcher/build.sh` builds `agentCranny.app`, a menu-bar switch: click
the logo in the menu bar for a yellow popover with a power button (start or stop the gateway,
including one started from a terminal), the agents' login state and a Dashboard link. The
popover stays up until you minimize it (–); closing or minimizing never quits the app or the
server. Right-click the menu-bar logo for Quit. Server output goes to `~/.agentcranny/launcher.log`.
Rebuild it if you move the repo.

Other commands:

```bash
./agentcranny token      # print the gateway token (~/.agentcranny/token, mode 0600)
./agentcranny agents     # probe installed CLIs and their login state
./agentcranny login      # log the agent CLIs in (each logged-out one; or `login claude`)
./agentcranny dev        # backend + Vite hot reload on http://127.0.0.1:5173
./agentcranny build      # force a release rebuild
```

## Linux server

Run agentCranny on a Linux box (a VPS, a home server, a cloud VM) and log the agent CLIs in
there over SSH. Your apps and the dashboard then reach it from anywhere. The `service` command
needs systemd; everything else works on any Linux distribution.

### 1. Install (Debian/Ubuntu shown)

```bash
sudo apt install -y build-essential curl git
curl https://sh.rustup.rs -sSf | sh -s -- -y && . "$HOME/.cargo/env"
curl -fsSL https://deb.nodesource.com/setup_20.x | sudo -E bash - && sudo apt install -y nodejs
curl -fsSL https://claude.ai/install.sh | bash     # Claude Code → ~/.local/bin/claude
sudo npm i -g @openai/codex                        # optional

git clone <your repo url> agentcranny && cd agentcranny
./agentcranny build
```

Run it as an ordinary user, not root. Agents run with that user's permissions.

### 2. Log the agents in from the server

```bash
ssh you@server
cd agentcranny && ./agentcranny login
```

`login` runs each provider's own login for every enabled agent that isn't logged in yet. Use
`./agentcranny login claude` or `./agentcranny login codex` for just one. There's no browser on a
server, so:

- **Claude** prints a URL. Open it on your laptop or phone, approve, and paste the code back
  into the SSH session.
- **Codex** uses the device-code flow (`codex login --device-auth`) when it detects SSH or no
  display. If your Codex version doesn't have it, run plain `codex login` through a tunnel
  for its callback port: `ssh -L 1455:localhost:1455 you@server`.

agentCranny only starts these commands. Credentials stay in the CLIs' own files on the server.
A running gateway notices new logins by itself.

### 3. Run it as a service

```bash
./agentcranny service install     # systemd user unit, enabled and started
sudo loginctl enable-linger $USER # once: keep it running after you log out, start at boot
./agentcranny service logs        # follow the log (journalctl); also: status | restart | uninstall
```

- The unit runs `serve` from the repo, with the `PATH` you installed it from, so it finds
  `claude`, `codex` and `node` wherever they live. Rerun `service install` after moving the repo
  or installing a CLI somewhere new.
- Put secrets and overrides in `~/.agentcranny/env` (`KEY=value` lines, `chmod 600`). For example
  `AGENTCRANNY_MAX_CONCURRENT=4`.
- `systemctl stop` sends SIGTERM. The gateway cancels running agents (SIGTERM to each agent's
  process group, SIGKILL after 5 s) before it exits.
- `./agentcranny service restart` rebuilds first if the sources changed (e.g. after `git pull`).

### 4. Reach it from your machine

The gateway still binds to `127.0.0.1` by default, and **should**, because the token would
otherwise cross the network in plain HTTP. Pick one:

**SSH tunnel (simplest, nothing exposed):**

```bash
ssh -N -L 8787:127.0.0.1:8787 you@server
# then open http://127.0.0.1:8787/#token=<output of `./agentcranny token` on the server>
```

Clients on your machine use `http://127.0.0.1:8787` exactly as if agentCranny were local.

**TLS reverse proxy (for teammates or other servers):** keep `host = "127.0.0.1"` and put
Caddy (automatic HTTPS) in front:

```
# /etc/caddy/Caddyfile
relay.example.com {
    reverse_proxy 127.0.0.1:8787
}
```

Then set `public_url = "https://relay.example.com"` (or `AGENTCRANNY_PUBLIC_URL` in
`~/.agentcranny/env`) so the startup log prints working links. With nginx, add
`proxy_buffering off;` so Server-Sent Events stream instead of arriving at the end.

Give each person their own key (`./agentcranny keys create alice --policy member`) instead of
the gateway token. Keys can be limited and revoked; the token is full admin.

Binding `host = "0.0.0.0"` directly works too (the log then prints `http://<hostname>:8787`),
but only do that on a private network. agentCranny warns at startup when tokens would travel
unencrypted.

### Things that differ on a server

- **Workspaces are server paths.** `"workspace": "/home/you/projects/app"` must exist on the
  server and sit inside `allowed_workspace_roots` (default: the service user's home). Clone the
  repos you want agents to work on there.
- **Binaries:** besides `PATH`, agentCranny looks in `~/.local/bin`, `~/.npm-global/bin`,
  `/usr/local/bin`, Linuxbrew and `/snap/bin`. Set `agents.claude.binary` to an absolute path
  if yours is elsewhere.
- **Terms of service:** a server makes sharing easy. Check your provider's terms before giving
  other people access to a personal subscription login.

## Windows

agentCranny runs natively on Windows 10/11 (x64). Nothing changes in the API or dashboard.

| Tool | Why | Check |
|---|---|---|
| Rust (MSVC toolchain) + Visual Studio Build Tools ("Desktop development with C++") | backend | `cargo --version` (install: <https://rustup.rs>) |
| Node.js 18+ | dashboard, and npm-installed agent CLIs | `node --version` |
| Claude Code CLI | `claude` agent | PowerShell: `irm https://claude.ai/install.ps1 \| iex`, then `claude auth login` |
| Git for Windows | Claude Code runs its shell tools through Git Bash | `git --version` (or set `CLAUDE_CODE_GIT_BASH_PATH`) |
| Codex CLI (optional) | `codex` agent | `npm i -g @openai/codex` then `codex login` |

Use the PowerShell launcher, or `agentcranny.cmd` from cmd.exe. It has the same commands as the
bash script (except `service`, which is systemd-only):

```powershell
.\agentcranny.ps1 start      # or: agentcranny.cmd start
.\agentcranny.ps1 token      # %USERPROFILE%\.agentcranny\token
.\agentcranny.ps1 agents
.\agentcranny.ps1 login      # log the agent CLIs in
```

How Windows differs:

- **Data** lives in `%USERPROFILE%\.agentcranny`. The token file relies on the profile
  folder's ACL, which allows only you, instead of Unix mode 0600.
- **Workspaces** are given as `C:\...` paths. They're compared case-insensitively, and `~\` is
  expanded like `~/`.
- **Agent CLIs** are found on `PATH` (with `PATHEXT`), then in `%USERPROFILE%\.local\bin`,
  `%APPDATA%\npm` and the Node.js install folders. npm `.cmd` wrappers are unwrapped and run as
  `node <script>`, so arguments never go through `cmd.exe`.
- **Cancellation:** each agent runs in a Job Object. Cancel, timeout and shutdown send
  CTRL_BREAK, then end the whole job after 5 s. If the gateway itself dies, Windows kills the
  job, so no agent is left behind.
- The macOS menu-bar app (`launcher/`) has no Windows counterpart yet.

## Send a request (under five minutes)

```bash
export AGENTCRANNY_TOKEN=$(./agentcranny token)

curl -s -X POST http://127.0.0.1:8787/v1/requests \
  -H "Authorization: Bearer $AGENTCRANNY_TOKEN" -H "Content-Type: application/json" \
  -d '{"model":"sonnet","prompt":"Summarize README.md","workspace":"'"$PWD"'","application":"curl"}'
# → {"id":"req_…","status":"queued","url":"/v1/requests/req_…","events_url":"/v1/requests/req_…/events"}

curl -N http://127.0.0.1:8787/v1/requests/<id>/events -H "Authorization: Bearer $AGENTCRANNY_TOKEN"
```

Or use the example clients:

```bash
python3 examples/client.py "Summarize README.md" --workspace .
node    examples/client.mjs "Summarize README.md" --workspace .
```

The **API Documentation** page in the dashboard covers every endpoint and has copyable cURL,
JavaScript and Python examples. The machine-readable spec is at `/openapi.json`.

### Endpoints

| Method | Path | Auth |
|---|---|---|
| POST | `/v1/requests` | token |
| GET | `/v1/requests` (`?status=&agent=&user=&q=&limit=&offset=`) | token |
| GET | `/v1/requests/{id}` (includes events and metrics) | token |
| GET | `/v1/requests/{id}/events` (SSE; ends with `event: end`) | token |
| POST | `/v1/requests/{id}/cancel` | token |
| GET | `/v1/agents` (`?refresh=true`) | token |
| GET | `/v1/metrics` (`?window=50`) | token |
| POST | `/v1/chat/completions` (OpenAI-compatible) | token |
| GET | `/v1/models` (OpenAI-compatible) | token |
| GET | `/v1/stream` (dashboard feed, SSE) | token |
| GET | `/v1/me` (your user, policy and usage) | token |
| GET/POST | `/v1/admin/keys`, POST `/v1/admin/keys/{id}/revoke` | `admin` |
| GET | `/v1/admin/policies` | `admin` |
| GET | `/health`, `/openapi.json` | public (no data) |

Event types: `request.created`, `agent.started`, `output`, `tool.activity`, `file.change`,
`agent.completed`, `agent.failed`, `request.cancelled`, and `provider.event` for native events
with no normalized mapping. Tool and file events come only from what the CLI itself reports.
agentCranny never infers them.

## Keeping usage down

Every request starts a Claude Code session, and most of the cost is the context loaded
*before* your prompt. agentCranny cuts this in four ways.

### 1. Profiles

Measured on Claude Code 2.1.236 with a one-line prompt:

| `profile` | Context loaded | What it includes | Use for |
|---|---|---|---|
| `text` | **≈ 0.4k tokens** (−98%) | No tools, minimal system prompt. Workspace optional. | Summaries, rewrites, extraction, Q&A |
| `lean` (default) | ≈ 13k (−47%) | Read/Edit/Write/Glob/Grep/Bash, no MCP servers or skills | Most coding tasks |
| `full` | ≈ 24k | Everything your Claude Code has (MCP servers, skills, plugins) | Tasks that need your MCP tools |

- On a multi-turn tool task, `lean` used 40.6k tokens against `full`'s 50.4k (−19%). The saving
  shrinks because each turn re-reads the cached context.
- Hooks, CLAUDE.md and permission settings still apply in every profile. `--safe-mode` would
  save a little more, but it also turns off hooks, so it isn't used.
- On Codex, `text` switches to the read-only sandbox. Codex's token savings haven't been measured.

### 2. Token budgets

- **Per request:** `"max_tokens": N` stops the run once it has processed N tokens (input + cache
  + output). It's checked after each model call, so one call can overshoot. Set a default with
  `usage.max_tokens_per_request`.
- **Per window:** `usage.max_tokens_per_window` (with `window_hours`, default 5) makes new
  requests fail with `429 usage_budget_exceeded` once that many tokens have been used in the
  window.
- **Per user:** a key's policy can set `max_tokens_per_window` (`429 user_budget_exceeded`),
  `max_concurrent` queued+running requests and `requests_per_minute`.
- **Provider limit:** when the provider rejects a run for a usage limit (Claude's
  `rate_limit_event` `rejected`, or a rate-limit error message), new requests for that provider
  fail with `429 provider_rate_limited` and `Retry-After` until the reported reset time (15 min
  when none is given). Turn this off with `usage.respect_provider_rate_limits = false`.

### 3. Response cache

`"cache": true` works on `text` requests. An identical request (same agent, model, prompt,
system prompt and schema) within `usage.cache_ttl_secs` (default 24 h) returns the stored
answer, costs 0 tokens, and links to its source.

### 4. Reuse context instead of resending it

`"continue_from": "<request id>"` resumes that request's session (`--resume`), so a refinement
doesn't resend the conversation. The workspace is inherited.

Token use per profile, cache hits, tokens saved, and budget stops appear in the dashboard's
**Usage** panel and in `/v1/metrics`.

## Structured output

```json
{ "agent": "claude", "profile": "text",
  "prompt": "Ada Lovelace was born in 1815 in London.",
  "system_prompt": "Extract the person.",
  "output_schema": { "type": "object", "required": ["name", "born"],
    "properties": { "name": { "type": "string" }, "born": { "type": "integer" } } } }
```

The answer is validated against the schema by Claude Code (`--json-schema`). It comes back as
`structured_output`, e.g. `{"name": "Ada Lovelace", "born": 1815}`. Structured output,
`continue_from` and `cache` are Claude-only for now; Codex returns `400 unsupported_option`.

## OpenAI-compatible API

Tools and SDKs that speak OpenAI Chat Completions can point at agentCranny:

```python
import os
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:8787/v1",
                api_key=open(os.path.expanduser("~/.agentcranny/token")).read().strip())
r = client.chat.completions.create(
    model="haiku",          # any id from /v1/models, provider/<model>, claude-*, gpt-*
    messages=[{"role": "user", "content": "Summarize: …"}],
    extra_body={"agentcranny": {"cache": True}},   # optional: profile, workspace, cache, continue_from, max_tokens
)
```

- These requests default to the `text` profile and go through the same pipeline: dashboard,
  metrics and budgets.
- Tested with the official `openai` Python SDK: chat, system prompts,
  `response_format` (json_schema / json_object), `stream: true` (with
  `stream_options.include_usage`), `/v1/models`, the cache via `extra_body`, and errors
  surfacing as SDK exceptions.
- **Not supported:** client-side tool calling (`tools`/`functions`), images and `n > 1`. These
  return a 400 rather than being silently ignored. So tools that rely on function calling won't
  work. Plain-chat tools and editors that edit through text will.
- OpenAI's `max_tokens` is ignored. Use `agentcranny.max_tokens` for a budget.
- Multi-turn `messages` are sent as a transcript. For long conversations, `continue_from` is
  cheaper.
- Streaming sends text per assistant message, not per token.

## Models and keys

Each agent runs on its CLI's default login on this machine.

### Model decides the provider

Send `model` and leave `agent` out. The catalog (`GET /v1/models`) resolves it:

| You send | Runs on | CLI gets |
|---|---|---|
| `haiku`, `sonnet`, `opus`, `claude` | Claude Code | `--model haiku` (… none for `claude`) |
| `codex` | Codex | its default model |
| `claude/<x>`, `codex/<x>` | that provider | `--model <x>` |
| `claude-sonnet-4-5`, `gpt-5-codex` | inferred from the prefix | the name as given |
| your `[[models]]` entries | their `provider` | their `cli_model` |

Provider parameters are validated against what the adapter supports, never silently dropped:
`effort` maps to Claude's `--effort` (low…max) and Codex's `-c model_reasoning_effort=`
(low|medium|high). `output_schema` and `continue_from` stay Claude-only. On the
OpenAI-compatible API, `reasoning_effort` maps to `effort`.

### Per-person API keys

```bash
./agentcranny keys create alice --policy intern --expires-days 90   # prints ac_key_… once
./agentcranny keys list
./agentcranny keys revoke key_…
```

Keys are stored only as SHA-256 hashes. You can also manage them on the dashboard or through
`/v1/admin/keys`. Every request records its `user_name` and `api_key_id`.

Policies are defined in the config. `admin` (everything) and `member` (submit and read your own
requests) exist by default:

```toml
[policies.intern]
models = ["haiku", "sonnet"]       # globs on catalog id, provider/model, or the underlying model
profiles = ["text", "lean"]
scopes = ["requests:write", "requests:read:own"]   # + requests:read:all, metrics:read, admin
workspace_roots = ["~/Projects/sandbox"]
max_tokens_per_window = 500000
max_concurrent = 2
requests_per_minute = 10          # token bucket; 429 rate_limited with Retry-After
```

A key without `requests:read:all` sees only its own requests. Other people's requests return
404, and the live stream is filtered too. The gateway token is still the built-in `admin`.

## Metrics

Each finished request gets a `metrics` document (`GET /v1/requests/{id}`). `/v1/metrics`
aggregates the recent ones. Both appear in the dashboard.

| Factor | What's measured |
|---|---|
| **1. Extra time (ms and %)** | `gateway_overhead_ms` = admission + spawn + finalize, which is the wall time spent in agentCranny outside the agent process. `gateway_overhead_pct` is that as a percentage of agent process time. Queue wait (from the concurrency limit) and CLI startup (`process − provider-reported duration`) are reported separately, because neither is gateway processing. |
| **2. Additional load** | CPU % and peak RSS of the **gateway** during each run (the extra load), next to the agent's whole process tree (the baseline workload). A single shared 1 s sampler collects these and reports its own cost (`sampling_cost_ms`). |
| **3. Degradation over time** | Per-event ingest latency (parse, then persist, then broadcast) as p50/p95/max, plus *when* the worst stall happened. Also time to first event and first output. A request is flagged `degraded` with reasons when ingest stalls over 100 ms, overhead goes over 5%, queue wait goes over 1 s, or admission goes over 250 ms. The dashboard charts overhead per request over time. |
| **4. Tool efficiency and parameter adherence** | Tool calls, errors, unresolved calls, parameter-validation errors, duplicate calls (same tool and input), permission denials, success rate, and calls per turn. Adherence checks compare what the agent *reported* against what was requested: working directory, model, permission mode, every changed file inside the workspace, and the timeout. A check is `n/a` when the agent doesn't report that fact. |

**Baseline against a direct CLI run.** `examples/bench.py` sends a prompt through the gateway.
It then runs the *exact same* program, argv, cwd and stdin directly, alternating which goes
first:

```bash
python3 examples/bench.py --prompt "Reply with the single word: ok" --workspace . --runs 3
```

Measured on this Mac (Claude Code 2.1.236, M-series):

```
run 1: direct  6302 ms | gateway 5939 ms | delta -363 ms | server-measured overhead 5.5 ms (0.09%)
run 2: direct  5764 ms | gateway 5676 ms | delta  -88 ms | server-measured overhead 8.9 ms (0.16%)
run 3: direct  6279 ms | gateway 5860 ms | delta -419 ms | server-measured overhead 6.6 ms (0.11%)
```

Model latency varies by hundreds of ms between runs, which is far more than the gateway adds.
So the client-side delta is noise, and the server-measured overhead is the number to trust.
Typical runs here: 1–9 ms of overhead, about 17 MB RSS for the gateway, and about 1% of one core
while agents run (mostly the load sampler scanning the process table, about 11 ms per sample on
macOS). Near zero when idle.

## Configuration

Settings come from three layers, each overriding the one before: built-in defaults, then a TOML
file (`./agentcranny.toml` or `~/.agentcranny/config.toml`, or `--config`/`AGENTCRANNY_CONFIG`),
then `AGENTCRANNY_*` environment variables. See
[`agentcranny.example.toml`](agentcranny.example.toml) for every key.

Key settings:

- `allowed_workspace_roots` (default: your home directory). A workspace must be an existing
  directory that resolves, after symlinks and `..`, to a path inside one of these roots.
- `max_concurrent` (default 2). Any extra requests wait as `queued`.
- `agents.claude.permission_mode` (default `acceptEdits`). `bypassPermissions` is refused at startup.
- `agents.codex.sandbox` (default `workspace-write`). `danger-full-access` is refused at startup.

## Security model

- Binds to `127.0.0.1` by default. For remote access use an SSH tunnel or a TLS reverse proxy
  (see [Linux server](#linux-server)); binding a public interface warns that tokens would travel
  in plain HTTP. Every `/v1` route requires the gateway token (256-bit
  random, stored in a 0600 file, compared in constant time) or a per-person API key (192-bit,
  stored only as a SHA-256 hash, can be revoked and expire). `/health` and `/openapi.json`
  expose no data.
- No shell is ever involved. Each agent runs as `program + argv` with the prompt on **stdin**,
  so prompt text can't become flags or shell syntax. Model names are allow-listed characters.
- Agents run in their own process group (on Windows, a Job Object). Cancel, timeout and shutdown
  (Ctrl+C, or SIGTERM from systemd/`kill`) send SIGTERM to the group (on Windows, CTRL_BREAK),
  then kill it after 5 s.
- After a crash (`kill -9`, power loss), the next start reaps any still-running agent process
  from the previous run. It kills a process only if its command line still matches the recorded
  agent binary, so a reused PID is never touched. Those requests are marked `failed`.
- Provider permission and sandbox controls stay on. The gateway passes only the configured,
  non-bypass modes.
- The SQLite database holds requests, events and metrics. It never holds provider credentials.
  The Claude probe reads only `loggedIn` and `authMethod` (no email or org).

## Layout

```
backend/              Rust (Axum, Tokio, SQLx/SQLite, utoipa)
  src/api/            HTTP routes, auth, SSE, OpenAPI
  src/agents/         AgentRunner trait + claude.rs / codex.rs adapters
  src/worker.rs       Worker trait + LocalWorker (queue, spawn, stream, cancel)
  src/platform.rs     OS-specific code: process trees, binary lookup, private files, paths
  src/catalog.rs      model catalog: model name -> provider + CLI model
  src/auth.rs         gateway token / API keys, policies, per-key rate limiting
  src/metrics.rs      load sampler + per-run metrics
  src/store/          Store trait + SqliteStore
  migrations/         SQL migrations (portable SQL, ready to mirror for Postgres)
frontend/             React + TypeScript + Vite + Tailwind + lucide-react
examples/             client.py, client.mjs, bench.py
agentcranny           launcher script, incl. `service` for systemd (agentcranny.ps1 / .cmd on Windows)
```

### Adding a provider

Implement `AgentRunner` (`probe`, `build_invocation`, `new_parser`) in `backend/src/agents/`
and register it in `AgentRegistry::from_config`. Spawning, streaming, timeouts, cancellation,
persistence and metrics are shared, so neither the API nor the worker changes.

### Scaling out later

- The API only talks to `dyn Worker` and `dyn Store`.
  - A future `RemoteWorker` can forward jobs over an authenticated outbound connection from the Mac. It emits the same events through the `Hub`.
  - A `PostgresStore` can sit next to `SqliteStore`.
- Paths, binaries, bind address and database URL are all config or env. OS-specific code
  (process control, binary search, private files, path rules) lives in `backend/src/platform.rs`.
