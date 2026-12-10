import { useState, type ReactNode } from "react";
import type { Status } from "../api";

// [background, text, border, dot] per status, from the Agent Cranny dashboard design.
const STATUS_STYLE: Record<Status, [string, string, string, string]> = {
  completed: ["var(--color-ink)", "var(--color-yellow)", "var(--color-ink)", "var(--color-yellow)"],
  running: ["transparent", "var(--color-ink)", "var(--color-ink)", "var(--color-ink)"],
  queued: ["transparent", "var(--color-ink)", "var(--color-ink)", "transparent"],
  failed: ["transparent", "var(--color-danger)", "var(--color-danger)", "var(--color-danger)"],
  cancelled: ["transparent", "var(--color-muted)", "var(--color-ash)", "var(--color-ash)"],
};

export function StatusBadge({ status }: { status: Status }) {
  const [bg, ink, line, dot] = STATUS_STYLE[status];
  return (
    <span
      className="inline-flex items-center gap-1.5 whitespace-nowrap rounded-full px-[9px] py-[3px] text-xs"
      style={{ background: bg, color: ink, border: `1px solid ${line}` }}
    >
      <span
        className={`h-1.5 w-1.5 rounded-full ${status === "running" ? "pulse" : ""}`}
        style={{ background: dot, border: dot === "transparent" ? `1px solid ${line}` : undefined }}
      />
      {status}
    </span>
  );
}

export function CopyButton({ text, className = "", label = "Copy" }: { text: string; className?: string; label?: string }) {
  const [done, setDone] = useState(false);
  return (
    <button
      type="button"
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(text);
          setDone(true);
          setTimeout(() => setDone(false), 1200);
        } catch {
          /* clipboard blocked */
        }
      }}
      className={`cursor-pointer whitespace-nowrap px-2.5 py-1.5 text-[12.5px] text-muted hover:text-ink ${className}`}
    >
      {done ? "Copied" : label}
    </button>
  );
}

/** Black code block with an optional label row and copy button. */
export function CodeBlock({ code, label }: { code: string; label?: string }) {
  return (
    <div className="flex min-w-0 flex-col gap-2">
      {label != null && (
        <div className="flex items-baseline justify-between gap-3">
          <span className="kicker">{label}</span>
          <CopyButton text={code} className="px-0 py-0" />
        </div>
      )}
      <pre className="terminal">{code}</pre>
    </div>
  );
}

/** Heading + optional right slot + content, separated by an ink rule like the design's sections. */
export function Section({ title, children, right }: { title: ReactNode; children: ReactNode; right?: ReactNode }) {
  return (
    <section className="flex min-w-0 flex-col gap-3">
      <div className="flex flex-wrap items-baseline justify-between gap-3">
        <h3 className="m-0 font-heading text-[22px] font-medium leading-tight">{title}</h3>
        {right}
      </div>
      {children}
    </section>
  );
}

/** Masthead band used at the top of Keys and Docs. */
export function Hero({ kicker, title, children }: { kicker: string; title: string; children?: ReactNode }) {
  return (
    <section className="border-b border-ink bg-card">
      <div className="mx-auto flex max-w-[1280px] flex-col gap-2 px-7 pb-[34px] pt-10">
        <span className="text-xs uppercase tracking-[0.14em]">{kicker}</span>
        <h1 className="m-0 font-heading text-[56px] font-normal leading-none">{title}</h1>
        {children && <div className="max-w-[640px] text-[15px] text-slate [text-wrap:pretty]">{children}</div>}
      </div>
    </section>
  );
}

export function ErrorNote({ children }: { children: ReactNode }) {
  return <div className="border border-danger px-4 py-3 text-sm text-danger">{children}</div>;
}
