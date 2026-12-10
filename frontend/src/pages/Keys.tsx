import { useCallback, useEffect, useState } from "react";
import { api, fmtTime, fmtTokens, UnauthorizedError, type KeyRecord, type Me } from "../api";
import { CopyButton, ErrorNote, Hero } from "../components/ui";

export function Keys({ onUnauthorized }: { onUnauthorized: () => void }) {
  const [me, setMe] = useState<Me | null>(null);
  const [error, setError] = useState<string | null>(null);

  const handle = useCallback(
    (e: unknown) => {
      if (e instanceof UnauthorizedError) onUnauthorized();
      else setError((e as Error).message);
    },
    [onUnauthorized],
  );

  const load = useCallback(async () => {
    try {
      setMe(await api.me());
      setError(null);
    } catch (e) {
      handle(e);
    }
  }, [handle]);

  useEffect(() => {
    load();
    const t = setInterval(load, 3000);
    return () => clearInterval(t);
  }, [load]);

  const isAdmin = !!me?.limits.scopes.includes("admin");

  return (
    <>
      <Hero kicker="Access" title="Keys">
        Per-person API keys, stored only as SHA-256 hashes. Everyone shares the gateway token until you create one.
      </Hero>
      <main className="mx-auto flex max-w-[1280px] flex-col gap-10 px-7 pb-16 pt-9">
        {error && <ErrorNote>{error}</ErrorNote>}
        {me && <MeGrid me={me} />}
        {isAdmin && <KeysSection onError={handle} />}
      </main>
    </>
  );
}

