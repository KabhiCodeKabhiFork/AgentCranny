import { useState } from "react";
import type { AgentInfo } from "../api";

export const agentReady = (a: AgentInfo) => a.enabled && a.available && a.authenticated !== false;

/** Renders `code` spans from the backtick-quoted commands in a probe detail string. */
function Detail({ text }: { text: string }) {
  return (
    <>
      {text.split("`").map((part, i) =>
        i % 2 ? (
          <code key={i} className="code rounded-sm bg-ink px-1.5 py-0.5 text-[12px] text-yellow">
            {part}
          </code>
        ) : (
          part
        ),
      )}
    </>
  );
}

/** Shown under the header when no enabled agent can take requests, with each agent's login step. */
export function AgentSetupBanner({ agents, onRecheck }: { agents: AgentInfo[]; onRecheck: () => Promise<void> }) {
  const [checking, setChecking] = useState(false);
  const enabled = agents.filter((a) => a.enabled);
  if (enabled.length === 0 || enabled.some(agentReady)) return null;

  return (
    <section role="alert" className="border-b border-ink bg-cream">
      <div className="mx-auto flex max-w-[1280px] flex-wrap items-start gap-x-8 gap-y-3 px-7 py-4">
        <div className="flex min-w-[260px] flex-1 flex-col gap-2">
          <span className="font-heading text-[20px] leading-tight">No agent is logged in</span>
          <span className="text-[13.5px] text-slate">
            Requests are refused until one is. Run the command in a terminal on the machine running agentCranny (over
            SSH for a server), then check again. No restart needed.
          </span>
          <ul className="m-0 flex list-none flex-col gap-1.5 p-0 text-[13.5px]">
            {enabled.map((a) => (
              <li key={a.id} className="flex flex-wrap items-baseline gap-2">
                <span className="kicker min-w-[56px] text-ink">{a.id}</span>
                <span>
                  <Detail text={a.detail ?? (a.available ? "Not logged in." : "Not installed.")} />
                </span>
              </li>
            ))}
          </ul>
        </div>
        <button
          type="button"
          disabled={checking}
          onClick={async () => {
            setChecking(true);
            try {
              await onRecheck();
            } finally {
              setChecking(false);
            }
          }}
          className="cursor-pointer self-center whitespace-nowrap rounded bg-ink px-[18px] py-[9px] font-heading text-[17px] text-yellow hover:bg-ink-hover disabled:cursor-wait disabled:opacity-60"
        >
          {checking ? "Checking…" : "Check again"}
        </button>
      </div>
    </section>
  );
}
