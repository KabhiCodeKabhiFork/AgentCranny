# Agent Guide — use the graphify knowledge graph every time

This repo (agentCranny) is mapped as a knowledge graph in `graphify-out/`.
**Every agent must consult the graph before reading source files, and keep it fresh after changing code.**

| File | Use |
|---|---|
| `graphify-out/GRAPH_REPORT.md` | Read first: god nodes, communities, surprising links, open questions |
| `graphify-out/graph.json` | Raw graph (nodes, edges, communities) — query it with the CLI below |
| `graphify-out/graph.html` | Interactive view for humans |

## Mandatory workflow

### 1. Before any task — orient from the graph
1. Read `graphify-out/GRAPH_REPORT.md` (at least God Nodes + the communities relevant to the task).
2. Query the graph for the area you are about to touch:
   ```bash
   graphify query "how does the worker run a claude job"   # broad BFS context
   graphify explain "RunTracker"                           # one node + its neighbors
   graphify path "AppState" "SqliteStore"                  # how two things connect
   graphify affected "UsageGuard"                          # what breaks if X changes
   graphify god-nodes                                      # architectural hubs
   ```
3. Only then open the specific files the graph points to (`source_file` / `source_location`).
   Do not grep or read the whole tree when the graph already answers the question.

### 2. While working
- Edges are tagged `EXTRACTED` (in the source), `INFERRED` (guessed) or `AMBIGUOUS`.
  Treat `INFERRED`/`AMBIGUOUS` as hints — verify in code before relying on them.
- If the graph and the code disagree, the code wins; refresh the graph (step 3).

### 3. After changing code — update the graph
```bash
graphify update .        # code-only changes: AST re-extract, no LLM, fast
```
- If you changed docs (`README.md`, `*.md`, `index.html`), run `/graphify . --update`
  in Claude Code instead — docs need semantic (LLM) re-extraction.
- After a big refactor or many new files, rerun `/graphify .`.

### 4. Feed answers back (optional but encouraged)
When a graph query answered a non-trivial question, save it so future agents benefit:
```bash
graphify save-result --question "Q" --answer "A" --type query --nodes NodeA NodeB
```

## Core map (from the current graph)
- **Hubs:** `AppState`, `ApiError`, `AgentRegistry`, `RunTracker`, `Config`, `RunCtx`,
  `SqliteStore`, `LocalWorker`, `Hub`, `UsageGuard`.
- **Provider adapter pipeline:** `AgentRunner` trait (`backend/src/agents/mod.rs`) →
  `ClaudeRunner` / `CodexRunner` (+ their parsers) → `AgentRegistry` → `LocalWorker`.
- **Metrics:** `backend/src/metrics.rs` (`RunTracker`, `LoadMonitor`) is the main bridge between
  the README's run-metric concepts and worker execution.
- **API surface:** `backend/src/api/` (handlers, submit + cache, OpenAI-compatible streaming).

## Known graph gaps
- `.sql` migrations are not parsed (needs `pip install "graphifyy[sql]"`, then `graphify update .`).
- Low-cohesion communities (Frontend Dashboard UI, REST API Handlers, OpenAI-Compatible
  Streaming) are loosely connected — read their files directly when working there.
