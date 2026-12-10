#!/usr/bin/env node
// Minimal agentCranny client (Node 18+, no dependencies).
//   node examples/client.mjs "Summarize README.md" --workspace . --agent claude
import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { resolve } from "node:path";

const BASE = process.env.AGENTCRANNY_URL ?? "http://127.0.0.1:8787";
const TOKEN = process.env.AGENTCRANNY_TOKEN ?? readFileSync(`${homedir()}/.agentcranny/token`, "utf8").trim();
const headers = { Authorization: `Bearer ${TOKEN}`, "Content-Type": "application/json" };

async function call(method, path, body) {
  const res = await fetch(BASE + path, { method, headers, body: body ? JSON.stringify(body) : undefined });
  const json = await res.json();
  if (!res.ok) throw new Error(`${res.status} ${json.error?.code}: ${json.error?.message}`);
  return json;
}

export const submit = (prompt, workspace, agent = "claude", extra = {}) =>
  call("POST", "/v1/requests", { agent, prompt, workspace: resolve(workspace), application: "node-client", ...extra });
export const getRequest = (id) => call("GET", `/v1/requests/${id}`);
export const cancel = (id) => call("POST", `/v1/requests/${id}/cancel`);

/** Async iterator of AgentEvents; returns when the server sends `event: end`. */
export async function* events(id, after = 0) {
  const res = await fetch(`${BASE}/v1/requests/${id}/events?after=${after}`, { headers });
  if (!res.ok) throw new Error(`events: HTTP ${res.status}`);
  const decoder = new TextDecoder();
  let buf = "";
  for await (const chunk of res.body) {
    buf += decoder.decode(chunk, { stream: true }).replace(/\r\n/g, "\n");
    let i;
    while ((i = buf.indexOf("\n\n")) >= 0) {
      const frame = buf.slice(0, i);
      buf = buf.slice(i + 2);
      let name = null;
      const data = [];
      for (const line of frame.split("\n")) {
        if (line.startsWith("event:")) name = line.slice(6).trim();
        else if (line.startsWith("data:")) data.push(line.slice(5).trimStart());
      }
      if (name === "end") return;
      if (data.length) yield JSON.parse(data.join("\n"));
    }
  }
}

// CLI
if (import.meta.url === `file://${process.argv[1]}`) {
  const args = process.argv.slice(2);
  const opt = (k, d) => (args.includes(k) ? args[args.indexOf(k) + 1] : d);
  const prompt = args.find((a, i) => !a.startsWith("--") && !args[i - 1]?.startsWith("--"));
  if (!prompt) {
    console.error('usage: node client.mjs "<prompt>" [--workspace DIR] [--agent claude|codex] [--model M]');
    process.exit(2);
  }
  const model = opt("--model");
  const { id } = await submit(prompt, opt("--workspace", "."), opt("--agent", "claude"), model ? { model } : {});
  console.error(`→ ${id}  (dashboard: ${BASE}/#/requests/${id})`);
  process.on("SIGINT", async () => { await cancel(id).catch(() => {}); console.error("cancelled"); process.exit(130); });

  for await (const ev of events(id)) {
    const d = ev.data;
    if (ev.type === "output" && d.stream === "assistant") console.log(d.text);
    else if (ev.type === "output") console.error(`[${d.stream}] ${d.text}`);
    else if (ev.type === "tool.activity") console.error(`  · ${d.tool} ${d.phase}`);
    else if (ev.type === "file.change") console.error(`  ✎ ${d.kind} ${d.path}`);
    else if (["agent.completed", "agent.failed", "request.cancelled"].includes(ev.type)) console.error(`[${ev.type}]`);
  }
  const r = await getRequest(id);
  const t = r.metrics?.timing ?? {};
  console.error(`status=${r.status} exit=${r.exit_code} duration=${r.duration_ms}ms gateway_overhead=${t.gateway_overhead_ms}ms (${t.gateway_overhead_pct}%)`);
  process.exit(r.status === "completed" ? 0 : 1);
}
