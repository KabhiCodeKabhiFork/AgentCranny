import { useCallback, useEffect, useRef, useState } from "react";
import { api, fmtDuration, fmtTime, fmtTokens, liveDuration, sseUrl, UnauthorizedError, type RequestList } from "../api";
import { fmtBytes, fmtUptime, MetricsPanel, type MetricsDoc } from "../components/Metrics";
import { ErrorNote, StatusBadge } from "../components/ui";
import { LogoMark } from "../components/Logo";

const FILTERS = ["", "queued", "running", "completed", "failed", "cancelled"] as const;

export function Requests({ onUnauthorized, live }: { onUnauthorized: () => void; live: boolean | null }) {
  const [status, setStatus] = useState<string>("");
  const [q, setQ] = useState("");
  const [data, setData] = useState<RequestList | null>(null);
  const [metrics, setMetrics] = useState<MetricsDoc | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [streaming, setStreaming] = useState(false);
  const [now, setNow] = useState(Date.now());
  const filters = useRef({ status, q });
  filters.current = { status, q };

  const load = useCallback(async () => {
    try {
      setData(await api.list(filters.current));
      setError(null);
    } catch (e) {
      if (e instanceof UnauthorizedError) onUnauthorized();
      else setError((e as Error).message);
    }
    api.metrics().then((d) => setMetrics(d as MetricsDoc)).catch(() => {});
  }, [onUnauthorized]);

  // Reload when filters change (search debounced).
  useEffect(() => {
    const t = setTimeout(load, q ? 250 : 0);
    return () => clearTimeout(t);
  }, [status, q, load]);

  // Live updates: any request change triggers a coalesced refetch so filters/counts stay exact.
  useEffect(() => {
    let pending: ReturnType<typeof setTimeout> | null = null;
    const schedule = () => {
      if (!pending) pending = setTimeout(() => ((pending = null), load()), 300);
    };
    const es = new EventSource(sseUrl("/v1/stream"));
    es.addEventListener("ready", () => {
      setStreaming(true);
      schedule();
    });
    es.addEventListener("resync", schedule);
    es.onmessage = schedule;
    es.onerror = () => setStreaming(false);
    return () => {
      es.close();
      if (pending) clearTimeout(pending);
    };
  }, [load]);

  // Tick running durations.
  const hasRunning = !!data?.requests.some((r) => r.status === "running");
  useEffect(() => {
    if (!hasRunning) return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [hasRunning]);

  const c = data?.counts;
  const up = live !== false;
  const g = metrics?.gateway;
  const sub = up
    ? [window.location.host, g && `up ${fmtUptime(g.uptime_s)}`, g && fmtBytes(g.rss_bytes), streaming ? null : "connecting…"]
        .filter(Boolean)
        .join(" · ")
    : "Start it from the menu-bar switch or ./agentcranny start";

  return (
    <>
      <section className="border-b border-ink bg-card">
        <div className="mx-auto flex max-w-[1280px] flex-wrap items-center gap-x-10 gap-y-7 px-7 pb-8 pt-9">
          <div className="flex items-center gap-5">
            <span
              role="img"
              aria-label={up ? "Gateway running" : "Gateway unreachable"}
              className="grid h-[84px] w-[84px] flex-none place-items-center rounded-full border-[1.5px] border-ink transition-all duration-200"
              style={{ color: up ? "var(--color-yellow)" : "var(--color-ink)", background: up ? "var(--color-ink)" : "transparent" }}
            >
              <LogoMark size={38} />
            </span>
            <div className="flex flex-col gap-1">
              <span className="whitespace-nowrap font-heading text-[44px] font-normal leading-none">
                Gateway <span className="italic">{up ? "running" : "unreachable"}</span>
              </span>
              <span className="whitespace-nowrap text-[13px] lining-nums tabular-nums text-slate">{sub}</span>
            </div>
          </div>
          <div className="grid flex-[1_1_520px] grid-cols-2 border-l border-ink/20 md:grid-cols-4">
            <Stat label="Total requests" value={c?.total} />
            <Stat label="Running" value={c ? c.running + c.queued : undefined} sub={c?.queued ? `${c.queued} queued` : undefined} />
            <Stat label="Completed" value={c?.completed} />
            <Stat label="Failed" value={c?.failed} sub={c?.cancelled ? `${c.cancelled} cancelled` : undefined} />
          </div>
        </div>
      </section>

      <main className="mx-auto flex max-w-[1280px] flex-col gap-9 px-7 pb-16 pt-9">
        <MetricsPanel m={metrics} />

        <section className="flex flex-col gap-3.5">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <h2 className="h-section flex-none whitespace-nowrap">Requests</h2>
            <div className="flex flex-wrap items-center gap-3">
              <div className="seg" role="group" aria-label="Filter by status">
                {FILTERS.map((f) => (
                  <button key={f || "all"} aria-pressed={status === f} onClick={() => setStatus(f)} className="capitalize">
                    {f || "all"}
                  </button>
                ))}
              </div>
              <input
                value={q}
                onChange={(e) => setQ(e.target.value)}
                placeholder="Search prompt, application, workspace, id"
                aria-label="Search requests"
                className="field w-[280px]"
              />
            </div>
          </div>

          {error && <ErrorNote>{error}</ErrorNote>}

          <div className="overflow-x-auto border-t border-ink">
            <table className="dtable min-w-[820px]">
              <thead>
                <tr>
                  <th>Application</th>
                  <th>Agent</th>
                  <th>Request</th>
                  <th>Status</th>
                  <th className="!text-right">Duration</th>
                  <th className="!text-right">Tokens</th>
                  <th className="!text-right">Created</th>
                </tr>
              </thead>
              <tbody>
                {data?.requests.map((r) => (
                  <tr key={r.id} className="clickable" onClick={() => (window.location.hash = `#/requests/${r.id}`)}>
                    <td className="whitespace-nowrap">
                      <a href={`#/requests/${r.id}`} className="no-underline" onClick={(e) => e.stopPropagation()}>
                        {r.application}
                      </a>
                    </td>
                    <td className="whitespace-nowrap">
                      <span className="chip">{r.agent}</span> <span className="text-xs text-muted">{r.profile}</span>
                    </td>
                    <td className="max-w-[380px]">
                      <div className="truncate">{r.prompt}</div>
                      <div className="truncate font-mono text-[11px] text-faint">{r.workspace}</div>
                    </td>
                    <td>
                      <StatusBadge status={r.status} />
                    </td>
                    <td className="whitespace-nowrap text-right font-mono text-xs">{fmtDuration(liveDuration(r, now))}</td>
                    <td
                      className="whitespace-nowrap text-right font-mono text-xs"
                      title={r.cached_from ? `served from cache (${r.cached_from})` : undefined}
                    >
                      {r.cached_from ? "cache" : fmtTokens(r.tokens)}
                    </td>
                    <td className="whitespace-nowrap text-right text-xs text-muted">{fmtTime(r.created_at)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {data && data.requests.length === 0 && (
              <div className="px-3 py-12 text-center text-sm text-muted">
                {status || q ? (
                  "No requests match these filters."
                ) : (
                  <>
                    No requests yet. See <a href="#/docs">API Documentation</a> to send one.
                  </>
                )}
              </div>
            )}
          </div>
          {data && data.matched > data.requests.length && (
            <div className="text-xs text-muted">
              Showing {data.requests.length} of {data.matched}
            </div>
          )}
        </section>
      </main>
    </>
  );
}

function Stat({ label, value, sub }: { label: string; value?: number; sub?: string }) {
  return (
    <div className="flex flex-col gap-1.5 border-r border-ink/20 px-[22px] py-1">
      <span className="text-xs uppercase leading-tight tracking-[0.12em]">{label}</span>
      <span className="font-heading text-[44px] font-normal leading-[0.9] lining-nums tabular-nums">{value ?? "—"}</span>
      <span className="min-h-4 text-xs text-slate">{sub}</span>
    </div>
  );
}
