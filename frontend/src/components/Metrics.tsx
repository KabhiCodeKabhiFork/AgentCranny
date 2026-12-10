import { useState } from "react";
import { fmtDuration, fmtTokens } from "../api";

/* ------------------------------------------------------------------ formatting */

export function fmtBytes(b: number | null | undefined) {
  if (b == null) return "—";
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(0)} KB`;
  if (b < 1024 ** 3) return `${(b / 1024 ** 2).toFixed(1)} MB`;
  return `${(b / 1024 ** 3).toFixed(2)} GB`;
}
export const fmtMs = (v: number | null | undefined) => (v == null ? "—" : v < 1000 ? `${v.toFixed(1)} ms` : fmtDuration(Math.round(v)));
const fmtPct = (v: number | null | undefined, d = 2) => (v == null ? "—" : `${v.toFixed(d)}%`);
const num = (v: unknown) => (typeof v === "number" ? v : null);

export function fmtUptime(s: number | null | undefined) {
  if (s == null) return "—";
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (h >= 24) return `${Math.floor(h / 24)}d ${h % 24}h`;
  return h ? `${h}h ${m}m` : `${m}m`;
}

/* ------------------------------------------------------------------ shared tile */

function Group({ title, hero, heroLabel, rows }: { title: string; hero: string; heroLabel: string; rows: [string, string][] }) {
  return (
    <div className="flex flex-col gap-1 px-[18px] pb-4 pt-[18px]">
      <span className="kicker">{title}</span>
      <span className="mt-1.5 font-heading text-[38px] font-normal leading-none lining-nums tabular-nums">{hero}</span>
      <span className="text-[12.5px] text-slate">{heroLabel}</span>
      <dl className="m-0 mt-3 flex flex-col gap-[5px] border-t border-hair pt-2.5">
        {rows.map(([k, v]) => (
          <div key={k} className="flex items-baseline justify-between gap-2.5 text-xs leading-snug">
            <dt className="min-w-0 truncate text-muted">{k}</dt>
            <dd className="m-0 whitespace-nowrap font-mono text-[11.5px] lining-nums tabular-nums">{v}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

/* ------------------------------------------------------------------ aggregate panel */

type Agg = { avg: number; p50: number; p95: number; max: number; n: number } | null;
interface RecentRow {
  id: string;
  created_at: string;
  agent: string;
  gateway_overhead_ms: number | null;
  gateway_overhead_pct: number | null;
  agent_process_ms: number | null;
  degraded: boolean | null;
  degradation_reasons: string[] | null;
}
export interface MetricsDoc {
  gateway: { rss_bytes: number; cpu_pct: number; sampling_cost_ms: number; samples: number; uptime_s: number };
  window: number;
  time: Record<string, Agg>;
  load: Record<string, Agg>;
  degradation: { degraded_requests: number; ingest_max_ms: Agg; ingest_p95_ms: Agg };
  tools: { calls: number; errors: number; parameter_errors: number; duplicate_calls: number; permission_denials: number; success_rate_pct: number | null };
  adherence: { checks_passed: number; checks_failed: number; score_pct: number | null };
  usage: {
    guard: { window_hours: number; tokens_in_window: number; max_tokens_per_window: number | null; window_used_pct: number | null;
             max_tokens_per_request: number | null;
             providers?: Record<string, { limit_status: string | null; cooling_until: string | null; cooling_reason: string | null }> };
    tokens: Agg;
    cache_hits: number;
    tokens_saved_by_cache: number;
    budget_stops: number;
    by_profile: Record<string, { requests: number; tokens: number; avg_tokens: number }>;
  };
  recent: RecentRow[];
}

export function MetricsPanel({ m }: { m: MetricsDoc | null }) {
  if (!m) return null;
  const t = m.time, l = m.load;
  return (
    <section className="flex flex-col gap-4">
      <div className="flex flex-wrap items-baseline justify-between gap-4">
        <h2 className="h-section whitespace-nowrap">Gateway metrics</h2>
        <span className="text-[13px] text-muted">
          {m.window === 0 ? "Appears after the first request finishes" : `Last ${m.window} finished requests · measured, not estimated`}
        </span>
      </div>
      {m.window > 0 && (
        <>
          <div className="tile-grid grid-cols-[repeat(auto-fit,minmax(230px,1fr))]">
            <UsageGroup u={m.usage} />
            <Group
              title="Time overhead"
              hero={fmtPct(t.gateway_overhead_pct?.avg)}
              heroLabel={`avg extra time · ${fmtMs(t.gateway_overhead_ms?.avg)} per request`}
              rows={[
                ["overhead p95", `${fmtMs(t.gateway_overhead_ms?.p95)} · ${fmtPct(t.gateway_overhead_pct?.p95)}`],
                ["overhead max", `${fmtMs(t.gateway_overhead_ms?.max)} · ${fmtPct(t.gateway_overhead_pct?.max)}`],
                ["agent process avg", fmtMs(t.agent_process_ms?.avg)],
                ["queue wait avg", fmtMs(t.queue_wait_ms?.avg)],
              ]}
            />
            <Group
              title="Additional load"
              hero={fmtBytes(m.gateway.rss_bytes)}
              heroLabel={`gateway memory now · ${m.gateway.cpu_pct.toFixed(1)}% CPU`}
              rows={[
                ["CPU during runs", fmtPct(l.gateway_avg_cpu_pct?.avg, 1)],
                ["peak RSS", fmtBytes(l.gateway_peak_rss_bytes?.max)],
                ["sampling cost", `${fmtMs(m.gateway.sampling_cost_ms)} · ${m.gateway.samples}×`],
                ["agent tree RSS", fmtBytes(l.agent_peak_rss_bytes?.avg)],
              ]}
            />
            <Group
              title="Degradation"
              hero={`${m.degradation.degraded_requests} / ${m.window}`}
              heroLabel="requests flagged as degraded"
              rows={[
                ["ingest p95", fmtMs(m.degradation.ingest_p95_ms?.p95)],
                ["worst stall", fmtMs(m.degradation.ingest_max_ms?.max)],
                ["first output p50", fmtMs(t.time_to_first_output_ms?.p50)],
                ["queue wait max", fmtMs(t.queue_wait_ms?.max)],
              ]}
            />
            <Group
              title="Tools & adherence"
              hero={fmtPct(m.tools.success_rate_pct, 1)}
              heroLabel={`tool success · ${m.tools.calls} calls`}
              rows={[
                ["parameter errors", String(m.tools.parameter_errors)],
                ["duplicate calls", String(m.tools.duplicate_calls)],
                ["permission denials", String(m.tools.permission_denials)],
                ["adherence", `${fmtPct(m.adherence.score_pct, 1)} (${m.adherence.checks_passed}/${m.adherence.checks_passed + m.adherence.checks_failed})`],
              ]}
            />
          </div>
          <OverheadChart rows={[...m.recent].reverse()} />
        </>
      )}
    </section>
  );
}

function UsageGroup({ u }: { u: MetricsDoc["usage"] }) {
  const g = u.guard;
  const cooling = Object.entries(g.providers ?? {}).filter(([, p]) => p.cooling_until);
  const prof = (p: string) => (u.by_profile[p] ? `${fmtTokens(u.by_profile[p].avg_tokens)} avg · ${u.by_profile[p].requests}` : "—");
  return (
    <Group
      title="Usage"
      hero={fmtTokens(g.tokens_in_window)}
      heroLabel={`tokens in last ${g.window_hours}h${g.max_tokens_per_window ? ` · ${g.window_used_pct}% of ${fmtTokens(g.max_tokens_per_window)}` : " · no budget set"}`}
      rows={[
        ["text profile", prof("text")],
        ["lean profile", prof("lean")],
        ["full profile", prof("full")],
        ["cache hits · saved", `${u.cache_hits} · ${fmtTokens(u.tokens_saved_by_cache)}`],
        ["budget stops", String(u.budget_stops)],
        [
          "provider limits",
          cooling.length === 0
            ? "ok"
            : cooling.map(([id, p]) => `${id} until ${new Date(p.cooling_until!).toLocaleTimeString()}`).join(" · "),
        ],
      ]}
    />
  );
}

/* ------------------------------------------------------------------ overhead trend */

function OverheadChart({ rows }: { rows: RecentRow[] }) {
  const [hover, setHover] = useState<number | null>(null);
  const data = rows.filter((r) => r.gateway_overhead_pct != null);
  if (data.length === 0) return null;
  const top = niceCeil(Math.max(...data.map((r) => r.gateway_overhead_pct!), 0.01));
  const h = hover != null ? data[hover] : null;
  const fmtAxis = (v: number) => `${+v.toFixed(3)}%`;

  return (
    <div className="flex flex-col gap-2.5 border border-rule bg-card px-[18px] pb-3.5 pt-[18px]">
      <div className="flex flex-wrap items-baseline justify-between gap-3">
        <span className="font-heading text-xl">
          Overhead per request <span className="italic text-muted">% of agent time</span>
        </span>
        <span className="min-w-0 truncate font-mono text-xs text-muted">
          {h
            ? `${h.id} · ${fmtMs(h.gateway_overhead_ms)} · ${fmtPct(h.gateway_overhead_pct)} of ${fmtMs(h.agent_process_ms)}${h.degraded ? " · degraded" : ""}`
            : "oldest → newest"}
        </span>
      </div>
      <div className="grid grid-cols-[52px_minmax(0,1fr)] gap-2">
        <div className="flex h-[120px] flex-col justify-between text-right font-mono text-[10.5px] text-muted">
          <span>{fmtAxis(top)}</span>
          <span>{fmtAxis(top / 2)}</span>
          <span>0%</span>
        </div>
        <div
          className="relative flex h-[120px] items-end gap-1.5 border-b border-ink"
          style={{
            background:
              "linear-gradient(var(--color-hair),var(--color-hair)) 0 0/100% 1px no-repeat, linear-gradient(var(--color-hair),var(--color-hair)) 0 50%/100% 1px no-repeat",
          }}
          onMouseLeave={() => setHover(null)}
        >
          {data.map((r, i) => {
            const v = r.gateway_overhead_pct!;
            const bg = hover === i ? "var(--color-slate)" : r.degraded ? "var(--color-ink)" : "color-mix(in srgb, var(--color-ink) 18%, transparent)";
            return (
              <button
                key={r.id}
                onMouseEnter={() => setHover(i)}
                onFocus={() => setHover(i)}
                onBlur={() => setHover(null)}
                onClick={() => (window.location.hash = `#/requests/${r.id}`)}
                aria-label={`Request ${r.id}, ${fmtPct(v)} overhead${r.degraded ? ", degraded" : ""}`}
                title={r.degraded ? (r.degradation_reasons ?? []).join("\n") || "degraded" : undefined}
                className="flex h-full max-w-[40px] flex-1 cursor-pointer flex-col items-center justify-end"
              >
                <span
                  className="w-full max-w-[22px] rounded-t-[2px] border border-b-0 border-ink transition-colors"
                  style={{ height: `${Math.max((v / top) * 100, 1.5)}%`, background: bg }}
                />
              </button>
            );
          })}
        </div>
      </div>
      <span className="text-xs text-muted">Yellow columns are flagged degraded · click a column to open the request</span>
    </div>
  );
}

