#!/usr/bin/env python3
"""Minimal agentCranny client (Python 3.8+, standard library only).

    python3 examples/client.py "Summarize README.md" --workspace . --agent claude
"""
import argparse, json, os, sys, urllib.error, urllib.request

BASE = os.environ.get("AGENTCRANNY_URL", "http://127.0.0.1:8787")


def token():
    t = os.environ.get("AGENTCRANNY_TOKEN")
    if t:
        return t
    with open(os.path.expanduser("~/.agentcranny/token")) as f:
        return f.read().strip()


class AgentCranny:
    def __init__(self, base=BASE, tok=None, application="python-client"):
        self.base, self.app = base.rstrip("/"), application
        self.headers = {"Authorization": f"Bearer {tok or token()}", "Content-Type": "application/json"}

    def _call(self, method, path, body=None):
        req = urllib.request.Request(self.base + path, method=method, headers=self.headers,
                                     data=json.dumps(body).encode() if body is not None else None)
        try:
            with urllib.request.urlopen(req) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            err = json.load(e).get("error", {})
            raise RuntimeError(f"{e.code} {err.get('code')}: {err.get('message')}") from None

    def submit(self, prompt, workspace, agent="claude", **extra):
        body = {"agent": agent, "prompt": prompt, "workspace": os.path.abspath(workspace), "application": self.app, **extra}
        return self._call("POST", "/v1/requests", body)

    def get(self, rid):
        return self._call("GET", f"/v1/requests/{rid}")

    def cancel(self, rid):
        return self._call("POST", f"/v1/requests/{rid}/cancel")

    def agents(self):
        return self._call("GET", "/v1/agents")

    def events(self, rid, after=0):
        """Yield AgentEvent dicts until the server sends `event: end`."""
        req = urllib.request.Request(f"{self.base}/v1/requests/{rid}/events?after={after}", headers=self.headers)
        with urllib.request.urlopen(req) as stream:
            name, data = None, []
            for raw in stream:
                line = raw.decode("utf-8").rstrip("\r\n")
                if line == "":  # frame boundary
                    if name == "end":
                        return
                    if data:
                        yield json.loads("\n".join(data))
                    name, data = None, []
                elif line.startswith("event:"):
                    name = line[6:].strip()
                elif line.startswith("data:"):
                    data.append(line[5:].lstrip())


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("prompt")
    ap.add_argument("--workspace", default=".")
    ap.add_argument("--agent", default="claude")
    ap.add_argument("--model")
    a = ap.parse_args()

    ab = AgentCranny()
    extra = {"model": a.model} if a.model else {}
    created = ab.submit(a.prompt, a.workspace, a.agent, **extra)
    rid = created["id"]
    print(f"→ {rid}  (dashboard: {BASE}/#/requests/{rid})", file=sys.stderr)
    try:
        for ev in ab.events(rid):
            t, d = ev["type"], ev["data"]
            if t == "output" and d.get("stream") == "assistant":
                print(d.get("text", ""))
            elif t == "output":
                print(f"[{d.get('stream')}] {d.get('text', '')}", file=sys.stderr)
            elif t == "tool.activity":
                print(f"  · {d.get('tool')} {d.get('phase')}", file=sys.stderr)
            elif t == "file.change":
                print(f"  ✎ {d.get('kind')} {d.get('path')}", file=sys.stderr)
            elif t in ("agent.completed", "agent.failed", "request.cancelled"):
                print(f"[{t}]", file=sys.stderr)
    except KeyboardInterrupt:
        ab.cancel(rid)
        print("cancelled", file=sys.stderr)
    final = ab.get(rid)
    m = (final.get("metrics") or {}).get("timing", {})
    print(f"status={final['status']} exit={final['exit_code']} duration={final['duration_ms']}ms "
          f"gateway_overhead={m.get('gateway_overhead_ms')}ms ({m.get('gateway_overhead_pct')}%)", file=sys.stderr)
    sys.exit(0 if final["status"] == "completed" else 1)


if __name__ == "__main__":
    main()