function MeGrid({ me }: { me: Me }) {
  const u = me.usage;
  const items: [string, string][] = [
    ["User", me.user],
    ["Policy", me.policy],
    ["Models", me.limits.models.join(", ")],
    ["Profiles", me.limits.profiles.join(", ")],
    [
      `Tokens (last ${u.window_hours}h)`,
      `${fmtTokens(u.tokens_in_window)}${u.max_tokens_per_window ? ` of ${fmtTokens(u.max_tokens_per_window)}` : " · no budget"}`,
    ],
    ["Active requests", `${u.active_requests ?? 0}${u.max_concurrent ? ` of ${u.max_concurrent}` : ""}`],
    ["Rate limit", u.requests_per_minute ? `${u.requests_per_minute} / min` : "none"],
    ["Scopes", me.limits.scopes.join(" ")],
  ];
  return (
    <section className="flex flex-col gap-3.5">
      <h2 className="h-section">You</h2>
      <dl className="tile-grid m-0 grid-cols-[repeat(auto-fit,minmax(220px,1fr))]">
        {items.map(([k, v]) => (
          <div key={k} className="flex flex-col gap-1 px-4 py-3.5">
            <dt className="kicker">{k}</dt>
            <dd className="m-0 font-mono text-[13px] [overflow-wrap:anywhere]">{v}</dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

function KeysSection({ onError }: { onError: (e: unknown) => void }) {
  const [keys, setKeys] = useState<KeyRecord[]>([]);
  const [policies, setPolicies] = useState<string[]>([]);
  const [user, setUser] = useState("");
  const [policy, setPolicy] = useState("member");
  const [days, setDays] = useState("");
  const [created, setCreated] = useState<{ key: string; user: string } | null>(null);

  const load = useCallback(() => {
    api.keys().then(setKeys).catch(onError);
  }, [onError]);
  useEffect(() => {
    load();
    api.policies().then((p) => setPolicies(Object.keys(p))).catch(onError);
  }, [load, onError]);

  const now = Date.now();
  const rows = keys.map((k) => {
    const expired = k.expires_at != null && Date.parse(k.expires_at) <= now;
    return { k, status: k.revoked_at ? "revoked" : expired ? "expired" : "active" };
  });
  const active = rows.filter((r) => r.status === "active").length;

  return (
    <section className="flex flex-col gap-4">
      <div className="flex flex-wrap items-baseline justify-between gap-4">
        <h2 className="h-section flex-none">API keys</h2>
        <span className="flex items-baseline gap-3 text-[13px] text-muted">
          {active} active · {keys.length} total
          <button onClick={load} className="cursor-pointer text-[13px] text-muted underline underline-offset-2 hover:text-ink">
            Refresh
          </button>
        </span>
      </div>

      <form
        className="flex flex-wrap items-end gap-3.5 border border-rule bg-card p-[18px]"
        onSubmit={async (e) => {
          e.preventDefault();
          try {
            const k = await api.createKey({ user: user.trim(), policy, expires_in_days: days ? Number(days) : undefined });
            setCreated({ key: k.key, user: k.user_name });
            setUser("");
            setDays("");
            load();
          } catch (err) {
            onError(err);
          }
        }}
      >
        <label className="kicker flex flex-col gap-1.5">
          User
          <input
            value={user}
            onChange={(e) => setUser(e.target.value)}
            placeholder="alice"
            className="field w-[180px] bg-paper font-mono normal-case tracking-normal"
          />
        </label>
        <div className="kicker flex flex-col gap-1.5">
          Policy
          <div className="seg" role="group" aria-label="Policy">
            {policies.map((p) => (
              <button key={p} type="button" aria-pressed={policy === p} onClick={() => setPolicy(p)} className="!px-3 !py-2 font-mono normal-case tracking-normal">
                {p}
              </button>
            ))}
          </div>
        </div>
        <label className="kicker flex flex-col gap-1.5">
          Expires in days
          <input
            value={days}
            onChange={(e) => setDays(e.target.value.replace(/\D/g, ""))}
            placeholder="never"
            inputMode="numeric"
            className="field w-[120px] bg-paper font-mono normal-case tracking-normal"
          />
        </label>
        <button
          disabled={!user.trim()}
          className="cursor-pointer whitespace-nowrap rounded bg-ink px-[18px] py-[9px] font-heading text-[17px] text-yellow hover:bg-ink-hover disabled:cursor-not-allowed disabled:opacity-40"
        >
          Create key
        </button>
      </form>

      {created && (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded bg-ink px-[18px] py-3.5 text-cream">
          <div className="flex min-w-0 flex-col gap-1">
            <span className="font-heading text-[19px]">Key for {created.user}. It is shown only once.</span>
            <span className="font-mono text-[13px] text-yellow [overflow-wrap:anywhere]">{created.key}</span>
          </div>
          <CopyButton text={created.key} className="rounded border border-yellow !px-3.5 !py-[7px] !text-[13px] !text-yellow hover:bg-yellow hover:!text-ink" />
        </div>
      )}

      <div className="overflow-x-auto border-t border-ink">
        <table className="dtable min-w-[720px]">
          <thead>
            <tr>
              <th>Key</th>
              <th>User</th>
              <th>Policy</th>
              <th>Last used</th>
              <th>Status</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {rows.length === 0 && (
              <tr>
                <td colSpan={6} className="py-8 text-center text-muted">
                  No keys yet. Everyone shares the gateway token until you create one.
                </td>
              </tr>
            )}
            {rows.map(({ k, status }) => (
              <tr key={k.id} style={{ opacity: status === "active" ? 1 : 0.55 }}>
                <td className="font-mono text-[12.5px]">{k.prefix}…</td>
                <td>{k.user_name}</td>
                <td>
                  <span className="chip">{k.policy}</span>
                </td>
                <td className="whitespace-nowrap text-[12.5px] text-muted">{k.last_used_at ? fmtTime(k.last_used_at) : "never"}</td>
                <td className="whitespace-nowrap">
                  <span className="inline-flex items-center gap-1.5 text-[12.5px]">
                    <span className="h-1.5 w-1.5 rounded-full border border-ink" style={{ background: status === "active" ? "var(--color-ink)" : "transparent" }} />
                    {status}
                  </span>
                  {k.expires_at && status === "active" && <span className="text-xs text-muted"> · until {fmtTime(k.expires_at)}</span>}
                </td>
                <td className="text-right">
                  {status === "active" && (
                    <button
                      onClick={() => api.revokeKey(k.id).then(load).catch(onError)}
                      className="cursor-pointer rounded border border-ink/20 px-3 py-[5px] text-[12.5px] hover:border-danger hover:text-danger"
                    >
                      Revoke
                    </button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}