function niceCeil(v: number) {
  const p = 10 ** Math.floor(Math.log10(v));
  for (const m of [1, 2, 2.5, 5, 10]) if (m * p >= v) return m * p;
  return 10 * p;
}

/* ------------------------------------------------------------------ per-request panel */

export function RequestMetrics({ metrics }: { metrics: any }) {
  if (!metrics) return null;
  const t = metrics.timing ?? {}, l = metrics.load ?? {}, p = metrics.pipeline ?? {}, tools = metrics.tools ?? {}, d = metrics.degradation ?? {};
  return (
    <div className="flex flex-col gap-3">
      <div className="tile-grid grid-cols-1 sm:grid-cols-2">
        <Group
          title="Time overhead"
          hero={fmtMs(num(t.gateway_overhead_ms))}
          heroLabel={`extra time · ${fmtPct(num(t.gateway_overhead_pct))} of agent time`}
          rows={[
            ["admission", fmtMs(num(t.admission_ms))],
            ["spawn", fmtMs(num(t.spawn_ms))],
            ["finalize", fmtMs(num(t.finalize_ms))],
            ["queue wait", fmtMs(num(t.queue_wait_ms))],
            ["agent process", fmtMs(num(t.agent_process_ms))],
            ["provider reported", fmtMs(num(t.provider_reported_ms))],
            ["CLI startup", fmtMs(num(t.cli_startup_ms))],
          ]}
        />
        <Group
          title="Load"
          hero={fmtBytes(num(l.gateway_peak_rss_bytes))}
          heroLabel={`gateway peak RSS · ${fmtPct(num(l.gateway_avg_cpu_pct), 1)} avg CPU`}
          rows={[
            ["agent tree peak RSS", fmtBytes(num(l.agent_peak_rss_bytes))],
            ["agent CPU avg / peak", `${fmtPct(num(l.agent_avg_cpu_pct), 1)} / ${fmtPct(num(l.agent_peak_cpu_pct), 1)}`],
            ["agent processes", String(l.agent_peak_processes ?? "—")],
            ["samples", String(l.samples ?? 0)],
          ]}
        />
        <Group
          title="Degradation"
          hero={d.degraded ? "Degraded" : "Healthy"}
          heroLabel={`${p.events ?? 0} events ingested`}
          rows={[
            ["ingest p50 / p95", `${fmtMs(num(p.ingest_p50_ms))} / ${fmtMs(num(p.ingest_p95_ms))}`],
            ["worst stall", `${fmtMs(num(p.ingest_max_ms))} at +${((num(p.ingest_max_at_ms) ?? 0) / 1000).toFixed(1)}s`],
            ["ingest share", fmtPct(num(p.ingest_share_pct))],
            ["first event / output", `${fmtMs(num(t.time_to_first_event_ms))} / ${fmtMs(num(t.time_to_first_output_ms))}`],
          ]}
        />
        <Group
          title="Tool efficiency"
          hero={fmtPct(num(tools.success_rate_pct), 1)}
          heroLabel={`success · ${tools.calls ?? 0} calls over ${tools.turns ?? "?"} turns`}
          rows={[
            ["errors / unresolved", `${tools.errors ?? 0} / ${tools.unresolved ?? 0}`],
            ["parameter errors", String(tools.parameter_errors ?? 0)],
            ["duplicate calls", String(tools.duplicate_calls ?? 0)],
            ["permission denials", String(tools.permission_denials ?? 0)],
            ["files changed", String(tools.files_changed ?? 0)],
          ]}
        />
      </div>
      {d.degraded && (
        <div className="flex flex-col gap-1 rounded bg-ink px-4 py-3 text-[13px] text-cream">
          {(d.reasons as string[]).map((r) => (
            <div key={r}>{r}</div>
          ))}
        </div>
      )}
    </div>
  );
}

