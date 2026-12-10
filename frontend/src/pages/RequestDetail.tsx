import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, fmtDuration, fmtTime, fmtTokens, liveDuration, sseUrl, UnauthorizedError, type AgentEvent, type RequestRecord } from "../api";
import { AdherenceList, fmtMs, RequestMetrics } from "../components/Metrics";
import { CopyButton, ErrorNote, Section, StatusBadge } from "../components/ui";

const close = () => {
  window.location.hash = "#/";
};

/** Slide-over panel for one request, opened from #/requests/<id> on top of the Requests page. */
export function RequestDrawer({ id, onUnauthorized }: { id: string; onUnauthorized: () => void }) {
  const closeRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    closeRef.current?.focus();
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && close();
    window.addEventListener("keydown", onKey);
    const prev = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      window.removeEventListener("keydown", onKey);
      document.body.style.overflow = prev;
    };
  }, []);

  return (
    <>
      <div onClick={close} className="fixed inset-0 z-10 bg-ink/40" aria-hidden />
      <aside
        role="dialog"
        aria-modal="true"
        aria-label={`Request ${id}`}
        className="fixed bottom-0 right-0 top-0 z-[11] flex w-[min(600px,100%)] flex-col bg-paper shadow-[-20px_0_40px_#00000033]"
      >
        <RequestDetail key={id} id={id} onUnauthorized={onUnauthorized} closeRef={closeRef} />
      </aside>
    </>
  );
}

