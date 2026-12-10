#!/usr/bin/env python3
"""Compare a request sent through agentCranny with the *identical* command run directly.

For each run it submits the prompt via the gateway, reads the exact program/argv/cwd the
gateway used (from the `agent.started` event), then runs that same command directly with
the same prompt on stdin. Runs alternate order to spread out caching/warm-up effects.

    python3 examples/bench.py --prompt "Reply with the word ok." --workspace . --runs 3

Note: LLM latency varies far more between runs than the gateway costs, so the client-side
delta is noisy. The server-side `gateway_overhead_ms` (time spent in agentCranny outside
the agent process) is the precise number; this script reports both.
"""
import argparse, json, os, statistics, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from client import AgentCranny  # noqa: E402

# Same host-session variables the Claude adapter strips.
STRIP = {"CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_CHILD_SESSION",
         "CLAUDE_CODE_SESSION_ATTENDED", "CLAUDE_CODE_MESSAGING_SOCKET", "CLAUDE_CODE_MESSAGING_TOKEN",
         "CLAUDE_CODE_EXECPATH", "CLAUDE_PID", "CLAUDE_AGENT_SDK_VERSION"}


def via_gateway(ab, prompt, ws, agent):
    t0 = time.perf_counter()
    rid = ab.submit(prompt, ws, agent)["id"]
    started = None
    for ev in ab.events(rid):
        if ev["type"] == "agent.started":
            started = ev["data"]
    wall = (time.perf_counter() - t0) * 1000
    r = ab.get(rid)
    return wall, r, started


def direct(started, prompt):
    env = {k: v for k, v in os.environ.items() if k not in STRIP}
    t0 = time.perf_counter()
    p = subprocess.run([started["program"], *started["args"]], input=prompt.encode(), cwd=started["cwd"],
                       env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    return (time.perf_counter() - t0) * 1000, p.returncode


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--prompt", default="Reply with the single word: ok")
    ap.add_argument("--workspace", default=".")
    ap.add_argument("--agent", default="claude")
    ap.add_argument("--runs", type=int, default=3)
    a = ap.parse_args()
    ab = AgentCranny(application="bench")
    ws = os.path.abspath(a.workspace)

    rows = []
    for i in range(a.runs):
        order = ["gateway", "direct"] if i % 2 == 0 else ["direct", "gateway"]
        res = {}
        started = rows[-1]["started"] if rows else None
        for which in order:
            if which == "gateway":
                wall, r, st = via_gateway(ab, a.prompt, ws, a.agent)
                started = started or st
                res.update(gw_ms=wall, status=r["status"], started=st, metrics=r.get("metrics") or {})
            else:
                if started is None:  # need argv from a gateway run first
                    wall, r, st = via_gateway(ab, a.prompt, ws, a.agent)
                    started = st
                    res.update(gw_ms=wall, status=r["status"], started=st, metrics=r.get("metrics") or {})
                res["direct_ms"], res["direct_rc"] = direct(started, a.prompt)
        t = res["metrics"].get("timing", {})
        res["overhead_ms"], res["overhead_pct"] = t.get("gateway_overhead_ms"), t.get("gateway_overhead_pct")
        rows.append(res)
        d = res["gw_ms"] - res["direct_ms"]
        print(f"run {i+1}: direct {res['direct_ms']:8.0f} ms | gateway {res['gw_ms']:8.0f} ms | "
              f"delta {d:+7.0f} ms ({d / res['direct_ms'] * 100:+.1f}%) | server-measured overhead "
              f"{res['overhead_ms']} ms ({res['overhead_pct']}%) | {res['status']}")

    med = lambda k: statistics.median(r[k] for r in rows)
    d = med("gw_ms") - med("direct_ms")
    print("\nmedian  direct {:.0f} ms | gateway {:.0f} ms | delta {:+.0f} ms ({:+.1f}%)".format(
        med("direct_ms"), med("gw_ms"), d, d / med("direct_ms") * 100))
    ov = [r["overhead_ms"] for r in rows if r["overhead_ms"] is not None]
    if ov:
        print(f"server-measured gateway overhead: median {statistics.median(ov):.1f} ms, max {max(ov):.1f} ms")


if __name__ == "__main__":
    main()
