import { useCallback, useEffect, useState } from "react";
import { absorbTokenFromHash, api, getToken, setToken, UnauthorizedError, type AgentInfo } from "./api";
import { AgentSetupBanner, agentReady } from "./components/AgentSetup";
import { Logo } from "./components/Logo";
import { Hero } from "./components/ui";
import { Docs } from "./pages/Docs";
import { Keys } from "./pages/Keys";
import { RequestDrawer } from "./pages/RequestDetail";
import { Requests } from "./pages/Requests";

type Route = { page: "requests" } | { page: "detail"; id: string } | { page: "docs" } | { page: "keys" };

function parseRoute(): Route {
  const h = window.location.hash.replace(/^#\/?/, "");
  if (h.startsWith("docs")) return { page: "docs" };
  if (h.startsWith("keys")) return { page: "keys" };
  const m = h.match(/^requests\/([\w-]+)/);
  if (m) return { page: "detail", id: m[1] };
  return { page: "requests" };
}

absorbTokenFromHash();

/** Polls the public health endpoint so the header can say Live / Offline on every page. */
function useGatewayLive() {
  const [live, setLive] = useState<boolean | null>(null);
  useEffect(() => {
    let alive = true;
    const check = () =>
      fetch("/health")
        .then((r) => alive && setLive(r.ok))
        .catch(() => alive && setLive(false));
    check();
    const t = setInterval(check, 5000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, []);
  return live;
}

export default function App() {
  const [route, setRoute] = useState<Route>(parseRoute);
  const [authed, setAuthed] = useState<boolean | null>(getToken() ? null : false);
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  const live = useGatewayLive();

  useEffect(() => {
    const on = () => setRoute(parseRoute());
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);

  const verify = useCallback(async () => {
    if (!getToken()) return setAuthed(false);
    try {
      setAgents(await api.agents());
      setAuthed(true);
    } catch (e) {
      setAuthed(e instanceof UnauthorizedError ? false : true);
    }
  }, []);

  useEffect(() => {
    verify();
  }, [verify]);

  // Fresh probe (bypasses the 30 s server cache), e.g. after the user logs a CLI in.
  const recheckAgents = useCallback(async () => {
    try {
      setAgents(await api.agents(true));
    } catch {
      /* offline or signed out: the header already says so */
    }
  }, []);

  // While no agent is ready, re-check whenever the user comes back to this tab.
  const noneReady = agents.length > 0 && !agents.some(agentReady);
  useEffect(() => {
    if (!noneReady) return;
    const on = () => document.visibilityState === "visible" && recheckAgents();
    document.addEventListener("visibilitychange", on);
    return () => document.removeEventListener("visibilitychange", on);
  }, [noneReady, recheckAgents]);

  const onUnauthorized = useCallback(() => setAuthed(false), []);
  const onRequests = route.page === "requests" || route.page === "detail";

  return (
    <div className="min-h-screen bg-paper text-ink">
      <header className="sticky top-0 z-[5] bg-ink text-cream">
        <div className="mx-auto flex h-[60px] max-w-[1280px] items-center gap-8 px-7">
          <a href="#/" aria-label="Agent Cranny home" className="whitespace-nowrap no-underline">
            <Logo />
          </a>
          <nav className="flex gap-1 text-sm">
            <NavLink href="#/" active={onRequests}>Requests</NavLink>
            <NavLink href="#/keys" active={route.page === "keys"}>Keys</NavLink>
            <NavLink href="#/docs" active={route.page === "docs"}>API Documentation</NavLink>
          </nav>
          <div className="ml-auto flex items-center gap-[18px] text-[13px]">
            {agents.map((a) => (
              <AgentDot key={a.id} agent={a} live={!!live} />
            ))}
            {agents.length > 0 && <span className="h-[18px] w-px bg-edge" />}
            <span className="flex items-center gap-[7px] whitespace-nowrap text-stone">
              <span className="h-1.5 w-1.5 rounded-full" style={{ background: live ? "var(--color-yellow)" : "var(--color-dim)" }} />
              {live == null ? "Checking" : live ? "Live" : "Offline"}
            </span>
            {authed && (
              <button
                title="Forget the saved token on this browser"
                onClick={() => {
                  setToken(null);
                  setAuthed(false);
                }}
                className="cursor-pointer whitespace-nowrap text-[13px] text-faint hover:text-yellow"
              >
                Sign out
              </button>
            )}
          </div>
        </div>
      </header>

      {authed && <AgentSetupBanner agents={agents} onRecheck={recheckAgents} />}

      {route.page === "docs" ? (
        <Docs agents={agents} />
      ) : authed === false ? (
        <TokenGate onSaved={verify} />
      ) : authed === null ? null : route.page === "keys" ? (
        <Keys onUnauthorized={onUnauthorized} />
      ) : (
        <>
          <Requests onUnauthorized={onUnauthorized} live={live} />
          {route.page === "detail" && <RequestDrawer id={route.id} onUnauthorized={onUnauthorized} />}
        </>
      )}
    </div>
  );
}

function NavLink({ href, active, children }: { href: string; active: boolean; children: React.ReactNode }) {
  return (
    <a
      href={href}
      aria-current={active ? "page" : undefined}
      className="whitespace-nowrap px-3 py-2 no-underline hover:text-yellow"
      style={{ color: active ? "var(--color-yellow)" : "var(--color-stone)", borderBottom: `2px solid ${active ? "var(--color-yellow)" : "transparent"}` }}
    >
      {children}
    </a>
  );
}

function AgentDot({ agent, live }: { agent: AgentInfo; live: boolean }) {
  const ready = agentReady(agent);
  const state = !agent.available ? "not installed" : agent.authenticated === false ? "not logged in" : "ready";
  const dot = ready ? (live ? "var(--color-yellow)" : "var(--color-dim)") : "var(--color-edge)";
  return (
    <span
      title={`${agent.name}${agent.version ? ` ${agent.version}` : ""} · ${state}${agent.detail ? `\n${agent.detail}` : ""}`}
      className="hidden items-center gap-[7px] whitespace-nowrap sm:flex"
      style={{ color: ready ? "var(--color-cream)" : "var(--color-faint)" }}
    >
      <span className="h-1.5 w-1.5 rounded-full" style={{ background: dot }} />
      {agent.id}
    </span>
  );
}

function TokenGate({ onSaved }: { onSaved: () => void }) {
  const [value, setValue] = useState("");
  return (
    <>
      <Hero kicker="Access" title="Gateway token required">
        Open the dashboard link printed when agentCranny starts, or paste the token from{" "}
        <span className="code text-[14px] text-ink">~/.agentcranny/token</span> (also printed by{" "}
        <span className="code text-[14px] text-ink">./agentcranny token</span>).
      </Hero>
      <main className="mx-auto max-w-[1280px] px-7 pb-16 pt-9">
        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (value.trim()) {
              setToken(value.trim());
              onSaved();
            }
          }}
          className="flex max-w-xl flex-wrap items-end gap-3.5 border border-rule bg-card p-[18px]"
        >
          <label className="kicker flex flex-1 flex-col gap-1.5">
            Token
            <input
              autoFocus
              type="password"
              value={value}
              onChange={(e) => setValue(e.target.value)}
              placeholder="ac_…"
              className="field code w-full normal-case tracking-normal"
            />
          </label>
          <button
            disabled={!value.trim()}
            className="cursor-pointer whitespace-nowrap rounded bg-ink px-[18px] py-[9px] font-heading text-[17px] text-yellow hover:bg-ink-hover disabled:cursor-not-allowed disabled:opacity-40"
          >
            Save token
          </button>
        </form>
      </main>
    </>
  );
}