function RequestDetail({
  id,
  onUnauthorized,
  closeRef,
}: {
  id: string;
  onUnauthorized: () => void;
  closeRef: React.RefObject<HTMLButtonElement>;
}) {
  const [req, setReq] = useState<RequestRecord | null>(null);
  const [events, setEvents] = useState<AgentEvent[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [streaming, setStreaming] = useState(false);
  const [now, setNow] = useState(Date.now());
  const [showProvider, setShowProvider] = useState(false);

  const loadReq = useCallback(async () => {
    try {
      const { events: _ignored, ...r } = await api.get(id);
      setReq(r);
    } catch (e) {
      if (e instanceof UnauthorizedError) onUnauthorized();
      else setError((e as Error).message);
    }
  }, [id, onUnauthorized]);

  useEffect(() => {
    loadReq();
    // Replays history from seq 0, then streams live; server ends with `event: end`.
    const es = new EventSource(sseUrl(`/v1/requests/${encodeURIComponent(id)}/events`));
    setStreaming(true);
    es.onmessage = (m) => {
      const ev: AgentEvent = JSON.parse(m.data);
      setEvents((prev) => (prev.length && prev[prev.length - 1].seq >= ev.seq ? prev : [...prev, ev]));
      if (ev.type !== "output" && ev.type !== "tool.activity") loadReq();
    };
    es.addEventListener("end", () => {
      es.close();
      setStreaming(false);
      loadReq();
    });
    es.onerror = () => {
      if (es.readyState === EventSource.CLOSED) setStreaming(false);
    };
    return () => es.close();
  }, [id, loadReq]);

  useEffect(() => {
    if (req?.status !== "running") return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [req?.status]);

  const output = useMemo(() => events.filter((e) => e.type === "output"), [events]);
  const timeline = useMemo(() => events.filter((e) => showProvider || e.type !== "provider.event"), [events, showProvider]);

  const active = req?.status === "queued" || req?.status === "running";
  const t0 = req ? Date.parse(req.created_at) : 0;
  const overhead = req?.metrics?.timing?.gateway_overhead_ms;

  return (
    <>
      <div className="flex flex-col gap-2.5 border-b border-ink bg-card px-6 py-5">
        <div className="flex items-center justify-between gap-3">
          <span className="min-w-0 truncate font-mono text-xs">{id}</span>
          <div className="flex items-center gap-2">
            {active && req && (
              <button
                onClick={() => api.cancel(req.id).catch((e) => setError(e.message))}
                className="cursor-pointer whitespace-nowrap rounded border border-ink px-3 py-1 text-[12.5px] hover:border-danger hover:text-danger"
              >
                Cancel request
              </button>
            )}
            <button
              ref={closeRef}
              onClick={close}
              aria-label="Close"
              className="grid h-[30px] w-[30px] cursor-pointer place-items-center rounded-full border border-ink text-base hover:bg-ink hover:text-yellow"
            >
              ×
            </button>
          </div>
        </div>
        {req ? (
          <>
            <span className="line-clamp-3 font-heading text-[28px] [overflow-wrap:anywhere] leading-[1.1] [text-wrap:pretty]">{req.prompt}</span>
            <span className="flex flex-wrap items-center gap-3.5 text-[12.5px] text-slate">
              <span>{req.application}</span>
              <span>
                {req.agent} · {req.profile}
                {req.model ? ` · ${req.model}` : ""}
              </span>
              <StatusBadge status={req.status} />
              {streaming && <span className="pulse">streaming</span>}
            </span>
          </>
        ) : (
          <span className="font-heading text-[28px] leading-[1.1]">{error ? "Could not load" : "Loading…"}</span>
        )}
      </div>

      <div className="flex flex-1 flex-col gap-[22px] overflow-auto px-6 py-5">
        {error && <ErrorNote>{error}</ErrorNote>}
        {req && (
          <>
            <div className="grid grid-cols-3 border-t border-ink">
              <Kpi v={fmtDuration(liveDuration(req, now))} k="Duration" />
              <Kpi v={req.cached_from ? "0" : fmtTokens(req.tokens)} k={req.cached_from ? "Tokens · cached" : "Tokens"} />
              <Kpi v={fmtMs(typeof overhead === "number" ? overhead : null)} k="Overhead" />
            </div>

            {req.error && (
              <div className="flex flex-col gap-1 border border-danger px-4 py-3">
                <span className="text-[13px] text-danger">
                  Error{req.exit_code != null && <span className="font-mono"> · exit {req.exit_code}</span>}
                </span>
                <pre className="code m-0 whitespace-pre-wrap text-danger">{req.error}</pre>
              </div>
            )}

            {req.structured_output != null && (
              <Section title="Structured output" right={<CopyButton text={JSON.stringify(req.structured_output, null, 2)} className="px-0 py-0" />}>
                <pre className="terminal">{JSON.stringify(req.structured_output, null, 2)}</pre>
              </Section>
            )}

            {req.result && req.structured_output == null && (
              <Section title="Result" right={<CopyButton text={req.result} className="px-0 py-0" />}>
                <div className="max-h-80 overflow-auto whitespace-pre-wrap border border-rule bg-card px-4 py-3 text-sm [overflow-wrap:anywhere]">{req.result}</div>
              </Section>
            )}

            <div className="flex flex-col gap-2">
              <div className="flex items-baseline justify-between gap-3">
                <span className="kicker">Execution timeline · {timeline.length}</span>
                <label className="flex cursor-pointer items-center gap-1.5 text-xs text-muted">
                  <input type="checkbox" checked={showProvider} onChange={(e) => setShowProvider(e.target.checked)} className="accent-ink" />
                  provider events
                </label>
              </div>
              <ol className="m-0 flex list-none flex-col gap-1 rounded bg-ink px-4 py-3.5 font-mono text-xs leading-normal">
                {timeline.length === 0 && <li className="text-term-muted">{streaming ? "Waiting for events…" : "No events."}</li>}
                {timeline.map((e) => (
                  <TimelineItem key={e.seq} ev={e} t0={t0} />
                ))}
              </ol>
            </div>

            <div className="flex flex-col gap-2">
              <span className="kicker">Output · {output.length}</span>
              <OutputLog events={output} active={streaming} />
            </div>

            <AdherenceList metrics={req.metrics} />

            {req.metrics && (
              <div className="flex flex-col gap-2">
                <span className="kicker">Run metrics</span>
                <RequestMetrics metrics={req.metrics} />
              </div>
            )}

            <Section title="Prompt" right={<CopyButton text={req.prompt} className="px-0 py-0" />}>
              <div className="max-h-80 overflow-auto whitespace-pre-wrap border border-rule bg-card px-4 py-3 text-sm [overflow-wrap:anywhere]">{req.prompt}</div>
            </Section>

            <div className="flex flex-col gap-2">
              <span className="kicker">Details</span>
              <dl className="m-0">
                <Row k="Agent" v={<span className="font-mono text-xs">{req.agent}</span>} />
                <Row k="Application" v={req.application} />
                <Row k="Workspace" v={<span className="break-all font-mono text-xs">{req.workspace}</span>} />
                <Row k="Model" v={req.model ?? "default"} />
                <Row k="User" v={<span className="font-mono text-xs">{req.user_name ?? "—"}</span>} />
                <Row k="Profile" v={<span className="font-mono text-xs">{req.profile}</span>} />
                {req.cached_from && (
                  <Row
                    k="Cached from"
                    v={
                      <a className="font-mono text-xs" href={`#/requests/${req.cached_from}`}>
                        {req.cached_from.slice(0, 16)}…
                      </a>
                    }
                  />
                )}
                <Row k="Session ID" v={req.session_id ? <span className="break-all font-mono text-xs">{req.session_id}</span> : "—"} />
                <Row k="Created" v={fmtTime(req.created_at)} />
                <Row k="Started" v={fmtTime(req.started_at)} />
                <Row k="Finished" v={fmtTime(req.finished_at)} />
                <Row k="Exit code" v={<span className="font-mono text-xs">{req.exit_code ?? "—"}</span>} />
              </dl>
            </div>

            <Section title="Request payload" right={<CopyButton text={JSON.stringify(req.payload, null, 2)} className="px-0 py-0" />}>
              <pre className="terminal !whitespace-pre-wrap break-all">{JSON.stringify(req.payload, null, 2)}</pre>
            </Section>
          </>
        )}
      </div>
    </>
  );
}

function Kpi({ v, k }: { v: string; k: string }) {
  return (
    <div className="flex flex-col gap-0.5 py-3">
      <span className="font-heading text-[28px] leading-none lining-nums tabular-nums">{v}</span>
      <span className="text-xs text-muted">{k}</span>
    </div>
  );
}

function Row({ k, v }: { k: string; v: React.ReactNode }) {
  return (
    <div className="grid grid-cols-[110px_1fr] gap-3 border-b border-hair py-2 text-[13px]">
      <dt className="text-muted">{k}</dt>
      <dd className="m-0 min-w-0">{v}</dd>
    </div>
  );
}

function OutputLog({ events, active }: { events: AgentEvent[]; active: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (el && active) el.scrollTop = el.scrollHeight;
  }, [events.length, active]);
  if (!events.length)
    return <div className="rounded bg-ink px-4 py-3.5 font-mono text-xs text-term-muted">{active ? "Waiting for output…" : "No output."}</div>;
  return (
    <div ref={ref} className="flex max-h-[28rem] flex-col gap-2 overflow-y-auto rounded bg-ink px-4 py-3.5">
      {events.map((e) => {
        const stream = e.data.stream as string;
        const color = stream === "stderr" || stream === "error" ? "var(--color-term-error)" : stream === "assistant" ? "var(--color-cream)" : "var(--color-stone)";
        return (
          <pre key={e.seq} className="code m-0 whitespace-pre-wrap" style={{ color }}>
            {stream !== "assistant" && <span className="mr-2 select-none text-term-muted">[{stream}]</span>}
            {String(e.data.text ?? "")}
          </pre>
        );
      })}
    </div>
  );
}

const TYPE_INK: Record<string, string> = {
  "request.created": "var(--color-yellow)",
  "agent.started": "var(--color-yellow)",
  "agent.completed": "var(--color-yellow)",
  "agent.failed": "var(--color-term-error)",
  "request.cancelled": "var(--color-stone)",
  "file.change": "var(--color-term-file)",
};

function summarize(e: AgentEvent): string {
  const d = e.data;
  switch (e.type) {
    case "request.created":
      return `${d.application} → ${d.agent}`;
    case "agent.started":
      return `pid ${d.pid} · ${String(d.program).split(/[\\/]/).pop()} ${(d.args as string[]).join(" ")}`;
    case "output":
      return `[${d.stream}] ${String(d.text ?? "").slice(0, 160)}`;
    case "tool.activity": {
      const input = d.input ? ` ${typeof d.input === "string" ? d.input : JSON.stringify(d.input)}` : "";
      return `${d.tool} ${d.phase}${d.is_error ? " (error)" : ""}${d.phase === "started" ? input.slice(0, 140) : ""}`;
    }
    case "file.change":
      return `${d.kind ?? "change"} ${d.path ?? ""}`;
    case "agent.completed":
      return `exit ${d.exit_code} · ${fmtDuration(d.duration_ms)}`;
    case "agent.failed":
      return String(d.error ?? "failed").slice(0, 200);
    case "request.cancelled":
      return `while ${d.while}`;
    default:
      return String(d.provider_type ?? "");
  }
}

function TimelineItem({ ev, t0 }: { ev: AgentEvent; t0: number }) {
  const [open, setOpen] = useState(false);
  const offset = Date.parse(ev.timestamp) - t0;
  return (
    <li>
      <button
        onClick={() => setOpen(!open)}
        aria-expanded={open}
        className="grid w-full cursor-pointer grid-cols-[52px_128px_minmax(0,1fr)] gap-2 text-left hover:bg-white/5"
      >
        <span className="text-term-muted">+{(offset / 1000).toFixed(2)}</span>
        <span className="truncate" style={{ color: TYPE_INK[ev.type] ?? "var(--color-stone)" }}>
          {ev.type}
        </span>
        <span className="truncate text-term">{summarize(ev)}</span>
      </button>
      {open && (
        <div className="mb-2 mt-1 flex flex-col gap-2 pl-[60px]">
          <pre className="m-0 max-h-72 overflow-auto whitespace-pre-wrap break-all rounded bg-white/5 p-2 text-term">{JSON.stringify(ev.data, null, 2)}</pre>
          {ev.raw !== undefined && (
            <details>
              <summary className="cursor-pointer text-term-muted">raw provider event</summary>
              <pre className="m-0 mt-1 max-h-72 overflow-auto whitespace-pre-wrap break-all rounded bg-white/5 p-2 text-term">{JSON.stringify(ev.raw, null, 2)}</pre>
            </details>
          )}
        </div>
      )}
    </li>
  );
}