/** Parameter adherence checks as dotted pass/fail rows. */
export function AdherenceList({ metrics }: { metrics: any }) {
  const a = metrics?.adherence;
  if (!a?.checks?.length) return null;
  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-baseline justify-between gap-3">
        <span className="kicker">Parameter adherence</span>
        <span className="font-mono text-xs text-muted">
          {fmtPct(num(a.score_pct), 1)} ({a.passed ?? 0}/{(a.passed ?? 0) + (a.failed ?? 0)})
        </span>
      </div>
      <div>
        {(a.checks as any[]).map((c) => {
          const pass = c.status === "pass";
          const fail = c.status === "fail";
          return (
            <div key={c.check} className="flex flex-col gap-1 border-b border-hair py-2 text-[13px]">
              <div className="flex justify-between gap-3">
                <span className="font-mono text-xs">{c.check}</span>
                <span className="flex items-center gap-1.5" style={{ color: fail ? "var(--color-danger)" : pass ? "var(--color-ink)" : "var(--color-muted)" }}>
                  <span
                    className="h-1.5 w-1.5 rounded-full border"
                    style={{ background: pass ? "var(--color-ink)" : fail ? "var(--color-danger)" : "transparent", borderColor: fail ? "var(--color-danger)" : "var(--color-ink)" }}
                  />
                  {c.status}
                </span>
              </div>
              {fail && (
                <span className="break-all font-mono text-[11px] text-muted">
                  expected {JSON.stringify(c.expected)} · got {JSON.stringify(c.actual)}
                </span>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
